// Run over time: a drawing stepped through a traffic spike, slow growth, or a
// part going down and coming back, to see what fills up and how it recovers.
//
// Traffic is a flow, not separate requests, so the same drawing always gives
// the same run. On steady traffic it settles where `simulate` says it does.
// A part holds only so many requests. Those waiting on a slow part keep their
// places, so it can block its callers; and it works through calls whose caller
// has given up, as it is not told, so retries can keep it full.
// shortcut: averages only; step through single requests if slowest-1% times
// are ever needed.

import { graph, heldBySender, holdsOf, inTime, ms, queueWait, rate, retriesOf, retryDelay, retryWait, timeoutOf, tryTime, value, waitVaries, type Blueprint, type Finding } from "./model.ts";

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
/** Waiting time grows steeply near 100% full; past this the backlog shows it. */
const FULL = 0.99;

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
      // Per step.
      room: value(bp, p, "capacity") * Math.max(1, value(bp, p, "replicas")) * STEP || Infinity,
      holds: holdsOf(bp, p),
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
  /** Requests being worked on in each part, or waiting there on another. */
  const inside = new Float64Array(P);
  /** How long each one stays once taken in, ms, as last worked out. */
  const busy = new Float64Array(P);
  /** Share of a part's arrivals that are calls sent again. */
  const repeats = new Float64Array(P);
  const blocked = new Uint8Array(P);
  const waitsOn = new Int32Array(P).fill(-1);
  const load = new Float64Array(P);
  const served = new Float64Array(P);
  const full = new Float64Array(P);
  const latency = new Float64Array(P);
  const total = new Float64Array(P);
  /** How much those times vary, ms². */
  const varies = new Float64Array(P);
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
  const blockedFor = parts.map(() => ({ from: -1, to: 0, on: -1 }));
  const storm = parts.map(() => ({ from: -1, to: 0, most: 0, again: 0, alone: 0 }));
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
      let again = 0;
      let jobs = false;
      for (const w of p.into) {
        const wire = wires[w];
        arrived[w] = 0;
        for (const x of sent[w]) arrived[w] += x;
        again += arrived[w] - sent[w][0] * (1 - repeats[wire.from]);
        arriving += arrived[w];
        if (!wire.sync && waiting[w] + arrived[w] > 0) jobs = true;
        waiting[w] += arrived[w];
        // A queue that is down hands nothing out.
        if (!(wire.held && isDown(wire.from))) ready += waiting[w];
      }
      repeats[i] = arriving > 0 ? again / arriving : 0;
      // Places come free as the requests in them are answered.
      const turns = busy[i] > 0 ? (STEP * 1000) / busy[i] : Infinity;
      const places = p.holds === Infinity || turns === Infinity ? Infinity : p.holds * (1 + turns) - inside[i];
      const done = down ? 0 : Math.max(0, Math.min(ready, p.room, places));
      inside[i] = down || turns === Infinity ? 0 : (inside[i] + done) / (1 + turns);
      /** What it can take per step while it stays this busy. */
      const limit = Math.min(p.room, turns === Infinity ? Infinity : p.holds * turns);
      blocked[i] = !down && ready - done > 1e-9 && places < p.room ? 1 : 0;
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
      // Calls that find every place taken are turned away. Those that get one
      // keep it until their turn, even if the caller gives up first.
      const spots = Math.max(0, p.holds - inside[i]);
      let calls = 0;
      for (const w of p.into) if (wires[w].sync) calls += waiting[w];
      const stay = calls > spots ? spots / calls : 1;
      for (const w of p.into) {
        if (down || !wires[w].sync) continue;
        const gone = waiting[w] * (1 - stay);
        waiting[w] -= gone;
        left -= gone;
        through[w] = arrived[w] > 0 ? Math.max(0, 1 - gone / arrived[w]) : 1;
      }
      const clear = left > 1e-9 ? (left / limit) * STEP * 1000 : 0;
      load[i] = arriving;
      served[i] = done;
      const use = arriving / p.room;
      const over = !down && (left > 1e-9 || ready - done > 1e-9);
      full[i] = over ? Math.max(1, arriving / limit) : Math.max(use, inside[i] / p.holds);
      const line = down || p.room === Infinity ? 0 : queueWait(p.own, p.room / STEP, Math.min(use, FULL), jobs ? Infinity : spots);
      latency[i] = p.own + Math.max(line, clear);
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
      varies[i] = waitVaries(latency[i] - p.own, p.room / STEP);
      let time = 0;
      let held = 0;
      let longest = 0;
      waitsOn[i] = -1;
      for (const w of p.out) {
        const wire = wires[w];
        if (!wire.sync) continue;
        // A loop back (a part not yet worked out this step) counts as nothing.
        const back = wire.to <= i;
        const answer = wire.network + (back ? 0 : total[wire.to]);
        const one = back ? 1 : inTime(answer, wire.timeout, varies[wire.to]) * through[w] * ok[wire.to];
        let tries = 1;
        for (let k = 1; k <= wire.retries; k++) tries += (1 - one) ** k;
        if (!back) varies[i] += wire.calls * varies[wire.to];
        const between = retryDelay(one, wire.retries);
        time += wire.calls * (Math.min(answer, wire.timeout) * tries + between);
        // A call turned away is over at once, and frees its place.
        const spent = wire.calls * (tryTime(answer, wire.network, back ? 1 : through[w], wire.timeout) * tries + between);
        held += spent;
        if (spent > longest) {
          longest = spent;
          waitsOn[i] = wire.to;
        }
        good *= (1 - (1 - one) ** (wire.retries + 1)) ** wire.calls;
        const again = due[w];
        if (!again) continue;
        const row = sent[w];
        for (let k = 0; k < wire.retries; k++) again[((n + waitSteps[k]) % ring) * row.length + k + 1] += row[k] * (1 - one);
      }
      ok[i] = good;
      busy[i] = p.own + held;
      total[i] = latency[i] + time;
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
      const until = Math.min(t + STEP, s.seconds);
      const b = blockedFor[i];
      if (blocked[i] && waitsOn[i] >= 0) {
        if (b.from < 0) {
          // The part at the end of the chain that the time really goes to.
          let on = waitsOn[i];
          for (let hops = 0; hops < P && waitsOn[on] >= 0 && latency[on] < total[on] / 2; hops++) on = waitsOn[on];
          [b.from, b.on] = [t, on];
        }
        b.to = until;
      }
      // Full, with at least a third of what arrives sent before.
      const x = storm[i];
      if (p.room < Infinity && full[i] >= 1 && repeats[i] >= 1 / 3) {
        if (x.from < 0) x.from = t;
        x.to = until;
        if (load[i] > x.most) [x.most, x.again] = [load[i], load[i] * repeats[i]];
        // What is new would fit by itself.
        if (load[i] * (1 - repeats[i]) <= p.room) x.alone += STEP;
      }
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
  const when = (from: number, to: number) => (to >= s.seconds ? `from ${clock(from)} to the end (${end})` : `from ${clock(from)} to ${clock(to)}`);
  // Under a second is the moment it takes to settle.
  parts.forEach((p, i) => {
    const b = blockedFor[i];
    if (b.to - b.from >= 1 && b.from >= 0) {
      const on = parts[b.on];
      note(b.to >= s.seconds ? "error" : "warning", `${p.name} was blocked ${when(b.from, b.to)}: all ${count(p.holds)} requests it can hold were waiting on ${on.name}, so it turned others away, even those that do not need ${on.name}.`, [p.id, on.id]);
    }
    const x = storm[i];
    if (x.to - x.from >= 1 && x.from >= 0) {
      const alone = x.alone >= 1 ? ` For ${clock(x.alone)} of that, the retries alone kept it full.` : "";
      note(x.to >= s.seconds ? "error" : "warning", `Retry storm at ${p.name} ${when(x.from, x.to)}: at its worst ${rate(x.most / STEP)}/s arrived against a limit of ${rate(p.room / STEP)}, and ${rate(x.again / STEP)} of them were calls sent again.${alone}`, [p.id]);
    }
  });
  const first = parts.map((_, i) => i).filter((i) => filled[i] >= 0).sort((a, b) => filled[a] - filled[b] || full[b] - full[a])[0];
  if (first !== undefined) note("info", `${parts[first].name} filled up first, at ${clock(filled[first])}.`, [parts[first].id]);
  if (slowest > 0) {
    const jump = slowest > usual * 1.5 && usual > 0;
    note(jump && slowest >= 1000 ? "warning" : "info", jump ? `The slowest answers took ${ms(slowest)}, at ${clock(slowestAt)}; ${ms(usual)} is normal.` : `Answers took ${ms(slowest)} at most.`, []);
  }
  const rank = { error: 0, warning: 1, info: 2 };
  return { frames, notes: notes.sort((a, b) => rank[a.level] - rank[b.level]) };
}

