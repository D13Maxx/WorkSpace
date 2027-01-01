// Checks the blueprint simulator: `node scripts/test-blueprint.mjs`.
import assert from "node:assert/strict";
import { buildPrompt } from "../src/blueprint/handoff.ts";
import { blueprintText, byCategory, calibrate, emptyBlueprint, forSave, inTime, matches, mostUsed, normaliseSandbox, parseBlueprint, parseLibrary, queueWait, readableId, simulate, upsert, withLibrary } from "../src/blueprint/model.ts";
import { play } from "../src/blueprint/timeline.ts";

const part = (id, type, set = {}) => ({ id, type, label: id, x: 0, y: 0, notes: "", set });
const wire = (from, to, kind, calls = 1) => ({ id: `${from}-${to}`, from, to, kind, calls, notes: "" });
const has = (sim, area, text) => sim.findings.some((f) => f.area === area && f.text.includes(text));

// Users → API → DB: 50 req/s, two DB calls each.
const shop = {
  ...emptyBlueprint("shop"),
  parts: [part("users", "users"), part("api", "api"), part("db", "db")],
  wires: [wire("users", "api", "http"), wire("api", "db", "sql", 2)],
};
let sim = simulate(shop);
assert.equal(sim.parts.api.load, 50);
assert.equal(sim.parts.db.load, 100);
assert.equal(sim.parts.api.utilization, 0.25);
assert.equal(sim.findings.filter((f) => f.level === "error").length, 0);
// API (200/s) fills before the DB (800/s): 4× headroom.
assert.equal(sim.headroom.part, "api");
assert.ok(Math.abs(sim.headroom.scale - 4) < 1e-9);
// Latency: users 0 + http 5 + api 25 + 2 × (sql 1 + db 4), and next to no waiting this far from full.
assert.ok(sim.entries[0].latency >= 40 && sim.entries[0].latency < 42, `${sim.entries[0].latency} ms`);
// One copy each of the API and the DB carries everything.
assert.ok(has(sim, "deploy", "api and db are single points of failure"));

// 10× the users: the API is overloaded and drops requests.
sim = simulate(shop, 10);
assert.ok(has(sim, "scale", "api is overloaded"));
// Enough copies to end under 70% full, so the fix does not leave a warning behind.
assert.ok(has(sim, "scale", "needs 4 copies"));
assert.equal(sim.parts.api.served, 200);
assert.ok(sim.entries[0].ok < 0.5);

// Taking the DB down fails every request.
sim = simulate(shop, 1, new Set(["db"]));
assert.equal(sim.entries[0].ok, 0);

// Wrong connector, a waiting loop, and a loose part.
const broken = {
  ...emptyBlueprint("broken"),
  parts: [part("users", "users"), part("a", "api"), part("b", "api"), part("db", "db"), part("lonely", "cache")],
  wires: [wire("users", "a", "http"), wire("a", "b", "http"), wire("b", "a", "http"), wire("a", "db", "http")],
};
sim = simulate(broken);
assert.ok(has(sim, "bug", "only takes SQL query"));
assert.ok(has(sim, "bug", "wait on each other"));
assert.ok(has(sim, "bug", "lonely is not connected"));
// A message loop is a warning, not the waiting-loop error.
const looping = {
  ...emptyBlueprint("loop"),
  parts: [part("users", "users"), part("q", "queue"), part("w", "worker")],
  wires: [wire("users", "q", "message"), wire("q", "w", "message"), wire("w", "q", "message")],
};
sim = simulate(looping);
assert.ok(has(sim, "bug", "can multiply forever"));
assert.ok(!has(sim, "bug", "wait on each other"));

// A slow LLM behind a waiting call trips the gateway timeout.
const slow = {
  ...emptyBlueprint("slow"),
  parts: [part("users", "users", { source: 1 }), part("api", "api"), part("llm", "llm", { latency: 40000 })],
  wires: [wire("users", "api", "http"), wire("api", "llm", "llm")],
};
assert.ok(has(simulate(slow), "deploy", "past the 30 s"));

// The hand-off names every part and connection.
const prompt = buildPrompt(shop, "shop.blueprint", "", simulate(shop));
assert.ok(prompt.includes("**api**") && prompt.includes("api → db: SQL query") && prompt.includes("2 calls per request"));

// The inventory: every blueprint sees it, the inventory's version wins, and a
// file keeps copies of only the custom types it uses.
const auth = { id: "custom-auth", name: "Auth", color: "#fff", description: "v2", capacity: 10, latency: 5, errorRate: 0, replicas: 1, stateful: false, source: 0, accepts: ["*"] };
const lib = { ...parseLibrary(""), parts: [auth], connectors: [{ id: "custom-grpc", name: "gRPC", color: "#fff", sync: true, latency: 2, description: "" }] };
const own = {
  ...emptyBlueprint("own"),
  parts: [part("a", "custom-auth"), part("u", "users")],
  wires: [wire("u", "a", "http")],
  customParts: [{ ...auth, description: "v1" }, { ...auth, id: "custom-old", name: "Old" }],
};
const merged = withLibrary(own, lib);
assert.equal(merged.customParts.find((t) => t.id === "custom-auth").description, "v2");
assert.ok(merged.customParts.some((t) => t.id === "custom-old"));
assert.ok(merged.customConnectors.some((c) => c.id === "custom-grpc"));
const saved = forSave(merged);
assert.deepEqual(saved.customParts.map((t) => t.id), ["custom-auth"]);
assert.deepEqual(saved.customConnectors, []);
assert.equal(simulate(merged).parts.a.load, 50);
assert.deepEqual(upsert([auth], { ...auth, name: "B" }).map((t) => t.name), ["B"]);
assert.equal(upsert([auth], { ...auth, id: "x" }).length, 2);
assert.equal(parseLibrary('{"parts": 3}').parts.length, 0);

// Categories: unnamed ones are General, which comes first.
const groups = byCategory([{ category: "Data" }, {}, { category: " AI " }, { category: "" }, { category: "Data" }]);
assert.deepEqual(groups.map(([c, list]) => [c, list.length]), [["General", 2], ["AI", 1], ["Data", 2]]);

// The file: positions in their own section, read back as they were.
const placed = { ...shop, parts: shop.parts.map((p, i) => ({ ...p, x: i * 100, y: 7 })) };
const text = blueprintText(placed);
const file = JSON.parse(text);
assert.ok(file.parts.every((p) => !("x" in p) && !("y" in p)));
assert.deepEqual(file.layout.db, { x: 200, y: 7 });
assert.deepEqual(Object.keys(file).at(-1), "layout"); // layout last: a move is a small diff at the end
assert.deepEqual(parseBlueprint(text, "x").parts, placed.parts);
// Moving a part changes only its layout lines.
const moved = blueprintText({ ...placed, parts: placed.parts.map((p) => (p.id === "api" ? { ...p, x: 999 } : p)) });
const changed = text.split("\n").filter((l, i) => l !== moved.split("\n")[i]);
assert.deepEqual(changed, ['      "x": 100,']);
// Older files keep x and y on each part.
const old = JSON.stringify({ version: 1, parts: [{ id: "a", type: "api", x: 5, y: 6 }], wires: [{ from: "a", to: "a" }] });
const read = parseBlueprint(old, "old");
assert.deepEqual([read.parts[0].x, read.parts[0].y, read.parts[0].label, read.parts[0].notes], [5, 6, "a", ""]);
assert.deepEqual(read.parts[0].set, {});
assert.deepEqual([read.wires[0].kind, read.wires[0].calls], ["http", 1]);
assert.throws(() => parseBlueprint('{"version":1,"parts":[{"type":"api"}],"wires":[]}', "x"), /Part 1 needs/);
assert.throws(() => parseBlueprint('{"version":1,"parts":[],"wires":[{"to":"a"}]}', "x"), /Wire 1 needs/);

// Readable ids.
assert.equal(readableId("Orders API", []), "orders-api");
assert.equal(readableId("Orders API", ["orders-api", "orders-api-2"]), "orders-api-3");
assert.equal(readableId("???", []), "part");

// The agent is told each part's id, and to record where its code went.
const request = buildPrompt({ ...shop, parts: shop.parts.map((p) => (p.id === "api" ? { ...p, code: "services/api" } : p)) }, "shop.blueprint", "", simulate(shop));
assert.ok(request.includes("(id `api`;") && request.includes("Its code so far: `services/api`") && request.includes('"code" field'));

// A wire naming a part that is not there (a typo in the text) is a bug.
const typo = parseBlueprint(JSON.stringify({ version: 1, parts: [{ id: "u", type: "users" }, { id: "api", type: "api" }], wires: [{ from: "u", to: "apii", kind: "http" }] }), "t");
assert.ok(simulate(typo).findings.some((f) => f.level === "error" && f.text.includes('("apii")') && f.parts.join() === "u"));

// The palette's common parts: most used first, the rest in their usual order.
const kinds = ["a", "b", "c", "d"].map((id) => ({ id }));
assert.deepEqual(mostUsed(kinds, { c: 3, d: 1 }, 3).map((t) => t.id), ["c", "d", "a"]);
assert.deepEqual(mostUsed(kinds, {}, 2).map((t) => t.id), ["a", "b"]);
assert.ok(matches({ name: "Vector database", category: "AI" }, " ai "));
assert.ok(!matches({ name: "Cache", description: "Redis" }, "postgres"));

// Contracts: what a wire calls is checked against what the target offers.
const orders = { operations: [{ name: "createOrder", takes: "items, customerId: string", returns: "orderId" }, { name: "cancel", takes: "orderId", returns: "" }], data: [], rules: ["reject if out of stock"] };
const shopC = (w) => ({ ...emptyBlueprint("c"), parts: [part("users", "users"), { ...part("api", "api"), contract: orders }], wires: [{ ...wire("users", "api", "http"), ...w }] });
const bugs = (bp) => simulate(bp).findings.filter((f) => f.area === "bug" && f.level !== "info").map((f) => f.text);
assert.ok(bugs(shopC({ op: "createOrder", sends: "items, customerId" })).length === 0);
assert.ok(bugs(shopC({ op: "createOrder", sends: "items" })).some((t) => t.includes("without customerId")));
assert.ok(bugs(shopC({ op: "refund" })).some((t) => t.includes("no such operation")));
assert.ok(bugs(shopC({})).some((t) => t.includes("Which of")));
// A part with nothing written about what it does is flagged; one with a contract is not.
assert.ok(simulate(shop).findings.some((f) => f.level === "info" && f.text.startsWith("api has no function written")));
assert.ok(!simulate(shopC({ op: "cancel" })).findings.some((f) => f.text.startsWith("api has no function")));
// The agent is told the operations, rules and what each wire calls.
const brief = buildPrompt(shopC({ op: "createOrder", sends: "items, customerId" }), "c.blueprint", "", simulate(shopC({})));
assert.ok(brief.includes("createOrder(items, customerId: string) → orderId") && brief.includes("Rules: reject if out of stock") && brief.includes("calls createOrder with items, customerId"));
assert.ok(brief.includes('"sandbox"'));
// A contract or sandbox in a file is cleaned on the way in: junk dropped, an object body kept as text.
const cleaned = parseBlueprint(JSON.stringify({ version: 1, parts: [{ id: "a", type: "api", contract: { operations: [{ name: "" }, { name: "get", takes: 3 }], rules: [5, "ok"] } }], wires: [], sandbox: { start: "npm start", probes: { a: { url: "http://localhost:3000/x", body: { q: 1 } }, b: { method: "GET" } } } }), "r");
assert.deepEqual(cleaned.parts[0].contract, { operations: [{ name: "get", takes: "", returns: "" }], data: [], rules: ["ok"] });
assert.deepEqual(cleaned.sandbox, { start: "npm start", probes: { a: { method: "GET", url: "http://localhost:3000/x", body: '{"q":1}' } } });
assert.equal(normaliseSandbox({ probes: {} }), undefined);

// Calibration: the API's probe took 40 ms, 10 of them its two DB calls (5 ms each, measured).
const cal = calibrate(shop, { api: { requests: 100, failures: 2, p50: 40 }, db: { requests: 100, failures: 0, p50: 5 } });
assert.deepEqual(cal.api, { latency: 30, errorRate: 0.02 });
assert.deepEqual(cal.db, { latency: 5, errorRate: 0 });

// State kept in a service's own memory: lost between copies and on restart.
const sessions = (copies, withCache) => ({
  ...emptyBlueprint("sessions"),
  parts: [part("users", "users"), { ...part("api", "api", { replicas: copies }), memory: true }, part("db", "db"), ...(withCache ? [part("cache", "cache")] : [])],
  wires: [wire("users", "api", "http"), wire("api", "db", "sql"), ...(withCache ? [wire("api", "cache", "kv")] : [])],
});
sim = simulate(sessions(3, false));
assert.ok(has(sim, "bug", "api keeps state in memory but runs 3 copies"));
// A warning, not an error: sticky sessions are a real choice, so it does not block a build.
assert.equal(sim.findings.find((f) => f.text.includes("keeps state in memory")).level, "warning");
// It names the store it already talks to (the db, the first one wired).
assert.ok(has(sim, "bug", "Keep that state in db, which it already talks to"));
assert.ok(!has(sim, "deploy", "every restart or deploy loses it"));
sim = simulate(sessions(1, false));
assert.ok(has(sim, "deploy", "api keeps state in memory, so every restart or deploy loses it"));
assert.ok(!has(sim, "bug", "keeps state in memory but runs"));
// Without a store wired it suggests one.
sim = simulate({ ...sessions(2, false), parts: sessions(2, false).parts.filter((p) => p.id !== "db"), wires: [wire("users", "api", "http")] });
assert.ok(has(sim, "bug", "a cache or database part (an external state store)"));
// Unticked, or failed in the simulation: no finding.
sim = simulate({ ...sessions(3, true), parts: sessions(3, true).parts.map((p) => ({ ...p, memory: undefined })) });
assert.ok(!sim.findings.some((f) => f.text.includes("keeps state in memory")));
sim = simulate(sessions(3, true), 1, new Set(["api"]));
assert.ok(!sim.findings.some((f) => f.text.includes("keeps state in memory")));
// The flag survives saving, and the agent is told.
assert.equal(parseBlueprint(blueprintText(sessions(2, true)), "s").parts[1].memory, true);
const statePrompt = buildPrompt(sessions(2, true), "s.blueprint", "", simulate(sessions(2, true)));
assert.ok(statePrompt.includes("keeps state in its own memory"));
assert.ok(statePrompt.includes("Keep every part that does not hold data stateless"));

// ---- retries and timeouts
const pay = (more = {}, set = { errorRate: 0.05 }) => ({
  ...emptyBlueprint("pay"),
  parts: [part("users", "users", { source: 10 }), part("api", "api", { replicas: 2 }), part("pay", "payments", set)],
  wires: [wire("users", "api", "http"), { ...wire("api", "pay", "http"), ...more }],
});
assert.ok(Math.abs(simulate(pay()).entries[0].ok - 0.95) < 1e-9);
sim = simulate(pay({ retries: 2 }));
assert.ok(sim.entries[0].ok > 0.999);
// Each failed call is sent again: 1 + 5% + 5% of 5%.
assert.ok(Math.abs(sim.parts.pay.load - 10 * 1.0525) < 1e-9);
// Retries do not rescue calls to a part that is down.
assert.equal(simulate(pay({ retries: 5 }), 1, new Set(["pay"])).entries[0].ok, 0);
// Giving up before the answer comes fails every call.
sim = simulate(pay({ timeout: 0.1 }));
assert.ok(sim.findings.some((f) => f.level === "error" && f.text.includes("api gives up on pay after 100 ms")));
assert.equal(sim.entries[0].ok, 0);
assert.ok(!simulate(pay({ timeout: 5 })).findings.some((f) => f.text.includes("gives up")));
// Junk in the file is dropped, good values are kept, and text without either is unchanged.
const wires = (list) => parseBlueprint(JSON.stringify({ version: 1, parts: [], wires: list.map((w) => ({ from: "a", to: "b", ...w })) }), "w").wires;
assert.deepEqual(wires([{ retries: 2, timeout: 5 }, { retries: "many", timeout: -1 }, { retries: 99, timeout: "3" }, { retries: 0 }, { retries: 1.5 }]).map((w) => [w.retries, w.timeout]), [[2, 5], [undefined, undefined], [5, undefined], [undefined, undefined], [2, undefined]]);
assert.ok(!("retries" in wires([{}])[0]) && !("timeout" in wires([{ timeout: 0 }])[0]));
assert.equal(blueprintText(parseBlueprint(text, "x")), text);

// ---- a worker behind a queue falls behind; it does not drop
const jobs = (copies) => ({
  ...emptyBlueprint("jobs"),
  parts: [part("users", "users"), part("api", "api", { replicas: 2 }), part("jobs", "queue"), part("worker", "worker", { replicas: copies })],
  wires: [wire("users", "api", "http"), wire("api", "jobs", "message"), wire("jobs", "worker", "message")],
});
const late = simulate(jobs(1)).findings.find((f) => f.area === "scale" && f.level === "error");
assert.ok(late.text.includes("worker falls behind by 30.0 jobs/s and never catches up") && late.text.includes("in jobs") && !late.text.includes("dropped"));
// Fed straight from a service, the work piles up in the worker's own memory.
const direct = { ...jobs(1), parts: jobs(1).parts.filter((p) => p.id !== "jobs"), wires: [wire("users", "api", "http"), wire("api", "worker", "event")] };
assert.ok(simulate(direct).findings.some((f) => f.text.includes("in its own memory")));

// ---- fixes: each says what it does, and its finding is gone afterwards
const fix = (bp, scale, label) => {
  const f = simulate(bp, scale).findings.find((x) => x.fix?.label === label);
  assert.ok(f, `no "${label}" in: ${simulate(bp, scale).findings.map((x) => x.fix?.label ?? "-").join(", ")}`);
  const next = f.fix.apply(bp);
  assert.ok(!simulate(next, scale).findings.some((x) => x.text === f.text), `"${label}" left its finding`);
  return next;
};
assert.equal(fix(shop, 10, "Run 4 copies").parts[1].set.replicas, 4);
assert.ok(!simulate(fix(jobs(1), 1, "Run 4 copies")).findings.some((f) => f.area === "scale" && f.level !== "info"));
fix(jobs(3), 1, "Run 4 copies"); // 83% full
assert.equal(fix(shop, 1, "Run 2 copies of api").parts[1].set.replicas, 2);
assert.equal(fix(pay(), 1, "Retry 2 times").wires[1].retries, 2);
assert.equal(fix(sessions(3, true), 1, "Keep it in db").parts[1].memory, undefined);
assert.equal(fix(broken, 1, "Use SQL query").wires[3].kind, "sql");
assert.equal(fix(typo, 1, "Remove wire").wires.length, 0);
assert.equal(fix(shopC({ op: "createOrder", sends: "items" }), 1, "Send customerId too").wires[0].sends, "items, customerId");
// Exactly full keeps up: a warning, not an error.
sim = simulate({ ...jobs(1), parts: jobs(1).parts.map((p) => (p.id === "users" ? { ...p, set: { source: 20 } } : p)) });
assert.deepEqual(sim.findings.filter((f) => f.level === "error"), []);
assert.ok(has(sim, "scale", "worker runs at 100% of its limit"));
assert.equal(fix({ ...shop, wires: [...shop.wires, wire("api", "api", "http")] }, 1, "Remove wire").wires.length, 2);
// More copies are not the answer for data, memory, or what someone else runs.
const copies = (bp, scale = 1) => simulate(bp, scale).findings.filter((f) => f.fix?.label.includes("copies")).flatMap((f) => f.parts);
assert.ok(!copies({ ...shop, parts: shop.parts.map((p) => (p.id === "api" ? { ...p, set: { capacity: 0, replicas: 2 } } : p)) }, 10).includes("db"));
assert.deepEqual(copies(sessions(1, true), 10), []);
sim = simulate(pay({}, { errorRate: 0 }), 8);
assert.ok(has(sim, "scale", "Ask its provider for a higher limit"));
assert.ok(has(sim, "deploy", "pay is run by someone else"));
assert.ok(!sim.findings.some((f) => f.parts.includes("pay") && /cop(y|ies)/.test(f.text)));
// Retries are not offered when what fails is overloaded.
assert.ok(!simulate(shop, 10).findings.some((f) => f.fix?.label.startsWith("Retry")));

// ---- waiting: against the exact answer for several served at once (Erlang C)
const exactWait = (n, use, own) => {
  let busy = 1;
  for (let k = 1; k <= n; k++) busy = (use * n * busy) / (k + use * n * busy);
  return ((busy / (1 - use + use * busy)) * own) / (n * (1 - use));
};
for (const [n, own] of [[1, 20], [5, 25], [15, 3000], [40, 100]]) {
  for (const use of [0.5, 0.8, 0.9]) {
    const wait = queueWait(own, (n * 1000) / own, use, Infinity);
    assert.ok(Math.abs(wait - exactWait(n, use, own)) < own * 0.05, `${n} at once, ${use * 100}% full: ${wait}, expected ${exactWait(n, use, own)}`);
  }
}
// It only grows with the load, ends where the places do, and never stops for a job.
for (let u = 0.01, was = 0; u < 3; u += 0.01) {
  const now = queueWait(25, 200, u, 195);
  assert.ok(now >= was && now <= 195 * 5, `at ${u}: ${now} after ${was}`);
  was = now;
}
assert.equal(queueWait(25, 200, 1.1, Infinity), Infinity);

// ---- blocked: a slow part takes all the places of what waits on it
const slowBehind = (more = {}, set = {}) => ({
  ...emptyBlueprint("slow"),
  parts: [part("users", "users", { source: 50 }), part("web", "web"), part("api", "api", set), part("slow", "external", { capacity: 500, latency: 6000, errorRate: 0 })],
  wires: [wire("users", "web", "http"), wire("web", "api", "http"), { ...wire("api", "slow", "http"), ...more }],
});
sim = simulate(slowBehind());
// It holds 200 for 6 s each: 33 a second, of 50.
assert.ok(Math.abs(sim.entries[0].ok - 200 / 6.045 / 50) < 0.001, `${sim.entries[0].ok}`);
// The slow one is named, not the next in line.
assert.ok(has(sim, "scale", "web is blocked: each request stays 6.0 s in it, most of that waiting on slow"));
assert.ok(!sim.findings.some((f) => f.text.includes("slow is overloaded")));
assert.ok(!simulate(slowBehind({ kind: "message" })).findings.some((f) => f.text.includes("blocked")));
const roomy = (copies) => ({ ...slowBehind(), parts: slowBehind().parts.map((p) => (p.id === "slow" ? p : { ...p, set: { ...p.set, replicas: p.id === "users" ? 1 : copies } })) });
assert.equal(simulate(roomy(3)).entries[0].ok, 1);
// One service alone: more copies answer it, and the setting does too.
const alone = { ...slowBehind(), parts: slowBehind().parts.filter((p) => p.id !== "web"), wires: [wire("users", "api", "http"), wire("api", "slow", "http")] };
assert.equal(simulate(fix(alone, 1, "Run 3 copies")).entries[0].ok, 1);
const holding = (holds) => ({ ...alone, parts: alone.parts.map((p) => (p.id === "api" ? { ...p, set: { holds } } : p)) });
assert.equal(simulate(holding(1000)).entries[0].ok, 1);
assert.equal(parseBlueprint(blueprintText(holding(1000)), "x").parts[1].set.holds, 1000);
assert.ok(buildPrompt(holding(1000), "x", "", simulate(holding(1000))).includes("holds at most 1000 requests at once"));
assert.ok(!buildPrompt(alone, "x", "", simulate(alone)).includes("at once per copy"));

// ---- retry storms: fine now, but a burst or an outage would not pass
const stormy = (onDb, onApi = {}, holds) => ({
  ...emptyBlueprint("storm"),
  parts: [part("users", "users", { source: 80 }), part("api", "api", holds ? { holds } : {}), part("db", "db", { capacity: 100 })],
  wires: [{ ...wire("users", "api", "http"), ...onApi }, { ...wire("api", "db", "sql"), ...onDb }],
});
const storms = (bp) => simulate(bp).findings.filter((f) => /^(Retries can keep|If .* retries pile on)/.test(f.text));
// The API retries its database: with the usual room it keeps it down too, however many the tries.
for (const retries of [1, 2, 3]) {
  const [f, ...more] = storms(stormy({ retries, timeout: 1 }));
  assert.ok(f.level === "warning" && f.text.includes(`Retries can keep db down`) && !more.length, f.text);
}
sim = simulate(stormy({ retries: 3, timeout: 1 }, {}, 5000));
assert.equal(sim.entries[0].ok, 1);
assert.ok(has(sim, "scale", "api sends a failed call to db up to 4 times, so 80.0 req/s at db can become 320 against a limit of 100"));
// Retries further up do the same, though nothing retries the database itself.
const [fromUsers] = storms(stormy({}, { retries: 1, timeout: 1 }));
assert.ok(fromUsers.level === "warning" && fromUsers.text.includes("db down") && fromUsers.text.includes("users sends a failed call to api up to 2 times"), fromUsers.text);
assert.equal(fix(stormy({}, { retries: 1, timeout: 1 }), 1, "Do not retry").wires[0].retries, undefined);
// The most tries that still recover, where there are some.
const spare = { ...stormy({ retries: 3, timeout: 1 }), parts: stormy({}).parts.map((p) => (p.id === "users" ? { ...p, set: { source: 45 } } : p.id === "api" ? { ...p, set: { holds: 5000 } } : p)) };
assert.equal(fix(spare, 1, "Retry once").wires[1].retries, 1);
// Without retries, or with time for a full queue to answer, it recovers: no warning.
assert.deepEqual(storms(stormy({ timeout: 1 })), []);
assert.deepEqual(storms(stormy({ retries: 3 })).map((f) => f.level), ["info"]);

// What the check says is what a run shows.
for (const [bp, down] of [[stormy({ retries: 2, timeout: 1 }), true], [stormy({}, { retries: 1, timeout: 1 }), true], [stormy({ retries: 2, timeout: 3 }), false], [stormy({}, { retries: 2, timeout: 3 }), false]]) {
  const last = play(bp, { kind: "spike", scale: 2, seconds: 120, down: new Set() }).frames.at(-1);
  assert.equal(last.ok < 0.9, down);
  assert.equal(storms(bp)[0].level === "warning", down);
}

// Near the timeout some answers make it: half at it, none or all far from it.
assert.equal(inTime(2000, 2000, 20_000), 0.5);
assert.deepEqual([inTime(3000, 2000, 20_000), inTime(1000, 2000, 20_000), inTime(2001, 2000, 0), inTime(2000, 2000, 0)], [0, 1, 0, 1]);

// The agent is told, and told that a retry must be safe.
const retryPrompt = buildPrompt(pay({ retries: 2, timeout: 5 }), "p.blueprint", "", simulate(pay({ retries: 2, timeout: 5 })));
assert.ok(retryPrompt.includes("retries up to 2 times") && retryPrompt.includes("gives up after 5 s") && retryPrompt.includes("safe to repeat"));
assert.ok(!buildPrompt(pay(), "p.blueprint", "", simulate(pay())).includes("safe to repeat"));

console.log("blueprint model: ok");
