// Checks Run over time: `node scripts/test-timeline.mjs`.
import assert from "node:assert/strict";
import { emptyBlueprint, simulate } from "../src/blueprint/model.ts";
import { clock, play } from "../src/blueprint/timeline.ts";

const part = (id, type, set = {}) => ({ id, type, label: id, x: 0, y: 0, notes: "", set });
const wire = (from, to, kind, more = {}) => ({ id: `${from}-${to}`, from, to, kind, calls: 1, notes: "", ...more });
const bp = (parts, wires) => ({ ...emptyBlueprint("t"), parts, wires });
const run = (kind, scale = 5, seconds = 120, down = []) => ({ kind, scale, seconds, down: new Set(down) });
const near = (a, b, what, by = 0.01) => assert.ok(Math.abs(a - b) <= Math.max(1e-6, Math.abs(b) * by), `${what}: ${a}, expected ${b}`);
const max = (tl, f) => Math.max(...tl.frames.map(f));
const finite = (tl) => assert.ok(!/NaN|null|Infinity/.test(JSON.stringify(tl)), "finite numbers");
const said = (tl, text) => tl.notes.some((n) => n.text.includes(text));

assert.equal(clock(65), "1:05");

// Steady traffic settles where the instant check says, with retries and without.
const shop = (retries) => bp(
  [part("users", "users"), part("api", "api"), part("db", "db", { errorRate: 0.05 }), part("jobs", "queue"), part("worker", "worker", { replicas: 4 })],
  [wire("users", "api", "http"), wire("api", "db", "sql", { calls: 2, ...(retries ? { retries } : {}) }), wire("api", "jobs", "message"), wire("jobs", "worker", "message")],
);
for (const retries of [0, 2, 5]) {
  const drawing = shop(retries);
  const sim = simulate(drawing);
  const last = play(drawing, run("steady", 1)).frames.at(-1);
  for (const p of drawing.parts) {
    near(last.parts[p.id].load, sim.parts[p.id].load, `${p.id} load, ${retries} retries`);
    near(last.parts[p.id].latency, sim.parts[p.id].latency, `${p.id} latency, ${retries} retries`);
    near(last.parts[p.id].utilization, sim.parts[p.id].utilization, `${p.id} use, ${retries} retries`);
  }
  for (const w of drawing.wires) near(last.wires[w.id], sim.wires[w.id], `${w.id}, ${retries} retries`);
  near(last.ok, sim.entries[0].ok, `success, ${retries} retries`);
  assert.equal(last.waiting, 0);
}

// The spike in the design: 250/s for 30 s against 3 workers doing 60/s.
const queued = (copies) => bp(
  [part("users", "users"), part("api", "api", { replicas: 4 }), part("jobs", "queue"), part("worker", "worker", { replicas: copies })],
  [wire("users", "api", "http"), wire("api", "jobs", "message"), wire("jobs", "worker", "message")],
);
let tl = play(queued(3), run("spike", 5, 3600));
near(max(tl, (f) => f.parts.jobs.waiting), 5700, "backlog");
assert.ok(said(tl, "waited in jobs, at 0:50") && said(tl, "cleared by 10:20"), tl.notes.map((n) => n.text).join("\n"));
assert.ok(said(tl, "worker filled up first, at 0:20"));
tl = play(queued(3), run("spike"));
assert.ok(said(tl, "still waiting at the end (2:00)"));
assert.equal(tl.frames.at(-1).ok, 1); // waiting is not failing
// Room to spare: nothing to report but how fast it was.
assert.ok(play(queued(20), run("spike")).notes.every((n) => n.level === "info"));
// Growth ends at the full load.
near(play(queued(20), run("growth", 3)).frames.at(-1).arriving, 150, "growth");

// An outage: a queue keeps its jobs, a part's own memory does not.
tl = play(queued(8), run("outage", 1, 120, ["worker"]));
near(max(tl, (f) => f.parts.jobs.waiting), 1500, "kept through the outage");
assert.ok(!said(tl, "lost") && said(tl, "cleared by"));
const fed = bp([part("users", "users"), part("worker", "worker", { replicas: 8 })], [wire("users", "worker", "event")]);
tl = play(fed, run("outage", 1, 120, ["worker"]));
assert.ok(said(tl, "1,500 messages were lost"), tl.notes.map((n) => n.text).join("\n"));
// The queue itself down: what is sent to it is lost, and it hands nothing out.
tl = play(queued(8), run("outage", 1, 120, ["jobs"]));
assert.ok(said(tl, "messages were lost"));
near(tl.frames.find((f) => f.t >= 30).parts.worker.load, 0, "nothing handed out");

// A waiting call to a part that is down fails; everything is back afterwards.
const shopDb = (more) => bp([part("users", "users"), part("api", "api"), part("db", "db")], [wire("users", "api", "http"), wire("api", "db", "sql", more)]);
tl = play(shopDb(), run("outage", 1, 120, ["db"]));
assert.equal(tl.frames.find((f) => f.t >= 30).ok, 0);
assert.equal(tl.frames.at(-1).ok, 1);
assert.ok(said(tl, "1,500 of 6,000") && said(tl, "between 0:20 and 0:50"), tl.notes.map((n) => n.text).join("\n"));

// Overload: calls time out, and retries pile more on.
const over = (retries, holds = 5000) => bp([part("users", "users"), part("api", "api", { capacity: 1000, holds }), part("db", "db", { capacity: 100 })], [wire("users", "api", "http"), wire("api", "db", "sql", { timeout: 1, ...(retries ? { retries } : {}) })]);
const plain = play(over(0), run("spike"));
const storm = play(over(3), run("spike"));
assert.ok(max(storm, (f) => f.parts.db.load) > max(plain, (f) => f.parts.db.load) * 1.5, "retries add load");
assert.ok(Math.min(...plain.frames.map((f) => f.ok)) < 0.5);
assert.equal(plain.frames.at(-1).ok, 1);
assert.ok(!said(plain, "Retry storm"));
// The spike is over at 0:50, but retries alone keep the database full of calls no one waits for.
assert.equal(storm.frames.at(-1).ok, 0);
near(storm.frames.at(-1).parts.db.load, 200, "four tries of every call");
assert.ok(storm.notes.some((n) => n.level === "error" && /^Retry storm at db from 0:2\d to the end \(2:00\)/.test(n.text)), storm.notes.map((n) => n.text).join("\n"));
// A caller with the usual room is blocked first, which shields the database: it recovers.
const shielded = play(over(3, 200), run("spike"));
assert.equal(shielded.frames.at(-1).ok, 1);
assert.ok(said(shielded, "api was blocked from 0:2") && said(shielded, "waiting on db"));

// Retries from further up: the database gets no more than it can do, but all of it is for no one.
const fromUsers = play(bp([part("users", "users", { source: 80 }), part("api", "api"), part("db", "db", { capacity: 100 })], [wire("users", "api", "http", { retries: 1, timeout: 1 }), wire("api", "db", "sql")]), run("spike", 2));
assert.equal(Math.round(fromUsers.frames.at(-1).ok), 0);
for (const id of ["api", "db"]) assert.ok(fromUsers.notes.some((n) => n.text.startsWith(`Retry storm at ${id}`) && n.text.includes("to the end (2:00)")), fromUsers.notes.map((n) => n.text).join("\n"));

// Blocked by a slow part, steadily: the same as the instant check, and no backlog without end.
const behind = bp([part("users", "users"), part("web", "web"), part("api", "api"), part("slow", "external", { capacity: 500, latency: 6000, errorRate: 0 })], [wire("users", "web", "http"), wire("web", "api", "http"), wire("api", "slow", "http")]);
tl = play(behind, run("steady", 1));
near(tl.frames.at(-1).ok, simulate(behind).entries[0].ok, "success while blocked");
near(tl.frames.at(-1).parts.web.utilization, simulate(behind).parts.web.utilization, "how full while blocked");
assert.ok(tl.notes.some((n) => n.level === "error" && n.text.includes("web was blocked") && n.text.includes("waiting on slow")));

// Loops, no traffic and nothing at all: finite numbers, no crash.
finite(play(bp([part("users", "users"), part("a", "api"), part("b", "api")], [wire("users", "a", "http"), wire("a", "b", "http", { retries: 2 }), wire("b", "a", "http")]), run("spike", 50)));
finite(play(bp([part("users", "users"), part("q", "queue"), part("w", "worker")], [wire("users", "q", "message"), wire("q", "w", "message"), wire("w", "q", "message")]), run("spike", 50)));
finite(play(bp([part("api", "api")], []), run("steady", 1)));
tl = play(bp([], []), run("spike"));
finite(tl);
assert.deepEqual([tl.notes, tl.frames[0].ok], [[], 1]);

// The same drawing gives the same run, and a long one of a big drawing is quick.
assert.deepEqual(play(over(3), run("spike")), play(over(3), run("spike")));
const many = Array.from({ length: 29 }, (_, i) => part(`p${i}`, "api", { capacity: 5000, errorRate: 0.001 }));
const big = bp([part("users", "users"), ...many], [wire("users", "p0", "http"), ...many.slice(1).map((p, i) => wire(`p${Math.floor(i / 2)}`, p.id, "http", { retries: 3 }))]);
play(big, run("spike"));
const t0 = performance.now();
const long = play(big, run("spike", 5, 3600));
const took = performance.now() - t0;
assert.ok(long.frames.length <= 350);
// Under 200 ms here; CI machines get some slack.
assert.ok(took < 1000, `${Math.round(took)} ms`);

console.log(`timeline: ok (an hour of 30 parts in ${Math.round(took)} ms)`);
