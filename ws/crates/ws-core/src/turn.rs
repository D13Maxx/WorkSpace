//! Turn orchestration.
//!
//! One turn is: load the path, build the view the target model should see,
//! ask the backend for a reply, stream it to the UI, and persist exactly once
//! at the end.
//!
//! Two rules drive the shape of this file:
//!
//! - **The message row is written once**, when the reply completes, is
//!   cancelled, or fails. While it streams, the partial text
//!   lives in the `drafts` table, checkpointed about once a second, so a crash
//!   loses at most a second of output and never leaves a half-written message.
//! - **Nothing the user saw is discarded.** Cancel and failure both persist the
//!   partial text under a status that says what happened.

use crate::agents::{
    ASK_USER, Agents, BOARD_READ, BOARD_WRITE, Channel, DISPATCH_AGENT, MAX_BOARD_KEY_CHARS,
    MAX_BOARD_KEYS, MAX_NOTE_CHARS, MAX_POSTS_PER_HELPER, Note, POST_MESSAGE, WAIT_FOR_TEAM,
    ask_spec, board_specs, lead_post_spec, post_spec, wait_spec,
};
use crate::error::{CoreError, Result};
use crate::events::TurnEvent;
use crate::profiles::ProfileTable;
use crate::rules::ApprovalRules;
use crate::team::{Report, TEAM_WAIT, Team};
use crate::tools::{Isolated, ToolHost, ToolOutput};
use chrono::Utc;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use ws_context::{
    BackendError, BackendEvent, BackendId, BackendRequest, BuildViewParams, ByteEstimateCounter,
    ChatBackend, ContextConfig, ContextSummary, ContextView, ConvId, Conversation, EventId,
    EventKind, HelperEntry, InlineBlob, Message, ModelProfiles, ModelRef, MsgId, MsgStatus, Part,
    ProviderOpaque, RenderedMessage, RenderedView, Role, StopReason, SummaryId, SummaryRequest,
    TeamPost, TeamWhat, TransformNote, ViewMode, ViewPlan, build_view, input_budget,
    summary_prompt,
};
use ws_store::{BlobStore, Draft, FileEdit, NewMessage, Store, TeamNote};

/// Result of asking one backend for its models.
pub type ModelListResult =
    std::result::Result<Vec<ws_context::ModelInfo>, ws_context::BackendError>;

/// How often an in-progress reply is checkpointed.
const DRAFT_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

/// The waits before each retry of a dropped connection, a rate limit or a
/// provider's outage, for apps to pass to
/// [`Orchestrator::with_reconnect_waits`]: about two minutes in all, enough
/// for the network to come back after a laptop wakes.
pub const RECONNECT_WAITS: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

/// How long a provider has to say which models it offers.
const MODEL_LIST_WAIT: Duration = Duration::from_secs(20);

/// The context builder asks for at most one summary per turn. A second request
/// means the loop is not converging, which is a bug rather than a retry.
const MAX_SUMMARY_ROUNDS: usize = 1;

/// Model-then-tools rounds per user message. A model that keeps calling tools
/// past this is looping, and every round costs money. Sized for a skill like
/// Understand-Anything's /understand, which runs dozens of steps in one turn.
const MAX_TOOL_ROUNDS: usize = 80;

/// How many rounds are left when an agent is told so: time to finish what it
/// is on, then a last call.
const ROUNDS_LEFT_NOTED: [usize; 2] = [10, 3];

/// Tell an agent whose rounds run out, at the end of its latest tool result,
/// so it stops at a good place instead of in the middle of an edit.
fn note_rounds_left(results: &mut [Part], left: usize, then: &str) {
    if ROUNDS_LEFT_NOTED.contains(&left) {
        add_note(
            results,
            &format!(
                "{left} rounds of tool calls are left, then {then}. Start nothing new. Finish the change you are on, check that the code still works, and stop any program you started. Then say what is done and what is left."
            ),
        );
    }
}

/// Add a note from Workspace to the end of the latest tool result.
fn add_note(results: &mut [Part], note: &str) {
    if let Some(Part::ToolResult { content, .. }) = results.last_mut()
        && let Some(Part::Text { text }) = content.last_mut()
    {
        text.push_str(&format!("\n\n[Workspace: {note}]"));
    }
}

/// Cap on one tool result, in characters. A whole-file read can otherwise be
/// larger than the model's window, and a message is never split.
// shortcut: truncates instead of paging, upgrade if agents need whole large files.
const MAX_TOOL_OUTPUT_CHARS: usize = 60_000;

/// Model-then-tools rounds for one helper agent, for each task. One more reply
/// follows the last of them, for its report.
const MAX_AGENT_ROUNDS: usize = 50;

/// Helpers dispatched in one reply run side by side, at most this many at a
/// time (Understand-Anything asks for five).
const MAX_PARALLEL_AGENTS: usize = 6;

/// The lead's name in the team's messages.
const LEAD: &str = "lead";

/// The user's name in the team's messages.
const USER: &str = "you";

/// Appended to every helper's instructions.
const AGENT_NOTE: &str = "You are a helper agent dispatched by Workspace. Do the task with your tools, then reply with your final report as plain text; that reply is all the dispatcher sees. Change files only with write_file and edit_file, never through shell commands such as sed, so edits stay safe and undoable. Tools in your instructions may have other names here: Read is read_file, Write is write_file, Edit is edit_file, Grep is search_files, Glob and LS are list_dir, Bash is run_command.";

/// A file edit, ready to show: the diff, and whether it has been undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditView {
    pub call_id: String,
    pub path: String,
    pub diff: String,
    pub undone: bool,
}

/// A tool call the model asked for, assembled from its deltas.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingCall {
    call_id: String,
    name: String,
    args: String,
}

/// The id Workspace keeps a call under: the provider's own, made unique. Some
/// number calls from 0 in every chat or reply, or send no id, and edits,
/// approvals, results and workers' copies are all found by it.
fn unique_id(provider: &str) -> String {
    format!("{}~{provider}", ulid::Ulid::generate())
}

/// The provider's own id in one from [`unique_id`], which is what it must get
/// back. Chats from before have it as it is.
fn provider_id(id: &str) -> &str {
    match id.split_once('~') {
        Some((unique, provider)) if ulid::Ulid::from_string(unique).is_ok() => provider,
        _ => id,
    }
}

/// The largest place to cut `text` at that is no later than `at`.
fn boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The entries of a project outline that fit in `room` bytes.
fn first_entries(outline: &str, room: usize) -> &str {
    if outline.len() <= room {
        return outline;
    }
    let cut = &outline[..boundary(outline, room)];
    cut.rfind('\n').map_or(cut, |at| &cut[..at])
}

/// The lines of `text` that fit in `room` bytes, and what to do about the rest.
/// Its first line is line `from` of the file.
fn first_lines(text: &str, room: usize, from: usize) -> String {
    let mut end = boundary(text, room);
    if let Some(at) = text[..end].rfind('\n') {
        end = at + 1;
    }
    let (kept, left) = (text[..end].lines().count(), text[end..].lines().count());
    format!(
        "{}\n[cut here, {left} more lines follow: call read_file with from_line {} to go on]",
        text[..end].trim_end(),
        from.saturating_add(kept)
    )
}

/// The line a `read_file` call with these arguments starts at, by the same
/// reading of them as the tool's.
fn start_line(args_json: &str) -> usize {
    let args: serde_json::Value = serde_json::from_str(args_json).unwrap_or_default();
    let asked = &args["from_line"];
    let asked = asked
        .as_u64()
        .or_else(|| asked.as_str()?.trim().parse().ok());
    asked.map_or(1, |n| usize::try_from(n).unwrap_or(usize::MAX).max(1))
}

/// The start and the end of `text`, in `room` bytes.
fn both_ends(text: &str, room: usize) -> String {
    let start = boundary(text, room / 2);
    let end = boundary(text, text.len() - room / 2);
    let left = end - start;
    format!(
        "{}\n[… {left} bytes left out …]\n{}",
        &text[..start],
        &text[end..]
    )
}

/// Told to a model with little room. Small ones otherwise say what they are
/// about to do, and stop there.
const SMALL_NOTE: &str = "You work on the user's project with your tools. When something needs doing, do not announce it: call the tool right away. Read a file, and the test that fails, before you change it. Keep calling tools until the work is done and checked, and only then reply, in a few words. For a plain question or a chat, just answer.";

const DROPPED: &str = "[output dropped to fit the context window]";

/// Tell the UI what a helper just did, and keep it for the saved log.
async fn step(
    events: &mpsc::Sender<TurnEvent>,
    dispatch: &PendingCall,
    agent: &str,
    log: &mut Vec<HelperEntry>,
    entry: HelperEntry,
) {
    let _ = events
        .send(TurnEvent::HelperStep {
            dispatch: dispatch.call_id.clone(),
            agent: agent.to_owned(),
            entry: entry.clone(),
        })
        .await;
    log.push(entry);
}

fn model_name(m: &ModelRef) -> String {
    format!("{}/{}", m.backend, m.model_id)
}

/// A tool's output as the helper log keeps it: the full text went to the
/// helper, but a whole file read would bloat every saved conversation.
fn clip(text: &str) -> String {
    const KEEP: usize = 4_000;
    match text.char_indices().nth(KEEP) {
        Some((at, _)) => format!(
            "{}\n… ({} more characters)",
            &text[..at],
            text[at..].chars().count()
        ),
        None => text.to_owned(),
    }
}

/// Cut messages that are over `budget` tokens down to three quarters of it, by
/// replacing the oldest tool results with a note. Well under, so it happens
/// now and then: each cut changes the start of the prompt, and the provider's
/// cache of it is lost. The newest message is never touched, since the model
/// is about to read it.
// shortcut: only results are cut, so a turn that writes more than the window into files still outgrows it; cut old calls' arguments too if that shows up.
fn trim_history<'a>(
    messages: impl Iterator<Item = &'a mut Vec<Part>>,
    budget: u32,
    counter: &dyn ws_context::TokenCounter,
) {
    let count = |t: &str| counter.count_text(t);
    let size = |p: &Part| match p {
        Part::Text { text } => count(text),
        Part::ToolCall { args_json, .. } => count(args_json),
        Part::ToolResult { content, .. } => {
            content.iter().filter_map(Part::as_text).map(count).sum()
        }
        _ => 0,
    };
    let target = budget / 4 * 3;
    let mut total = 0u32;
    let mut older: Vec<&mut Vec<Part>> = Vec::new();
    // Message by message, as the turn grew: a turn read again from the store
    // at each step is then cut in the same places as the step before.
    for newest in messages {
        total = total.saturating_add(newest.iter().map(size).sum());
        if total > budget {
            for part in older.iter_mut().flat_map(|m| m.iter_mut()) {
                if total <= target {
                    break;
                }
                let was = size(part);
                if let Part::ToolResult { content, .. } = part {
                    *content = vec![Part::text(DROPPED)];
                    total = (total - was.min(total)) + count(DROPPED);
                }
            }
        }
        older.push(newest);
    }
}

/// Whether [`trim_history`] cut something out of this message.
fn was_trimmed(m: &Message) -> bool {
    m.parts.iter().any(|p| match p {
        Part::ToolResult { content, .. } => {
            matches!(&content[..], [Part::Text { text }] if text == DROPPED)
        }
        _ => false,
    })
}

/// Start a reply, and give up on it if the model goes silent: a provider can
/// keep a dead request's connection open for as long as it is waited on. Stop
/// ends the wait too, as a cancelled reply with nothing in it.
async fn start_reply(
    backend: &dyn ChatBackend,
    request: BackendRequest,
    cancel: &CancellationToken,
) -> std::result::Result<futures_util::stream::BoxStream<'static, BackendEvent>, BackendError> {
    use futures_util::StreamExt as _;
    let quiet_limit = backend.quiet_limit();
    let silent = BackendError::Silent {
        backend: backend.id(),
        minutes: quiet_limit.unwrap_or_default().as_secs() / 60,
    };
    let too_long = async {
        match quiet_limit {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    let stream = tokio::select! {
        started = backend.stream(request, cancel.clone()) => started?,
        () = too_long => return Err(silent),
        () = cancel.cancelled() => {
            let stop_reason = StopReason::Cancelled;
            let stopped = BackendEvent::Done { stop_reason };
            return Ok(futures_util::stream::iter([stopped]).boxed());
        }
    };
    let Some(limit) = quiet_limit else {
        return Ok(stream);
    };
    Ok(futures_util::stream::unfold(Some(stream), move |stream| {
        let silent = silent.clone();
        async move {
            let mut stream = stream?;
            match tokio::time::timeout(limit, stream.next()).await {
                Ok(event) => event.map(|e| (e, Some(stream))),
                // Dropping the stream closes the connection.
                Err(_) => Some((BackendEvent::Error(silent), None)),
            }
        }
    })
    .boxed())
}

/// A reply's tokens: in, out, and what they are made of.
type Used = (u32, u32, ws_context::UsageDetails);

/// Send `request` and gather the reply's text; the error is the backend's message.
async fn collect_text(
    backend: &dyn ChatBackend,
    request: BackendRequest,
    cancel: &CancellationToken,
) -> std::result::Result<(String, Option<Used>), String> {
    use futures_util::StreamExt as _;
    let mut stream = start_reply(backend, request, cancel)
        .await
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    let mut used = None;
    while let Some(event) = stream.next().await {
        match event {
            BackendEvent::TextDelta(t) => text.push_str(&t),
            BackendEvent::Usage {
                input_tokens,
                output_tokens,
                details,
            } => used = Some((input_tokens, output_tokens, details)),
            BackendEvent::Error(e) => return Err(e.to_string()),
            BackendEvent::Done { .. } => break,
            _ => {}
        }
    }
    Ok((text, used))
}

pub struct Orchestrator {
    /// `rusqlite::Connection` is `Send` but not `Sync`, so access is
    /// serialised. Every lock is held for one synchronous statement and never
    /// across an await.
    store: Arc<Mutex<Store>>,
    blobs: Arc<BlobStore>,
    backends: HashMap<BackendId, Arc<dyn ChatBackend>>,
    profiles: Arc<ProfileTable>,
    cfg: ContextConfig,
    draft_interval: Duration,
    tools: Option<Arc<dyn ToolHost>>,
    /// Tools offered only to a team, lead and workers: Reverse Engineer Anything.
    team_tools: Option<Arc<dyn ToolHost>>,
    /// Helpers the model may dispatch, offered as `dispatch_agent`.
    agents: Option<Arc<Agents>>,
    /// Calls waiting on the user, by call id. Resolved by `resolve_approval`.
    approvals: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    /// One lock per edited file, held from the before-snapshot to the
    /// after-snapshot, so agents running side by side cannot interleave edits
    /// to one file or get each other's changes in their diffs.
    // shortcut: entries are never pruned, upgrade if a session touches millions of paths.
    file_locks: Mutex<HashMap<std::path::PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    /// What helpers running side by side say to one another.
    channel: Channel,
    /// Models a helper switches to, in order, when its own fails. Never used
    /// for the main turn.
    worker_fallbacks: std::sync::RwLock<Vec<ModelRef>>,
    /// What helpers start on, unless their agent names a model; none: the chat's.
    worker_model: std::sync::RwLock<Option<ModelRef>>,
    /// What each team role starts on, ahead of `worker_model`.
    role_models: std::sync::RwLock<std::collections::BTreeMap<String, ModelRef>>,
    /// A role's own fallbacks, used instead of `worker_fallbacks` when set.
    role_fallbacks: std::sync::RwLock<std::collections::BTreeMap<String, Vec<ModelRef>>>,
    /// How long to wait before each retry of a step whose connection dropped,
    /// as when the laptop sleeps mid-reply. Empty: never retry.
    reconnect_waits: Vec<Duration>,
    /// Conversations whose turn runs as a team, so the lead is offered
    /// wait_for_team and post_message.
    team_convs: Mutex<HashSet<ConvId>>,
    /// Routine calls that run without asking, as the user set them.
    rules: std::sync::RwLock<ApprovalRules>,
    /// The lead's questions waiting on the user, by call id.
    questions: Mutex<HashMap<String, oneshot::Sender<String>>>,
    /// What each team role's copy has done this run, by conversation and
    /// copy name, so a role picks up where it left off. Cleared when the run ends.
    memories: Mutex<HashMap<(ConvId, String), Vec<RenderedMessage>>>,
    /// Each team run's one copy of the project, shared by all its workers so
    /// each sees the others' changes. Sealed onto its branch when the run ends.
    team_copies: Mutex<HashMap<ConvId, Arc<Isolated>>>,
}

impl std::fmt::Debug for Orchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Orchestrator")
            .field("backends", &self.backends.keys().collect::<Vec<_>>())
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl Orchestrator {
    #[must_use]
    pub fn new(
        store: Arc<Mutex<Store>>,
        blobs: Arc<BlobStore>,
        profiles: Arc<ProfileTable>,
    ) -> Self {
        Self {
            store,
            blobs,
            backends: HashMap::new(),
            profiles,
            cfg: ContextConfig::default(),
            draft_interval: DRAFT_CHECKPOINT_INTERVAL,
            tools: None,
            team_tools: None,
            agents: None,
            approvals: Mutex::new(HashMap::new()),
            file_locks: Mutex::new(HashMap::new()),
            channel: Channel::default(),
            worker_fallbacks: std::sync::RwLock::default(),
            worker_model: std::sync::RwLock::default(),
            role_models: std::sync::RwLock::default(),
            role_fallbacks: std::sync::RwLock::default(),
            reconnect_waits: Vec::new(),
            team_convs: Mutex::default(),
            rules: std::sync::RwLock::default(),
            questions: Mutex::default(),
            memories: Mutex::default(),
            team_copies: Mutex::default(),
        }
    }

    fn file_lock(&self, path: &std::path::Path) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .file_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Canonical when the file exists, so `A.rs` and `a.rs` share a lock on Windows.
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        locks.entry(key).or_default().clone()
    }

    #[must_use]
    pub fn with_tools(mut self, host: Arc<dyn ToolHost>) -> Self {
        self.tools = Some(host);
        self
    }

    /// Offer `host` in coordinated turns only, to the lead and its workers.
    #[must_use]
    pub fn with_team_tools(mut self, host: Arc<dyn ToolHost>) -> Self {
        self.team_tools = Some(host);
        self
    }

    /// The team-only tools, while a team is working in `conv`.
    fn team_host(&self, conv: ConvId) -> Option<&Arc<dyn ToolHost>> {
        let team = self.team_convs.lock().is_ok_and(|t| t.contains(&conv));
        self.team_tools.as_ref().filter(|_| team)
    }

    /// Offer `agents` to the model through `dispatch_agent`.
    #[must_use]
    pub fn with_agents(mut self, agents: Arc<Agents>) -> Self {
        self.agents = Some(agents);
        self
    }

    /// Answer a pending approval. Returns false if no call is waiting under
    /// that id (already answered, or the turn was cancelled).
    pub fn resolve_approval(&self, call_id: &str, approved: bool) -> bool {
        let tx = self
            .approvals
            .lock()
            .ok()
            .and_then(|mut m| m.remove(call_id));
        tx.is_some_and(|tx| tx.send(approved).is_ok())
    }

    /// Answer the lead's question `call_id`. Returns false if nothing is asking.
    pub fn answer_question(&self, call_id: &str, answer: String) -> bool {
        let tx = self
            .questions
            .lock()
            .ok()
            .and_then(|mut m| m.remove(call_id));
        tx.is_some_and(|tx| tx.send(answer).is_ok())
    }

    /// Set which routine calls run without asking.
    pub fn set_rules(&self, rules: ApprovalRules) {
        if let Ok(mut r) = self.rules.write() {
            *r = rules;
        }
    }

    /// Tell the team working in `conv` something; the lead and every worker
    /// read it at their next step. Returns the saved team line's id and time.
    ///
    /// # Errors
    /// No team is working in `conv`, or the line could not be saved.
    pub fn user_note(&self, conv: ConvId, text: &str) -> Result<(String, chrono::DateTime<Utc>)> {
        let working = self.team_convs.lock().is_ok_and(|t| t.contains(&conv));
        if !working {
            return Err(CoreError::ToolLoop(
                "no team is working in this chat".to_owned(),
            ));
        }
        let text: String = text.trim().chars().take(MAX_NOTE_CHARS).collect();
        self.post_note(
            conv,
            Note {
                from: USER.to_owned(),
                to: None,
                text: text.clone(),
            },
        );
        let kind = EventKind::Team(TeamPost {
            what: TeamWhat::Note,
            from: USER.to_owned(),
            dispatch: String::new(),
            to: None,
            text,
        });
        let id = self.with_store(|s| Ok(s.record_event(conv, None, &kind)?))?;
        Ok((id.to_string(), Utc::now()))
    }

    /// Tools are offered only when there is a host and the target's backend
    /// can carry them; otherwise tool history is flattened to text.
    /// Set the models a helper falls back to, in order, when its model fails
    /// (after the provider's own retries). The main turn never falls back.
    pub fn set_worker_fallbacks(&self, models: Vec<ModelRef>) {
        if let Ok(mut f) = self.worker_fallbacks.write() {
            *f = models;
        }
    }

    /// Set the model helpers start on, so a large model can lead and smaller
    /// ones do the parts. None: they use the chat's model.
    pub fn set_worker_model(&self, model: Option<ModelRef>) {
        if let Ok(mut m) = self.worker_model.write() {
            *m = model;
        }
    }

    /// Set the model each team role starts on; a role left out uses the
    /// worker model.
    pub fn set_role_models(&self, models: std::collections::BTreeMap<String, ModelRef>) {
        if let Ok(mut m) = self.role_models.write() {
            *m = models;
        }
    }

    /// Each role's own fallbacks; a role left out (or with none) uses the
    /// shared list.
    pub fn set_role_fallbacks(&self, fallbacks: std::collections::BTreeMap<String, Vec<ModelRef>>) {
        if let Ok(mut f) = self.role_fallbacks.write() {
            *f = fallbacks;
        }
    }

    /// The first model in `models` a helper can work with: one whose backend
    /// is here and can work in a team. Those it skips are dropped.
    fn next_worker_model(
        &self,
        models: &mut VecDeque<ModelRef>,
    ) -> Option<(ModelRef, Arc<dyn ChatBackend>)> {
        while let Some(m) = models.pop_front() {
            if self.teams_enabled(&m)
                && let Ok(b) = self.backend(&m.backend)
            {
                return Some((m, b));
            }
        }
        None
    }

    pub fn tools_enabled(&self, target: &ModelRef) -> bool {
        self.tools.is_some()
            && self
                .backends
                .get(&target.backend)
                .is_some_and(|b| b.supports_tools(target))
    }

    /// Whether `target` can lead a team, or work in one.
    pub fn teams_enabled(&self, target: &ModelRef) -> bool {
        self.tools_enabled(target)
            && self
                .backends
                .get(&target.backend)
                .is_some_and(|b| b.supports_teams(target))
    }

    /// Whether `target` uses tools with little room for them.
    fn is_small(&self, target: &ModelRef) -> bool {
        self.tools_enabled(target) && !self.teams_enabled(target)
    }

    /// The tools `target` is offered in a chat.
    fn tool_specs(&self, target: &ModelRef, team: bool) -> Vec<ws_context::ToolSpec> {
        let Some(host) = self.tools.as_ref().filter(|_| self.tools_enabled(target)) else {
            return Vec::new();
        };
        if self.is_small(target) {
            return host.core_specs();
        }
        let mut specs = host.specs();
        if let Some(kit) = self.team_tools.as_ref().filter(|_| team) {
            specs.extend(kit.specs());
        }
        if let Some(agents) = self.agents.as_ref().filter(|a| !a.is_empty()) {
            specs.push(if team {
                crate::agents::team_spec()
            } else {
                agents.spec()
            });
            if team {
                specs.push(wait_spec());
                specs.push(lead_post_spec());
                specs.push(ask_spec());
                specs.extend(board_specs());
            }
        }
        specs
    }

    /// Cut what tools gave to what a small model can take in one go. Of what
    /// `reads` read, the start: the model can go on from there. Of the rest the
    /// end too, which is where a build says what went wrong.
    /// `reads` gives the line each `read_file` call started at.
    fn fit_results(&self, conv: ConvId, results: &mut [Part], reads: &HashMap<String, usize>) {
        let Ok(Some(c)) = self.with_store(|s| Ok(s.get_conversation(conv)?)) else {
            return;
        };
        if !self.is_small(&c.current_model) {
            return;
        }
        // An eighth of the window for all of them, at about three characters a
        // token: the newest results are never dropped to make room.
        let window = self.profiles.capabilities(&c.current_model).context_window as usize;
        let room = window * 3 / 8 / results.len().max(1);
        for part in results {
            if let Part::ToolResult {
                call_id, content, ..
            } = part
            {
                for part in content {
                    if let Part::Text { text } = part
                        && text.len() > room
                    {
                        *text = if let Some(from) = reads.get(call_id) {
                            first_lines(text, room, *from)
                        } else {
                            both_ends(text, room)
                        };
                    }
                }
            }
        }
    }

    /// Override how often an in-progress reply is checkpointed. Exists so
    /// tests can prove the checkpoint happens at all without waiting a second
    /// of wall time per assertion.
    #[must_use]
    pub fn with_draft_interval(mut self, interval: Duration) -> Self {
        self.draft_interval = interval;
        self
    }

    /// Retry a step whose connection dropped, waiting each of `waits` in turn.
    /// A sleeping laptop freezes the app mid-reply; on waking the network
    /// takes a few seconds to come back.
    #[must_use]
    pub fn with_reconnect_waits(mut self, waits: Vec<Duration>) -> Self {
        self.reconnect_waits = waits;
        self
    }

    #[must_use]
    pub fn with_backend(mut self, backend: Arc<dyn ChatBackend>) -> Self {
        self.backends.insert(backend.id(), backend);
        self
    }

    #[must_use]
    pub fn with_config(mut self, cfg: ContextConfig) -> Self {
        self.cfg = cfg;
        self
    }

    #[must_use]
    pub fn profiles(&self) -> &Arc<ProfileTable> {
        &self.profiles
    }

    /// Every configured backend, in registration order.
    #[must_use]
    pub fn backend_ids(&self) -> Vec<BackendId> {
        let mut ids: Vec<BackendId> = self.backends.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Ask every backend for its models.
    ///
    /// Failures are returned per backend rather than aborting: one provider
    /// being unreachable or unconfigured must not empty the whole picker. They
    /// are asked side by side, and one that does not answer is given up on.
    pub async fn list_all_models(&self) -> Vec<(BackendId, ModelListResult)> {
        futures_util::future::join_all(self.backend_ids().into_iter().filter_map(|id| {
            let backend = self.backends.get(&id)?;
            Some(async move {
                let list = tokio::time::timeout(MODEL_LIST_WAIT, backend.list_models())
                    .await
                    .unwrap_or_else(|_| {
                        Err(BackendError::Transport {
                            backend: id.clone(),
                            message: "no model list in time".to_owned(),
                        })
                    });
                (id, list)
            })
        }))
        .await
    }

    fn backend(&self, id: &BackendId) -> Result<Arc<dyn ChatBackend>> {
        self.backends
            .get(id)
            .cloned()
            .ok_or_else(|| CoreError::UnknownBackend(id.clone()))
    }

    /// Run one synchronous store operation. Never call with a future inside.
    fn with_store<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        // A poisoned lock means another thread panicked mid-statement. The
        // connection itself is still usable, so recover rather than cascade.
        let guard = self.store.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    // ---- conversation lifecycle ----------------------------------------

    /// # Errors
    /// Fails on any database error.
    pub fn create_conversation(&self, title: &str, model: ModelRef) -> Result<ConvId> {
        let conv = Conversation {
            id: ConvId::new(),
            title: title.to_owned(),
            system_prompt: None,
            active_leaf_id: None,
            current_model: model,
            created_at: Utc::now(),
        };
        let id = conv.id;
        self.with_store(|s| Ok(s.create_conversation(&conv)?))?;
        Ok(id)
    }

    /// Append a user message and make it the visible leaf.
    ///
    /// # Errors
    /// Fails if the conversation does not exist, or on any database error.
    pub fn append_user_message(&self, conv: ConvId, parts: Vec<Part>) -> Result<MsgId> {
        let parent = self.with_store(|s| {
            let c = s
                .get_conversation(conv)?
                .ok_or_else(|| CoreError::ConversationNotFound(conv.to_string()))?;
            Ok(c.active_leaf_id)
        })?;
        self.insert(
            conv,
            parent,
            Role::User,
            None,
            parts,
            MsgStatus::Complete,
            None,
        )
    }

    /// Record a model switch and point the conversation at the new model.
    ///
    /// The switch is an event, not a message: it is rendered inline by the UI
    /// and never sent to a model.
    ///
    /// # Errors
    /// Fails if the conversation does not exist, or on any database error.
    pub fn switch_model(&self, conv: ConvId, to: ModelRef) -> Result<()> {
        self.with_store(|s| {
            let c = s
                .get_conversation(conv)?
                .ok_or_else(|| CoreError::ConversationNotFound(conv.to_string()))?;
            if c.current_model == to {
                return Ok(());
            }
            s.record_event(
                conv,
                c.active_leaf_id,
                &EventKind::ModelSwitch {
                    from: c.current_model.clone(),
                    to: to.clone(),
                },
            )?;
            s.set_current_model(conv, &to)?;
            Ok(())
        })
    }

    /// Prepare a regeneration: move the visible leaf back to the parent of
    /// `message`, so the next turn creates a sibling rather than an overwrite.
    ///
    /// # Errors
    /// Fails if the message does not exist, or on any database error.
    pub fn prepare_regenerate(&self, conv: ConvId, message: MsgId) -> Result<()> {
        self.with_store(|s| {
            let m = s
                .get_message(message)?
                .ok_or_else(|| CoreError::ConversationNotFound(message.to_string()))?;
            s.set_active_leaf(conv, m.parent_id)?;
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &self,
        conv: ConvId,
        parent: Option<MsgId>,
        role: Role,
        author: Option<ModelRef>,
        parts: Vec<Part>,
        status: MsgStatus,
        raw: Option<serde_json::Value>,
    ) -> Result<MsgId> {
        let id = MsgId::new();
        let message = Message {
            id,
            conversation_id: conv,
            parent_id: parent,
            role,
            author_model: author,
            parts,
            created_at: Utc::now(),
            status,
        };
        self.with_store(|s| {
            s.insert_message(&NewMessage {
                message,
                raw_provider_payload: raw,
            })?;
            s.set_active_leaf(conv, Some(id))?;
            Ok(())
        })?;
        Ok(id)
    }

    // ---- building the request ------------------------------------------

    /// Resolve the view into a request: images inlined, replayable payloads
    /// attached.
    fn assemble_request(
        &self,
        target: &ModelRef,
        view: &ContextView,
        mut rendered: RenderedView,
        max_output: u32,
        team: bool,
    ) -> Result<BackendRequest> {
        answer_open_calls(&mut rendered.messages);
        for part in rendered.messages.iter_mut().flat_map(|m| &mut m.parts) {
            if let Part::ToolCall { call_id, .. } | Part::ToolResult { call_id, .. } = part {
                *call_id = provider_id(call_id).to_owned();
            }
        }
        let mut blobs = BTreeMap::new();
        for part in rendered.messages.iter().flat_map(|m| &m.parts) {
            if let Part::Image { blob, mime, .. } = part {
                match self.blobs.get(blob.as_str()) {
                    Ok(bytes) => {
                        blobs.insert(
                            blob.clone(),
                            InlineBlob {
                                mime: mime.clone(),
                                bytes,
                            },
                        );
                    }
                    // The adapter turns an unresolved image into a visible
                    // note, so a corrupt blob degrades the question rather
                    // than failing the whole turn.
                    Err(e) => tracing::warn!(%blob, error = %e, "could not read image blob"),
                }
            }
        }

        // Raw payloads are replayed only for a Full view of
        // the same model. The context builder already decided that; this only
        // fetches what it approved.
        let mut raw_payloads = BTreeMap::new();
        if view.mode == ViewMode::Full {
            self.with_store(|s| {
                for msg_id in &view.verbatim_messages {
                    let Some(msg) = s.get_message(*msg_id)? else {
                        continue;
                    };
                    if msg.role != Role::Assistant || msg.author_model.as_ref() != Some(target) {
                        continue;
                    }
                    if let Some(raw) = s.get_raw_payload(*msg_id)? {
                        raw_payloads.insert(*msg_id, raw);
                    }
                }
                Ok(())
            })?;
        }

        Ok(BackendRequest {
            model: target.clone(),
            view: rendered,
            max_output_tokens: max_output,
            thinking: self.profiles.thinking(target),
            raw_payloads,
            blobs,
            tools: self.tool_specs(target, team),
        })
    }

    /// Build the view, producing a summary first if history does not fit.
    async fn prepare_view(
        &self,
        conv: ConvId,
        target: &ModelRef,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        context: Option<&str>,
    ) -> Result<(ContextView, RenderedView)> {
        let mut caps = self.profiles.capabilities(target);
        caps.tools = self.tools_enabled(target);
        let full_window = caps.context_window;
        // Ask the backend how it counts. The local engine counts exactly;
        // API backends fall back to the estimate.
        let counter = self.backend(&target.backend)?.token_counter(target);
        // The tools go with every request, and take their part of the window.
        let team = self.team_convs.lock().is_ok_and(|t| t.contains(&conv));
        let tools = serde_json::to_string(&self.tool_specs(target, team)).unwrap_or_default();
        caps.context_window = full_window.saturating_sub(counter.count_text(&tools));
        let context = if self.is_small(target) {
            // About a sixteenth of the window.
            let outline = context.map(|c| first_entries(c, full_window as usize / 6));
            Some(format!("{SMALL_NOTE}\n\n{}", outline.unwrap_or_default()))
        } else {
            context.map(str::to_owned)
        };
        let outgoing = self.with_store(|s| Ok(s.outgoing_model(conv)?))?;

        for round in 0..=MAX_SUMMARY_ROUNDS {
            let (mut path, summaries, system) = self.with_store(|s| {
                let c = s
                    .get_conversation(conv)?
                    .ok_or_else(|| CoreError::ConversationNotFound(conv.to_string()))?;
                Ok((
                    s.load_active_path(conv)?,
                    s.list_summaries(conv)?,
                    c.system_prompt,
                ))
            })?;
            if path.is_empty() {
                return Err(CoreError::EmptyConversation);
            }
            // Through the view builder, so the budget counts it.
            let system = match (system, &context) {
                (Some(s), Some(c)) => Some(format!("{s}\n\n{c}")),
                (s, c) => s.or_else(|| c.clone()),
            };
            // The view builder keeps all since the latest user message, which
            // in a long turn is more than the model takes.
            let system_tokens = system.as_deref().map_or(0, |s| counter.count_text(s));
            if let Some(available) = input_budget(&caps, system_tokens, &self.cfg)
                && let Some(turn) = path.iter().rposition(|m| m.role == Role::User)
            {
                let parts = path[turn..].iter_mut().map(|m| &mut m.parts);
                let budget = self.cfg.compaction_trigger(available);
                trim_history(parts, budget, counter.as_ref());
            }

            let plan = build_view(BuildViewParams {
                path: &path,
                system_prompt: system.as_deref(),
                target,
                caps: &caps,
                summaries: &summaries,
                counter: counter.as_ref(),
                cfg: &self.cfg,
                outgoing: outgoing.as_ref(),
            })?;

            match plan {
                ViewPlan::Ready(mut built) => {
                    let trimmed = path.iter().filter(|m| was_trimmed(m));
                    let notes = trimmed.map(|m| TransformNote::ToolOutputDropped { message: m.id });
                    built.view.transformations.extend(notes);
                    return Ok((built.view, built.rendered));
                }
                ViewPlan::NeedsSummary(req) if round < MAX_SUMMARY_ROUNDS => {
                    let _ = events
                        .send(TurnEvent::Summarising {
                            writer: req.suggested_writer.clone(),
                            covering: u32::try_from(req.covering.len()).unwrap_or(u32::MAX),
                        })
                        .await;
                    let summary = self.write_summary(conv, &req, &path, cancel).await?;
                    self.with_store(|s| Ok(s.save_summary(&summary)?))?;
                }
                ViewPlan::NeedsSummary(_) => return Err(CoreError::SummaryLoopDidNotConverge),
            }
        }
        Err(CoreError::SummaryLoopDidNotConverge)
    }

    /// One question, one answer, outside any conversation: nothing is stored.
    /// For app features that need a model's help with a single task, such as
    /// turning a description into a blueprint part.
    ///
    /// # Errors
    /// Fails if the backend is unknown, the request fails, or the reply is empty.
    pub async fn complete(
        &self,
        model: &ModelRef,
        system: String,
        prompt: String,
        max_output_tokens: u32,
        cancel: &CancellationToken,
    ) -> std::result::Result<String, String> {
        let backend = self.backend(&model.backend).map_err(|e| e.to_string())?;
        let request = BackendRequest {
            model: model.clone(),
            view: RenderedView {
                system: Some(system),
                messages: vec![RenderedMessage {
                    source_id: MsgId::new(),
                    role: Role::User,
                    parts: vec![Part::text(prompt)],
                }],
            },
            max_output_tokens,
            thinking: ws_context::ThinkingMode::Off,
            raw_payloads: BTreeMap::new(),
            blobs: BTreeMap::new(),
            tools: Vec::new(),
        };
        let (text, used) = collect_text(backend.as_ref(), request, cancel).await?;
        self.spent(None, "", "", model, used);
        if text.trim().is_empty() {
            return Err(format!("{model} returned nothing"));
        }
        Ok(text)
    }

    /// Keep what a reply used, for the cost tracker. Returns whether there is
    /// anything new to show. Failing to is not worth failing a turn over.
    fn spent(
        &self,
        conversation: Option<ConvId>,
        worker: &str,
        dispatch: &str,
        model: &ModelRef,
        used: Option<Used>,
    ) -> bool {
        let Some((input_tokens, output_tokens, details)) = used else {
            return false;
        };
        let spent = ws_store::Spent {
            conversation,
            worker,
            dispatch,
            model,
            input_tokens,
            output_tokens,
            details,
        };
        self.with_store(|s| Ok(s.record_usage(&spent)?))
            .inspect_err(|e| tracing::warn!(error = %e, "could not keep a reply's usage"))
            .is_ok()
    }

    /// Ask a model to summarise the evicted prefix.
    async fn write_summary(
        &self,
        conv: ConvId,
        req: &SummaryRequest,
        path: &[Message],
        cancel: &CancellationToken,
    ) -> Result<ContextSummary> {
        let writer = req.suggested_writer.clone();
        let backend = self.backend(&writer.backend)?;

        // The excerpt goes in as one user message: the summariser is being
        // asked about a transcript, not continuing it.
        let transcript = path[req.covering.clone()]
            .iter()
            .map(|m| format!("{:?}: {}", m.role, m.text_content()))
            .collect::<Vec<_>>()
            .join("\n\n");

        let request = BackendRequest {
            model: writer.clone(),
            view: RenderedView {
                system: Some(summary_prompt(req.budget_tokens)),
                messages: vec![RenderedMessage {
                    source_id: path[req.covering.start].id,
                    role: Role::User,
                    parts: vec![Part::text(transcript)],
                }],
            },
            // Give the summariser headroom over its budget; the context
            // builder rejects an overrun rather than trusting this.
            max_output_tokens: req.budget_tokens.saturating_mul(2).max(512),
            thinking: ws_context::ThinkingMode::Off,
            raw_payloads: BTreeMap::new(),
            blobs: BTreeMap::new(),
            tools: Vec::new(),
        };

        let (text, used) = collect_text(backend.as_ref(), request, cancel)
            .await
            .map_err(|message| CoreError::SummaryFailed {
                model: writer.clone(),
                message,
            })?;
        self.spent(Some(conv), "", "", &writer, used);

        if text.trim().is_empty() {
            return Err(CoreError::SummaryFailed {
                model: writer,
                message: "the summariser returned nothing".to_owned(),
            });
        }

        let leaf = path.last().map_or(req.covers_to, |m| m.id);
        Ok(ContextSummary {
            id: SummaryId::new(),
            conversation_id: conv,
            branch_leaf_at_creation: leaf,
            covers_from: req.covers_from,
            covers_to: req.covers_to,
            token_estimate: {
                use ws_context::TokenCounter as _;
                ByteEstimateCounter.count_text(&text)
            },
            text,
            written_by: writer,
            prompt_version: ws_context::SUMMARY_PROMPT_VERSION,
            created_at: Utc::now(),
        })
    }

    // ---- running the turn ----------------------------------------------

    /// Generate one reply, streaming progress to `events` and persisting the
    /// result exactly once.
    ///
    /// # Errors
    /// Fails only if the turn could not be started at all. Anything that goes
    /// wrong once generation has begun is persisted as a `Failed` message and
    /// reported through `events`.
    pub async fn run_turn(
        &self,
        conv: ConvId,
        events: mpsc::Sender<TurnEvent>,
        cancel: CancellationToken,
    ) -> Result<MsgId> {
        // A message sent with Coordinate on, or a reply to it regenerated.
        if self.coordinated(conv) {
            return Box::pin(self.run_team_turn(conv, events, cancel)).await;
        }
        self.turn_loop(conv, &events, &cancel, None).await
    }

    /// Whether the latest user message carries the coordinator's instructions.
    fn coordinated(&self, conv: ConvId) -> bool {
        let model = self.with_store(|s| Ok(s.get_conversation(conv)?));
        let model = model.ok().flatten().map(|c| c.current_model);
        if model.is_some_and(|m| self.is_small(&m)) {
            return false;
        }
        self.with_store(|s| Ok(s.load_active_path(conv)?))
            .ok()
            .and_then(|path| {
                let user = path.into_iter().rev().find(|m| m.role == Role::User)?;
                let first = user.parts.first()?.as_text()?.to_owned();
                Some(
                    crate::skills::unwrap_envelope(&first)
                        .is_some_and(|(name, _)| name == "coordinate"),
                )
            })
            .unwrap_or(false)
    }

    /// A coordinated turn: the lead's workers run in the background while it
    /// goes on, it hears from them with `wait_for_team` and writes to them
    /// with `post_message`. Returns once the lead is done and every worker has
    /// reported, so a lead that finishes early leaves no work cut off.
    ///
    /// # Errors
    /// As [`Orchestrator::run_turn`].
    pub async fn run_team_turn(
        &self,
        conv: ConvId,
        events: mpsc::Sender<TurnEvent>,
        cancel: CancellationToken,
    ) -> Result<MsgId> {
        let team = Team::new(&cancel);
        if let Ok(mut t) = self.team_convs.lock() {
            t.insert(conv);
        }
        self.restore_team_run(conv);
        if let Err(e) = self.with_store(|s| Ok(s.start_team_run(conv)?)) {
            tracing::warn!(error = %e, "could not keep the team run; it will not resume after a restart");
        }
        let lead = async {
            let result = self.turn_loop(conv, &events, &cancel, Some(&team)).await;
            team.close();
            result
        };
        let (result, ()) = tokio::join!(lead, team.drive());
        if let Ok(mut t) = self.team_convs.lock() {
            t.remove(&conv);
        }
        self.channel.clear(conv);
        if let Ok(mut m) = self.memories.lock() {
            m.retain(|(c, _), _| *c != conv);
        }
        let copy = self
            .team_copies
            .lock()
            .ok()
            .and_then(|mut c| c.remove(&conv));
        // Out of rounds: kept as a run cut off, for the user to resume or end.
        if matches!(result, Err(CoreError::OutOfRounds(_))) {
            return result;
        }
        if let Some(copy) = copy {
            if let Err(e) = (copy.seal)("Workspace team run") {
                tracing::warn!(error = %e, folder = %copy.folder, "could not save the team's work");
            }
        }
        if let Err(e) = self.with_store(|s| Ok(s.end_team_run(conv)?)) {
            tracing::warn!(error = %e, "could not forget the finished team run");
        }
        result
    }

    /// Chats whose team run was cut off, when Workspace closed or the lead ran
    /// out of rounds: kept, but with no team working now.
    #[must_use]
    pub fn interrupted_team_runs(&self) -> Vec<ConvId> {
        let working = self
            .team_convs
            .lock()
            .map(|t| t.clone())
            .unwrap_or_default();
        self.with_store(|s| Ok(s.team_runs()?))
            .unwrap_or_default()
            .into_iter()
            .filter(|c| !working.contains(c))
            .collect()
    }

    /// End a run Workspace closed on without resuming it: its copy is saved
    /// onto its branch, as a finished run's is, and the rest is forgotten.
    ///
    /// # Errors
    /// A team is working in `conv` now, or the database fails.
    pub fn end_team_run(&self, conv: ConvId) -> Result<()> {
        if self.team_convs.lock().is_ok_and(|t| t.contains(&conv)) {
            return Err(CoreError::ToolLoop("the team is still working".to_owned()));
        }
        let run = self.with_store(|s| Ok(s.load_team_run(conv)?))?;
        if let Some((id, base)) = run.and_then(|r| r.copy) {
            match self.tools.as_ref().and_then(|t| t.reopen(&id, &base)) {
                Some(Ok(copy)) => {
                    if let Err(e) = (copy.seal)("Workspace team run (stopped)") {
                        tracing::warn!(error = %e, folder = %copy.folder, "could not save the team's work");
                    }
                }
                Some(Err(e)) => tracing::warn!(error = %e, "could not reopen the team's copy"),
                None => {}
            }
        }
        self.with_store(|s| Ok(s.end_team_run(conv)?))
    }

    /// Put back what a run Workspace closed on had: its chat, each role's
    /// memory and its copy of the project. Nothing when there is no such run.
    fn restore_team_run(&self, conv: ConvId) {
        let Ok(Some(run)) = self.with_store(|s| Ok(s.load_team_run(conv)?)) else {
            return;
        };
        let notes = run
            .notes
            .into_iter()
            .map(|n| Note {
                from: n.sender,
                to: n.recipient,
                text: n.text,
            })
            .collect();
        self.channel.restore(conv, notes);
        if let Ok(mut m) = self.memories.lock() {
            for (copy, json) in run.memories {
                match memory_from_json(&json) {
                    Some(messages) => {
                        m.insert((conv, copy), messages);
                    }
                    None => tracing::warn!(
                        copy,
                        "a kept memory could not be read; that role starts afresh"
                    ),
                }
            }
        }
        if let Some((id, base)) = run.copy {
            match self.tools.as_ref().and_then(|t| t.reopen(&id, &base)) {
                Some(Ok(copy)) => {
                    if let Ok(mut c) = self.team_copies.lock() {
                        c.insert(conv, Arc::new(copy));
                    }
                }
                Some(Err(e)) => {
                    tracing::warn!(error = %e, "could not reopen the team's copy; the run starts a new one")
                }
                None => {}
            }
        }
    }

    /// Post to the team chat and keep the line for a resume. False once the
    /// sender has posted its share.
    fn post_note(&self, conv: ConvId, note: Note) -> bool {
        let kept = TeamNote {
            sender: note.from.clone(),
            recipient: note.to.clone(),
            text: note.text.chars().take(MAX_NOTE_CHARS).collect(),
        };
        if !self.channel.post(conv, note) {
            return false;
        }
        if let Err(e) = self.with_store(|s| Ok(s.add_team_note(conv, &kept)?)) {
            tracing::warn!(error = %e, "could not keep a team chat line");
        }
        true
    }

    /// Keep what role copy `copy` has done so far, for its next task and for a
    /// resume. Signed reasoning is left out: that task may run on another model.
    fn keep_memory(&self, conv: ConvId, copy: &str, messages: &[RenderedMessage]) {
        if let Ok(mut m) = self.memories.lock() {
            let mut kept = messages.to_vec();
            for m in &mut kept {
                m.parts.retain(|p| !matches!(p, Part::Opaque(_)));
            }
            m.insert((conv, copy.to_owned()), kept);
        }
        let json = memory_to_json(messages);
        if let Err(e) = self.with_store(|s| Ok(s.save_team_memory(conv, copy, &json)?)) {
            tracing::warn!(error = %e, copy, "could not keep a role's memory");
        }
    }

    /// Where a helper works: in a team run, the run's one copy, made for the
    /// first worker and shared by the rest; otherwise a copy of its own.
    /// The flag says whether it is shared.
    fn copy_for(
        &self,
        conv: ConvId,
        id: &str,
    ) -> Option<std::result::Result<(Arc<Isolated>, bool), String>> {
        let tools = self.tools.as_ref()?;
        if !self.team_convs.lock().is_ok_and(|t| t.contains(&conv)) {
            return tools.isolate(id).map(|r| r.map(|i| (Arc::new(i), false)));
        }
        // Held while git makes it, so workers starting together get one copy.
        let mut copies = self.team_copies.lock().ok()?;
        if let Some(copy) = copies.get(&conv) {
            return Some(Ok((copy.clone(), true)));
        }
        let copy_id = format!("team-{id}");
        Some(tools.isolate(&copy_id)?.map(|i| {
            if let Err(e) = self.with_store(|s| Ok(s.set_team_copy(conv, &copy_id, &i.base)?)) {
                tracing::warn!(error = %e, "could not keep the team's copy for a resume");
            }
            let i = Arc::new(i);
            copies.insert(conv, i.clone());
            (i, true)
        }))
    }

    /// Why a reply that ran into its limit stops where it does.
    fn cut_off(&self, target: &ModelRef) -> String {
        let limit = self.profiles.capabilities(target).max_output_tokens;
        format!(
            "the reply was cut off at its limit of {limit} tokens, so a file or command it was still writing was not saved or run. Ask it to go on in smaller steps, or raise Max output for this model in Settings"
        )
    }

    async fn turn_loop<'s>(
        &'s self,
        conv: ConvId,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        team: Option<&Team<'s>>,
    ) -> Result<MsgId> {
        let (events, cancel) = (events.clone(), cancel.clone());
        // Once per turn, so it stays the same across rounds and the provider's
        // prompt cache keeps working; find_symbol covers what changes meanwhile.
        let context = self.tools.as_ref().and_then(|t| t.context());
        for left in (0..MAX_TOOL_ROUNDS).rev() {
            let (reply, calls) = self
                .run_step(conv, &events, &cancel, context.as_deref())
                .await?;
            if calls.is_empty() {
                return Ok(reply);
            }
            // Every call gets a result, even after a cancel: a tool call with
            // no result is a request the provider rejects on the next turn.
            let reads = calls.iter().filter(|c| c.name == "read_file");
            let reads = reads.map(|c| (c.call_id.clone(), start_line(&c.args)));
            let reads: HashMap<String, usize> = reads.collect();
            let mut results = self.run_tools(conv, calls, &events, &cancel, team).await;
            self.fit_results(conv, &mut results, &reads);
            note_rounds_left(
                &mut results,
                left,
                "you are paused until the user lets you go on",
            );
            self.insert(
                conv,
                Some(reply),
                Role::Tool,
                None,
                results,
                MsgStatus::Complete,
                None,
            )?;
            if cancel.is_cancelled() {
                return Ok(reply);
            }
        }
        let _ = events
            .send(TurnEvent::Paused {
                rounds: MAX_TOOL_ROUNDS,
            })
            .await;
        Err(CoreError::OutOfRounds(MAX_TOOL_ROUNDS))
    }

    /// Run each requested tool, asking the user first where the host says to.
    async fn run_tools<'s>(
        &'s self,
        conv: ConvId,
        calls: Vec<PendingCall>,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        team: Option<&Team<'s>>,
    ) -> Vec<Part> {
        use futures_util::StreamExt as _;
        // A batch of helpers runs side by side; anything else runs in order,
        // since two edits to one file must not race.
        let helpers = calls.len() > 1 && calls.iter().all(|c| c.name == DISPATCH_AGENT);
        let outs: Vec<ToolOutput> = if let Some(team) = team {
            let mut outs = Vec::with_capacity(calls.len());
            for call in &calls {
                outs.push(match call.name.as_str() {
                    DISPATCH_AGENT => self.start_worker(conv, call, events, team),
                    WAIT_FOR_TEAM => self.wait_for_team(conv, team).await,
                    POST_MESSAGE => self.lead_post(conv, call, events).await,
                    ASK_USER => self.ask_user(conv, call, events, cancel).await,
                    _ => self.run_call(conv, call, events, cancel, None, None).await,
                });
            }
            outs
        } else if helpers {
            // Built up front: a closure inside the stream trips the borrow
            // checker's higher-ranked lifetimes once this future must be Send.
            let runs: Vec<_> = calls
                .iter()
                .map(|c| self.run_call(conv, c, events, cancel, None, None))
                .collect();
            futures_util::stream::iter(runs)
                .buffered(MAX_PARALLEL_AGENTS)
                .collect()
                .await
        } else {
            let mut outs = Vec::with_capacity(calls.len());
            for call in &calls {
                outs.push(self.run_call(conv, call, events, cancel, None, None).await);
            }
            outs
        };
        // Whatever the helpers said to one another is of no use to the next
        // batch. A team's workers outlive a batch: run_team_turn clears it.
        if team.is_none() {
            self.channel.clear(conv);
        }
        let mut parts = Vec::with_capacity(calls.len());
        for (call, out) in calls.into_iter().zip(outs) {
            let _ = events
                .send(TurnEvent::ToolResult {
                    call_id: call.call_id.clone(),
                    is_error: out.is_error,
                    text: out.text.clone(),
                })
                .await;
            parts.push(Part::ToolResult {
                call_id: call.call_id,
                content: vec![Part::text(out.text)],
                is_error: out.is_error,
            });
        }
        parts
    }

    /// Start a worker in the background for the lead, and say so at once.
    fn start_worker<'s>(
        &'s self,
        conv: ConvId,
        call: &PendingCall,
        events: &mpsc::Sender<TurnEvent>,
        team: &Team<'s>,
    ) -> ToolOutput {
        if team.cancel.is_cancelled() {
            return ToolOutput::error("cancelled by the user before it ran");
        }
        let mut args = serde_json::from_str::<serde_json::Value>(&call.args).unwrap_or_default();
        let asked = args["agent"].as_str().unwrap_or_default().to_owned();
        let running = team.running();
        if running.len() >= MAX_PARALLEL_AGENTS {
            return ToolOutput::error(format!(
                "{MAX_PARALLEL_AGENTS} workers are already running; call wait_for_team until one reports"
            ));
        }
        let busy = |name: &str| running.iter().any(|(_, a)| a == name);
        // A role runs as one of its copies, each with its own memory; any
        // other agent (one a skill names) runs as before.
        let agent = if let Some((role, copy)) = crate::agents::role_and_copy(&asked) {
            let free = match copy {
                Some(c) => Some(c).filter(|&c| !busy(&crate::agents::copy_name(role, c))),
                None => (1..=crate::agents::MAX_ROLE_COPIES)
                    .find(|&c| !busy(&crate::agents::copy_name(role, c))),
            };
            let Some(c) = free else {
                return ToolOutput::error(format!(
                    "{asked} is busy; call wait_for_team until it reports, or give the task to another copy or role"
                ));
            };
            let name = crate::agents::copy_name(role, c);
            args["agent"] = name.clone().into();
            args["role"] = role.into();
            name
        } else if self.agents.as_ref().and_then(|a| a.get(&asked)).is_some() {
            asked
        } else {
            return ToolOutput::error(format!("there is no agent called {asked}"));
        };
        let id = call.call_id.clone();
        let call = PendingCall {
            args: args.to_string(),
            ..call.clone()
        };
        let (events, cancel) = (events.clone(), team.cancel.clone());
        let name = agent.clone();
        team.start(
            id.clone(),
            agent.clone(),
            Box::pin(async move {
                let out = self.run_agent(conv, &call, &events, &cancel).await;
                Report {
                    dispatch: call.call_id,
                    agent: name,
                    text: out.text,
                    is_error: out.is_error,
                }
            }),
        );
        ToolOutput::ok(format!(
            "Started {agent} ({}). It works in the background while you go on: call wait_for_team for its messages and its report.",
            provider_id(&id)
        ))
    }

    /// What the team said and reported since the lead last asked, once
    /// something needs it or a while has passed.
    async fn wait_for_team(&self, conv: ConvId, team: &Team<'_>) -> ToolOutput {
        // Whatever the user says, and what workers address to the lead.
        let for_lead = |n: &Note| {
            n.from == USER
                || n.to.as_deref().is_some_and(|t| {
                    let t = t.to_lowercase();
                    t.contains(LEAD) || t.contains("coordinator")
                })
        };
        let cursor = *team
            .cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        team.settle(TEAM_WAIT, || {
            self.channel.any_since(conv, LEAD, cursor, for_lead)
        })
        .await;
        let notes = {
            let mut c = team
                .cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.channel.unread(conv, LEAD, &mut c)
        };
        let reports = team.take_reports();
        let running = team.running();

        let mut out = String::new();
        if notes.is_empty() && reports.is_empty() && !running.is_empty() {
            out.push_str("Nothing new yet. ");
        }
        if !notes.is_empty() {
            out.push_str("Messages:");
            for n in &notes {
                let to =
                    n.to.as_deref()
                        .map(|t| format!(" (to {t})"))
                        .unwrap_or_default();
                out.push_str(&format!("\n- from {}{to}: {}", shown(&n.from), n.text));
            }
            out.push_str("\n\n");
        }
        for r in &reports {
            let how = if r.is_error { "failed" } else { "reported" };
            out.push_str(&format!(
                "{} ({}) {how}:\n{}\n\n",
                r.agent,
                provider_id(&r.dispatch),
                r.text
            ));
        }
        if running.is_empty() {
            out.push_str("No one is working now.");
        } else {
            let names: Vec<String> = running
                .iter()
                .map(|(d, a)| format!("{a} ({})", provider_id(d)))
                .collect();
            out.push_str(&format!("Still working: {}.", names.join(", ")));
        }
        ToolOutput::ok(out)
    }

    /// The lead asking the user, waiting for the answer; workers go on meanwhile.
    async fn ask_user(
        &self,
        conv: ConvId,
        call: &PendingCall,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap_or_default();
        let Some(question) = args["question"].as_str().map(str::to_owned) else {
            return ToolOutput::error("ask_user needs \"question\"");
        };
        let post = |what, from: &str, text: &str| TeamPost {
            what,
            from: from.to_owned(),
            dispatch: String::new(),
            to: None,
            text: text.to_owned(),
        };
        let (tx, rx) = oneshot::channel();
        if let Ok(mut m) = self.questions.lock() {
            m.insert(call.call_id.clone(), tx);
        }
        self.team(conv, events, post(TeamWhat::Question, LEAD, &question))
            .await;
        let _ = events
            .send(TurnEvent::Question {
                call_id: call.call_id.clone(),
                text: question,
            })
            .await;
        let answer = tokio::select! {
            a = rx => a.ok(),
            () = cancel.cancelled() => None,
        };
        if let Ok(mut m) = self.questions.lock() {
            m.remove(&call.call_id);
        }
        match answer {
            Some(answer) => {
                self.team(conv, events, post(TeamWhat::Answer, USER, &answer))
                    .await;
                ToolOutput::ok(answer)
            }
            None => ToolOutput::error("cancelled by the user before answering"),
        }
    }

    /// The lead writing to its running workers.
    async fn lead_post(
        &self,
        conv: ConvId,
        call: &PendingCall,
        events: &mpsc::Sender<TurnEvent>,
    ) -> ToolOutput {
        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap_or_default();
        let Some(text) = args["text"].as_str() else {
            return ToolOutput::error("post_message needs \"text\"");
        };
        let to = args["to"].as_str().map(str::to_owned);
        let note = Note {
            from: LEAD.to_owned(),
            to: to.clone(),
            text: text.to_owned(),
        };
        if !self.post_note(conv, note) {
            return ToolOutput::error(format!(
                "you have already posted {MAX_POSTS_PER_HELPER} messages this turn"
            ));
        }
        self.team(
            conv,
            events,
            TeamPost {
                what: TeamWhat::Note,
                from: LEAD.to_owned(),
                dispatch: String::new(),
                to,
                text: text.chars().take(MAX_NOTE_CHARS).collect(),
            },
        )
        .await;
        ToolOutput::ok("sent")
    }

    /// Run one call. `helper` is the id of the dispatched agent making it, which
    /// may not dispatch agents of its own.
    async fn run_call(
        &self,
        conv: ConvId,
        call: &PendingCall,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        helper: Option<&str>,
        // A helper's own copy of the tools, working in its copy of the project.
        scope: Option<&Arc<dyn ToolHost>>,
    ) -> ToolOutput {
        let kit = self
            .team_host(conv)
            .filter(|k| k.specs().iter().any(|s| s.name == call.name));
        let Some(host) = kit.or(scope).or(self.tools.as_ref()) else {
            return ToolOutput::error("no tools are available");
        };
        if cancel.is_cancelled() {
            return ToolOutput::error("cancelled by the user before it ran");
        }
        if call.name == DISPATCH_AGENT {
            if helper.is_some() {
                return ToolOutput::error("a helper agent cannot dispatch helpers of its own");
            }
            // Boxed: a helper's own calls come back through run_call.
            return Box::pin(self.run_agent(conv, call, events, cancel)).await;
        }
        let args: serde_json::Value = match serde_json::from_str(&call.args) {
            Ok(v) => v,
            Err(e) => return ToolOutput::error(format!("the arguments were not valid JSON: {e}")),
        };
        if call.name == BOARD_READ || call.name == BOARD_WRITE {
            return self.board_call(conv, call, &args, helper, events).await;
        }
        if call.name == POST_MESSAGE {
            let (Some(from), Some(text)) = (helper, args["text"].as_str()) else {
                return ToolOutput::error("post_message is for helpers and needs \"text\"");
            };
            let to = args["to"].as_str().map(str::to_owned);
            let note = Note {
                from: from.to_owned(),
                to: to.clone(),
                text: text.to_owned(),
            };
            return if self.post_note(conv, note) {
                let (agent, dispatch) = sender(from);
                self.team(
                    conv,
                    events,
                    TeamPost {
                        what: TeamWhat::Note,
                        from: agent.to_owned(),
                        dispatch: dispatch.to_owned(),
                        to,
                        text: text.chars().take(MAX_NOTE_CHARS).collect(),
                    },
                )
                .await;
                ToolOutput::ok("sent")
            } else {
                ToolOutput::error(format!(
                    "you have already posted {MAX_POSTS_PER_HELPER} messages; finish your task and report"
                ))
            };
        }

        // A reading worker is refused anything else, even a tool it was not offered.
        if let Some(agent) = helper.map(|h| sender(h).0) {
            if crate::agents::reads_only(agent)
                && !crate::agents::reading_tool(host.as_ref(), &call.name)
            {
                return ToolOutput::error(format!(
                    "{agent} only reads, so it cannot use {}; report what should change instead",
                    call.name
                ));
            }
        }
        let allowed = self.rules.read().is_ok_and(|r| r.allows(&call.name, &args));
        if host.needs_approval_for(&call.name, &args) && !allowed {
            let (tx, rx) = oneshot::channel();
            if let Ok(mut m) = self.approvals.lock() {
                m.insert(call.call_id.clone(), tx);
            }
            let _ = events
                .send(TurnEvent::ApprovalRequired {
                    call_id: call.call_id.clone(),
                    name: call.name.clone(),
                    args: call.args.clone(),
                })
                .await;
            let approved = tokio::select! {
                answer = rx => answer.unwrap_or(false),
                () = cancel.cancelled() => false,
            };
            if let Ok(mut m) = self.approvals.lock() {
                m.remove(&call.call_id);
            }
            if !approved {
                return ToolOutput::error("the user declined to run this tool");
            }
        }

        // Snapshot the file it will edit, so the change can be shown and undone.
        // An unreadable file is skipped rather than recorded as "created".
        let target = host.file_for(&call.name, &args);
        let lock = target.as_deref().map(|p| self.file_lock(p));
        let _guard = match &lock {
            Some(l) => tokio::select! {
                g = l.lock() => Some(g),
                () = cancel.cancelled() => {
                    return ToolOutput::error("cancelled by the user before it ran");
                }
            },
            None => None,
        };
        let before = target
            .as_deref()
            .and_then(|p| crate::edits::snapshot(p).ok());

        let mut out = host.call_until(&call.name, args, cancel).await;

        // Recorded even when the tool reports an error: what matters is
        // whether the file changed.
        if let (Some(path), Some(before)) = (&target, before) {
            match crate::edits::snapshot(path) {
                Ok(after) if after != before => {
                    if let Err(e) = self.record_edit(conv, &call.call_id, path, &before, &after) {
                        tracing::warn!(error = %e, "could not record a file edit; it cannot be undone");
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "could not read a file after editing it"),
            }
        }
        // Files the host saw the call change (a script's edits): each its own
        // record, `call#1`, `call#2`, so each has its own Undo.
        // shortcut: these are not under file_lock, so two agents' scripts could interleave on one file; lock per path if teams script edits.
        for (n, change) in std::mem::take(&mut out.changes).into_iter().enumerate() {
            if change.before == change.after {
                continue;
            }
            let key = format!("{}#{}", call.call_id, n + 1);
            if let Err(e) =
                self.record_edit(conv, &key, &change.path, &change.before, &change.after)
            {
                tracing::warn!(error = %e, "could not record a file edit; it cannot be undone");
            }
        }
        if out.text.chars().count() > MAX_TOOL_OUTPUT_CHARS {
            out.text = out.text.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
            out.text.push_str("\n[output truncated]");
        }
        out
    }

    /// The team's shared board: `board_read` and `board_write`, for the lead
    /// (no `helper`) and its workers. A write shows in the team chat.
    async fn board_call(
        &self,
        conv: ConvId,
        call: &PendingCall,
        args: &serde_json::Value,
        helper: Option<&str>,
        events: &mpsc::Sender<TurnEvent>,
    ) -> ToolOutput {
        let board = match self.with_store(|s| Ok(s.team_board(conv)?)) {
            Ok(b) => b,
            Err(e) => return ToolOutput::error(format!("the board could not be read: {e}")),
        };
        let line = |e: &ws_store::BoardEntry| {
            format!(
                "{} (version {}, by {}): {}",
                e.key, e.version, e.author, e.value
            )
        };
        let missing = |key: &str| format!("{key} is not on the board; write it with version 0.");
        if call.name == BOARD_READ {
            let key = args["key"].as_str().map(str::trim);
            let shown: Vec<String> = board
                .iter()
                .filter(|e| key.is_none_or(|k| e.key == k))
                .map(line)
                .collect();
            return ToolOutput::ok(match key {
                _ if !shown.is_empty() => shown.join("\n"),
                Some(k) => missing(k),
                None => "The board is empty.".to_owned(),
            });
        }
        let (Some(key), Some(value), Some(version)) = (
            args["key"].as_str().map(str::trim),
            args["value"].as_str(),
            args["version"].as_i64(),
        ) else {
            return ToolOutput::error("board_write needs \"key\", \"value\" and \"version\"");
        };
        if key.is_empty() || key.chars().count() > MAX_BOARD_KEY_CHARS {
            return ToolOutput::error(format!("a key is 1 to {MAX_BOARD_KEY_CHARS} characters"));
        }
        if board.len() >= MAX_BOARD_KEYS && !board.iter().any(|e| e.key == key) {
            return ToolOutput::error(format!(
                "the board is full ({MAX_BOARD_KEYS} keys): update an entry instead"
            ));
        }
        let value: String = value.chars().take(MAX_NOTE_CHARS).collect();
        let (agent, dispatch) = helper.map_or((LEAD, ""), sender);
        match self.with_store(|s| Ok(s.write_team_board(conv, key, &value, agent, version)?)) {
            Ok(Some(now)) => {
                self.team(
                    conv,
                    events,
                    TeamPost {
                        what: TeamWhat::Board,
                        from: agent.to_owned(),
                        dispatch: dispatch.to_owned(),
                        to: Some(key.to_owned()),
                        text: value,
                    },
                )
                .await;
                ToolOutput::ok(format!("{key} is now at version {now}."))
            }
            // Changed since this call read the board, too: the next try says how.
            Ok(None) => ToolOutput::error(board.iter().find(|e| e.key == key).map_or_else(
                || missing(key),
                |e| {
                    format!(
                        "{key} changed since you read it, so nothing was written. It is now:\n{}\nMerge your change into it and write again with version {}.",
                        line(e),
                        e.version
                    )
                },
            )),
            Err(e) => ToolOutput::error(format!("the board could not be saved: {e}")),
        }
    }

    /// Save a line of the team chat and show it live. Saving can fail without
    /// losing the run: the line then shows only until the app reloads.
    async fn team(&self, conv: ConvId, events: &mpsc::Sender<TurnEvent>, post: TeamPost) {
        let kind = EventKind::Team(post.clone());
        let id = self
            .with_store(|s| Ok(s.record_event(conv, None, &kind)?))
            .inspect_err(|e| tracing::warn!(error = %e, "could not save a team message"))
            .unwrap_or_else(|_| EventId::new());
        let _ = events
            .send(TurnEvent::Team {
                id: id.to_string(),
                at: Utc::now(),
                post,
            })
            .await;
    }

    /// Run one helper agent to the end, in memory, and return its report.
    ///
    /// Its own tool calls go through `run_call`, so they ask for approval and
    /// record their file edits exactly as the main turn's do.
    /// Run a helper, then save what it did, however it ended, so the user can
    /// read its work after the turn.
    async fn run_agent(
        &self,
        conv: ConvId,
        call: &PendingCall,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        let mut log = Vec::new();
        let args = serde_json::from_str::<serde_json::Value>(&call.args).unwrap_or_default();
        let field = |k: &str| {
            args.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
        };
        let agent = field("agent").to_owned();
        self.team(
            conv,
            events,
            TeamPost {
                what: TeamWhat::Brief,
                from: "lead".to_owned(),
                dispatch: call.call_id.clone(),
                to: Some(agent.clone()),
                text: field("prompt").to_owned(),
            },
        )
        .await;

        let isolated = match self.copy_for(conv, &call.call_id) {
            Some(Ok((iso, shared))) => {
                step(
                    events,
                    call,
                    &agent,
                    &mut log,
                    HelperEntry::Isolated {
                        root: iso.root.clone(),
                        folder: iso.folder.clone(),
                        branch: iso.branch.clone(),
                        base: iso.base.clone(),
                    },
                )
                .await;
                Some((iso, shared))
            }
            Some(Err(e)) => {
                // Not fatal: it works in the project, as outside git.
                tracing::warn!(error = %e, "could not give a helper its own copy");
                None
            }
            None => None,
        };

        let mut out = self
            .run_agent_steps(
                conv,
                call,
                events,
                cancel,
                &mut log,
                isolated.as_ref().map(|(i, _)| &i.host),
            )
            .await;

        if let Some((iso, true)) = &isolated {
            out.text.push_str(&format!(
                "

[{agent} worked in the team's shared copy of the project. The team's changes go on branch {} when the run ends, not into the project's files until the user merges them.]",
                iso.branch
            ));
        } else if let Some((iso, false)) = &isolated {
            let summary = field("prompt").lines().next().unwrap_or_default();
            let summary: String = summary.chars().take(72).collect();
            match (iso.seal)(&format!("{agent}: {summary}")) {
                Ok(true) => out.text.push_str(&format!(
                    "

[{agent} worked in its own copy of the project. Its changes are on branch {}, not in the project's files until the user merges them.]",
                    iso.branch
                )),
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "could not save a helper's work");
                    out.text.push_str(&format!(
                        "

[{agent}'s work could not be saved on its branch {}: {e}. It is still in {}.]",
                        iso.branch, iso.folder
                    ));
                }
            }
        }

        self.team(
            conv,
            events,
            TeamPost {
                what: if out.is_error {
                    TeamWhat::Failed
                } else {
                    TeamWhat::Report
                },
                from: agent.clone(),
                dispatch: call.call_id.clone(),
                to: Some("lead".to_owned()),
                text: out.text.clone(),
            },
        )
        .await;

        if !log.is_empty() {
            let kind = EventKind::HelperLog {
                dispatch: call.call_id.clone(),
                agent,
                entries: log,
            };
            if let Err(e) = self.with_store(|s| Ok(s.record_event(conv, None, &kind)?)) {
                tracing::warn!(error = %e, "could not save a helper's log");
            }
        }
        out
    }

    async fn run_agent_steps(
        &self,
        conv: ConvId,
        call: &PendingCall,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        log: &mut Vec<HelperEntry>,
        scope: Option<&Arc<dyn ToolHost>>,
    ) -> ToolOutput {
        use futures_util::StreamExt as _;

        let args: serde_json::Value = serde_json::from_str(&call.args).unwrap_or_default();
        let field = |k: &str| args.get(k).and_then(serde_json::Value::as_str);
        let (Some(agent), Some(prompt)) = (field("agent"), field("prompt")) else {
            return ToolOutput::error("dispatch_agent needs \"agent\" and \"prompt\"");
        };
        // A team role's copy: `agent` names the copy, `role` its instructions.
        let role = field("role");
        let def = match role {
            Some(role) => crate::agents::role(role),
            None => self.agents.as_ref().and_then(|a| a.get(agent)).cloned(),
        };
        let Some(def) = def else {
            return ToolOutput::error(format!("there is no agent called {agent}"));
        };
        let chat = match self.with_store(|s| Ok(s.get_conversation(conv)?)) {
            Ok(Some(c)) => c.current_model,
            _ => return ToolOutput::error("the conversation is gone"),
        };
        // Its agent's own model, else its role's, else the worker model
        // setting, else the chat's.
        let first = def
            .model
            .clone()
            .or_else(|| {
                let models = self.role_models.read().ok()?;
                models.get(role?).cloned()
            })
            .or_else(|| self.worker_model.read().ok().and_then(|m| m.clone()))
            .unwrap_or(chat.clone());
        // That model, then the fallbacks (its role's own, else the shared
        // list): a helper whose model fails in a way its provider's retries
        // could not fix moves down this list.
        let fallbacks = role
            .and_then(|r| {
                let own = self.role_fallbacks.read().ok()?;
                own.get(r).filter(|l| !l.is_empty()).cloned()
            })
            .unwrap_or_else(|| {
                self.worker_fallbacks
                    .read()
                    .map(|f| f.clone())
                    .unwrap_or_default()
            });
        let mut models: VecDeque<ModelRef> =
            fallbacks.into_iter().filter(|m| *m != first).collect();
        models.push_front(first.clone());
        let Some((mut target, mut backend)) = self.next_worker_model(&mut models) else {
            return ToolOutput::error(format!(
                "{} cannot work in a team, so {agent} cannot start, and no fallback model that can is set; use a model from Anthropic, OpenAI, Gemini or an OpenAI-compatible endpoint",
                first.backend
            ));
        };
        if target == first && first != chat {
            // So the user sees which model each helper is on.
            step(
                events,
                call,
                agent,
                log,
                HelperEntry::Model {
                    name: model_name(&first),
                },
            )
            .await;
        }
        if target != first {
            step(
                events,
                call,
                agent,
                log,
                HelperEntry::Switch {
                    from: model_name(&first),
                    to: model_name(&target),
                    error: "it cannot work in a team here".to_owned(),
                },
            )
            .await;
        }
        let mut tools = self.tools.as_ref().map(|h| h.specs()).unwrap_or_default();
        // Workers run side by side: each opening its own folder picker would
        // stack them up. The coordinator asks, and names the folder in the brief.
        tools.retain(|t| t.name != "choose_location");
        let reads_only = crate::agents::reads_only(agent);
        if reads_only {
            let host = scope.or(self.tools.as_ref());
            tools
                .retain(|t| host.is_some_and(|h| crate::agents::reading_tool(h.as_ref(), &t.name)));
        }
        tools.push(post_spec());
        if self.team_convs.lock().is_ok_and(|t| t.contains(&conv)) {
            tools.extend(board_specs());
        }
        let me = format!("{agent} ({})", call.call_id);
        let mut seen = 0;
        let mut system = format!("{}\n\n{AGENT_NOTE}", def.body.trim());
        // A worker starts with only its brief: the outline of where it works
        // (its copy, if it has one) saves it exploring folder by folder.
        if let Some(context) = scope.or(self.tools.as_ref()).and_then(|t| t.context()) {
            system.push_str("\n\n");
            system.push_str(&context);
        }
        let limits = |target: &ModelRef| {
            let caps = self.profiles.capabilities(target);
            let max_output = caps.max_output_tokens;
            // 80% of the window, less the reply: the rest is margin for the system
            // prompt, tool definitions and the estimate being only an estimate.
            let budget = (caps.context_window / 10 * 8).saturating_sub(max_output);
            (max_output, budget)
        };
        let (mut max_output, mut budget) = limits(&target);
        // A role's copy goes on from its earlier tasks in this run.
        let mut messages = match role {
            Some(_) => self
                .memories
                .lock()
                .ok()
                .and_then(|m| m.get(&(conv, agent.to_owned())).cloned())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        messages.push(RenderedMessage {
            source_id: MsgId::new(),
            role: Role::User,
            parts: vec![Part::text(prompt)],
        });
        let mut reconnects = 0;
        // A reply that fails costs no round: its retries are limited already.
        let mut left = MAX_AGENT_ROUNDS;

        loop {
            if cancel.is_cancelled() {
                return ToolOutput::error("cancelled by the user");
            }
            let parts = messages.iter_mut().map(|m| &mut m.parts);
            trim_history(parts, budget, &ByteEstimateCounter);
            // Between steps only, so it follows a tool result and never splits the prompt.
            if messages.last().is_some_and(|m| m.role == Role::Tool) {
                let notes = self.channel.unread(conv, &me, &mut seen);
                if !notes.is_empty() {
                    let text: String = notes
                        .iter()
                        .map(|n| {
                            let to =
                                n.to.as_deref()
                                    .map(|t| format!(" (to {t})"))
                                    .unwrap_or_default();
                            format!(
                                "
- from {}{to}: {}",
                                shown(&n.from),
                                n.text
                            )
                        })
                        .collect();
                    step(
                        events,
                        call,
                        agent,
                        log,
                        HelperEntry::Received {
                            text: text.trim_start().to_owned(),
                        },
                    )
                    .await;
                    messages.push(RenderedMessage {
                        source_id: MsgId::new(),
                        role: Role::User,
                        parts: vec![Part::text(format!(
                            "Messages from the other helpers:{text}"
                        ))],
                    });
                }
            }
            let request = BackendRequest {
                model: target.clone(),
                view: RenderedView {
                    system: Some(system.clone()),
                    messages: messages.clone(),
                },
                max_output_tokens: max_output,
                thinking: self.profiles.thinking(&target),
                raw_payloads: BTreeMap::new(),
                blobs: BTreeMap::new(),
                // The team's own tools are read each step: the lead may switch REA on mid-task.
                tools: tools
                    .iter()
                    .cloned()
                    .chain(
                        self.team_host(conv)
                            .map(|k| {
                                let mut specs = k.specs();
                                if reads_only {
                                    specs.retain(|t| {
                                        crate::agents::reading_tool(k.as_ref(), &t.name)
                                    });
                                }
                                specs
                            })
                            .unwrap_or_default(),
                    )
                    .collect(),
            };
            let mut text = String::new();
            let mut opaque = Vec::new();
            let mut calls: Vec<PendingCall> = Vec::new();
            let mut stop = StopReason::EndTurn;
            let mut failed = None;
            let mut dropped = false;
            let mut busy = false;
            let mut used: Option<Used> = None;
            let mut stream = match start_reply(backend.as_ref(), request, cancel).await {
                Ok(s) => Some(s),
                Err(e) => {
                    dropped = matches!(e, BackendError::Transport { .. });
                    busy = e.is_temporary();
                    failed = Some(format!("could not start: {e}"));
                    None
                }
            };
            while let Some(event) = match stream.as_mut() {
                Some(s) => s.next().await,
                None => None,
            } {
                match event {
                    BackendEvent::TextDelta(t) => text.push_str(&t),
                    BackendEvent::OpaqueBlock(o) => opaque.push(o),
                    BackendEvent::ToolCallDelta {
                        call_id,
                        name,
                        args_delta,
                    } => match calls.iter_mut().find(|c| c.call_id == call_id) {
                        Some(c) => {
                            c.args.push_str(&args_delta);
                            if let Some(n) = name {
                                c.name = n;
                            }
                        }
                        None => calls.push(PendingCall {
                            call_id,
                            name: name.unwrap_or_default(),
                            args: args_delta,
                        }),
                    },
                    BackendEvent::Usage {
                        input_tokens,
                        output_tokens,
                        details,
                    } => used = Some((input_tokens, output_tokens, details)),
                    BackendEvent::Done { stop_reason } => {
                        stop = stop_reason;
                        break;
                    }
                    BackendEvent::Error(e) => {
                        dropped = matches!(e, BackendError::Transport { .. });
                        busy = e.is_temporary();
                        failed = Some(format!("failed: {e}"));
                        break;
                    }
                    _ => {}
                }
            }
            if self.spent(Some(conv), agent, &call.call_id, &target, used) {
                let _ = events.send(TurnEvent::Usage).await;
            }
            if let Some(error) = failed {
                if cancel.is_cancelled() {
                    return ToolOutput::error("cancelled by the user");
                }
                // A dropped connection is not the model's fault: wait and try
                // the round again on the same one before falling back. A rate
                // limit, an outage or a silent model is waited out too, unless
                // a fallback can go on now.
                let wait_out = dropped || (busy && models.is_empty());
                if let Some(&wait) = self.reconnect_waits.get(reconnects).filter(|_| wait_out) {
                    reconnects += 1;
                    step(
                        events,
                        call,
                        agent,
                        log,
                        HelperEntry::Retry {
                            error: error.clone(),
                            wait_secs: wait.as_secs(),
                        },
                    )
                    .await;
                    tokio::select! {
                        () = tokio::time::sleep(wait) => {}
                        () = cancel.cancelled() => return ToolOutput::error("cancelled by the user"),
                    }
                    continue;
                }
                let Some((next, next_backend)) = self.next_worker_model(&mut models) else {
                    return ToolOutput::error(format!("{agent} {error}"));
                };
                step(
                    events,
                    call,
                    agent,
                    log,
                    HelperEntry::Switch {
                        from: model_name(&target),
                        to: model_name(&next),
                        error: error.clone(),
                    },
                )
                .await;
                (target, backend) = (next, next_backend);
                (max_output, budget) = limits(&target);
                // Signed reasoning and the like only make sense to the provider
                // that wrote them.
                for m in &mut messages {
                    m.parts.retain(|p| !matches!(p, Part::Opaque(_)));
                }
                // The failed round is tried again on the new model.
                continue;
            }
            // The waits are per step: a long task meets many passing rate limits.
            reconnects = 0;

            if !text.trim().is_empty() {
                step(
                    events,
                    call,
                    agent,
                    log,
                    HelperEntry::Text { text: text.clone() },
                )
                .await;
            }
            let finished = left == 0 || stop != StopReason::ToolUse || calls.is_empty();
            if finished {
                // None of these will run, and a call without its result is a
                // request the provider rejects on the role's next task.
                calls.clear();
                if text.trim().is_empty() {
                    text = format!("{agent} finished without a report");
                }
            }
            let mut parts: Vec<Part> = opaque.into_iter().map(Part::Opaque).collect();
            if !text.is_empty() {
                parts.push(Part::text(text.clone()));
            }
            parts.extend(calls.iter().map(|c| Part::ToolCall {
                call_id: c.call_id.clone(),
                name: c.name.clone(),
                args_json: c.args.clone(),
            }));
            messages.push(RenderedMessage {
                source_id: MsgId::new(),
                role: Role::Assistant,
                parts,
            });
            if finished {
                let mut report = text;
                if role.is_some() {
                    self.keep_memory(conv, agent, &messages);
                }
                if left == 0 {
                    let again = if role.is_some() {
                        "It remembers its work: give the same copy what is left."
                    } else {
                        "Give what is left to a new one."
                    };
                    report.push_str(&format!(
                        "\n\n({agent} was stopped after {MAX_AGENT_ROUNDS} rounds of tool calls, so its task may be unfinished. {again})"
                    ));
                }
                if stop == StopReason::MaxTokens {
                    report.push_str(&format!(
                        "\n\n({agent}'s task is unfinished: {}.)",
                        self.cut_off(&target)
                    ));
                }
                // The coordinator should know another model finished the work.
                return ToolOutput::ok(if target == first {
                    report
                } else {
                    format!(
                        "{report}\n\n({agent} finished on {} because {} failed.)",
                        model_name(&target),
                        model_name(&first)
                    )
                });
            }

            let mut results = Vec::with_capacity(calls.len());
            for c in calls {
                let scoped = PendingCall {
                    call_id: format!("{me}:{}", unique_id(&c.call_id)),
                    name: c.name.clone(),
                    args: c.args.clone(),
                };
                let _ = events
                    .send(TurnEvent::ToolCall {
                        call_id: scoped.call_id.clone(),
                        name: format!("{agent}: {}", c.name),
                        args: c.args.clone(),
                    })
                    .await;
                step(
                    events,
                    call,
                    agent,
                    log,
                    HelperEntry::Call {
                        call_id: scoped.call_id.clone(),
                        name: c.name.clone(),
                        args: c.args.clone(),
                    },
                )
                .await;
                let out = self
                    .run_call(conv, &scoped, events, cancel, Some(&me), scope)
                    .await;
                let _ = events
                    .send(TurnEvent::ToolResult {
                        call_id: scoped.call_id.clone(),
                        is_error: out.is_error,
                        text: out.text.clone(),
                    })
                    .await;
                step(
                    events,
                    call,
                    agent,
                    log,
                    HelperEntry::Result {
                        call_id: scoped.call_id.clone(),
                        is_error: out.is_error,
                        text: clip(&out.text),
                    },
                )
                .await;
                results.push(Part::ToolResult {
                    call_id: c.call_id,
                    content: vec![Part::text(out.text)],
                    is_error: out.is_error,
                });
            }
            left -= 1;
            note_rounds_left(&mut results, left, "you are stopped");
            if left == 0 {
                add_note(
                    &mut results,
                    "Your rounds of tool calls are used up, and any further call is ignored. Reply now with your final report: what is done, what you checked, and exactly what is left.",
                );
            }
            messages.push(RenderedMessage {
                source_id: MsgId::new(),
                role: Role::Tool,
                parts: results,
            });
            // Every call has its result here, so a resume can replay it as it is.
            if role.is_some() {
                self.keep_memory(conv, agent, &messages);
            }
        }
    }

    fn record_edit(
        &self,
        conv: ConvId,
        call_id: &str,
        path: &std::path::Path,
        before: &Option<Vec<u8>>,
        after: &Option<Vec<u8>>,
    ) -> Result<()> {
        let put = |b: &Option<Vec<u8>>| b.as_deref().map(|b| self.blobs.put(b)).transpose();
        let edit = FileEdit {
            call_id: call_id.to_owned(),
            conversation_id: conv,
            path: path.display().to_string(),
            before_blob: put(before)?,
            after_blob: put(after)?,
            undone: false,
            created_at: Utc::now(),
        };
        self.with_store(|s| Ok(s.save_file_edit(&edit)?))
    }

    /// Every file edit in a conversation, with its diff.
    ///
    /// # Errors
    /// Fails on a database or blob store error.
    pub fn file_edits(&self, conv: ConvId) -> Result<Vec<EditView>> {
        let edits = self.with_store(|s| Ok(s.file_edits(conv)?))?;
        edits
            .into_iter()
            .map(|e| {
                let before = self.blob(e.before_blob.as_deref())?;
                let after = self.blob(e.after_blob.as_deref())?;
                Ok(EditView {
                    diff: crate::edits::unified_diff(&e.path, before.as_deref(), after.as_deref()),
                    call_id: e.call_id,
                    path: e.path,
                    undone: e.undone,
                })
            })
            .collect()
    }

    /// Put a file back exactly as it was before an edit.
    ///
    /// Refused if the file has changed since the edit: restoring then would
    /// throw away whatever changed it, and that is not what Undo means.
    ///
    /// # Errors
    /// Fails if there is no such edit, it was already undone, the file has
    /// changed since, or the file cannot be written.
    pub fn undo_edit(&self, call_id: &str) -> Result<()> {
        let edit = self
            .with_store(|s| Ok(s.get_file_edit(call_id)?))?
            .ok_or_else(|| {
                CoreError::UndoRefused("there is no edit for that tool call".to_owned())
            })?;
        if edit.undone {
            return Err(CoreError::UndoRefused("it was already undone".to_owned()));
        }
        let path = std::path::Path::new(&edit.path);
        let refuse = |why: String| CoreError::UndoRefused(format!("{}: {why}", edit.path));
        let now = crate::edits::snapshot(path).map_err(|e| refuse(e.to_string()))?;
        if now != self.blob(edit.after_blob.as_deref())? {
            return Err(refuse(
                "the file has changed since this edit, and undoing it would discard those changes"
                    .to_owned(),
            ));
        }
        let before = self.blob(edit.before_blob.as_deref())?;
        crate::edits::restore(path, before.as_deref()).map_err(|e| refuse(e.to_string()))?;
        self.with_store(|s| Ok(s.mark_edit_undone(call_id)?))
    }

    fn blob(&self, hash: Option<&str>) -> Result<Option<Vec<u8>>> {
        Ok(hash.map(|h| self.blobs.get(h)).transpose()?)
    }

    /// One model call: build the view, stream the reply, persist it. Returns
    /// the tool calls the model made, if it stopped to make any.
    async fn run_step(
        &self,
        conv: ConvId,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        context: Option<&str>,
    ) -> Result<(MsgId, Vec<PendingCall>)> {
        let (events, cancel) = (events.clone(), cancel.clone());
        let mut attempt = 0;
        loop {
            let may_retry = attempt < self.reconnect_waits.len();
            // The dropped reply, or the refusal when nothing started.
            let (error, dropped) = match self
                .try_step(conv, &events, &cancel, context, may_retry)
                .await
            {
                Ok(Step::Done(reply, calls)) => return Ok((reply, calls)),
                Ok(Step::Dropped { reply, error }) => (error, Ok(reply)),
                Err(CoreError::Backend(e)) if may_retry && e.is_temporary() => {
                    (e.to_string(), Err(e))
                }
                Err(e) => return Err(e),
            };
            let wait = self.reconnect_waits[attempt];
            attempt += 1;
            let _ = events
                .send(TurnEvent::Retrying {
                    error: error.clone(),
                    wait_secs: wait.as_secs(),
                })
                .await;
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = cancel.cancelled() => {
                    let message = dropped.as_ref().ok().copied();
                    let _ = events.send(TurnEvent::Failed { message, error }).await;
                    return dropped.map(|id| (id, Vec::new())).map_err(Into::into);
                }
            }
            // The dropped reply stays as a failed sibling; the retry is a new one.
            if let Ok(id) = dropped {
                self.prepare_regenerate(conv, id)?;
            }
        }
    }

    /// One attempt at a step. With `may_retry`, a dropped connection is
    /// returned as [`Step::Dropped`] rather than reported as a failure.
    async fn try_step(
        &self,
        conv: ConvId,
        events: &mpsc::Sender<TurnEvent>,
        cancel: &CancellationToken,
        context: Option<&str>,
        may_retry: bool,
    ) -> Result<Step> {
        let (events, cancel) = (events.clone(), cancel.clone());
        let (target, parent) = self.with_store(|s| {
            let c = s
                .get_conversation(conv)?
                .ok_or_else(|| CoreError::ConversationNotFound(conv.to_string()))?;
            Ok((c.current_model, c.active_leaf_id))
        })?;

        let _ = events
            .send(TurnEvent::PreparingContext {
                target: target.clone(),
            })
            .await;

        let (view, rendered) = self
            .prepare_view(conv, &target, &events, &cancel, context)
            .await?;
        let caps = self.profiles.capabilities(&target);
        let team = self.team_convs.lock().is_ok_and(|t| t.contains(&conv));
        let request =
            self.assemble_request(&target, &view, rendered, caps.max_output_tokens, team)?;

        let _ = events
            .send(TurnEvent::ContextReady {
                view: Box::new(view.clone()),
            })
            .await;

        let backend = self.backend(&target.backend)?;
        let stream = match start_reply(backend.as_ref(), request, &cancel).await {
            Ok(s) => s,
            Err(e) if may_retry && e.is_temporary() => return Err(e.into()),
            Err(e) => {
                // Nothing streamed, so nothing to preserve: report and stop.
                let _ = events
                    .send(TurnEvent::Failed {
                        message: None,
                        error: e.to_string(),
                    })
                    .await;
                return Err(e.into());
            }
        };

        self.consume(
            conv, parent, target, view, stream, events, cancel, may_retry,
        )
        .await
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    async fn consume(
        &self,
        conv: ConvId,
        parent: Option<MsgId>,
        target: ModelRef,
        view: ContextView,
        mut stream: futures_util::stream::BoxStream<'static, BackendEvent>,
        events: mpsc::Sender<TurnEvent>,
        cancel: CancellationToken,
        may_retry: bool,
    ) -> Result<Step> {
        use futures_util::StreamExt as _;

        let mut calls: Vec<PendingCall> = Vec::new();
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut opaque: Vec<ProviderOpaque> = Vec::new();
        let mut raw: Option<serde_json::Value> = None;
        let mut stop = StopReason::EndTurn;
        let mut failure: Option<String> = None;
        let mut dropped = false;
        let mut used: Option<Used> = None;
        let mut last_checkpoint = Instant::now();

        while let Some(event) = stream.next().await {
            match event {
                BackendEvent::TextDelta(t) => {
                    text.push_str(&t);
                    let _ = events.send(TurnEvent::TextDelta { text: t }).await;
                }
                BackendEvent::ReasoningDelta(t) => {
                    reasoning.push_str(&t);
                    let _ = events.send(TurnEvent::ReasoningDelta { text: t }).await;
                }
                BackendEvent::OpaqueBlock(o) => opaque.push(o),
                BackendEvent::RawPayload(v) => raw = Some(v),
                BackendEvent::PrefillProgress {
                    reused_tokens,
                    done_tokens,
                    total_tokens,
                } => {
                    let _ = events
                        .send(TurnEvent::PrefillProgress {
                            reused_tokens,
                            done_tokens,
                            total_tokens,
                        })
                        .await;
                }
                BackendEvent::Usage {
                    input_tokens,
                    output_tokens,
                    details,
                } => used = Some((input_tokens, output_tokens, details)),
                BackendEvent::Done { stop_reason } => {
                    stop = stop_reason;
                    break;
                }
                BackendEvent::Error(e) => {
                    dropped = e.is_temporary();
                    failure = Some(e.to_string());
                    break;
                }
                BackendEvent::ToolCallDelta {
                    call_id,
                    name,
                    args_delta,
                } => match calls.iter_mut().find(|c| c.call_id == call_id) {
                    Some(c) => {
                        c.args.push_str(&args_delta);
                        if let Some(n) = name {
                            c.name = n;
                        }
                    }
                    None => calls.push(PendingCall {
                        call_id,
                        name: name.unwrap_or_default(),
                        args: args_delta,
                    }),
                },
            }

            // Checkpoint the partial reply so a crash costs at most a second.
            if last_checkpoint.elapsed() >= self.draft_interval {
                last_checkpoint = Instant::now();
                let draft = Draft {
                    conversation_id: conv,
                    parent_id: parent,
                    model: target.clone(),
                    partial_text: text.clone(),
                    updated_at: Utc::now(),
                };
                if let Err(e) = self.with_store(|s| Ok(s.save_draft(&draft)?)) {
                    tracing::warn!(error = %e, "could not checkpoint draft");
                }
            }
        }

        if self.spent(Some(conv), "", "", &target, used) {
            let _ = events.send(TurnEvent::Usage).await;
        }

        // Cancellation is reported by the backend as Done{Cancelled}, but the
        // token may also have been tripped without the stream noticing yet.
        if cancel.is_cancelled() && failure.is_none() {
            stop = StopReason::Cancelled;
        }
        if stop == StopReason::MaxTokens && failure.is_none() {
            failure = Some(self.cut_off(&target));
            for c in &mut calls {
                // Half a call is not JSON, which some servers refuse to get back.
                if serde_json::from_str::<serde_json::Value>(&c.args).is_err() {
                    c.args = "{}".to_owned();
                }
            }
        }

        for c in &mut calls {
            c.call_id = unique_id(&c.call_id);
        }

        let status = match (&failure, &stop) {
            (Some(reason), _) => MsgStatus::Failed {
                reason: reason.clone(),
            },
            (None, StopReason::Cancelled) => MsgStatus::Cancelled,
            _ => MsgStatus::Complete,
        };

        // Assemble the canonical message: neutral content plus the
        // provider-native blocks, in the order they arrived.
        let mut parts: Vec<Part> = Vec::new();
        if !reasoning.is_empty() {
            parts.push(Part::Reasoning {
                visible_text: Some(reasoning),
            });
        }
        parts.extend(opaque.into_iter().map(Part::Opaque));
        if !text.is_empty() {
            parts.push(Part::text(text));
        }
        parts.extend(calls.iter().map(|c| Part::ToolCall {
            call_id: c.call_id.clone(),
            name: c.name.clone(),
            args_json: c.args.clone(),
        }));
        if parts.is_empty() {
            // Persist the row anyway: an empty failed reply is still evidence
            // that the turn happened.
            parts.push(Part::text(String::new()));
        }

        let id = self.insert(
            conv,
            parent,
            Role::Assistant,
            Some(target),
            parts,
            status,
            raw,
        )?;

        self.with_store(|s| {
            s.save_context_view(id, &view)?;
            // The draft has been superseded by a real row.
            s.clear_draft(conv)?;
            Ok(())
        })?;

        // Run tools only for a reply that finished asking for them.
        let calls = if failure.is_none() && stop == StopReason::ToolUse {
            for c in &calls {
                let _ = events
                    .send(TurnEvent::ToolCall {
                        call_id: c.call_id.clone(),
                        name: c.name.clone(),
                        args: c.args.clone(),
                    })
                    .await;
            }
            calls
        } else {
            Vec::new()
        };

        match failure {
            Some(error) if dropped && may_retry && !cancel.is_cancelled() => {
                return Ok(Step::Dropped { reply: id, error });
            }
            Some(error) => {
                let _ = events
                    .send(TurnEvent::Failed {
                        message: Some(id),
                        error,
                    })
                    .await;
            }
            None => {
                let _ = events
                    .send(TurnEvent::Completed {
                        message: id,
                        stop_reason: stop,
                    })
                    .await;
            }
        }
        Ok(Step::Done(id, calls))
    }
}

/// How one attempt at a step ended.
enum Step {
    /// The reply and the tools it asks for (none if it failed).
    Done(MsgId, Vec<PendingCall>),
    /// The connection dropped partway; the partial reply is saved as failed.
    Dropped { reply: MsgId, error: String },
}

/// What a call left without a result is told.
const NOT_FINISHED: &str = "This call did not finish: the reply making it was cut off at its length limit, or Workspace closed. If it was writing something long, write it in smaller parts.";

/// Give every tool call a result. Workspace closing between a reply and its
/// calls' results (a team's lead is nearly always waiting on wait_for_team)
/// leaves calls unanswered, and providers reject such a history.
fn answer_open_calls(messages: &mut Vec<RenderedMessage>) {
    let mut i = 0;
    while i < messages.len() {
        let calls: Vec<String> = match messages[i].role {
            Role::Assistant => messages[i]
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolCall { call_id, .. } => Some(call_id.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let next_is_results = messages.get(i + 1).is_some_and(|m| m.role == Role::Tool);
        let answered: HashSet<String> = if next_is_results {
            messages[i + 1]
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolResult { call_id, .. } => Some(call_id.clone()),
                    _ => None,
                })
                .collect()
        } else {
            HashSet::new()
        };
        let missing: Vec<Part> = calls
            .into_iter()
            .filter(|c| !answered.contains(c))
            .map(|call_id| Part::ToolResult {
                call_id,
                content: vec![Part::text(NOT_FINISHED)],
                is_error: true,
            })
            .collect();
        if !missing.is_empty() {
            if next_is_results {
                messages[i + 1].parts.extend(missing);
            } else {
                messages.insert(
                    i + 1,
                    RenderedMessage {
                        source_id: MsgId::new(),
                        role: Role::Tool,
                        parts: missing,
                    },
                );
            }
        }
        i += 1;
    }
}

/// A role's memory as kept in the database: each message's role and parts,
/// signed reasoning left out, since the next task may run on another model.
// shortcut: the whole memory is rewritten after every step (it is already
// trimmed to the model's window), upgrade to appending if that shows up as slow.
fn memory_to_json(messages: &[RenderedMessage]) -> String {
    let kept: Vec<serde_json::Value> = messages
        .iter()
        .map(|m| {
            let parts: Vec<&Part> = m
                .parts
                .iter()
                .filter(|p| !matches!(p, Part::Opaque(_)))
                .collect();
            serde_json::json!({ "role": m.role, "parts": parts })
        })
        .collect();
    serde_json::Value::Array(kept).to_string()
}

fn memory_from_json(json: &str) -> Option<Vec<RenderedMessage>> {
    #[derive(serde::Deserialize)]
    struct Kept {
        role: Role,
        parts: Vec<Part>,
    }
    let kept: Vec<Kept> = serde_json::from_str(json).ok()?;
    Some(
        kept.into_iter()
            .map(|k| RenderedMessage {
                source_id: MsgId::new(),
                role: k.role,
                parts: k.parts,
            })
            .collect(),
    )
}

/// A sender as the team reads it, with the id the lead knows its dispatch by.
fn shown(from: &str) -> String {
    match from.rsplit_once(" (") {
        Some((agent, dispatch)) => format!("{agent} ({}", provider_id(dispatch)),
        None => from.to_owned(),
    }
}

/// A helper's agent name and dispatch id, from the "agent (dispatch id)" that
/// run_agent_steps names it by.
fn sender(from: &str) -> (&str, &str) {
    from.rsplit_once(" (")
        .map_or((from, ""), |(a, d)| (a, d.trim_end_matches(')')))
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn calls_left_without_results_by_a_closed_workspace_are_answered() {
        let msg = |role, parts| RenderedMessage {
            source_id: MsgId::new(),
            role,
            parts,
        };
        let call = |id: &str| Part::ToolCall {
            call_id: id.to_owned(),
            name: "wait_for_team".to_owned(),
            args_json: "{}".to_owned(),
        };
        let answered = |id: &str| Part::ToolResult {
            call_id: id.to_owned(),
            content: vec![Part::text("ok")],
            is_error: false,
        };
        let mut messages = vec![
            msg(Role::User, vec![Part::text("build it")]),
            // Two calls, one answered before the close.
            msg(Role::Assistant, vec![call("a"), call("b")]),
            msg(Role::Tool, vec![answered("a")]),
            // A call cut off, then the user's next message.
            msg(Role::Assistant, vec![call("c")]),
            msg(Role::User, vec![Part::text("carry on")]),
        ];
        answer_open_calls(&mut messages);
        let roles: Vec<Role> = messages.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            [
                Role::User,
                Role::Assistant,
                Role::Tool,
                Role::Assistant,
                Role::Tool,
                Role::User
            ]
        );
        let ids = |m: &RenderedMessage| -> Vec<String> {
            m.parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolResult { call_id, .. } => Some(call_id.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(ids(&messages[2]), ["a", "b"]);
        assert_eq!(ids(&messages[4]), ["c"]);
        // Answered histories are left as they are.
        let before = messages.clone();
        answer_open_calls(&mut messages);
        assert_eq!(messages, before);
    }

    fn result(text: &str) -> RenderedMessage {
        RenderedMessage {
            source_id: MsgId::new(),
            role: Role::Tool,
            parts: vec![Part::ToolResult {
                call_id: "c".to_owned(),
                content: vec![Part::text(text)],
                is_error: false,
            }],
        }
    }

    fn text_of(m: &RenderedMessage) -> String {
        match &m.parts[0] {
            Part::ToolResult { content, .. } => content[0].as_text().unwrap().to_owned(),
            _ => unreachable!(),
        }
    }

    fn trim(messages: &mut [RenderedMessage], budget: u32) {
        let parts = messages.iter_mut().map(|m| &mut m.parts);
        trim_history(parts, budget, &ByteEstimateCounter);
    }

    #[test]
    fn the_oldest_tool_results_go_first_and_the_newest_message_stays() {
        let big = "x".repeat(30_000); // about 11k tokens each
        let mut messages = vec![result(&big); 5];
        trim(&mut messages, 50_000);
        assert_eq!(text_of(&messages[0]), DROPPED, "oldest is dropped");
        assert_eq!(text_of(&messages[1]), DROPPED, "with room to spare");
        assert_eq!(
            text_of(&messages[2]).len(),
            30_000,
            "stops at three quarters"
        );
        assert_eq!(text_of(&messages[4]).len(), 30_000, "newest is kept");

        // So the next steps leave the start, and the cache of it, alone.
        messages.push(result(&big));
        let before = messages.clone();
        trim(&mut messages, 50_000);
        assert_eq!(messages, before);

        trim(&mut messages, 1);
        assert_eq!(text_of(&messages[4]), DROPPED);
        assert_eq!(text_of(&messages[5]).len(), 30_000, "never the newest");
    }

    #[test]
    fn what_is_cut_to_fit_ends_at_a_line() {
        let outline = "Outline:\na.rs: fn é\nb.rs: fn b";
        assert_eq!(first_entries(outline, 100), outline);
        for room in 21..24 {
            assert_eq!(first_entries(outline, room), "Outline:\na.rs: fn é");
        }
        assert_eq!(
            first_lines("é1\né2\né3\n", 9, 1),
            "é1\né2\n[cut here, 1 more lines follow: call read_file with from_line 3 to go on]"
        );
        // Read from line 200 on, the next part starts at 202.
        assert_eq!(
            first_lines("é1\né2\né3\n", 9, 200),
            "é1\né2\n[cut here, 1 more lines follow: call read_file with from_line 202 to go on]"
        );
        let ends = both_ends(&format!("éé{}éé", "x".repeat(50)), 9);
        assert!(
            ends.starts_with("éé\n[… ") && ends.ends_with("éé"),
            "{ends}"
        );
    }

    #[test]
    fn a_history_that_fits_is_left_alone() {
        let mut messages = vec![result("small"), result("small")];
        trim(&mut messages, 10_000);
        assert_eq!(text_of(&messages[0]), "small");
    }
}
