// Checks the agent view's worker statuses: `node scripts/test-agents.mjs`.
import assert from "node:assert/strict";

const { board, latestWorkers, retryReason, teamChat } = await import("../src/agents.ts");

assert.equal(retryReason("could not start: openrouter rejected the request (429): slow down"), "Rate limited");
assert.equal(retryReason("failed: openrouter rejected the request (503): Upstream error"), "The provider is having trouble");
assert.equal(retryReason("failed: openrouter sent nothing for 10 minutes"), "The model went silent");
assert.equal(retryReason("failed: could not reach openrouter: reset"), "Connection lost");

const msg = (role, extra = {}) => ({ role, tool_calls: [], tool_results: [], ...extra });
const dispatch = (id, agent) => ({ call_id: id, name: "dispatch_agent", args: JSON.stringify({ agent, prompt: `job ${id}` }) });
const thread = (messages) => ({ model_id: "m1", messages, helpers: [] });

// An older turn's worker is left out; this turn's two are in, in order.
const t = thread([
  msg("user"),
  msg("assistant", { tool_calls: [dispatch("old", "worker")] }),
  msg("tool", { tool_results: [{ call_id: "old", is_error: false }] }),
  msg("user"),
  msg("assistant", { tool_calls: [dispatch("a", "worker"), dispatch("b", "reviewer")] }),
]);
const logs = new Map([
  ["a", { dispatch: "a", agent: "worker", entries: [{ kind: "call", call_id: "a.1", name: "write_file", args: "{}" }] }],
  ["b", { dispatch: "b", agent: "reviewer", entries: [
    { kind: "switch", from: "m1", to: "m2", error: "overloaded" },
    { kind: "retry", error: "connection reset", wait_secs: 5 },
  ] }],
]);
const approvals = [{ callId: "a.1", name: "write_file", args: "{}" }];

let w = latestWorkers(t, logs, {}, approvals, true);
assert.deepEqual(w.map((x) => x.dispatch), ["a", "b"]);
assert.equal(w[0].status, "needs-you");
assert.equal(w[0].waitingOn.callId, "a.1");
assert.equal(w[0].brief, "job a");
assert.equal(w[1].status, "retrying");
assert.equal(w[1].model, "m2", "the model it switched to");
assert.equal(w[0].model, "m1");

// Results end them, live or saved.
w = latestWorkers(t, logs, { a: false, b: true }, approvals, true);
assert.deepEqual(w.map((x) => x.status), ["done", "failed"]);

// A turn that ended without a result (stopped) is not still "working".
w = latestWorkers(t, logs, {}, [], false);
assert.deepEqual(w.map((x) => x.status), ["stopped", "stopped"]);

// A worker streaming before its dispatch is saved still shows.
const live = new Map([["c", { dispatch: "c", agent: "worker", entries: [] }]]);
w = latestWorkers(thread([msg("user")]), live, {}, [], true);
assert.deepEqual(w.map((x) => [x.dispatch, x.status]), [["c", "working"]]);

// A worker in its own copy carries where it is, for Merge and Discard.
const copied = new Map([["a", { dispatch: "a", agent: "worker", entries: [
  { kind: "isolated", root: "C:/p", folder: "C:/p/.git/ws-worktrees/a", branch: "ws/a", base: "abc1234" },
] }]]);
w = latestWorkers(t, copied, { a: false }, [], false);
assert.deepEqual(w[0].copy, { root: "C:/p", branch: "ws/a", base: "abc1234", folder: "C:/p/.git/ws-worktrees/a" });
assert.equal(w[1].copy, null);

// A worker on the worker model shows that model, and a later switch wins.
const onOwn = new Map([
  ["a", { dispatch: "a", agent: "worker", entries: [{ kind: "model", name: "groq/llama" }] }],
  ["b", { dispatch: "b", agent: "reviewer", entries: [
    { kind: "model", name: "groq/llama" },
    { kind: "switch", from: "groq/llama", to: "m2", error: "down" },
  ] }],
]);
w = latestWorkers(t, onOwn, {}, [], true);
assert.deepEqual(w.map((x) => x.model), ["groq/llama", "m2"]);

// The team chat: this turn's lines only, saved then live, named and numbered.
const two = latestWorkers(
  thread([msg("user"), msg("assistant", { tool_calls: [dispatch("a", "worker"), dispatch("b", "worker")] })]),
  new Map(), {}, [], true,
);
const line = (id, what, from, d, to, text) => ({ id, at: "2026-11-10T10:00:00Z", what, from, dispatch: d, to, text });
const saved = [
  line("0", "report", "worker", "old", "lead", "an older turn's"),
  line("1", "brief", "lead", "a", "worker", "do a"),
  line("2", "note", "worker", "a", null, "I own units.py"),
];
const streamed = [
  line("2", "note", "worker", "a", null, "I own units.py"), // saved already: shown once
  line("3", "note", "worker", "b", "worker (a)", "ok, cli.py is mine"),
  line("4", "report", "worker", "b", "lead", "done"),
];
const chat = teamChat(saved, streamed, two);
assert.deepEqual(
  chat.map((m) => [m.id, m.from, m.to]),
  [
    ["1", "Lead", "worker 1"],
    ["2", "worker 1", "everyone"],
    ["3", "worker 2", "worker 1"],
    ["4", "worker 2", "Lead"],
  ],
);

// A coordinated turn: the dispatch says "Started" at once; null keeps it running.
w = latestWorkers(t, new Map(), { a: null, b: false }, [], true);
assert.deepEqual(w.map((x) => x.status), ["working", "done"]);

// The lead's own messages are part of this turn's chat, as "Lead".
const withLead = teamChat(
  [
    { ...line("0", "note", "lead", "", null, "an older turn's"), at: "2026-11-09T10:00:00Z" },
    line("1", "brief", "lead", "a", "worker", "do a"),
    { ...line("2", "note", "lead", "", "worker", "use km"), at: "2026-11-10T10:01:00Z" },
  ],
  [],
  two,
);
assert.deepEqual(withLead.map((m) => [m.id, m.from]), [["1", "Lead"], ["2", "Lead"]]);

// The user's lines and the lead's questions, named for the chat.
const asked = teamChat(
  [
    line("1", "brief", "lead", "a", "worker", "do a"),
    line("2", "question", "lead", "", null, "Delete the old parser?"),
    line("3", "answer", "you", "", null, "yes"),
    line("4", "note", "you", "", null, "use metric"),
  ],
  [],
  two,
);
assert.deepEqual(asked.slice(1).map((m) => [m.from, m.to]), [["Lead", "You"], ["You", "Lead"], ["You", "everyone"]]);

// A board write shows in the chat under the key it set.
const wrote = teamChat(
  [line("1", "brief", "lead", "a", "worker", "do a"), line("2", "board", "worker", "a", "api/parser", "parse(s) -> Ast")],
  [],
  two,
);
assert.deepEqual(wrote.slice(1).map((m) => [m.what, m.from, m.to, m.text]), [["board", "worker 1", "api/parser", "parse(s) -> Ast"]]);


// The board: one row per worker name, from its latest task.
{
  const wk = (dispatch, agent, status, model = "m1") => ({ dispatch, agent, status, model, brief: "", steps: 0, entries: [], waitingOn: null, copy: null });
  const team = [
    wk("d1", "implementer", "done"),
    wk("d2", "tester", "needs-you", "groq/small"),
    wk("d3", "implementer", "working"),
    wk("d4", "reviewer", "done"),
    wk("d5", "explorer", "retrying"),
  ];
  const rows = board(team, true);
  assert.deepEqual(
    rows.map((r) => [r.agent, r.status, r.dispatch, r.tasks]),
    [
      ["implementer", "working", "d3", 2],
      ["tester", "blocked", "d2", 1],
      ["reviewer", "idle", "d4", 1],
      ["explorer", "blocked", "d5", 1],
    ],
  );
  assert.equal(rows[1].why, "waiting for your approval");
  assert.equal(rows[1].model, "groq/small");
  // Once the run is over, a finished worker is done, not idle.
  assert.equal(board(team.map((w) => ({ ...w, status: "done" })), false)[0].status, "done");
}
console.log("agent view: ok");

// Villain names: display only, numbered like the label, anything unknown kept.
const { villain } = await import("../src/agents.ts");
assert.equal(villain("Lead"), "Mastermind");
assert.equal(villain("implementer"), "Forger");
assert.equal(villain("implementer-2"), "Forger 2");
assert.equal(villain("reviewer 3"), "Judge 3");
assert.equal(villain("docs-writer"), "Scribe");
assert.equal(villain("You"), "You");
assert.equal(villain("project-scanner"), "project-scanner");
