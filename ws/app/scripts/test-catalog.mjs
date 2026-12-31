// Checks the built-in parts and connectors: `node scripts/test-catalog.mjs`.
import assert from "node:assert/strict";
import { CONNECTORS, PARTS, byCategory, hostedBy, matches } from "../src/blueprint/model.ts";

const ids = [...PARTS, ...CONNECTORS].map((t) => t.id);
assert.equal(new Set(PARTS.map((t) => t.id)).size, PARTS.length, "part ids are unique");
assert.equal(new Set(CONNECTORS.map((t) => t.id)).size, CONNECTORS.length, "connector ids are unique");
// A maker's own types are "custom-…": a built-in must never take such an id.
assert.ok(ids.every((id) => /^[a-z][a-z0-9-]*$/.test(id) && !id.startsWith("custom")));
assert.ok(PARTS.length >= 70, `${PARTS.length} parts`);
assert.ok(CONNECTORS.length >= 29, `${CONNECTORS.length} connectors`);

const known = new Set(CONNECTORS.map((c) => c.id));
for (const p of PARTS) {
  for (const k of p.accepts) assert.ok(known.has(k), `${p.id} takes "${k}", which does not exist`);
  assert.ok(p.accepts.length || p.source > 0, `${p.id} neither starts nor takes requests`);
  assert.ok(p.category && p.description, `${p.id} needs a category and a description`);
  for (const s of p.settings ?? []) if (s.type === "choice") assert.ok(s.options.includes(s.default), `${p.id}.${s.key}`);
}
for (const c of CONNECTORS) {
  assert.ok(PARTS.some((p) => p.accepts.includes(c.id)), `no part takes ${c.id}`);
  assert.ok(c.category && c.description, `${c.id} needs a category and a description`);
}

// The first ones, their order and numbers are what older files and the short
// list on the left were made with.
const first = { users: [0, 0, 50], schedule: [0, 0, 0.02], web: [2000, 10, 0], lb: [20000, 1, 0], api: [200, 25, 0], worker: [20, 300, 0], queue: [5000, 2, 0], db: [800, 4, 0], cache: [20000, 1, 0], storage: [1000, 30, 0], llm: [5, 3000, 0], agent: [2, 500, 0], vector: [300, 15, 0], external: [50, 200, 0] };
assert.deepEqual(PARTS.slice(0, 14).map((p) => [p.id, [p.capacity, p.latency, p.source]]), Object.entries(first));
assert.deepEqual(CONNECTORS.slice(0, 7).map((c) => c.id), ["http", "call", "sql", "kv", "llm", "message", "event"]);

// Product names find their part.
for (const q of ["kafka", "stripe", "mongo", "kong", "elasticsearch", "whisper"]) assert.ok(PARTS.some((p) => matches(p, q)), q);
assert.ok(byCategory(PARTS).every(([c]) => c !== "General"));

// Run by someone else: more copies are not yours to add.
const type = (id) => PARTS.find((p) => p.id === id);
assert.ok(["external", "llm", "payments"].every((id) => hostedBy(type(id))));
assert.ok(["api", "db", "local-model"].every((id) => !hostedBy(type(id))));
assert.ok(hostedBy({ ...type("api"), category: "External" }));

console.log(`catalogue: ok (${PARTS.length} parts, ${CONNECTORS.length} connectors)`);
