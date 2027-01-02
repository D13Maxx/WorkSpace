// The typed surface of the Rust backend.
//
// Every call goes through a Tauri command; the webview has no filesystem or
// network access of its own.

import { invoke } from "@tauri-apps/api/core";
import { Channel } from "@tauri-apps/api/core";
import { confirm, open } from "@tauri-apps/plugin-dialog";
import type { Sandbox } from "./blueprint/model";

/** Ask before something that cannot be taken back. The dialog plugin swaps
 *  `window.confirm` for an async one, so a plain `if (confirm(...))` is always
 *  true; this waits for the answer. */
export function ask(message: string): Promise<boolean> {
  return confirm(message, { title: "Workspace", kind: "warning" });
}

/** Windows' own folder picker. `null` if cancelled. */
export async function pickFolder(defaultPath?: string, title?: string): Promise<string | null> {
  const picked = await open({ directory: true, defaultPath, title });
  return typeof picked === "string" ? picked : null;
}

/** Windows' own file picker, limited to the given extensions. `null` if cancelled. */
/** A file chosen in the native picker. With no extensions, every file shows. */
export async function pickFile(label?: string, extensions?: string[]): Promise<string | null> {
  const picked = await open({
    filters: label && extensions ? [{ name: label, extensions }] : undefined,
  });
  return typeof picked === "string" ? picked : null;
}

export interface ConversationSummary {
  id: string;
  title: string;
  backend: string;
  model_id: string;
}

export interface ThreadMessage {
  id: string;
  role: "system" | "user" | "assistant" | "tool";
  text: string;
  reasoning: string | null;
  status: "complete" | "cancelled" | "failed";
  failure_reason: string | null;
  model_id: string | null;
  branch_index: number;
  branch_total: number;
  skill: { name: string; instructions: string } | null;
  tool_calls: { call_id: string; name: string; args: string }[];
  tool_results: {
    call_id: string;
    text: string;
    is_error: boolean;
    /** Files the call changed: `id` is what Undo takes. */
    edits: { id: string; path: string; diff: string; undone: boolean }[];
  }[];
}

export interface GraphBuilt {
  files: number;
  nodes: number;
  edges: number;
  layers: number;
  path: string;
}

/** The output panel's stream for one run. */
export type RunEvent =
  | { type: "output"; data: string }
  | { type: "exit"; code: number | null; stopped: boolean };

export interface FileEntry {
  name: string;
  /** Relative to the project root, with `/` separators. */
  path: string;
  is_dir: boolean;
}

export interface SkillList {
  dir: string;
  /** `own`: in the user's skills folder, so it can be removed. */
  skills: { name: string; description: string; own: boolean }[];
}

/** One server as `mcp.json` has it; fields Workspace does not edit are kept. */
export interface McpServer {
  command: string;
  args?: string[];
  env?: Record<string, string>;
  autoApprove?: string[];
  [other: string]: unknown;
}

export interface McpStatus {
  config_path: string;
  /** `starting`: it has not answered yet. */
  servers: { id: string; tools: number; error: string | null; starting: boolean }[];
}

export interface Thread {
  conversation_id: string;
  title: string;
  backend: string;
  model_id: string;
  messages: ThreadMessage[];
  /** What each helper agent did, keyed by the dispatch_agent call it ran for. */
  helpers: HelperLog[];
  /** The team chat, oldest first. */
  team: TeamLine[];
}

/** Routine calls that run without asking. */
export interface LanguagePacks {
  /** `custom`: one the user added, which they can remove. */
  packs: { id: string; name: string; about: string; parts: { name: string; present: boolean }[]; custom: boolean }[];
  /** Whether Workspace can install them here (winget, on Windows). */
  can_install: boolean;
}

/** A language the user added: its file types, install commands and language server. */
export interface CustomLanguage {
  id: string;
  name: string;
  extensions: string[];
  install: string[];
  check: string;
  server: string;
}

export interface ChatEncryption {
  /** What the user chose; applies at the next start. */
  wanted: boolean;
  /** Whether chats are encrypted now. */
  on: boolean;
}

export interface ApprovalRules {
  /** Edits inside the project folder; each can be undone. */
  edits: boolean;
  /** Commands allowed as written or followed by arguments, e.g. "cargo test". */
  commands: string[];
}

/** One line of the team chat: the lead's brief, a helper's message, or its report. */
export interface TeamLine {
  id: string;
  /** RFC 3339. */
  at: string;
  what: "brief" | "note" | "report" | "failed" | "question" | "answer" | "board";
  /** "lead", or the helper's agent name. */
  from: string;
  /** The dispatch_agent call of the helper it is from, or for. */
  dispatch: string;
  /** A helper's name or id, or "lead"; null means everyone. For a board write, its key. */
  to: string | null;
  text: string;
}

/** One entry on a team's shared board. */
export interface BoardEntry {
  key: string;
  value: string;
  /** 1 when first written, one more with each write. */
  version: number;
  /** "lead", or the agent that wrote it. */
  author: string;
}

export type HelperEntry =
  | { kind: "text"; text: string }
  | { kind: "call"; call_id: string; name: string; args: string }
  | { kind: "result"; call_id: string; is_error: boolean; text: string }
  /** Notes the other helpers sent it. */
  | { kind: "received"; text: string }
  /** It works on this model rather than the chat's. */
  | { kind: "model"; name: string }
  /** Its model failed, so it carried on with the next fallback. */
  | { kind: "switch"; from: string; to: string; error: string }
  /** Its connection dropped, so it tries the same model again. */
  | { kind: "retry"; error: string; wait_secs: number }
  /** It works in its own copy of the project, merged back only by the user. */
  | { kind: "isolated"; root: string; folder: string; branch: string; base: string };

/** Where a helper's own copy is, for the merge and discard commands. */
export interface WorkerCopy {
  root: string;
  branch: string;
  base: string;
}

export interface ChangedFile {
  path: string;
  /** null for a binary file. */
  added: number | null;
  removed: number | null;
}

export interface HelperLog {
  dispatch: string;
  agent: string;
  entries: HelperEntry[];
}

export interface ModelChoice {
  backend: string;
  model_id: string;
}

/** Replies added up: what they used and cost. */
export interface UsageLine {
  /** Null: outside any chat (the Workshop). */
  conversation: string | null;
  title: string | null;
  /** The team member and its task; empty for the chat's own model. */
  worker: string;
  dispatch: string;
  backend: string;
  model_id: string;
  input_tokens: number;
  cached_tokens: number;
  /** Reasoning included. */
  output_tokens: number;
  reasoning_tokens: number;
  /** US dollars, as the provider reported; null when it did not. */
  cost: number | null;
  unpriced_tokens: number;
}

export interface RoleModel {
  role: string;
  description: string;
  model: ModelChoice | null;
  /** The role's own fallbacks; empty means the shared list. */
  fallbacks: ModelChoice[];
}

export interface ModelOption {
  backend: string;
  model_id: string;
  display_name: string;
  unprofiled: boolean;
  /** Its provider's own list has it; false for one known only from a saved profile, and for local ones. */
  listed: boolean;
  /** False when it can only chat: its connection carries no tools, so it cannot work on files. */
  tools: boolean;
  /** Can lead a team or work in one. False for local models, which work alone. */
  team: boolean;
}

/** The model last picked in a chat. Work that starts without one (a new
 *  chat, Build with agent, the parts builder) uses it. Per viewer. */
const LAST_MODEL = "ws.lastModel";
/** The model picked in the Workshop's describe window, apart from the chats': viewing a chat changes theirs. */
export const DRAW_MODEL = "ws.drawModel";
export function rememberModel(backend: string, modelId: string, key = LAST_MODEL) {
  try {
    localStorage.setItem(key, JSON.stringify({ backend, modelId }));
  } catch {
    // Not remembered: the fallback picks instead.
  }
}

/** The newest Claude Sonnet if there is one, else any Claude, else the first model. Models come sorted by name, so the newest is last. */
export const claudeFirst = (models: ModelOption[]) =>
  models.filter((m) => m.backend === "anthropic" && m.model_id.includes("sonnet")).pop() ?? models.find((m) => m.backend === "anthropic") ?? models[0];

/** The model last picked, if it is still on offer; else `fallback`'s choice. */
export function preferredModel(models: ModelOption[], fallback: (models: ModelOption[]) => ModelOption | undefined, key = LAST_MODEL) {
  try {
    const last = JSON.parse(localStorage.getItem(key) ?? "null") as { backend?: string; modelId?: string } | null;
    const hit = last && models.find((m) => m.backend === last.backend && m.model_id === last.modelId);
    if (hit) return hit;
  } catch {
    // Unreadable: the fallback picks.
  }
  return fallback(models);
}

export interface BackendInfo {
  id: string;
  built_in: boolean;
  has_key: boolean;
  /** False for the local engine, which authenticates to nothing. */
  needs_key: boolean;
}

export interface CompatProvider {
  id: string;
  display_name: string;
  base_url: string;
  enabled: boolean;
}

export interface ModelProfile {
  context_window: number;
  max_output_tokens: number;
  vision: boolean;
  thinking: "off" | "adaptive" | "enabled";
  thinking_budget: number | null;
}

export interface ContextView {
  target: { backend: string; model_id: string };
  mode: "full" | "summary_plus_recent";
  summary: string | null;
  verbatim_messages: string[];
  transformations: unknown[];
  opaque_replayed: boolean;
  estimated_input_tokens: number;
}

/** Mirrors `ws_core::TurnEvent`. */
export type TurnEvent =
  | { type: "preparing_context"; target: { backend: string; model_id: string } }
  | { type: "summarising"; writer: { backend: string; model_id: string }; covering: number }
  | { type: "context_ready"; view: ContextView }
  | {
      type: "prefill_progress";
      /** Tokens the KV cache already held, which cost nothing to "read". */
      reused_tokens: number;
      done_tokens: number;
      total_tokens: number;
    }
  | { type: "text_delta"; text: string }
  | { type: "reasoning_delta"; text: string }
  /** A reply's tokens and cost, the chat's or a worker's, were saved. */
  | { type: "usage" }
  | { type: "tool_call"; call_id: string; name: string; args: string }
  | { type: "approval_required"; call_id: string; name: string; args: string }
  | { type: "tool_result"; call_id: string; is_error: boolean; text: string }
  | { type: "helper_step"; dispatch: string; agent: string; entry: HelperEntry }
  | ({ type: "team" } & TeamLine)
  /** The lead asks the user something and waits for answerQuestion. */
  | { type: "question"; call_id: string; text: string }
  | { type: "completed"; message: string; stop_reason: unknown }
  /** The connection dropped (as when the laptop slept); the step starts again as a new reply. */
  | { type: "retrying"; error: string; wait_secs: number }
  /** Out of rounds of tool calls: all it did is kept, and another message lets it go on. */
  | { type: "paused"; rounds: number }
  | { type: "failed"; message: string | null; error: string };

/** A GGUF file, as read from its header without loading it. */
export interface LocalModelInfo {
  path: string;
  file_name: string;
  architecture: string;
  supported: boolean;
  unsupported_reason: string | null;
  quant_summary: string;
  context_length: number | null;
  has_chat_template: boolean;
  /** Set when the file needs RoPE scaling this build does not apply. */
  ignored_rope_scaling: string | null;
  file_size_bytes: number;
  /** The context a load would choose now; the estimate is for it. */
  default_context_cap: number;
  estimated_bytes: number;
  available_bytes: number;
  fits: boolean;
}

/** The model the local engine currently holds. */
export interface LoadedModel {
  path: string;
  file_name: string;
  context_cap: number;
  model_context_length: number | null;
  vocab_size: number;
  quant_summary: string;
  threads: number;
  weights_bytes: number;
  kv_cache_bytes: number;
  /** Can work on files, not only chat. */
  tools: boolean;
  max_context_cap: number;
  ignored_rope_scaling: string | null;
}

/** One part of the built system, as the sandbox measured it. */
export interface SandboxMeasured {
  part: string;
  requests: number;
  failures: number;
  /** Typical and slow (95th percentile) time per request, ms. */
  p50: number;
  p95: number;
  /** Requests answered per second. */
  throughput: number;
  error: string | null;
}

export interface SandboxReport {
  parts: SandboxMeasured[];
  /** The end of what the system printed. */
  output: string;
}

/** What a language server or debug adapter sent: one JSON message, or its exit. */
export type BridgeEvent = { type: "message"; text: string } | { type: "exit"; code: number | null; stderr: string };

/** One line of the project that contains the searched text. */
/** A function, type, class or constant, and where it is defined. */
export interface SymbolDef {
  name: string;
  kind: string;
  path: string;
  /** 1-based. */
  line: number;
}

export interface SearchMatch {
  path: string;
  /** 1-based. */
  line: number;
  text: string;
}

/** A file that differs from the last commit. `status` is M, A, D, R or ?. */
export interface Branches {
  /** Empty with no branch checked out. */
  current: string;
  all: string[];
  /** Like origin/main; null before the first push. */
  upstream: string | null;
  ahead: number;
  behind: number;
}

export interface BranchOnGithub {
  /** owner/repo; null when origin is not on GitHub. */
  repo: string | null;
  pull: { number: number; title: string; url: string; state: string } | null;
  checks: { passed: number; failed: number; running: number } | null;
}

export interface GitChange {
  path: string;
  status: string;
  /** Some of it is staged for the next commit. */
  staged: boolean;
  /** Some of it is not staged (untracked files count). */
  unstaged: boolean;
}

/** Changed lines in the editor's text, against the staged copy. */
export interface GitHunk {
  kind: "add" | "change" | "delete";
  /** 1-based; for a deletion, the line the removed ones were above (0: top). */
  line: number;
  count: number;
}

export interface BlameLine {
  commit: string;
  author: string;
  /** Seconds since 1970. */
  time: number;
  summary: string;
  /** The line as blamed: blame shows only where the line is still the same. */
  text: string;
}

export const api = {
  listConversations: () => invoke<ConversationSummary[]>("list_conversations"),

  createConversation: (title: string, backend: string, modelId: string) =>
    invoke<string>("create_conversation", { title, backend, modelId }),

  renameConversation: (conversation: string, title: string) =>
    invoke<void>("rename_conversation", { conversation, title }),

  deleteConversation: (conversation: string) =>
    invoke<void>("delete_conversation", { conversation }),

  loadThread: (conversation: string) => invoke<Thread>("load_thread", { conversation }),

  siblingsOf: (message: string) => invoke<string[]>("siblings_of", { message }),

  selectBranch: (conversation: string, message: string) =>
    invoke<void>("select_branch", { conversation, message }),

  /** `coordinate`: the model plans in .ws/plan.md and dispatches workers. */
  sendMessage: (conversation: string, text: string, onEvent: (e: TurnEvent) => void, coordinate = false) => {
    const channel = new Channel<TurnEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("send_message", { conversation, text, coordinate, onEvent: channel });
  },

  /** On close: hides to the tray instead if agents are working (true). */
  hideIfWorking: () => invoke<boolean>("hide_if_working"),

  regenerate: (conversation: string, message: string, onEvent: (e: TurnEvent) => void) => {
    const channel = new Channel<TurnEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("regenerate", { conversation, message, onEvent: channel });
  },

  cancelTurn: (conversation: string) => invoke<void>("cancel_turn", { conversation }),

  switchModel: (conversation: string, backend: string, modelId: string) =>
    invoke<void>("switch_model", { conversation, backend, modelId }),

  listModels: () => invoke<ModelOption[]>("list_models"),

  /** Models a worker switches to, in order, when its own fails. */
  workerFallbacks: () => invoke<ModelChoice[]>("worker_fallbacks"),

  setWorkerFallbacks: (models: ModelChoice[]) => invoke<void>("set_worker_fallbacks", { models }),

  /** The model workers start on; null means the chat's. */
  workerModel: () => invoke<ModelChoice | null>("worker_model"),

  setWorkerModel: (model: ModelChoice | null) => invoke<void>("set_worker_model", { model }),

  /** Each team role and the model it starts on; null means the worker model. */
  roleModels: () => invoke<RoleModel[]>("role_models"),

  setRoleModel: (role: string, model: ModelChoice | null) => invoke<void>("set_role_model", { role, model }),
  /** Empty: back to the shared fallbacks. */
  setRoleFallbacks: (role: string, models: ModelChoice[]) => invoke<void>("set_role_fallbacks", { role, models }),

  chatEncryption: () => invoke<ChatEncryption>("chat_encryption"),

  languagePacks: () => invoke<LanguagePacks>("language_packs"),

  /** Installs the pack's missing parts; progress arrives as language-pack-progress events. */
  installLanguagePack: (id: string) => invoke<void>("install_language_pack", { id }),

  customLanguages: () => invoke<CustomLanguage[]>("custom_languages"),

  /** Saves it after the user confirms its commands in a system dialog; rejects with "Not added." if they cancel. */
  addLanguage: (language: CustomLanguage) => invoke<void>("add_language", { language }),

  removeLanguage: (id: string) => invoke<void>("remove_language", { id }),

  /** Takes effect at the next start. */
  setChatEncryption: (encrypt: boolean) => invoke<void>("set_chat_encryption", { encrypt }),

  listBackends: () => invoke<BackendInfo[]>("list_backends"),

  listCompatProviders: () => invoke<CompatProvider[]>("list_compat_providers"),

  saveCompatProvider: (
    id: string,
    displayName: string,
    baseUrl: string,
    extraHeaders: Record<string, string> = {},
  ) =>
    invoke<void>("save_compat_provider", {
      id,
      displayName,
      baseUrl,
      extraHeaders,
    }),

  deleteCompatProvider: (id: string) => invoke<void>("delete_compat_provider", { id }),

  getContextView: (message: string) => invoke<ContextView | null>("get_context_view", { message }),

  getModelProfile: (backend: string, modelId: string) =>
    invoke<ModelProfile>("get_model_profile", { backend, modelId }),

  setModelProfile: (backend: string, modelId: string, profile: ModelProfile) =>
    invoke<void>("set_model_profile", { backend, modelId, profile }),

  inspectLocalModel: (path: string) => invoke<LocalModelInfo>("inspect_local_model", { path }),

  loadLocalModel: (path: string, contextCap?: number) =>
    invoke<LoadedModel>("load_local_model", { path, contextCap: contextCap ?? null }),

  unloadLocalModel: () => invoke<void>("unload_local_model"),

  localModelStatus: () => invoke<LoadedModel | null>("local_model_status"),

  resolveApproval: (callId: string, approved: boolean) =>
    invoke<boolean>("resolve_approval", { callId, approved }),

  /** Files Workspace was launched with by Windows, once; blueprints excluded. */
  takeLaunchFiles: () => invoke<{ root: string; path: string }[]>("take_launch_files"),

  answerQuestion: (callId: string, answer: string) =>
    invoke<boolean>("answer_question", { callId, answer }),

  /** Tell the team working in a chat something, mid-run; returns the saved line. */
  chatUsage: (conversation: string) => invoke<UsageLine[]>("chat_usage", { conversation }),
  /** `since`: unix seconds. */
  usageSince: (since: number) => invoke<UsageLine[]>("usage_since", { since }),
  teamNote: (conversation: string, text: string) => invoke<TeamLine>("team_note", { conversation, text }),
  /** Chats whose team run was cut off when Workspace closed. */
  interruptedTeamRuns: () => invoke<string[]>("interrupted_team_runs"),
  /** End a cut-off run without resuming: its work so far stays on its branch. */
  endTeamRun: (conversation: string) => invoke<void>("end_team_run", { conversation }),
  /** The shared board of the chat's latest team run. */
  teamBoard: (conversation: string) => invoke<BoardEntry[]>("team_board", { conversation }),

  approvalRules: () => invoke<ApprovalRules>("approval_rules"),

  setApprovalRules: (rules: ApprovalRules) => invoke<void>("set_approval_rules", { rules }),

  mcpStatus: () => invoke<McpStatus>("mcp_status"),

  listSkills: () => invoke<SkillList>("list_skills"),
  createSkill: (name: string, description: string, instructions: string) =>
    invoke<SkillList>("create_skill", { name, description, instructions }),
  /** owner/repo or an address; cloned into the skills folder. */
  addSkillRepo: (url: string) => invoke<SkillList>("add_skill_repo", { url }),
  removeSkill: (name: string) => invoke<SkillList>("remove_skill", { name }),
  reloadSkills: () => invoke<SkillList>("reload_skills"),
  mcpServers: () => invoke<Record<string, McpServer>>("mcp_servers"),
  /** `was`: the old name when renaming. */
  saveMcpServer: (id: string, server: McpServer, was: string | null) => invoke<void>("save_mcp_server", { id, server, was }),
  removeMcpServer: (id: string) => invoke<void>("remove_mcp_server", { id }),
  /** Config pasted from a README; returns the names added. */
  addMcpServers: (text: string) => invoke<string[]>("add_mcp_servers", { text }),
  restartMcp: () => invoke<void>("restart_mcp"),

  undoEdit: (callId: string) => invoke<void>("undo_edit", { callId }),

  listDir: (root: string, path: string) => invoke<FileEntry[]>("list_dir", { root, path }),

  readTextFile: (root: string, path: string) =>
    invoke<string>("read_text_file", { root, path }),

  /** Every file in the folder, relative, for the finder. */
  projectFiles: (root: string) => invoke<string[]>("project_files", { root }),

  /** Every definition in the folder, for the finder's symbol search. */
  projectSymbols: (root: string) => invoke<SymbolDef[]>("project_symbols", { root }),

  searchProject: (root: string, query: string) =>
    invoke<{ files: string[]; matches: SearchMatch[]; truncated: boolean }>("search_project", { root, query }),

  gitStatus: (root: string) => invoke<GitChange[]>("git_status", { root }),

  gitDiff: (root: string, path: string) => invoke<string>("git_diff", { root, path }),

  gitHunks: (root: string, path: string, text: string) => invoke<GitHunk[]>("git_hunks", { root, path, text }),

  gitStageHunk: (root: string, path: string, text: string, index: number) =>
    invoke<void>("git_stage_hunk", { root, path, text, index }),

  /** The app data folder, where keymap.json lives. */
  appDataFolder: () => invoke<string>("app_data_folder"),

  gitStage: (root: string, path: string) => invoke<void>("git_stage", { root, path }),

  gitUnstage: (root: string, path: string) => invoke<void>("git_unstage", { root, path }),

  gitCommit: (root: string, message: string) => invoke<string>("git_commit", { root, message }),
  gitBranches: (root: string) => invoke<Branches>("git_branches", { root }),
  gitSwitch: (root: string, name: string, create: boolean) => invoke<void>("git_switch", { root, name, create }),
  gitPush: (root: string) => invoke<void>("git_push", { root }),
  gitPull: (root: string) => invoke<void>("git_pull", { root }),
  /** Clone `url` (or owner/repo) into a new folder under `parent`; returns that folder. */
  gitClone: (url: string, parent: string) => invoke<string>("git_clone", { url, parent }),
  githubAccount: () => invoke<{ login: string } | null>("github_account"),
  /** With no token, uses the GitHub sign-in git already has. */
  githubSignIn: (token: string | null) => invoke<{ login: string }>("github_sign_in", { token }),
  githubSignOut: () => invoke<void>("github_sign_out"),
  githubBranch: (root: string) => invoke<BranchOnGithub>("github_branch", { root }),
  openGithub: (url: string) => invoke<void>("open_github", { url }),
  githubAgentTools: () => invoke<{ enabled: boolean; installed: boolean }>("github_agent_tools"),
  setGithubAgentTools: (enabled: boolean) => invoke<void>("set_github_agent_tools", { enabled }),
  /** A helper's own copy of the project: what it changed (null once merged or discarded). */
  workerChanges: (w: WorkerCopy) => invoke<ChangedFile[] | null>("worker_changes", { ...w }),
  workerDiff: (w: WorkerCopy) => invoke<string>("worker_diff", { ...w }),
  workerMerge: (w: WorkerCopy) => invoke<string>("worker_merge", { ...w }),
  workerDiscard: (w: WorkerCopy) => invoke<void>("worker_discard", { ...w }),

  gitBlame: (root: string, path: string) => invoke<BlameLine[]>("git_blame", { root, path }),

  /** Start the language server for `ext` files in `root`. Resolves to its id. */
  lspStart: (root: string, ext: string, onEvent: (e: BridgeEvent) => void) => {
    const channel = new Channel<BridgeEvent>();
    channel.onmessage = onEvent;
    return invoke<number>("lsp_start", { root, ext, onEvent: channel });
  },

  /** Build `path` for debugging and start its debug adapter. */
  dapStart: (root: string, path: string, onEvent: (e: BridgeEvent) => void) => {
    const channel = new Channel<BridgeEvent>();
    channel.onmessage = onEvent;
    return invoke<{ id: number; launch: unknown }>("dap_start", { root, path, onEvent: channel });
  },

  bridgeSend: (id: number, message: string) => invoke<void>("bridge_send", { id, message }),

  bridgeStop: (id: number) => invoke<void>("bridge_stop", { id }),


  writeTextFile: (root: string, path: string, text: string) =>
    invoke<void>("write_text_file", { root, path, text }),


  createFile: (root: string, path: string) => invoke<void>("create_file", { root, path }),
  createDir: (root: string, path: string) => invoke<void>("create_dir", { root, path }),
  /** Returns the new relative path. */
  renamePath: (root: string, path: string, name: string) =>
    invoke<string>("rename_path", { root, path, name }),
  /** To the Recycle Bin. */
  deletePath: (root: string, path: string) => invoke<void>("delete_path", { root, path }),
  /** A blueprint opens in its own window; a second open brings it forward.
   *  With no file it opens untitled, and its save dialog starts in `dir`. */
  openBlueprintWindow: (root: string | null, path: string | null, dir: string | null = null) =>
    invoke<void>("open_blueprint_window", { root, path, dir }),
  blueprintSavedAs: (root: string, path: string) => invoke<void>("blueprint_saved_as", { root, path }),
  /** This blueprint window has (or no longer has) unsaved changes. */
  blueprintDirty: (dirty: boolean) => invoke<void>("blueprint_dirty", { dirty }),
  unsavedBlueprints: () => invoke<number>("unsaved_blueprints"),
  /** One question to a model, outside any chat; nothing is stored. */
  askModel: (backend: string, modelId: string, system: string, prompt: string, maxTokens?: number) =>
    invoke<string>("ask_model", { backend, modelId, system, prompt, maxTokens }),
  /** Start what the agent built, measure each part through its probe, stop it.
   *  `dir` is the blueprint's folder inside `root`. */
  sandboxRun: (root: string, dir: string, spec: Sandbox, seconds: number, concurrency: number, onProgress: (status: string) => void) => {
    const channel = new Channel<string>();
    channel.onmessage = onProgress;
    return invoke<SandboxReport>("sandbox_run", { root, dir, spec, seconds, concurrency, onProgress: channel });
  },
  sandboxStop: () => invoke<void>("sandbox_stop"),
  /** The inventory of parts and connectors every blueprint shares, as JSON. */
  readPartsLibrary: () => invoke<string>("read_parts_library"),
  writePartsLibrary: (text: string) => invoke<void>("write_parts_library", { text }),
  /** A new shell in the terminal panel; returns its id. */
  terminalOpen: (root: string, onEvent: (e: RunEvent) => void) => {
    const channel = new Channel<RunEvent>();
    channel.onmessage = onEvent;
    return invoke<number>("terminal_open", { root, onEvent: channel });
  },
  pipInstall: (root: string, pkg: string, onEvent: (e: RunEvent) => void) => {
    const channel = new Channel<RunEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("pip_install", { root, package: pkg, onEvent: channel });
  },

  /** Tell the agent's tools which folder and file are open. */
  setWorkspace: (root: string | null, file: string | null) =>
    invoke<void>("set_workspace", { root, file }),

  /** The agent's working folder: the open one, or the one it was given. */
  workspaceFolder: () => invoke<string | null>("workspace_folder"),

  runFile: (root: string, path: string, onEvent: (e: RunEvent) => void) => {
    const channel = new Channel<RunEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("run_file", { root, path, onEvent: channel });
  },
  terminalInput: (id: number, data: string) => invoke<void>("terminal_input", { id, data }),
  terminalResize: (id: number, cols: number, rows: number) => invoke<void>("terminal_resize", { id, cols, rows }),
  terminalClose: (id: number) => invoke<void>("terminal_close", { id }),

  runInput: (data: string) => invoke<void>("run_input", { data }),
  runResize: (cols: number, rows: number) => invoke<void>("run_resize", { cols, rows }),
  stopRun: () => invoke<void>("stop_run"),

  /** Open the Understand-Anything dashboard for a project. Returns its URL. */
  openGraph: (project: string) => invoke<string>("open_graph", { project }),
  hasGraph: (project: string) => invoke<boolean>("has_graph", { project }),
  /** Workspace's free graph. Fails with "EXISTS: ..." if another graph is there. */
  buildGraph: (project: string, replace: boolean) =>
    invoke<GraphBuilt>("build_graph", { project, replace }),

  setApiKey: (backend: string, key: string) => invoke<void>("set_api_key", { backend, key }),
  hasApiKey: (backend: string) => invoke<boolean>("has_api_key", { backend }),
  deleteApiKey: (backend: string) => invoke<void>("delete_api_key", { backend }),
};
