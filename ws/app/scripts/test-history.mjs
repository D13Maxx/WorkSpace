// Checks undo, redo, copy and paste: `node scripts/test-history.mjs`.
import assert from "node:assert/strict";
import { blueprintText, emptyBlueprint, simulate } from "../src/blueprint/model.ts";
import { copyParts, emptyHistory, pasteParts, record, redo, undo } from "../src/blueprint/history.ts";

const part = (id, type, more = {}) => ({ id, type, label: id, x: 0, y: 0, notes: "", set: {}, ...more });
const wire = (from, to, kind) => ({ id: `${from}-${to}`, from, to, kind, calls: 2, notes: "n" });
const v = (n) => ({ ...emptyBlueprint(`v${n}`) });

// Undo and redo walk the steps; a new edit drops what was undone.
let h = record(record(emptyHistory(), v(0), 0), v(1), 10);
let back = undo(h, v(2));
assert.equal(blueprintText(back.bp), blueprintText(v(1)));
assert.equal(undo(back.history, back.bp).bp.name, "v0");
assert.equal(undo(undo(back.history, back.bp).history, v(0)), null);
assert.equal(redo(back.history, back.bp).bp.name, "v2");
assert.equal(redo(record(back.history, back.bp, 20), v(9)), null);
assert.equal(redo(emptyHistory(), v(0)), null);

// A burst of typing in one place is one step; a pause, or another place, starts the next.
h = record(emptyHistory(), v(0), 0, "details:a");
h = record(h, v(1), 900, "details:a");
h = record(h, v(2), 1800, "details:a");
assert.equal(h.past.length, 1);
assert.equal(record(h, v(3), 2900, "details:a").past.length, 2);
assert.equal(record(h, v(3), 1900, "details:b").past.length, 2);
assert.equal(record(record(emptyHistory(), v(0), 0), v(1), 1).past.length, 2);
// A slow drag is still one step.
assert.equal(record(record(emptyHistory(), v(0), 0, "drag:1"), v(1), 60000, "drag:1", Infinity).past.length, 1);
// After an undo, typing on is a new step, not part of the one undone.
back = undo(h, v(3));
assert.equal(record(back.history, back.bp, 1850, "details:a").past.length, 1);

h = emptyHistory();
for (let i = 0; i < 101; i++) h = record(h, v(i), i);
assert.deepEqual([h.past.length, h.past[0].name], [100, "v1"]);

// Copy: the chosen parts and only the wires between them; the code stays behind.
const auth = { id: "custom-auth", name: "Auth", color: "#ffffff", description: "", capacity: 10, latency: 5, errorRate: 0, replicas: 1, stateful: false, source: 0, accepts: ["*"] };
const shop = {
  ...emptyBlueprint("shop"),
  parts: [part("users", "users"), part("api", "custom-auth", { code: "api/", set: { replicas: 3 }, x: 10 }), part("db", "db", { y: 5 })],
  wires: [wire("users", "api", "http"), wire("api", "db", "sql")],
  customParts: [auth],
  sandbox: { start: "npm start", probes: {} },
};
const text = copyParts(shop, ["api", "db"]);
let pasted = pasteParts(shop, text);
assert.deepEqual(pasted.ids, ["api-2", "db-2"]);
assert.equal(pasted.bp.parts.length, 5);
const copy = pasted.bp.parts[3];
assert.deepEqual([copy.label, copy.type, copy.set.replicas, copy.code, copy.x, copy.y], ["api 2", "custom-auth", 3, undefined, 50, 40]);
assert.deepEqual(pasted.bp.wires.slice(2), [{ ...wire("api", "db", "sql"), id: "api-2-db-2", from: "api-2", to: "db-2" }]);
assert.deepEqual(pasted.bp.sandbox, shop.sandbox);
assert.equal(pasted.bp.customParts.length, 1);
// Again: new names, and not on top of the first copy.
pasted = pasteParts(pasted.bp, text);
assert.deepEqual(pasted.ids, ["api-3", "db-3"]);
assert.equal(pasted.bp.parts[5].x, 90);
// The original is untouched.
assert.equal(shop.parts.length, 3);

// Into another blueprint: the custom type comes along, and Run works on it.
const other = pasteParts(emptyBlueprint("other"), text).bp;
assert.deepEqual(other.parts.map((p) => [p.id, p.x]), [["api", 10], ["db", 0]]);
assert.equal(other.customParts[0].name, "Auth");
assert.ok(!other.sandbox && other.name === "other");
assert.ok(!simulate(other).findings.some((f) => f.level === "error"));

// Anything else on the clipboard is left alone.
for (const junk of ["", "hello", "{}", "[1]", "null", '{"version":1,"parts":[],"wires":[]}', '{"version":1,"parts":[{}],"wires":[]}']) assert.equal(pasteParts(shop, junk), null, junk);

console.log("history and clipboard: ok");
