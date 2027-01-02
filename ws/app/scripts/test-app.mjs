// Checks the main window with Rust's side faked: `node scripts/test-app.mjs`.
// Two chats, a few project folders, and an agent turn that runs until the test ends it.
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { createServer } from "vite";

const { window } = new JSDOM('<div id="root"></div>', { url: "http://localhost/", pretendToBeVisual: true });
// The page's own globals, over Node's versions of the same names.
const shared = ["window", "self", "navigator", "localStorage", "Event", "CustomEvent", "EventTarget"];
for (const key of Object.getOwnPropertyNames(window)) {
  if (!(key in globalThis) || shared.includes(key)) Object.defineProperty(globalThis, key, { value: window[key], configurable: true, writable: true });
}
for (const key of ["addEventListener", "removeEventListener", "dispatchEvent"]) globalThis[key] = window[key].bind(window);
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
// What jsdom leaves out because it never lays a page out.
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
window.Range.prototype.getClientRects = () => [];
window.Element.prototype.scrollIntoView = () => {};

const { mockIPC, mockWindows } = await import("@tauri-apps/api/mocks");
const { emit } = await import("@tauri-apps/api/event");
const { act, createElement } = await import("react");
const { createRoot } = await import("react-dom/client");
const { EditorView } = await import("codemirror");

const chats = ["Chat A", "Chat B"].map((title) => ({ id: title, title, backend: "anthropic", model_id: "m" }));
chats.push({ id: "Chat C", title: "Chat C", backend: "local", model_id: "llama" });
const model = (backend, model_id, tools) => ({ backend, model_id, display_name: model_id, unprofiled: false, listed: true, tools, team: tools && backend !== "local" });
const message = (id, role, text) => ({
  id, role, text, reasoning: null, status: "complete", failure_reason: null, model_id: "m",
  branch_index: 1, branch_total: 1, skill: null, tool_calls: [], tool_results: [],
});
let calls = [];
let turn = null; // The agent's turn: { conversation, event(e), end() }.
let dialogs = []; // Every question asked.
let answer = "Ok"; // What the user says to them.
let working = false; // What Rust says when the window is closed.
const replies = {
  list_conversations: () => chats,
  create_conversation: ({ title, backend, modelId }) => {
    chats.push({ id: title, title, backend, model_id: modelId });
    return title;
  },
  switch_model: ({ conversation, backend, modelId }) => void Object.assign(chats.find((c) => c.id === conversation), { backend, model_id: modelId }),
  list_models: () => [model("anthropic", "m", true), model("local", "llama", false)],
  load_thread: ({ conversation }) => ({
    conversation_id: conversation, title: conversation, ...(({ backend, model_id }) => ({ backend, model_id }))(chats.find((c) => c.id === conversation)),
    messages: [message(`${conversation}-1`, "user", `words of ${conversation}`)], helpers: [], team: [],
  }),
  send_message: ({ conversation, onEvent }) =>
    new Promise((end) => (turn = { conversation, event: (e) => act(() => onEvent.onmessage(e)), end: () => act(async () => end()) })),
  list_dir: ({ path }) => (path ? [] : ["one.md", "two.md"].map((name) => ({ name, path: name, is_dir: false }))),
  read_text_file: ({ root, path }) => `${path} of ${root}\n`,
  git_branches: () => ({ current: "main", branches: [] }),
  rename_path: ({ name }) => name,
  app_data_folder: () => "C:\\data",
  hide_if_working: () => working,
  unsaved_blueprints: () => 0,
  "plugin:app|version": () => "9.8.7",
  "plugin:dialog|message": ({ message }) => (dialogs.push(message), answer),
};
mockIPC(
  (cmd, args) => {
    calls.push({ cmd, ...args });
    if (cmd in replies) return replies[cmd](args);
    return [];
  },
  { shouldMockEvents: true },
);
mockWindows("main");

// The terminal draws on a canvas, which jsdom has not got; no check here opens one.
const noTerminal = {
  name: "no-terminal",
  enforce: "pre",
  resolveId: (id) => (/^@xterm\/(xterm|addon-fit)$/.test(id) ? "\0no-terminal" : null),
  load: (id) => (id === "\0no-terminal" ? "export class Terminal {} export class FitAddon {}" : null),
};
const vite = await createServer({ plugins: [noTerminal], ssr: { noExternal: [/@xterm/] }, server: { middlewareMode: true, hmr: false, ws: false }, appType: "custom", logLevel: "error" });
const { default: App } = await vite.ssrLoadModule("/src/App.tsx");
const page = window.document;
const settle = () => act(() => new Promise((r) => setTimeout(r, 30)));
const button = (name, within = page) => [...within.querySelectorAll("button")].find((b) => [b.textContent.trim(), b.getAttribute("aria-label"), b.title].includes(name));
const click = async (name, within) => {
  const b = button(name, within);
  assert.ok(b, `no button called ${name}`);
  await act(async () => b.click());
  await settle();
};
const chat = () => page.querySelector("main").textContent;
const openChat = async (title) => {
  await click("Chats");
  await act(async () => [...page.querySelectorAll(".conversation")].find((b) => b.textContent.includes(title)).click());
  await settle();
};
const send = async (text) => {
  const box = page.querySelector(".composer textarea");
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value").set.call(box, text);
    box.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  await click("Send");
};
/** Show `path` of `root`, as a click on a search hit or a blueprint's Source button does. */
const openFile = async (root, path) => {
  await act(() => emit("blueprint-source", { root, path }));
  await settle();
};
const closeWindow = async () => {
  calls = [];
  dialogs = [];
  await act(() => emit("tauri://close-requested"));
  await settle();
};
const called = (cmd) => calls.filter((c) => c.cmd === cmd);

await act(async () => createRoot(page.getElementById("root")).render(createElement(App)));
await settle();
await openFile("C:\\a", "one.md");
await openChat("Chat A");

// The agent's folder holds still while it works, whatever file the user looks at.
assert.equal(called("set_workspace").at(-1).root, "C:\\a");
calls = [];
await send("fix it");
assert.equal(turn.conversation, "Chat A");
await openFile("C:\\b", "two.md");
assert.deepEqual(called("set_workspace"), [], "the folder moved under a working agent");

// Another chat opened meanwhile stays itself: nothing of the running turn shows there as its own.
await openChat("Chat B");
await turn.event({ type: "text_delta", text: "half an answer" });
await turn.event({ type: "approval_required", call_id: "c1", name: "run_command", args: "{}" });
assert.ok(!chat().includes("half an answer"), "chat B shows chat A's reply");
assert.ok(!button("Allow"), "chat B shows chat A's approval");
assert.ok(chat().includes("Chat A") && chat().includes("needs you"), "nothing says that chat A waits for an answer");
await turn.event({ type: "completed", message: "x", stop_reason: null });
await settle();
assert.ok(chat().includes("words of Chat B") && !chat().includes("words of Chat A"), "chat B turned into chat A");

// Stop stops the chat that is working.
calls = [];
await click("Stop");
assert.deepEqual(called("cancel_turn").map((c) => c.conversation), ["Chat A"]);

// A build asked for meanwhile does not start: one agent works at a time.
calls = [];
await act(() => emit("blueprint-build", { root: "C:\\c", path: "x.blueprint", prompt: "build", team: false }));
await settle();
assert.deepEqual(called("send_message"), [], "a build started over a running turn");
assert.ok(chat().includes("words of Chat A") && /already working/.test(chat()), "the user is not told why nothing starts");
assert.ok(button("Allow"), "chat A's approval is lost");

// Once the turn ends, the agent's folder is the one on screen again.
calls = [];
await turn.end();
await settle();
assert.equal(called("set_workspace").at(-1)?.root, "C:\\b");

// A build works in the blueprint's folder, and still does when the user writes again.
// Two quick clicks start it once.
calls = [];
const build = () => emit("blueprint-build", { root: "C:\\c", path: "x.blueprint", prompt: "build", team: false });
await act(() => Promise.all([build(), build()]));
await settle();
assert.equal(called("send_message").length, 1);
assert.equal(turn.conversation, "Build: x.blueprint");
assert.equal(called("set_workspace").at(-1).root, "C:\\c");
await turn.end();
await settle();
assert.equal(called("set_workspace").at(-1).root, "C:\\c", "the next message works in another folder than the build");

// A model whose connection carries no tools says so, and cannot lead a team.
const coordinate = () => page.querySelector(".coordinate-toggle input");
assert.ok(!coordinate().disabled && !/only chat/.test(chat()));
await openChat("Chat C");
assert.ok(/only chat/.test(chat()), "nothing says that this model cannot work on files");
assert.ok(coordinate().disabled);
assert.ok([...page.querySelectorAll("main option")].some((o) => /^llama.*chat only/.test(o.textContent)));
// A local model with tools works on files, but alone.
const was = replies.list_models;
let hours = 0;
const refreshModels = async () => {
  const now = Date.now;
  hours += 1;
  Date.now = () => now() + hours * 60 * 60 * 1000;
  await act(async () => window.dispatchEvent(new window.Event("focus"))); // Back after another hour: models are asked for again.
  await settle();
  Date.now = now;
};
replies.list_models = () => [model("anthropic", "m", true), model("local", "llama", true)];
await refreshModels();
assert.ok(!/only chat/.test(chat()) && coordinate().disabled, "a local model with tools is offered a team, or called chat only");
replies.list_models = was;
// Nor does it get the work a build starts, though it was the last one picked.
window.localStorage.setItem("ws.lastModel", JSON.stringify({ backend: "local", modelId: "llama" }));
calls = [];
await act(build);
await settle();
assert.equal(called("create_conversation")[0].backend, "anthropic");
await turn.end();
await settle();
// With only such models a build does not start, and the user hears why.
replies.list_models = () => [model("local", "llama", false)];
await refreshModels();
calls = [];
dialogs = [];
answer = "Cancel";
await act(build);
await settle();
assert.deepEqual(called("send_message"), []);
assert.ok(/only chat/.test(dialogs[0]), dialogs[0]);

// Before any key is added there is no model to offer: a first chat says so, and
// gets one from the provider's own list as soon as there is.
replies.list_models = () => [];
await refreshModels();
calls = [];
await click("New chat");
assert.equal(called("create_conversation")[0].modelId, "", "a model nobody offered was made up");
assert.ok([...page.querySelectorAll("main option")].some((o) => o.textContent === "No model yet"));
assert.deepEqual(called("switch_model"), []);
// A build asked for then asks the provider again, and does not start without a model.
calls = [];
dialogs = [];
await act(build);
await settle();
assert.deepEqual([...called("create_conversation"), ...called("send_message")], []);
assert.equal(dialogs.length, 1);
answer = "Ok";
replies.list_models = () => ["claude-opus-9", "claude-sonnet-8", "claude-sonnet-9"].map((id) => model("anthropic", id, true));
await refreshModels();
assert.deepEqual(called("switch_model").map((c) => [c.conversation, c.modelId]), [["New conversation", "claude-sonnet-9"]]);
assert.ok(![...page.querySelectorAll("main option")].some((o) => o.textContent === "No model yet"));

// The chat follows a reply as it grows, until the user scrolls up to read.
// jsdom lays nothing out, so the list's height is set here.
const list = () => page.querySelector(".messages");
let height = 1000;
Object.defineProperty(window.HTMLElement.prototype, "scrollHeight", { configurable: true, get: () => height });
Object.defineProperty(window.HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 200 });
const scrollTo = (top) => act(async () => {
  list().scrollTop = top;
  list().dispatchEvent(new window.Event("scroll"));
});
await openChat("Chat A");
assert.equal(list().scrollTop, 1000, "a chat opens at its oldest message");
await scrollTo(300);
await send("go on");
assert.equal(list().scrollTop, 1000, "a new reply starts out of sight");
await scrollTo(800); // The bottom: 200 of 1000 show.
height = 1100;
await turn.event({ type: "text_delta", text: "more" });
assert.equal(list().scrollTop, 1100, "the reply runs on below the screen");
await scrollTo(600);
height = 1200;
await turn.event({ type: "text_delta", text: " and more" });
assert.equal(list().scrollTop, 600, "scrolling up does not hold");
await scrollTo(1000);
height = 1300;
await turn.event({ type: "text_delta", text: " still" });
assert.equal(list().scrollTop, 1300, "back at the bottom it does not follow again");
await turn.end();
await settle();
delete window.HTMLElement.prototype.scrollHeight;
delete window.HTMLElement.prototype.clientHeight;

// Closing asks about unsaved files, by name, before it hides or closes anything.
await openFile("C:\\a", "one.md");
await closeWindow();
assert.deepEqual(dialogs, [], "nothing is unsaved");
assert.equal(called("plugin:window|destroy").length, 1);

const editor = () => EditorView.findFromDOM(page.querySelector(".cm-editor"));
const type = (text) => act(async () => editor().dispatch({ changes: { from: 0, insert: text } }));
await type("typed ");
await openFile("C:\\b", "two.md");
await type("typed ");
answer = "Cancel";
working = true;
await closeWindow();
assert.equal(dialogs.length, 1, "closed without asking about unsaved files");
assert.ok(dialogs[0].includes("one.md") && dialogs[0].includes("two.md"), dialogs[0]);
assert.deepEqual([...called("hide_if_working"), ...called("plugin:window|destroy")], [], "the window went although the user said no");

// Yes: with agents working it hides, as before.
answer = "Ok";
await closeWindow();
assert.equal(called("hide_if_working").length, 1);
assert.deepEqual(called("plugin:window|destroy"), []);

// Unsaved blueprints are asked about in the same question.
replies.unsaved_blueprints = () => 2;
await closeWindow();
assert.equal(dialogs.length, 1);
assert.ok(dialogs[0].includes("one.md") && dialogs[0].includes("2 blueprints"), dialogs[0]);

// Unsaved text follows its file to a new name, and goes with a deleted one.
replies.unsaved_blueprints = () => 0;
await openFile("C:\\a", "one.md");
await type("more ");
await click("Rename one.md");
page.querySelector(".tree-rename input").value = "new.md";
await act(async () => page.querySelector(".tree-rename").requestSubmit());
await settle();
assert.ok(editor().state.sliceDoc().startsWith("more typed "), "renaming a file lost its unsaved text");
await openFile("C:\\b", "two.md");
await click("Delete two.md", button("C:\\b").closest(".explorer-root"));
await click("Delete", page.querySelector(".tree-confirm"));
await closeWindow();
assert.ok(dialogs[0].includes("new.md") && !/one\.md|two\.md/.test(dialogs[0]), dialogs[0]);

// On Linux paths have slashes: a blueprint part's folder opens as its own, and
// one inside an open folder is not opened twice.
const roots = () => [...page.querySelectorAll(".root-name")].map((b) => b.title);
await act(() => emit("open-code", { root: "/home/me/app", path: "services/api" }));
await settle();
assert.equal(roots().at(-1), "/home/me/app/services/api");
const before = roots();
await act(() => emit("blueprint-saved", { root: "/home/me/app/services/api/docs", path: "x.blueprint" }));
await settle();
assert.deepEqual(roots(), before);

// Tool servers start in the background: Settings says so, and looks again until they have.
const { McpSection } = await vite.ssrLoadModule("/src/components/Addons.tsx");
const settings = page.body.appendChild(page.createElement("div"));
const server = (id, more) => ({ id, tools: 0, error: null, starting: false, ...more });
replies.mcp_servers = () => ({ quick: { command: "a" }, slow: { command: "b" } });
replies.mcp_status = () => ({ config_path: "mcp.json", servers: [server("quick", { tools: 3 }), server("slow", { starting: true })] });
await act(async () => createRoot(settings).render(createElement(McpSection)));
await settle();
assert.ok(/3 tools/.test(settings.textContent) && /starting/.test(settings.textContent), settings.textContent);
replies.mcp_status = () => ({ config_path: "mcp.json", servers: [server("quick", { tools: 3 }), server("slow", { error: "it did not answer" })] });
await act(() => new Promise((r) => setTimeout(r, 1200)));
assert.ok(/did not answer/.test(settings.textContent) && !/starting…/.test(settings.textContent), settings.textContent);

// Settings says which version this is, for anyone reporting a problem.
await click("Settings");
assert.ok(page.body.textContent.includes("Workspace 9.8.7"));

await vite.close();
console.log("main window: ok");
process.exit(0);
