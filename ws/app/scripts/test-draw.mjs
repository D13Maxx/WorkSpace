// Checks drawing a system from a model's answer: `node scripts/test-draw.mjs`.
import assert from "node:assert/strict";
import { arrange, drawPrompt, parseDrawing } from "../src/blueprint/draw.ts";
import { emptyBlueprint, simulate } from "../src/blueprint/model.ts";

const empty = emptyBlueprint("x");

// The model is told every part and connector there is, the user's own too.
const mine = { id: "custom-ledger", name: "Ledger", color: "#ffffff", description: "Double-entry books.", capacity: 10, latency: 5, errorRate: 0, replicas: 1, stateful: true, source: 0, accepts: ["*"] };
const asked = drawPrompt({ ...empty, customParts: [mine] });
for (const words of ["- docdb: Document database.", "Takes: message, event", "- users: Users.", "Starts requests; takes none", "- webhook: Webhook (does not wait)", "- custom-ledger: Ledger."]) assert.ok(asked.includes(words), words);

// A good answer becomes a drawing that Run finds nothing wrong with.
const answer = {
  name: "Bookshop",
  stack: "TypeScript",
  parts: [
    { id: "u", type: "users", label: "Shoppers", does: "Buy books", numbers: { source: 20 } },
    { id: "web", type: "web", label: "Shop site", does: "Shows the shop" },
    { id: "api", type: "api", label: "Orders API", does: "Takes orders", operations: [{ name: "placeOrder", takes: "items, email", returns: "orderId" }], rules: ["reject an empty order"], numbers: { replicas: 2 } },
    { id: "db", type: "db", label: "Orders DB", data: ["orders(id, items, total)"], does: "Keeps orders" },
    { id: "q", type: "queue", label: "Receipts", does: "Holds receipts to send" },
    { id: "w", type: "worker", label: "Receipt sender", does: "Sends receipts", numbers: { replicas: 2 } },
    { id: "mail", type: "email-provider", label: "Email", does: "Delivers receipts" },
  ],
  wires: [
    { from: "u", to: "web", kind: "http" },
    { from: "web", to: "api", kind: "http", op: "placeOrder", sends: "items" },
    { from: "api", to: "db", kind: "sql", calls: 2 },
    { from: "api", to: "q", kind: "message" },
    { from: "q", to: "w", kind: "message" },
    { from: "w", to: "mail", kind: "http", retries: 2 },
  ],
};
const { bp, notes, name, stack, ids } = parseDrawing(`Here you go:\n\`\`\`json\n${JSON.stringify(answer)}\n\`\`\``, empty);
assert.deepEqual(notes, []);
assert.deepEqual([name, stack, ids.length, bp.parts.length, bp.wires.length], ["Bookshop", "TypeScript", 7, 7, 6]);
const api = bp.parts.find((p) => p.id === "orders-api");
assert.deepEqual([api.label, api.notes, api.set, api.contract.rules], ["Orders API", "Takes orders", { replicas: 2 }, ["reject an empty order"]]);
assert.deepEqual(bp.wires[1], { id: "shop-site-orders-api", from: "shop-site", to: "orders-api", kind: "http", calls: 1, notes: "", op: "placeOrder", sends: "items, email" });
assert.equal(bp.wires[5].retries, 2);
assert.deepEqual(simulate(bp).findings.filter((f) => f.level === "error").map((f) => f.text), []);

// Left to right in the order the work flows, and no part on another.
const x = (id) => bp.parts.find((p) => p.id === id).x;
assert.ok(x("shoppers") < x("shop-site") && x("shop-site") < x("orders-api") && x("orders-api") < x("receipts") && x("receipts") < x("receipt-sender"));
const apart = (d) => d.parts.every((a) => d.parts.every((b) => a === b || Math.abs(a.x - b.x) >= 200 || Math.abs(a.y - b.y) >= 100));
assert.ok(apart(bp));

// Adding to it: the model is told what is there, new parts join it by id, and go underneath.
assert.ok(drawPrompt(bp).includes("- orders-api: Orders API (api)") && drawPrompt(bp).includes("ONLY what is to be added"));
assert.ok(!drawPrompt(empty).includes("ONLY what is to be added"));
const more = parseDrawing(JSON.stringify({
  parts: [{ id: "s", type: "staff", label: "Staff" }, { id: "dash", type: "admin", label: "Dashboard" }, { id: "x", type: "api", label: "Orders API" }],
  wires: [{ from: "s", to: "dash", kind: "http" }, { from: "dash", to: "orders-api", kind: "http", op: "placeOrder", sends: "items, email" }, { from: "orders-api", to: "orders-db", kind: "sql" }, { from: "x", to: "orders-db", kind: "sql" }],
}), bp);
assert.deepEqual(more.ids, ["staff", "dashboard", "orders-api-2"]);
assert.deepEqual(more.bp.parts.slice(0, 7), bp.parts);
assert.deepEqual(more.bp.wires.slice(6).map((w) => [w.from, w.to, w.op]), [["staff", "dashboard", undefined], ["dashboard", "orders-api", "placeOrder"], ["orders-api-2", "orders-db", undefined]]);
assert.ok(more.notes.some((n) => n.startsWith("1 connection ")));
assert.ok(apart(more.bp) && Math.min(...more.bp.parts.slice(7).map((p) => p.y)) > Math.max(...bp.parts.map((p) => p.y)));

// Mistakes that can be put right are, and said.
const messy = parseDrawing(JSON.stringify({
  parts: [
    { id: "u", type: "users", label: "Users" },
    { id: "a", type: "blockchain", label: "Chain", numbers: { source: 500, latency: -4, errorRate: 9, replicas: 2.4 } },
    { id: "d", type: "Database", label: "Data" },
    { id: "a", type: "cache", label: "Chain" },
    "junk",
  ],
  wires: [
    { from: "u", to: "a", kind: "carrier-pigeon" },
    { from: "a", to: "d", kind: "http", calls: "lots", op: "nope", sends: "x" },
    { from: "d", to: "u", kind: "http" },
    { from: "a", to: "ghost", kind: "http" },
    { from: "a", to: "a", kind: "http" },
  ],
}), empty);
assert.deepEqual(messy.bp.parts.slice(0, 4).map((p) => [p.id, p.type]), [["users", "users"], ["chain", "api"], ["data", "db"], ["chain-2", "cache"]]);
assert.deepEqual(messy.bp.parts[1].set, { errorRate: 1, replicas: 2 });
assert.deepEqual(messy.bp.wires.map((w) => [w.from, w.to, w.kind, w.calls, w.op]), [["users", "chain", "http", 1, undefined], ["chain", "data", "sql", 1, undefined]]);
assert.ok(messy.notes.some((n) => n.includes('no "blockchain" part')) && messy.notes.some((n) => n.includes("a Database does not take HTTP")) && messy.notes.some((n) => n.startsWith("3 connections")), messy.notes.join("\n"));

// No drawing in the answer: said plainly.
for (const bad of ["Sorry, I can't.", '{"parts": [{"id": "a", "type": "ap', "[]"]) assert.throws(() => parseDrawing(bad, empty), /cut off or was not a drawing/);
assert.throws(() => parseDrawing('{"parts": []}', empty), /no parts/);

// Loops and loose parts lay out too.
const loop = arrange({ ...empty, parts: ["a", "b", "c", "d"].map((id) => ({ id, type: "api", label: id, x: 0, y: 0, notes: "", set: {} })), wires: [["a", "b"], ["b", "c"], ["c", "b"]].map(([from, to]) => ({ id: from + to, from, to, kind: "http", calls: 1, notes: "" })) });
assert.ok(apart(loop) && loop.parts.every((p) => Number.isFinite(p.x) && Number.isFinite(p.y)));

console.log("drawing from a description: ok");
