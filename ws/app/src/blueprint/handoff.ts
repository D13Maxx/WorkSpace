// The hand-off to the agent: the drawing in words, to build it all, or to
// change only what is different since it was last built.
//
// The file remembers the last build as the words the agent was given for each
// part and wire. `handed` is a build asked for; once the agent marks it done
// (see `lastSteps`) it becomes `built`, which later changes are measured from.
// A build that never finished leaves the one before it to compare with.

import {
  connectorTypes,
  contractOf,
  ms,
  rate,
  retriesOf,
  typeOf,
  value,
  type Blueprint,
  type Built,
  type Part,
  type Port,
  type SimResult,
  type Wire,
} from "./model.ts";

/** What a part is and does, as the agent builds it: one line, then details.
 *  Simulation estimates (load, speed, failures) are left out: they change
 *  without the code having to. */
function partLines(bp: Blueprint, p: Part): { facts: string[]; description: string; details: string[] } {
  const kinds = new Map(connectorTypes(bp).map((c) => [c.id, c]));
  const t = typeOf(bp, p);
  const copies = value(bp, p, "replicas");
  const facts = [
    t.name,
    copies > 1 ? `${copies} copies` : "",
    t.stateful ? "holds data" : "",
    p.memory && !t.stateful ? "keeps state in its own memory" : "",
  ].filter(Boolean);
  const details: string[] = [];
  if (p.notes.trim()) details.push(`What it does: ${p.notes.trim().replace(/\n+/g, " ")}`);
  if (t.ports?.length) {
    const port = (x: Port) => `${x.name} (${x.kind === "*" ? "any connector" : (kinds.get(x.kind)?.name ?? x.kind)})`;
    const ins = t.ports.filter((x) => x.dir === "in").map(port);
    const outs = t.ports.filter((x) => x.dir === "out").map(port);
    details.push(`Ports: ${[ins.length ? `in ${ins.join(", ")}` : "", outs.length ? `out ${outs.join(", ")}` : ""].filter(Boolean).join("; ")}`);
  }
  const settings = (t.settings ?? []).map((x) => `${x.label} = ${p.values?.[x.key] ?? x.default}`).filter((x) => !x.endsWith("= "));
  if (settings.length) details.push(`Settings: ${settings.join("; ")}`);
  const contract = contractOf(bp, p);
  if (contract?.operations.length) details.push(`Operations: ${contract.operations.map((o) => `${o.name}(${o.takes})${o.returns ? ` → ${o.returns}` : ""}`).join("; ")}`);
  if (contract?.data.length) details.push(`Keeps: ${contract.data.join("; ")}`);
  if (contract?.rules.length) details.push(`Rules: ${contract.rules.join("; ")}`);
  return { facts, description: t.description, details };
}

/** A part in a few lines, for comparing with the last build. */
function partBrief(bp: Blueprint, p: Part): string {
  const { facts, description, details } = partLines(bp, p);
  return [`**${p.label}** (${facts.join("; ")})${description ? ` — ${description}` : ""}`, ...details].join("\n");
}

function wireBrief(bp: Blueprint, w: Wire): string {
  const end = (partId: string, port?: string) => {
    const owner = bp.parts.find((p) => p.id === partId);
    const name = owner && typeOf(bp, owner).ports?.find((x) => x.id === port)?.name;
    const label = owner?.label ?? partId;
    return name ? `${label}.${name}` : label;
  };
  const c = connectorTypes(bp).find((x) => x.id === w.kind);
  const how = c ? `${c.name}, ${c.sync ? "waits for the answer" : "does not wait"}` : w.kind;
  const calls = w.op ? `, calls ${w.op}${w.sends ? ` with ${w.sends}` : ""}` : "";
  const again = retriesOf(w, c) ? `, retries up to ${w.retries} times (waits 1 s before the first, then twice as long each time)` : "";
  const limit = c?.sync && w.timeout ? `, gives up after ${w.timeout} s` : "";
  return `${end(w.from, w.fromPort)} → ${end(w.to, w.toPort)}: ${how}${calls}${again}${limit}${w.calls !== 1 ? `, ${w.calls} calls per request` : ""}${w.notes.trim() ? ` — ${w.notes.trim()}` : ""}`;
}

/** The drawing as the agent is about to be given it. */
export function snapshot(bp: Blueprint): Built {
  return {
    stack: bp.stack.trim(),
    parts: Object.fromEntries(bp.parts.map((p) => [p.id, { brief: partBrief(bp, p), ...(p.code ? { code: p.code } : {}) }])),
    wires: Object.fromEntries(bp.wires.map((w) => [w.id, wireBrief(bp, w)])),
  };
}

export interface Changes {
  /** By part id. */
  parts: Record<string, "new" | "changed">;
  /** One line each, for people: "New: Cache". */
  summary: string[];
  /** The same for the agent, in full, with how each was before. */
  details: string[];
}

/** What is different from the last build; null if there is none to compare with. */
export function changesOf(bp: Blueprint): Changes | null {
  const was = bp.built;
  if (!was) return null;
  const now = snapshot(bp);
  const out: Changes = { parts: {}, summary: [], details: [] };
  const say = (short: string, full: string) => {
    out.summary.push(short);
    out.details.push(full);
  };
  const block = (s: string) => s.replace(/\n/g, "\n    ");
  /** A brief without its name, which starts with "**Name** (". */
  const nameIn = (brief: string) => /^\*\*(.*?)\*\* \(/.exec(brief)?.[1] ?? "a part";

  if (now.stack !== was.stack) say("Stack wanted", `The stack wanted is now "${now.stack || "(not said)"}"; it was "${was.stack || "(not said)"}".`);
  for (const p of bp.parts) {
    const before = was.parts[p.id];
    const brief = now.parts[p.id].brief;
    if (!before) {
      out.parts[p.id] = "new";
      say(`New: ${p.label}`, `New part, id \`${p.id}\`: ${block(brief)}`);
    } else if (before.brief !== brief) {
      out.parts[p.id] = "changed";
      const code = p.code ?? before.code;
      say(`Changed: ${p.label}`, `Changed part, id \`${p.id}\`${code ? `, its code is in \`${code}\`` : ""}:\n  - Now: ${block(brief)}\n  - Before: ${block(before.brief)}`);
    }
  }
  for (const [id, before] of Object.entries(was.parts)) {
    if (now.parts[id]) continue;
    say(`Removed: ${nameIn(before.brief)}`, `Removed part, id \`${id}\`${before.code ? `, its code was in \`${before.code}\`` : ""}: ${block(before.brief)}`);
  }
  // A wire's words name its ends: one whose part was only renamed is not a change of its own.
  const renamed = new Map(bp.parts.filter((p) => was.parts[p.id]).map((p) => [p.label, nameIn(was.parts[p.id].brief)]));
  const oldWords = (s: string) => {
    const m = /^(.*?) → (.*?): /.exec(s);
    if (!m) return s;
    const old = (e: string) => {
      for (const [label, name] of renamed) if (e === label || e.startsWith(`${label}.`)) return name + e.slice(label.length);
      return e;
    };
    return `${old(m[1])} → ${old(m[2])}: ${s.slice(m[0].length)}`;
  };
  const ends = (s: string) => s.split(": ")[0];
  for (const w of bp.wires) {
    const before = was.wires[w.id];
    const brief = now.wires[w.id];
    if (before === undefined) say(`New connection: ${ends(brief)}`, `New connection: ${brief}`);
    else if (before !== brief && before !== oldWords(brief)) say(`Changed connection: ${ends(brief)}`, `Changed connection:\n  - Now: ${brief}\n  - Before: ${before}`);
  }
  for (const [id, before] of Object.entries(was.wires)) {
    if (now.wires[id] === undefined) say(`Removed connection: ${ends(before)}`, `Removed connection: ${before}`);
  }
  return out;
}

/** The parts, connections and what Run found. */
function drawing(bp: Blueprint, sim: SimResult): string[] {
  const lines: string[] = [];
  if (bp.stack.trim()) lines.push("", `**Stack wanted:** ${bp.stack.trim()}`);
  lines.push("", "## Parts");
  for (const p of bp.parts) {
    const { facts, description, details } = partLines(bp, p);
    const numbers = [
      value(bp, p, "source") > 0 ? `starts ~${rate(value(bp, p, "source"))} requests/s` : "",
      value(bp, p, "capacity") > 0 ? `must handle ${rate(sim.parts[p.id]?.load ?? 0)} req/s (limit ${rate(value(bp, p, "capacity"))} per copy)` : "",
      p.set.holds ? `holds at most ${p.set.holds} requests at once per copy, and turns others away at once` : "",
      value(bp, p, "latency") > 0 ? `about ${ms(value(bp, p, "latency"))} per request` : "",
    ].filter(Boolean);
    lines.push(`- **${p.label}** (id \`${p.id}\`; ${[facts[0], ...numbers, ...facts.slice(1)].join("; ")})${description ? ` — ${description}` : ""}`);
    if (p.code) lines.push(`  - Its code so far: \`${p.code}\``);
    for (const d of details) lines.push(`  - ${d}`);
  }
  lines.push("", "## Connections");
  if (!bp.wires.length) lines.push("- (none)");
  for (const w of bp.wires) lines.push(`- ${wireBrief(bp, w)}`);
  const custom = [
    ...bp.customParts.map((t) => `- Part "${t.name}": ${t.description || "(no description)"}`),
    ...bp.customConnectors.map((c) => `- Connector "${c.name}": ${c.description || "(no description)"}`),
  ];
  if (custom.length) lines.push("", "## Custom parts and connectors the user defined", ...custom);
  lines.push("", "## What the simulation found");
  for (const e of sim.entries) {
    lines.push(`- From ${bp.parts.find((p) => p.id === e.part)?.label}: ${rate(e.rps)} req/s, ~${ms(e.latency)} per request, ${(e.ok * 100).toFixed(1)}% succeed.`);
  }
  for (const f of sim.findings) lines.push(`- ${f.level}: ${f.text}`);
  return lines;
}

/** How everything is to be built, whether all of it or a change. */
function rules(bp: Blueprint, file: string): string[] {
  const kinds = new Map(connectorTypes(bp).map((c) => [c.id, c]));
  const lines = ["", `The full blueprint (every number and note) is the JSON in \`${file}\`; read it if you need more detail.`];
  lines.push("", "Build every operation each part lists, with the names, inputs and outputs given, and follow its rules.");
  if (bp.wires.some((w) => retriesOf(w, kinds.get(w.kind)))) {
    lines.push("", "A call that is retried can arrive twice. Make every operation behind a connection with retries safe to repeat (for example with an idempotency key), so doing it twice has the same effect as doing it once.");
  }
  lines.push("", "Build what is drawn with the real thing: where a part is a database, cache, queue, file store or outside service, the code and config you write for it use the product the blueprint or the stack wanted names, or a widely used one if neither does. Never put a simpler stand-in in the system itself (SQLite for a database server, memory for a cache or queue, a made-up payment or email service), even when the real one is missing on this computer: a fake belongs in test code only. Read keys and addresses from the environment, list them in the README, and when one is missing stop with an error that names it.");
  lines.push("", "Try it out with what is on this computer. Do not download or install servers or other programs for it (Docker, a database): where one is missing, run the tests that work without it, and say in the README and your summary what was not run. Stop every program you start. After your last edit, run all the tests once more.");
  lines.push("", "Keep every part that does not hold data stateless: anything that must outlive one request (sessions, carts, work in progress) goes in a part that holds data (a database, cache or queue), so any copy can answer and a restart loses nothing. Only a part marked as keeping state in its own memory keeps it there.");
  return lines;
}

/** For the lead: a whole build always runs with a team. A change does not. */
const TEAM =
  "This is a new task: replace any plan an earlier run left. Give parts that do not depend on each other to different workers at the same time. A worker sees only its brief, so tell it to read the blueprint file, and pass on the rules below that touch its part.";

/** What the agent records in the file when it is done. */
function lastSteps(bp: Blueprint, file: string, change: boolean): string[] {
  const steps = [
    `Give each entry in "parts" a "code" field with the file or folder you wrote for it, relative to the blueprint's folder (for example "code": "services/orders-api").${change ? " Those already right stay as they are." : ""}`,
    `${change ? 'Bring the top-level "sandbox" object up to date, or add it' : 'Add a top-level "sandbox" object'}, so Workspace can start the system and measure each part: {"start": the one command that starts every part locally (for example "docker compose up --build"), "stop": a command that stops it when ending start is not enough (for example "docker compose down"; leave it out otherwise), "dir": the folder to run them in, relative to the blueprint's folder (leave it out for that folder), "ready": a localhost URL that answers once everything is up, "probes": {"<part id>": {"method": "GET" or "POST", "url": a localhost URL that exercises that part, through one of its operations where it has them, "body": the JSON request body, if it needs one}}}. Give a probe to every part that answers requests directly; leave out the ones only reached through another part (a database, a queue).`,
  ];
  if (bp.handed) steps.push(`Last of all, only when everything above is finished and its tests pass, add a top-level "done": "${bp.handed.id}". Workspace then knows this drawing is built, and measures later changes from it. Leave "handed" and "built" alone.`);
  return ["", `When the code is written, update \`${file}\` in ${steps.length === 3 ? "three" : "two"} ways and change nothing else in it${change ? "" : ". Have one worker do it, after the others have finished, so the file changes in the same place as the code"}:`, ...steps.map((s, i) => `${i + 1}. ${s}`)];
}

/** The blueprint as a build request: everything the agent needs, in words. */
export function buildPrompt(bp: Blueprint, file: string, dir: string, sim: SimResult): string {
  return [
    `Build the software system drawn in the blueprint \`${file}\`, in one go.`,
    "",
    `Write all of it into ${dir ? `the folder \`${dir}\`` : "this folder"}: real, working code for every part, wired together as drawn. Make sensible choices where the blueprint is silent instead of asking. When you are done there must be a README saying how to run it, the config to run every part together locally (for several services, a docker-compose.yml), and tests for the core paths. Run the tests, fix what fails, then summarise what you built.`,
    "",
    TEAM,
    "",
    `# ${bp.name}`,
    ...(bp.description.trim() ? ["", bp.description.trim()] : []),
    ...drawing(bp, sim),
    ...rules(bp, file),
    ...lastSteps(bp, file, false),
  ].join("\n");
}

/** Only what is different since the last build, with the whole drawing to go by. */
export function changePrompt(bp: Blueprint, file: string, dir: string, sim: SimResult, changes: Changes): string {
  return [
    `Update the software system drawn in the blueprint \`${file}\`. It is already built, in ${dir ? `the folder \`${dir}\`` : "this folder"}, and its drawing has changed since.`,
    "",
    "Change only what the list below asks for, and what has to follow from it: whatever calls a changed part or is called by it, the config that runs everything together, the README and the tests. Read the code that is there first, and keep its structure and style. Leave every other part as it is, including changes made by hand since it was built. For a removed part, remove its code and config once nothing else uses them; never delete stored data or a migration that has already run. Add tests for what is new or different, run all the tests, fix what fails, then summarise what you changed.",
    "",
    "## What changed",
    ...changes.details.map((d) => `- ${d}`),
    "",
    `# The whole drawing now: ${bp.name}`,
    ...(bp.description.trim() ? ["", bp.description.trim()] : []),
    ...drawing(bp, sim),
    ...rules(bp, file),
    ...lastSteps(bp, file, true),
  ].join("\n");
}
