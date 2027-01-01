// Checks what the agent is asked to change after a build: `node scripts/test-handoff.mjs`.
import assert from "node:assert/strict";
import { buildPrompt, changePrompt, changesOf, snapshot } from "../src/blueprint/handoff.ts";
import { copyParts, pasteParts } from "../src/blueprint/history.ts";
import { blueprintText, emptyBlueprint, parseBlueprint, simulate } from "../src/blueprint/model.ts";

const part = (id, type, label, more = {}) => ({ id, type, label, x: 0, y: 0, notes: "", set: {}, ...more });
const wire = (from, to, kind, more = {}) => ({ id: `${from}-${to}`, from, to, kind, calls: 1, notes: "", ...more });
const shop = {
  ...emptyBlueprint("shop"),
  stack: "Python",
  parts: [part("users", "users", "Users"), part("api", "api", "Orders API", { notes: "takes orders" }), part("db", "db", "Orders DB")],
  wires: [wire("users", "api", "http"), wire("api", "db", "sql")],
};
const read = (bp) => parseBlueprint(typeof bp === "string" ? bp : blueprintText(bp), "x");

// Never built: nothing to compare with, and the file has no trace of it.
assert.equal(changesOf(shop), null);
assert.ok(!/"(built|handed)"/.test(blueprintText(shop)));

// Asked to build: remembered, but not built until the agent says so.
const asked = { ...shop, handed: { id: "b1", ...snapshot(shop) } };
const request = buildPrompt(asked, "shop.blueprint", "", simulate(asked));
assert.ok(request.includes("Do not download or install servers") && request.includes("Stop every program you start"));
assert.ok(request.includes("Never put a simpler stand-in in the system itself"));
assert.ok(request.includes('"done": "b1"') && request.includes("in three ways"));
assert.ok(buildPrompt(shop, "s", "", simulate(shop)).includes("in two ways"));
assert.equal(changesOf(read(asked)), null);
assert.equal(read(asked).handed.id, "b1");

// The agent writes where the code went, and "done".
const finish = (bp, id) => {
  const file = JSON.parse(blueprintText(bp));
  for (const p of file.parts) if (p.type !== "users") p.code ??= `services/${p.id}`;
  return read(JSON.stringify({ ...file, done: id }));
};
const built = finish(asked, "b1");
assert.deepEqual([built.handed, built.done, built.built.parts.api.code], [undefined, undefined, "services/api"]);
assert.deepEqual(changesOf(built).summary, []);
// It reads back the same, and the wrong id finishes nothing.
assert.deepEqual(changesOf(read(built)).summary, []);
assert.equal(finish(asked, "b0").built, undefined);

// Moving parts, and the simulation's own numbers, are not changes to the code.
const tuned = { ...built, parts: built.parts.map((p) => ({ ...p, x: 99, set: { capacity: 5, latency: 9, errorRate: 0.1, source: 3 } })) };
assert.deepEqual(changesOf(tuned).summary, []);

// Each kind of change, once.
const changed = {
  ...built,
  parts: [...built.parts.filter((p) => p.id !== "db").map((p) => (p.id === "api" ? { ...p, notes: "takes orders and refunds" } : p)), part("cache", "cache", "Cart cache")],
  wires: [wire("users", "api", "http", { retries: 2 }), wire("api", "cache", "kv")],
};
const diff = changesOf(changed);
assert.deepEqual(diff.parts, { api: "changed", cache: "new" });
assert.deepEqual(diff.summary, ["Changed: Orders API", "New: Cart cache", "Removed: Orders DB", "Changed connection: Users → Orders API", "New connection: Orders API → Cart cache", "Removed connection: Orders API → Orders DB"]);
const update = changePrompt(changed, "shop.blueprint", "app", simulate(changed), diff);
for (const words of [
  "already built, in the folder `app`",
  "Changed part, id `api`, its code is in `services/api`",
  "Now: **Orders API** (API service)",
  "takes orders and refunds",
  "Before: **Orders API** (API service)",
  "Removed part, id `db`, its code was in `services/db`",
  "never delete stored data",
  "# The whole drawing now",
  "safe to repeat",
]) assert.ok(update.includes(words), words);
assert.ok(!update.includes("in one go"));
// All of it goes to a team's lead: not the last run's plan, and the file marked by a worker, beside the code.
// A change goes to one agent, so it hears nothing of workers.
for (const words of ["replace any plan an earlier run left", "tell it to read the blueprint file", "Have one worker do it, after the others have finished"]) {
  assert.ok(request.includes(words), words);
  assert.ok(!update.includes(words), words);
}

// A new name is one change, not one for each of its wires too.
const renamed = { ...built, parts: built.parts.map((p) => (p.id === "api" ? { ...p, label: "Shop API" } : p)) };
assert.deepEqual(changesOf(renamed).summary, ["Changed: Shop API"]);
assert.deepEqual(changesOf({ ...built, stack: "Go" }).summary, ["Stack wanted"]);
// Undoing the change by hand leaves none.
assert.deepEqual(changesOf({ ...changed, parts: built.parts, wires: built.wires }).summary, []);

// A change build that is never finished: changes still count from the last one that was.
const half = read({ ...changed, handed: { id: "b2", ...snapshot(changed) } });
assert.equal(changesOf(half).summary.length, 6);
assert.deepEqual(changesOf(finish(half, "b2")).summary, []);

// Junk in the file is dropped; copied parts leave the build behind.
const junk = read(JSON.stringify({ version: 1, parts: [], wires: [], built: { parts: { a: 3, b: { brief: "x", code: 5 } }, wires: { w: 1 } }, handed: "no", done: 7 }));
assert.deepEqual([junk.built, junk.handed], [{ stack: "", parts: { b: { brief: "x" } }, wires: {} }, undefined]);
assert.ok(!/"(built|handed)"/.test(copyParts(changed, ["api"])));
assert.ok(pasteParts(built, copyParts(changed, ["cache"])).bp.built);

console.log("hand-off: ok");
