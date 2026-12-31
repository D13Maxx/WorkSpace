// Run over time: a drawing stepped through a traffic spike, slow growth, or a
// part going down and coming back, to see what fills up and how it recovers.
//
// Traffic is a flow, not separate requests, so the same drawing always gives
// the same run. On steady traffic it settles where `simulate` says it does.
// shortcut: averages only. A slow part does not tie up its caller, and work
// whose caller gave up is not counted as wasted; step through single requests
// if slowest-1% times are ever needed.

import { graph, heldBySender, ms, retriesOf, retryDelay, retryWait, timeoutOf, value, type Blueprint, type Finding } from "./model.ts";

export interface Scenario {
  kind: "steady" | "spike" | "growth" | "outage";
  /** Times the drawn load: throughout, in the spike, or by the end of the growth. */
  scale: number;
  seconds: number;
  /** Parts that fail: during an outage, or all the time when steady. */
  down: Set<string>;
}

/** One part at one moment. */
export interface Moment {
  /** Requests per second arriving. */
  load: number;
  /** Load against what its copies handle; at least 1 while work waits for it. */
  utilization: number;
  /** Time a request spends in it, waiting included, ms. */
  latency: number;
  /** Requests or jobs waiting in it. */
  waiting: number;
  down: boolean;
}

export interface Frame {
  t: number;
  parts: Record<string, Moment>;
  /** Calls per second over each wire. */
  wires: Record<string, number>;
  /** Requests per second coming into the system, and the share that succeed. */
  arriving: number;
  ok: number;
  /** Everything waiting, anywhere. */
  waiting: number;
}

export interface Timeline {
  frames: Frame[];
  /** What this run showed, worst first. */
  notes: Finding[];
}

const STEP = 0.25;
/** When the spike or the outage starts and ends, in seconds. */
export const FROM = 20;
export const UNTIL = 50;
const FRAMES = 240;
/** Waiting time grows without limit near 100% full; past this the backlog shows it. */
const FULL = 0.95;

/** 65 as "1:05". */
export const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;
const count = (n: number) => Math.round(n).toLocaleString("en-US");

export function play(bp: Blueprint, s: Scenario): Timeline {
  const g = graph(bp);
  const at = new Map(g.order.map((id, i) => [id, i]));
  const parts = g.order.map((id) => {
    const p = g.byId.get(id)!;
    return {
      id,
      name: p.label || id,
      source: value(bp, p, "source"),
      // Per step; 0 for no limit.
      room: value(bp, p, "capacity") * Math.max(1, value(bp, p, "replicas")) * STEP,
      own: value(bp, p, "latency"),
      errorRate: value(bp, p, "errorRate"),
      fails: s.down.has(id),
      into: [] as number[],
      out: [] as number[],
    };
  });
  const wires = g.wires.map((w, i) => {
    const c = g.kinds.get(w.kind);
    const from = at.get(w.from)!;
    const to = at.get(w.to)!;
    parts[from].out.push(i);
    parts[to].into.push(i);
    const retries = retriesOf(w, c);
    return { id: w.id, from, to, sync: !!c?.sync, network: c?.latency ?? 0, calls: w.calls, held: heldBySender(bp, w), retries, timeout: timeoutOf(w) };
  });
  // Calls due to be sent again, by the step they are due and which try they are.
  const waitSteps = Array.from({ length: Math.max(0, ...wires.map((w) => w.retries)) }, (_, k) => Math.round(retryWait(k) / 1000 / STEP));
  const ring = Math.max(0, ...waitSteps) + 1;
  const due = wires.map((w) => (w.retries ? new Float64Array(ring * (w.retries + 1)) : null));

  const P = parts.length;
  const W = wires.length;
  /** Sent over each wire by try (0 is the first), this step. */
  const sent = wires.map((w) => new Float64Array(w.retries + 1));
  const arrived = new Float64Array(W);
  const waiting = new Float64Array(W);
  /** Share of this step's calls that got through to the part, before its own failures. */
  const through = new Float64Array(W).fill(1);
  const load = new Float64Array(P);
  const served = new Float64Array(P);
  const full = new Float64Array(P);
  const latency = new Float64Array(P);
  const total = new Float64Array(P);
  const ok = new Float64Array(P);

  const steps = Math.max(1, Math.round(s.seconds / STEP));
  const every = Math.max(1, Math.floor(steps / FRAMES));
  const frames: Frame[] = [];

  // What the run is asked about at the end.
  const inPart = (i: number) => {
    let n = 0;
    for (const w of parts[i].into) if (!wires[w].held) n += waiting[w];
    for (const w of parts[i].out) if (wires[w].held) n += waiting[w];
    return n;
  };
  const peak = new Float64Array(P);
  const peakAt = new Float64Array(P);
  const cleared = new Float64Array(P).fill(-1);
  const filled = new Float64Array(P).fill(-1);
  let came = 0;
  let failed = 0;
  let failFrom = -1;
  let failTo = -1;
  let lost = 0;
  let slowest = 0;
  let slowestAt = 0;
  let usual = 0;

  for (let n = 0; n <= steps; n++) {
    const t = n * STEP;
    const during = t >= FROM && t < UNTIL;
    const scale = s.kind === "steady" ? s.scale : s.kind === "spike" ? (during ? s.scale : 1) : s.kind === "growth" ? 1 + (s.scale - 1) * (t / s.seconds) : 1;
    const isDown = (i: number) => parts[i].fails && (s.kind === "steady" || (s.kind === "outage" && during));

    // Callers first: what arrives at each part, and how much of it gets done.
    for (let i = 0; i < P; i++) {
      const p = parts[i];
      const down = isDown(i);
      let arriving = p.source * scale * STEP;
      let ready = arriving;
      for (const w of p.into) {
        const wire = wires[w];
        arrived[w] = 0;
        for (const x of sent[w]) arrived[w] += x;
        arriving += arrived[w];
        waiting[w] += arrived[w];
        // A queue that is down hands nothing out.
        if (!(wire.held && isDown(wire.from))) ready += waiting[w];
      }
      const done = down ? 0 : p.room > 0 ? Math.min(ready, p.room) : ready;
      const share = ready > 0 ? done / ready : 0;
      let left = 0;
      for (const w of p.into) {
        const wire = wires[w];
        if (!(wire.held && isDown(wire.from))) waiting[w] -= waiting[w] * share;
        if (down && !wire.held) {
          // In its memory, or on the line to it: gone.
          if (!wire.sync) lost += waiting[w];
          waiting[w] = 0;
          through[w] = 0;
        }
        left += waiting[w];
      }
      // Those who wait for an answer give up at their timeout.
      const clear = p.room > 0 ? (left / p.room) * STEP * 1000 : 0;
      for (const w of p.into) {
        const wire = wires[w];
        if (down || !wire.sync) continue;
        let gone = 0;
        if (clear > wire.timeout) {
          gone = waiting[w] * (1 - wire.timeout / clear);
          waiting[w] -= gone;
        }
        through[w] = arrived[w] > 0 ? Math.max(0, 1 - gone / arrived[w]) : 1;
      }
      load[i] = arriving;
      served[i] = done;
      const use = p.room > 0 ? arriving / p.room : 0;
      full[i] = p.room > 0 && left > 1e-9 && !down ? Math.max(1, use) : use;
      latency[i] = p.own / (1 - Math.min(use, FULL)) + clear;
      for (const w of p.out) {
        const again = due[w];
        const row = sent[w];
        row[0] = done * wires[w].calls;
        if (!again) continue;
        const slot = (n % ring) * row.length;
        for (let k = 1; k < row.length; k++) {
          row[k] = again[slot + k];
          again[slot + k] = 0;
        }
      }
    }

    // Then answers, back up: how often each part succeeds, and how long it takes.
    for (let i = P - 1; i >= 0; i--) {
      const p = parts[i];
      let good = isDown(i) ? 0 : 1 - p.errorRate;
      let time = latency[i];
      for (const w of p.out) {
        const wire = wires[w];
        if (!wire.sync) continue;
        // A loop back (a part not yet worked out this step) counts as nothing.
        const back = wire.to <= i;
        const answer = wire.network + (back ? 0 : total[wire.to]);
        const one = back ? 1 : answer - (latency[wire.to] - parts[wire.to].own) > wire.timeout ? 0 : through[w] * ok[wire.to];
        let tries = 1;
        for (let k = 1; k <= wire.retries; k++) tries += (1 - one) ** k;
        time += wire.calls * (Math.min(answer, wire.timeout) * tries + retryDelay(one, wire.retries));
        good *= (1 - (1 - one) ** (wire.retries + 1)) ** wire.calls;
        const again = due[w];
        if (!again) continue;
        const row = sent[w];
        for (let k = 0; k < wire.retries; k++) again[((n + waitSteps[k]) % ring) * row.length + k + 1] += row[k] * (1 - one);
      }
      ok[i] = good;
      total[i] = time;
    }

    let arriving = 0;
    let answered = 0;
    let slow = 0;
    for (let i = 0; i < P; i++) {
      const p = parts[i];
      if (p.source > 0) {
        const r = p.source * scale;
        arriving += r;
        answered += r * ok[i];
        if (ok[i] > 0) slow = Math.max(slow, total[i]);
      }
      const here = inPart(i);
      if (here > peak[i]) {
        peak[i] = here;
        peakAt[i] = t + STEP;
        cleared[i] = -1;
      } else if (cleared[i] < 0 && peak[i] >= 1 && here < 1) cleared[i] = t + STEP;
      if (filled[i] < 0 && full[i] >= 1) filled[i] = t;
    }
    if (n === 0) usual = slow;
    if (slow > slowest) {
      slowest = slow;
      slowestAt = t;
    }
    // The last step is the end itself, not more time.
    if (n < steps) {
      came += arriving * STEP;
      failed += (arriving - answered) * STEP;
    }
    if (arriving > 0 && answered / arriving < 0.99) {
      if (failFrom < 0) failFrom = t;
      failTo = Math.min(t + STEP, s.seconds);
    }

    // Every second around the spike or outage, or a long run would miss its top.
    if (n % every === 0 || n === steps || (t <= UNTIL + 40 && n % 4 === 0)) {
      const f: Frame = { t, parts: {}, wires: {}, arriving, ok: arriving > 0 ? answered / arriving : 1, waiting: 0 };
      for (let i = 0; i < P; i++) {
        const w = inPart(i);
        f.waiting += w;
        f.parts[parts[i].id] = { load: load[i] / STEP, utilization: full[i], latency: latency[i], waiting: w, down: isDown(i) };
      }
      for (let w = 0; w < W; w++) {
        let sum = 0;
        for (const x of sent[w]) sum += x;
        f.wires[wires[w].id] = sum / STEP;
      }
      frames.push(f);
    }
  }

  const notes: Finding[] = [];
  const note = (level: Finding["level"], text: string, ids: string[]) => notes.push({ level, area: "scale", text, parts: ids });
  const end = clock(s.seconds);
  if (came > 0 && failed / came >= 0.001 && failFrom >= 0) {
    note("error", `${count(failed)} of ${count(came)} requests failed (${((failed / came) * 100).toFixed(1)}%), ${failFrom === 0 && failTo >= s.seconds ? "all through the run" : `between ${clock(failFrom)} and ${clock(failTo)}`}.`, []);
  }
  if (lost >= 1) note("error", `${count(lost)} messages were lost: they were in the memory of a part that went down. A queue in front of it would have kept them.`, parts.filter((p) => p.fails).map((p) => p.id));
  const backlogs = parts.map((_, i) => i).filter((i) => peak[i] >= 1).sort((a, b) => peak[b] - peak[a]);
  for (const i of backlogs) {
    const p = parts[i];
    const top = `Up to ${count(peak[i])} waited in ${p.name}`;
    if (cleared[i] >= 0) note("warning", `${top}, at ${clock(peakAt[i])}. They were cleared by ${clock(cleared[i])}, ${clock(cleared[i] - peakAt[i])} later.`, [p.id]);
    else note("error", peakAt[i] >= s.seconds - 1 ? `${top}, and the number was still growing at the end (${end}).` : `${top}, at ${clock(peakAt[i])}. ${count(inPart(i))} were still waiting at the end (${end}).`, [p.id]);
  }
  const first = parts.map((_, i) => i).filter((i) => filled[i] >= 0).sort((a, b) => filled[a] - filled[b] || full[b] - full[a])[0];
  if (first !== undefined) note("info", `${parts[first].name} filled up first, at ${clock(filled[first])}.`, [parts[first].id]);
  if (slowest > 0) {
    const jump = slowest > usual * 1.5 && usual > 0;
    note(jump && slowest >= 1000 ? "warning" : "info", jump ? `The slowest answers took ${ms(slowest)}, at ${clock(slowestAt)}; ${ms(usual)} is normal.` : `Answers took ${ms(slowest)} at most.`, []);
  }
  const rank = { error: 0, warning: 1, info: 2 };
  return { frames, notes: notes.sort((a, b) => rank[a.level] - rank[b.level]) };
}

