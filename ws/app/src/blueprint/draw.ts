// A whole system drawn from a description: a model picks parts from the
// inventory and says how they are wired; what it answers is checked here, put
// right where that is clear, and laid out left to right.

import { jsonIn } from "./builder.ts";
import { freshLabel } from "./history.ts";
import {
  MAX_RETRIES,
  TUNABLES,
  accepts,
  connectorTypes,
  contractOf,
  fieldsOf,
  graph,
  normaliseContract,
  partTypes,
  readableId,
  typeOf,
  type Blueprint,
  type Part,
  type Wire,
} from "./model.ts";

const MAX_PARTS = 40;
const MAX_WIRES = 120;

/** What the model is told: the parts and connectors there are, and the shape to answer in. */
export function drawPrompt(bp: Blueprint): string {
  const parts = partTypes(bp).map((t) => `- ${t.id}: ${t.name}. ${t.description}${t.accepts.length ? ` Takes: ${t.accepts.includes("*") ? "any" : t.accepts.join(", ")}.` : " Starts requests; takes none."}`);
  const kinds = connectorTypes(bp).map((c) => `- ${c.id}: ${c.name} (${c.sync ? "caller waits" : "does not wait"})`);
  const there = bp.parts.length
    ? `The drawing already has the parts below, by id. Draw ONLY what is to be added; do not repeat these. A wire may join a new part to one of them by its id.
${bp.parts.map((p) => `- ${p.id}: ${p.label} (${p.type})`).join("\n")}
`
    : "";
  return `You are a software architect. You draw a system as parts wired with connectors. The drawing is then simulated under load, and a coding agent builds it exactly as drawn.
${there}Reply with ONLY one JSON object, no prose and no code fence, in this shape:
{"name": string (short), "stack": string (languages and frameworks, only if the user names them, else ""),
 "parts": [{"id": string (short, unique), "type": a part id from the list, "label": string (its name in this system), "does": string (one or two sentences: what it is for here),
   "operations": [{"name": string, "takes": string (comma separated inputs), "returns": string}], "data": [string] (what it stores, e.g. "orders(id, items, total)"), "rules": [string],
   "numbers": {"source": requests per second it starts, "replicas": copies, "capacity": requests per second one copy handles, "latency": ms, "errorRate": 0..1}}],
 "wires": [{"from": part id, "to": part id, "kind": connector id, "calls": calls per request (usually 1), "op": the target operation it calls, "sends": string (comma separated inputs), "retries": 0 to ${MAX_RETRIES}}]}
Rules:
- Draw the simplest system that does what the user asks. Usually 4 to 12 parts. Do not add monitoring, gateways, caches or queues the description gives no reason for.
- Start from who or what begins the work (users, staff, a schedule, devices, a partner), and make every other part reachable from there.
- A wire goes from the caller to what it calls. Its connector must be one the target takes.
- Put slow work (over a few seconds) behind a queue with a worker, so nobody waits for it.
- Keep what must last in a part that stores data, not in a service.
- Give operations, data and rules to the parts the user's own code will be in and to data stores. When a target has operations, name the one each wire calls in "op", and give "sends" everything that operation takes.
- Leave out "numbers" unless the description gives them. Leave out any field that would be empty.
Part types:
${parts.join("\n")}
Connectors:
${kinds.join("\n")}`;
}

const record = (v: unknown): Record<string, unknown> => (typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : {});
const list = (v: unknown, max: number) => (Array.isArray(v) ? v.slice(0, max).map(record) : []);
const text = (v: unknown, max: number) => (typeof v === "string" ? v.trim().slice(0, max) : "");

export interface Drawn {
  /** The blueprint with the new parts in it, under what was there. */
  bp: Blueprint;
  /** The new parts. */
  ids: string[];
  /** What had to be put right. */
  notes: string[];
  /** The system's name and stack, as the model gave them. */
  name: string;
  stack: string;
}

/** `bp` with the drawing in a model's reply added. Throws if there is none in it. */
export function parseDrawing(reply: string, bp: Blueprint): Drawn {
  let raw: Record<string, unknown>;
  try {
    raw = jsonIn(reply);
  } catch {
    throw new Error("The model's answer was cut off or was not a drawing. Try again, or describe a smaller system.");
  }
  const types = partTypes(bp);
  const kinds = new Map(connectorTypes(bp).map((c) => [c.id, c]));
  const notes: string[] = [];
  // What the model calls each part: the ones already drawn keep their ids.
  const ids = new Map(bp.parts.map((p) => [p.id, p.id]));
  const own = new Set<string>();
  const labels = new Set(bp.parts.map((p) => p.label));
  const taken = bp.parts.map((p) => p.id);
  const parts: Part[] = [];
  for (const p of list(raw.parts, MAX_PARTS)) {
    const wanted = text(p.type, 80);
    const label = freshLabel(text(p.label, 60) || wanted || "Part", labels);
    labels.add(label);
    let type = types.find((t) => t.id === wanted) ?? types.find((t) => t.name.toLowerCase() === wanted.toLowerCase());
    if (!type) {
      type = types.find((t) => t.id === "api")!;
      notes.push(`${label} was drawn as an ${type.name}: there is no "${wanted}" part.`);
    }
    const id = readableId(label, taken);
    taken.push(id);
    const given = text(p.id, 80) || label;
    if (!own.has(given)) ids.set(given, id);
    own.add(given);
    const numbers = record(p.numbers);
    const set: Part["set"] = {};
    for (const key of TUNABLES) {
      const n = numbers[key];
      if (typeof n !== "number" || !Number.isFinite(n) || n < 0) continue;
      // Only what starts requests by nature has a rate of its own: on a service it would be load from nowhere.
      if (key === "source" && !(type.source > 0)) continue;
      set[key] = key === "replicas" ? Math.max(1, Math.round(n)) : key === "errorRate" ? Math.min(1, n) : n;
    }
    const contract = normaliseContract(p);
    parts.push({ id, type: type.id, label, x: 0, y: 0, notes: text(p.does, 2000), set, ...(contract ? { contract } : {}) });
  }
  if (!parts.length) throw new Error("The model's answer had no parts in it. Say more about what the system should do.");

  const byId = new Map([...bp.parts, ...parts].map((p) => [p.id, p]));
  const fresh = new Set(parts.map((p) => p.id));
  const wireIds = bp.wires.map((w) => w.id);
  const wires: Wire[] = [];
  let dropped = 0;
  for (const w of list(raw.wires, MAX_WIRES)) {
    const from = byId.get(ids.get(text(w.from, 80)) ?? "");
    const to = byId.get(ids.get(text(w.to, 80)) ?? "");
    const target = to && typeOf(bp, to);
    // Wires between parts already there are the user's own to change.
    if (!from || !to || !target || from === to || !target.accepts.length || !(fresh.has(from.id) || fresh.has(to.id))) {
      dropped++;
      continue;
    }
    let kind = text(w.kind, 80);
    if (!kinds.has(kind) || !accepts(target, kind)) {
      const right = target.accepts.find((k) => kinds.has(k)) ?? "http";
      if (kind) notes.push(`${from.label} → ${to.label} uses ${kinds.get(right)!.name}: a ${target.name} does not take ${kinds.get(kind)?.name ?? `"${kind}"`}.`);
      kind = right;
    }
    const calls = typeof w.calls === "number" && Number.isFinite(w.calls) && w.calls > 0 ? w.calls : 1;
    // Only an operation the target really has; Run asks which one otherwise.
    const op = contractOf(bp, to)?.operations.find((o) => o.name === text(w.op, 80));
    // A model often leaves out some of what the operation takes, which Run would call a bug.
    const sends = op ? [...new Set([...fieldsOf(text(w.sends, 300)), ...fieldsOf(op.takes)])].join(", ") : "";
    const retries = typeof w.retries === "number" && w.retries > 0 && kinds.get(kind)!.sync ? Math.min(MAX_RETRIES, Math.ceil(w.retries)) : 0;
    const id = readableId(`${from.id}-${to.id}`, wireIds);
    wireIds.push(id);
    wires.push({
      id,
      from: from.id,
      to: to.id,
      kind,
      calls,
      notes: "",
      ...(op ? { op: op.name } : {}),
      ...(sends ? { sends } : {}),
      ...(retries ? { retries } : {}),
    });
  }
  if (dropped) notes.push(`${dropped} connection${dropped > 1 ? "s" : ""} led nowhere and ${dropped > 1 ? "were" : "was"} left out.`);
  const laid = arrange({ ...bp, parts, wires }).parts;
  // Under what is there, from its left edge.
  const left = Math.min(...bp.parts.map((p) => p.x));
  const below = Math.max(...bp.parts.map((p) => p.y)) + ROW * 1.5 - Math.min(...laid.map((p) => p.y));
  const placed = bp.parts.length ? laid.map((p) => ({ ...p, x: p.x + left, y: p.y + below })) : laid;
  return {
    bp: { ...bp, parts: [...bp.parts, ...placed], wires: [...bp.wires, ...wires] },
    ids: placed.map((p) => p.id),
    notes,
    name: text(raw.name, 60),
    stack: text(raw.stack, 300),
  };
}

const COLUMN = 260;
const ROW = 120;

/** Left to right by how far each part is from where the work starts, with
 *  each beside what calls it, so wires cross little. */
export function arrange(bp: Blueprint): Blueprint {
  const g = graph(bp);
  const place = new Map(g.order.map((id, i) => [id, i]));
  const column = new Map<string, number>();
  for (const id of g.order) {
    // A wire back to an earlier part (a loop) does not push that part along.
    const before = (g.into.get(id) ?? []).filter((w) => place.get(w.from)! < place.get(id)!);
    column.set(id, Math.max(0, ...before.map((w) => column.get(w.from)! + 1)));
  }
  const columns: string[][] = [];
  for (const id of g.order) (columns[column.get(id)!] ??= []).push(id);
  const y = new Map<string, number>();
  for (const ids of columns) {
    const pull = (id: string) => {
      const from = (g.into.get(id) ?? []).map((w) => y.get(w.from)).filter((v): v is number => v !== undefined);
      return from.length ? from.reduce((a, b) => a + b, 0) / from.length : 0;
    };
    const wanted = new Map(ids.map((id) => [id, pull(id)]));
    ids.sort((a, b) => wanted.get(a)! - wanted.get(b)!);
    const middle = ids.reduce((sum, id) => sum + wanted.get(id)!, 0) / ids.length;
    ids.forEach((id, i) => y.set(id, Math.round(middle + (i - (ids.length - 1) / 2) * ROW)));
  }
  return { ...bp, parts: bp.parts.map((p) => ({ ...p, x: column.get(p.id)! * COLUMN, y: y.get(p.id)! })) };
}
