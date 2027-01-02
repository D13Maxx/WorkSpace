//! The tool-use loop: model calls a tool, the tool runs, the result goes back,
//! the model answers. Plus the safety rules around it.

// Tests may unwrap and expect: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use ws_context::{ModelCapabilities, ModelRef, Part, Role, ToolSpec};
use ws_core::testing::{FakeBackend, Scripted};
use ws_core::{Orchestrator, Profile, ProfileTable, ToolHost, ToolOutput, TurnEvent};
use ws_store::{BlobStore, Store};

/// Tools that record what they were asked to do. `write_file` needs approval.
#[derive(Debug, Default)]
struct FakeTools {
    calls: Mutex<Vec<(String, serde_json::Value)>>,
    /// When set, helpers get this as their own copy of the tools.
    copy: Mutex<Option<Arc<FakeTools>>>,
    /// The messages helpers' work was sealed with.
    sealed: Arc<Mutex<Vec<String>>>,
    /// Told apart in the outline: a copy says where it is.
    place: &'static str,
    /// The copies reopened after a restart, as (id, base).
    reopened: Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl ToolHost for FakeTools {
    fn specs(&self) -> Vec<ToolSpec> {
        ["read_file", "write_file", "choose_location"]
            .map(|n| ToolSpec {
                name: n.to_owned(),
                description: format!("{n} for tests"),
                input_schema: serde_json::json!({"type": "object"}),
            })
            .to_vec()
    }
    fn core_specs(&self) -> Vec<ToolSpec> {
        let mut specs = self.specs();
        specs.retain(|s| s.name == "read_file");
        specs
    }
    fn needs_approval(&self, name: &str) -> bool {
        name == "write_file"
    }
    fn context(&self) -> Option<String> {
        Some(format!("OUTLINE{}: src/main.rs: fn main", self.place))
    }
    async fn call(&self, name: &str, args: serde_json::Value) -> ToolOutput {
        let big = args["big"].as_u64();
        let lines = args["lines"].as_u64();
        self.calls.lock().unwrap().push((name.to_owned(), args));
        // A long file, for tests of what fits the model.
        if let Some(n) = big {
            return ToolOutput::ok(format!("result {n}: {}", "some words ".repeat(60)));
        }
        if let Some(n) = lines {
            return ToolOutput::ok((1..=n).map(|i| format!("line {i}\n")).collect::<String>());
        }
        ToolOutput::ok(format!("{name} done"))
    }
    fn isolate(&self, id: &str) -> Option<Result<ws_core::Isolated, String>> {
        let copy = self.copy.lock().unwrap().clone()?;
        let sealed = self.sealed.clone();
        Some(Ok(ws_core::Isolated {
            host: copy as Arc<_>,
            root: "/repo".to_owned(),
            folder: format!("/repo/.git/ws-worktrees/{id}"),
            branch: format!("ws/{id}"),
            base: "abc123".to_owned(),
            seal: Box::new(move |message| {
                sealed.lock().unwrap().push(message.to_owned());
                Ok(true)
            }),
        }))
    }
    fn reopen(&self, id: &str, base: &str) -> Option<Result<ws_core::Isolated, String>> {
        self.reopened
            .lock()
            .unwrap()
            .push((id.to_owned(), base.to_owned()));
        self.isolate(id)
    }
}

/// Tools only a team is offered, as Reverse Engineer Anything is. Asks first.
#[derive(Debug, Default)]
struct TeamKit {
    calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ToolHost for TeamKit {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "rea_call".to_owned(),
            description: "team-only tool for tests".to_owned(),
            input_schema: serde_json::json!({"type": "object"}),
        }]
    }
    fn needs_approval(&self, _name: &str) -> bool {
        true
    }
    async fn call(&self, name: &str, _args: serde_json::Value) -> ToolOutput {
        self.calls.lock().unwrap().push(name.to_owned());
        ToolOutput::ok("decompiled")
    }
}

/// The provider's part of a call's id, which Workspace makes unique.
fn own(id: &str) -> &str {
    id.rsplit('~').next().unwrap()
}

struct Harness {
    orch: Arc<Orchestrator>,
    store: Arc<Mutex<Store>>,
    backend: Arc<FakeBackend>,
    tools: Arc<FakeTools>,
    kit: Arc<TeamKit>,
    _dir: tempfile::TempDir,
}

fn harness(replies: Vec<Scripted>) -> Harness {
    harness_with(replies, None)
}

fn harness_with(replies: Vec<Scripted>, agents: Option<Arc<ws_core::Agents>>) -> Harness {
    harness_full(replies, agents, Vec::new())
}

fn harness_full(
    replies: Vec<Scripted>,
    agents: Option<Arc<ws_core::Agents>>,
    reconnect_waits: Vec<std::time::Duration>,
) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(Store::open(dir.path().join("ws.db")).unwrap()));
    let blobs = Arc::new(BlobStore::new(dir.path().join("blobs")).unwrap());
    let profiles = Arc::new(ProfileTable::new());
    profiles.set(
        ModelRef::new("fake", "fake-1"),
        Profile {
            capabilities: ModelCapabilities {
                context_window: 8192,
                max_output_tokens: 256,
                ..ModelCapabilities::default()
            },
            thinking: ws_context::ThinkingMode::Off,
            user_edited: true,
        },
    );
    let mut backend = FakeBackend::new("fake", profiles.clone() as Arc<_>);
    for r in replies {
        backend = backend.scripted(r);
    }
    let backend = Arc::new(backend);
    let tools = Arc::new(FakeTools::default());
    let kit = Arc::new(TeamKit::default());
    let mut orch = Orchestrator::new(store.clone(), blobs, profiles)
        .with_backend(backend.clone() as Arc<_>)
        .with_tools(tools.clone() as Arc<_>)
        .with_team_tools(kit.clone() as Arc<_>)
        .with_reconnect_waits(reconnect_waits);
    if let Some(agents) = agents {
        orch = orch.with_agents(agents);
    }
    Harness {
        orch: Arc::new(orch),
        store,
        backend,
        tools,
        kit,
        _dir: dir,
    }
}

impl Harness {
    fn conversation(&self) -> ws_context::ConvId {
        let conv = self
            .orch
            .create_conversation("t", ModelRef::new("fake", "fake-1"))
            .unwrap();
        self.orch
            .append_user_message(conv, vec![Part::text("look at main.rs")])
            .unwrap();
        conv
    }

    fn roles(&self, conv: ws_context::ConvId) -> Vec<Role> {
        let s = self.store.lock().unwrap();
        s.load_active_path(conv)
            .unwrap()
            .iter()
            .map(|m| m.role)
            .collect()
    }
}

/// Run a turn, answering every approval request with `approve`.
async fn run(h: &Harness, conv: ws_context::ConvId, approve: bool) -> Vec<TurnEvent> {
    let (tx, mut rx) = mpsc::channel(64);
    let orch = h.orch.clone();
    let turn = tokio::spawn(async move { orch.run_turn(conv, tx, CancellationToken::new()).await });
    let mut seen = Vec::new();
    while let Some(e) = rx.recv().await {
        if let TurnEvent::ApprovalRequired { call_id, .. } = &e {
            assert!(h.orch.resolve_approval(call_id, approve));
        }
        seen.push(e);
    }
    turn.await.unwrap().unwrap();
    seen
}

#[tokio::test]
async fn a_tool_call_runs_and_its_result_goes_back_to_the_model() {
    let h = harness(vec![
        Scripted::calls("c1", "read_file", r#"{"path":"main.rs"}"#),
        Scripted::Text(vec!["main.rs prints hello".to_owned()]),
    ]);
    let conv = h.conversation();
    let events = run(&h, conv, true).await;

    assert_eq!(
        *h.tools.calls.lock().unwrap(),
        vec![(
            "read_file".to_owned(),
            serde_json::json!({"path": "main.rs"})
        )]
    );
    assert_eq!(
        h.roles(conv),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Assistant]
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, TurnEvent::ApprovalRequired { .. })),
        "a read-only tool must not ask"
    );

    // The second request carries the result, and both carry the tool list.
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| r.tools.len() == 3));
    let last = requests[1].view.messages.last().unwrap();
    assert!(matches!(
        &last.parts[0],
        Part::ToolResult { call_id, is_error: false, .. } if call_id == "c1"
    ));
}

#[tokio::test]
async fn a_writing_tool_waits_for_approval_and_runs_when_approved() {
    let h = harness(vec![
        Scripted::calls("c1", "write_file", r#"{"path":"a.rs"}"#),
        Scripted::Text(vec!["written".to_owned()]),
    ]);
    let conv = h.conversation();
    let events = run(&h, conv, true).await;

    assert!(
        events
            .iter()
            .any(|e| matches!(e, TurnEvent::ApprovalRequired { name, .. } if name == "write_file"))
    );
    assert_eq!(h.tools.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_declined_tool_never_runs_and_the_model_is_told() {
    let h = harness(vec![
        Scripted::calls("c1", "write_file", r#"{"path":"a.rs"}"#),
        Scripted::Text(vec!["ok, I won't".to_owned()]),
    ]);
    let conv = h.conversation();
    run(&h, conv, false).await;

    assert!(
        h.tools.calls.lock().unwrap().is_empty(),
        "declined means not run"
    );
    let requests = h.backend.requests();
    let result = &requests[1].view.messages.last().unwrap().parts[0];
    assert!(
        matches!(result, Part::ToolResult { is_error: true, content, .. }
            if content[0].as_text().unwrap().contains("declined")),
        "{result:?}"
    );
}

#[tokio::test]
async fn bad_json_arguments_become_an_error_result_not_a_failed_turn() {
    let h = harness(vec![
        Scripted::calls("c1", "read_file", "{not json"),
        Scripted::Text(vec!["let me retry".to_owned()]),
    ]);
    let conv = h.conversation();
    run(&h, conv, true).await;

    assert!(h.tools.calls.lock().unwrap().is_empty());
    assert_eq!(
        h.roles(conv).last(),
        Some(&Role::Assistant),
        "the turn went on"
    );
}

#[tokio::test]
async fn a_model_that_never_stops_calling_tools_is_warned_then_paused_and_can_go_on() {
    let mut replies: Vec<_> = (0..80)
        .map(|i| Scripted::calls(&format!("c{i}"), "read_file", "{}"))
        .collect();
    replies.push(Scripted::Text(vec!["finished".to_owned()]));
    let h = harness(replies);
    let conv = h.conversation();
    let (tx, mut rx) = mpsc::channel(1024);
    let orch = h.orch.clone();
    let turn = tokio::spawn(async move { orch.run_turn(conv, tx, CancellationToken::new()).await });
    let mut paused = false;
    while let Some(e) = rx.recv().await {
        assert!(!matches!(e, TurnEvent::Failed { .. }), "nothing failed");
        paused |= matches!(e, TurnEvent::Paused { rounds: 80 });
    }
    assert!(turn.await.unwrap().is_err());
    assert!(paused, "the UI must be told why it stopped");
    assert_eq!(h.tools.calls.lock().unwrap().len(), 80);

    // Told while there is still time: after round 70, and once more near the end.
    let requests = h.backend.requests();
    assert!(!heard(&requests[69], "rounds of tool calls are left"));
    assert!(heard(&requests[70], "10 rounds of tool calls are left"));
    assert!(!heard(&requests[76], "3 rounds of tool calls are left"));
    assert!(heard(&requests[77], "3 rounds of tool calls are left"));

    // Every call has its result, so the next message goes straight on.
    h.orch
        .append_user_message(conv, vec![Part::text("go on")])
        .unwrap();
    run(&h, conv, true).await;
    assert_eq!(h.roles(conv).last(), Some(&Role::Assistant));
}

#[tokio::test]
async fn cancelling_while_waiting_for_approval_still_records_a_result() {
    // A tool call left without a result is rejected by providers on the next
    // turn, so the conversation would be stuck.
    let h = harness(vec![Scripted::calls("c1", "write_file", "{}")]);
    let conv = h.conversation();
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel(64);
    let orch = h.orch.clone();
    let c = cancel.clone();
    let turn = tokio::spawn(async move { orch.run_turn(conv, tx, c).await });
    while let Some(e) = rx.recv().await {
        if matches!(e, TurnEvent::ApprovalRequired { .. }) {
            cancel.cancel();
        }
    }
    turn.await.unwrap().unwrap();

    assert!(h.tools.calls.lock().unwrap().is_empty());
    assert_eq!(h.roles(conv).last(), Some(&Role::Tool));
}

#[tokio::test]
async fn without_a_tool_host_no_tools_are_offered() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(Store::open(dir.path().join("ws.db")).unwrap()));
    let blobs = Arc::new(BlobStore::new(dir.path().join("blobs")).unwrap());
    let profiles = Arc::new(ProfileTable::new());
    let backend = Arc::new(FakeBackend::new("fake", profiles.clone() as Arc<_>).says("hi"));
    let orch = Orchestrator::new(store, blobs, profiles).with_backend(backend.clone() as Arc<_>);
    let conv = orch
        .create_conversation("t", ModelRef::new("fake", "fake-1"))
        .unwrap();
    orch.append_user_message(conv, vec![Part::text("hi")])
        .unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let turn = orch.run_turn(conv, tx, CancellationToken::new());
    let drain = async { while rx.recv().await.is_some() {} };
    let (result, ()) = tokio::join!(turn, drain);
    result.unwrap();
    assert!(backend.requests()[0].tools.is_empty());
}

#[tokio::test]
async fn a_dispatched_helper_runs_its_own_tools_and_reports_back() {
    let defs = tempfile::tempdir().unwrap();
    std::fs::write(
        defs.path().join("helper.md"),
        "---
name: helper
description: reads files
---
Read what you are told.
",
    )
    .unwrap();
    let h = harness_with(
        vec![
            Scripted::calls(
                "c1",
                "dispatch_agent",
                r#"{"agent":"helper","prompt":"read main.rs"}"#,
            ),
            // The helper's own turn.
            Scripted::calls("h1", "read_file", r#"{"path":"main.rs"}"#),
            Scripted::Text(vec!["helper: main.rs prints hello".to_owned()]),
            // Back in the main turn.
            Scripted::Text(vec!["it prints hello".to_owned()]),
        ],
        Some(Arc::new(ws_core::Agents::load(defs.path()))),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;

    assert_eq!(h.tools.calls.lock().unwrap()[0].0, "read_file");
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 4);
    let names =
        |i: usize| -> Vec<String> { requests[i].tools.iter().map(|t| t.name.clone()).collect() };
    assert!(names(0).contains(&"dispatch_agent".to_owned()));
    assert!(
        !names(1).contains(&"dispatch_agent".to_owned()),
        "a helper cannot dispatch helpers"
    );
    assert!(names(0).contains(&"choose_location".to_owned()));
    assert!(
        !names(1).contains(&"choose_location".to_owned()),
        "only the main model opens the folder picker"
    );
    let system = requests[1].view.system.clone().unwrap();
    assert!(system.starts_with("Read what you are told."), "{system}");
    assert!(
        system.ends_with("OUTLINE: src/main.rs: fn main"),
        "workers get the outline: {system}"
    );
    let main = requests[0].view.system.clone().unwrap_or_default();
    assert!(
        main.contains("OUTLINE: src/main.rs: fn main"),
        "so does the main model: {main}"
    );
    assert_eq!(requests[1].view.messages.len(), 1, "a helper starts fresh");

    // The helper's report is the dispatch call's result in the main turn.
    let report = requests[3]
        .view
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|p| match p {
            Part::ToolResult { content, .. } => content.iter().any(|c| {
                c.as_text()
                    .is_some_and(|t| t.contains("helper: main.rs prints hello"))
            }),
            _ => false,
        });
    assert!(report, "the main model sees the helper's report");
    assert_eq!(
        h.roles(conv),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Assistant],
        "the helper's turn is not stored in the conversation"
    );
}

#[tokio::test]
async fn what_the_lead_and_each_worker_use_is_kept_apart() {
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            Scripted::Text(vec!["done".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    let lines = h.store.lock().unwrap().chat_usage(conv).unwrap();
    let who: Vec<_> = lines
        .iter()
        .map(|l| (l.worker.as_str(), own(&l.dispatch), l.cost))
        .collect();
    // The fake charges for text replies, and says nothing for tool calls.
    assert!(who.contains(&("worker", "d1", Some(0.25))), "{who:?}");
    assert!(who.contains(&("", "", Some(0.25))), "{who:?}");
    let worker = lines.iter().find(|l| l.worker == "worker").unwrap();
    assert_eq!(
        (
            worker.input_tokens,
            worker.output_tokens,
            worker.reasoning_tokens
        ),
        (10, 20, 5)
    );
}

#[tokio::test]
async fn workers_dispatched_together_can_message_each_other() {
    let post = |id: &str, text: &str| {
        Scripted::calls(
            id,
            "post_message",
            &serde_json::json!({ "text": text }).to_string(),
        )
    };
    // The fake backend answers in call order, and the fake streams never wait,
    // so the first worker runs to its end before the second starts.
    let h = harness_with(
        vec![
            Scripted::CallsTools(vec![
                (
                    "d1".to_owned(),
                    "dispatch_agent".to_owned(),
                    r#"{"agent":"worker","prompt":"part a"}"#.to_owned(),
                ),
                (
                    "d2".to_owned(),
                    "dispatch_agent".to_owned(),
                    r#"{"agent":"worker","prompt":"part b"}"#.to_owned(),
                ),
            ]),
            post("p1", "hello from A"),
            Scripted::Text(vec!["A done".to_owned()]),
            post("p2", "hello from B"),
            Scripted::Text(vec!["B done".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        Some(Arc::new(ws_core::Agents::default().with_worker())),
    );
    let conv = h.conversation();
    let events = run(&h, conv, true).await;

    // What each worker did is streamed as it happens and saved when it ends.
    let live = events
        .iter()
        .filter(|e| matches!(e, TurnEvent::HelperStep { dispatch, .. } if own(dispatch) == "d2"))
        .count();
    assert_eq!(live, 4, "B's post, its result, A's note and B's report");
    let logs: Vec<(String, Vec<ws_context::HelperEntry>)> = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            ws_context::EventKind::HelperLog {
                dispatch, entries, ..
            } => Some((dispatch, entries)),
            _ => None,
        })
        .collect();
    assert_eq!(logs.len(), 2, "one log per worker");
    let (dispatch, b) = &logs[1];
    assert_eq!(own(dispatch), "d2");
    use ws_context::HelperEntry as E;
    assert!(matches!(&b[0], E::Call { name, .. } if name == "post_message"));
    assert!(matches!(
        &b[1],
        E::Result {
            is_error: false,
            ..
        }
    ));
    assert!(
        matches!(&b[2], E::Received { text } if text == "- from worker (d1): hello from A"),
        "{:?}",
        b[2]
    );
    assert!(matches!(&b[3], E::Text { text } if text == "B done"));

    // The team chat is saved line by line, in order, and each line streams too.
    use ws_context::TeamWhat as W;
    let team: Vec<(String, ws_context::TeamPost)> = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            ws_context::EventKind::Team(p) => Some((e.id.to_string(), p)),
            _ => None,
        })
        .collect();
    let said: Vec<(W, &str, &str, &str)> = team
        .iter()
        .map(|(_, p)| (p.what, p.from.as_str(), own(&p.dispatch), p.text.as_str()))
        .collect();
    assert_eq!(
        said,
        vec![
            (W::Brief, "lead", "d1", "part a"),
            (W::Note, "worker", "d1", "hello from A"),
            (W::Report, "worker", "d1", "A done"),
            (W::Brief, "lead", "d2", "part b"),
            (W::Note, "worker", "d2", "hello from B"),
            (W::Report, "worker", "d2", "B done"),
        ]
    );
    assert_eq!(team[0].1.to.as_deref(), Some("worker"));
    assert_eq!(team[1].1.to, None, "a note for everyone");
    let streamed: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            TurnEvent::Team { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        streamed,
        team.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        "live lines carry the saved ids"
    );

    let requests = h.backend.requests();
    assert_eq!(requests.len(), 6);
    let has_tool = |i: usize| requests[i].tools.iter().any(|t| t.name == "post_message");
    assert!(!has_tool(0), "the coordinator does not chat with workers");
    assert!(has_tool(1) && has_tool(3), "workers do");
    let text = |i: usize| -> String {
        requests[i]
            .view
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(Part::as_text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let heard = "Messages from the other helpers:\n- from worker (d1): hello from A";
    assert!(
        text(4).contains(heard),
        "B is told what A posted: {}",
        text(4)
    );
    assert!(
        !text(2).contains("Messages from the other helpers"),
        "A hears nothing of itself"
    );
}

#[tokio::test]
async fn a_worker_on_a_backend_without_tools_says_so_instead_of_doing_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(Store::open(dir.path().join("ws.db")).unwrap()));
    let blobs = Arc::new(BlobStore::new(dir.path().join("blobs")).unwrap());
    let profiles = Arc::new(ProfileTable::new());
    let backend = Arc::new(
        FakeBackend::new("fake", profiles.clone() as Arc<_>)
            .without_tools()
            .scripted(Scripted::calls(
                "d1",
                "dispatch_agent",
                r#"{"agent":"worker","prompt":"do it"}"#,
            ))
            .says("ok"),
    );
    let orch = Arc::new(
        Orchestrator::new(store, blobs, profiles)
            .with_backend(backend.clone() as Arc<_>)
            .with_tools(Arc::new(FakeTools::default()) as Arc<_>)
            .with_agents(Arc::new(ws_core::Agents::default().with_worker())),
    );
    let conv = orch
        .create_conversation("t", ModelRef::new("fake", "fake-1"))
        .unwrap();
    orch.append_user_message(conv, vec![Part::text("go")])
        .unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let run = orch.run_turn(conv, tx, CancellationToken::new());
    let (result, ()) = tokio::join!(run, async { while rx.recv().await.is_some() {} });
    result.unwrap();

    let requests = backend.requests();
    assert_eq!(requests.len(), 2, "no worker request was made");
    // Without tool support the history is flattened to text.
    let told = requests[1]
        .view
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|p| {
            p.as_text()
                .is_some_and(|t| t.contains("cannot work in a team"))
        });
    assert!(told, "the coordinator is told why nothing happened");
}

// ---- helpers and workers: failure paths ------------------------------------

fn worker_agents() -> Option<Arc<ws_core::Agents>> {
    Some(Arc::new(ws_core::Agents::default().with_worker()))
}

fn dispatch(id: &str, agent: &str) -> Scripted {
    Scripted::calls(
        id,
        "dispatch_agent",
        &serde_json::json!({"agent": agent, "prompt": "do it"}).to_string(),
    )
}

/// Whether anything the model was sent in `request` mentions `needle`.
fn heard(request: &ws_context::BackendRequest, needle: &str) -> bool {
    request
        .view
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|p| match p {
            Part::ToolResult { content, .. } => content
                .iter()
                .any(|c| c.as_text().is_some_and(|t| t.contains(needle))),
            other => other.as_text().is_some_and(|t| t.contains(needle)),
        })
}

#[tokio::test]
async fn dispatching_an_agent_that_does_not_exist_is_an_error_result() {
    let h = harness_with(
        vec![
            dispatch("d1", "nope"),
            Scripted::Text(vec!["ok".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 2);
    assert!(heard(&requests[1], "there is no agent called nope"));
}

#[tokio::test]
async fn a_worker_cannot_dispatch_workers_of_its_own() {
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            dispatch("w1", "worker"), // the worker tries
            Scripted::Text(vec!["gave up".to_owned()]),
            Scripted::Text(vec!["ok".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 4, "the nested dispatch started nothing");
    assert!(heard(&requests[2], "cannot dispatch helpers of its own"));
}

#[tokio::test]
async fn a_worker_whose_backend_fails_reports_the_failure_and_the_coordinator_carries_on() {
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            Scripted::FailsAfter {
                deltas: vec!["partial".to_owned()],
                error: "connection reset".to_owned(),
            },
            Scripted::Text(vec!["ok".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    let requests = h.backend.requests();
    assert!(heard(&requests[2], "worker failed"));
    assert!(heard(&requests[2], "connection reset"));
}

#[tokio::test]
async fn a_worker_that_never_stops_calling_tools_is_stopped_at_the_round_limit() {
    let mut replies = vec![dispatch("d1", "worker")];
    // One past the limit: it calls a tool even when asked only for its report.
    replies
        .extend((0..51).map(|i| Scripted::calls(&format!("r{i}"), "read_file", r#"{"path":"a"}"#)));
    replies.push(Scripted::Text(vec!["ok".to_owned()]));
    let h = harness_with(replies, worker_agents());
    let conv = h.conversation();
    run(&h, conv, true).await;
    let requests = h.backend.requests();
    assert_eq!(
        h.tools.calls.lock().unwrap().len(),
        50,
        "50 rounds, then stop"
    );
    assert!(heard(
        requests.last().unwrap(),
        "stopped after 50 rounds of tool calls"
    ));
    // requests[0] is the coordinator's.
    assert!(!heard(&requests[40], "rounds of tool calls are left"));
    assert!(heard(&requests[41], "10 rounds of tool calls are left"));
    assert!(!heard(
        &requests[50],
        "Your rounds of tool calls are used up"
    ));
    assert!(heard(
        &requests[51],
        "Your rounds of tool calls are used up"
    ));
}

/// A team whose implementer uses all its rounds on its first task, answers the
/// request for its report with `last`, and is then given a second task. What
/// the lead and the implementer were sent.
async fn implementer_out_of_rounds(
    last: Scripted,
) -> (
    Vec<ws_context::BackendRequest>,
    Vec<ws_context::BackendRequest>,
) {
    let h = harness_full(Vec::new(), worker_agents(), vec![std::time::Duration::ZERO]);
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(dispatch("d2", "implementer"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    // A rate limit on the way is waited out, and costs it no round.
    worker(rate_limit());
    for i in 0..50 {
        worker(Scripted::calls(&format!("r{i}"), "read_file", "{}"));
    }
    worker(last);
    worker(Scripted::Text(vec!["finished the parser".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;
    assert_eq!(h.tools.calls.lock().unwrap().len(), 50);
    (to_model(&h, "fake-1"), to_model(&h, "fake-2"))
}

#[tokio::test(start_paused = true)]
async fn a_worker_out_of_rounds_still_reports_and_remembers() {
    let report = Scripted::Text(vec!["the parser lacks strings".to_owned()]);
    let (lead, worker) = implementer_out_of_rounds(report).await;
    assert!(heard(&lead[2], "reported:"), "not a failure");
    assert!(heard(&lead[2], "the parser lacks strings"));
    assert!(heard(&lead[2], "may be unfinished"));
    assert!(heard(worker.last().unwrap(), "the parser lacks strings"));
}

#[tokio::test(start_paused = true)]
async fn a_worker_whose_last_report_fails_still_remembers_its_work() {
    let broken = Scripted::RefusesToStart {
        error: ws_context::BackendError::Http {
            backend: "fake".into(),
            status: 400,
            message: "bad request".to_owned(),
        },
    };
    let (lead, worker) = implementer_out_of_rounds(broken).await;
    assert!(heard(&lead[2], "failed:"));
    // Its first task, 50 calls with their results, and the new task.
    assert_eq!(worker.last().unwrap().view.messages.len(), 102);
}

#[tokio::test]
async fn cancelling_while_a_worker_waits_for_approval_ends_it_without_hanging() {
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            Scripted::calls("w1", "write_file", r#"{"path":"a","content":"x"}"#),
            Scripted::Text(vec!["never reached".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel(64);
    let orch = h.orch.clone();
    let token = cancel.clone();
    let turn = tokio::spawn(async move { orch.run_turn(conv, tx, token).await });
    while let Some(e) = rx.recv().await {
        if matches!(e, TurnEvent::ApprovalRequired { .. }) {
            cancel.cancel();
        }
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), turn)
        .await
        .expect("the turn ended")
        .unwrap()
        .unwrap();
    assert!(
        h.tools.calls.lock().unwrap().is_empty(),
        "the write never ran"
    );
    assert_eq!(
        h.backend.requests().len(),
        2,
        "no model call after the cancel"
    );
}

// ---- post_message misuse ----------------------------------------------------

#[tokio::test]
async fn post_message_from_the_coordinator_or_without_text_is_an_error_result() {
    let h = harness_with(
        vec![
            Scripted::calls("p1", "post_message", r#"{"text":"hi"}"#), // not a worker
            dispatch("d1", "worker"),
            Scripted::calls("p2", "post_message", r#"{"to":"x"}"#), // no text
            Scripted::Text(vec!["done".to_owned()]),
            Scripted::Text(vec!["ok".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    let requests = h.backend.requests();
    assert!(
        heard(&requests[1], "post_message is for helpers"),
        "coordinator"
    );
    assert!(
        heard(&requests[3], "post_message is for helpers"),
        "missing text"
    );
}

#[tokio::test]
async fn a_worker_whose_model_fails_moves_down_the_fallbacks_and_the_coordinator_is_told() {
    let overloaded = || ws_context::BackendError::Http {
        backend: "fake".into(),
        status: 529,
        message: "overloaded".to_owned(),
    };
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            // The worker on the chat's model, then on each fallback in turn.
            Scripted::RefusesToStart {
                error: overloaded(),
            },
            Scripted::FailsAfter {
                deltas: vec!["half".to_owned()],
                error: "connection reset".to_owned(),
            },
            Scripted::Text(vec!["done".to_owned()]),
            // Back in the coordinator's turn.
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        worker_agents(),
    );
    h.orch.set_worker_fallbacks(vec![
        // Not a backend here: skipped, not a failure.
        ModelRef::new("gone", "x"),
        ModelRef::new("fake", "fake-2"),
        ModelRef::new("fake", "fake-3"),
    ]);
    let conv = h.conversation();
    run(&h, conv, true).await;

    let requests = h.backend.requests();
    let models: Vec<&str> = requests.iter().map(|r| r.model.model_id.as_str()).collect();
    assert_eq!(
        models,
        ["fake-1", "fake-1", "fake-2", "fake-3", "fake-1"],
        "only the worker moves; the coordinator stays on the chat's model"
    );
    assert!(
        !heard(&requests[3], "half"),
        "the failed round's partial reply is dropped, not shown to the next model"
    );
    assert!(heard(
        &requests[4],
        "worker finished on fake/fake-3 because fake/fake-1 failed"
    ));

    let switches: Vec<(String, String)> = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .flat_map(|e| match e.kind {
            ws_context::EventKind::HelperLog { entries, .. } => entries,
            _ => Vec::new(),
        })
        .filter_map(|e| match e {
            ws_context::HelperEntry::Switch { from, to, .. } => Some((from, to)),
            _ => None,
        })
        .collect();
    assert_eq!(
        switches,
        [
            ("fake/fake-1".to_owned(), "fake/fake-2".to_owned()),
            ("fake/fake-2".to_owned(), "fake/fake-3".to_owned())
        ]
    );
}

#[tokio::test]
async fn workers_start_on_the_worker_model_and_an_agent_can_name_its_own() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("coder.md"),
        "---\nname: coder\ndescription: writes code\nmodel: fake/fake-9\n---\nYou code.",
    )
    .unwrap();
    let call = |id: &str, agent: &str| {
        (
            id.to_owned(),
            "dispatch_agent".to_owned(),
            serde_json::json!({ "agent": agent, "prompt": "do it" }).to_string(),
        )
    };
    let h = harness_with(
        vec![
            Scripted::CallsTools(vec![call("d1", "worker"), call("d2", "coder")]),
            Scripted::Text(vec!["worker done".to_owned()]),
            Scripted::Text(vec!["coder done".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        Some(Arc::new(ws_core::Agents::load(dir.path()).with_worker())),
    );
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let conv = h.conversation();
    run(&h, conv, true).await;

    let models: Vec<String> = h
        .backend
        .requests()
        .iter()
        .map(|r| r.model.model_id.clone())
        .collect();
    assert_eq!(
        models,
        ["fake-1", "fake-2", "fake-9", "fake-1"],
        "the lead stays on the chat's model; the coder's own model beats the setting"
    );
    let shown: Vec<String> = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .flat_map(|e| match e.kind {
            ws_context::EventKind::HelperLog { entries, .. } => entries,
            _ => Vec::new(),
        })
        .filter_map(|e| match e {
            ws_context::HelperEntry::Model { name } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(
        shown,
        ["fake/fake-2", "fake/fake-9"],
        "each worker says which model it is on"
    );
}

#[tokio::test]
async fn the_coordinator_itself_never_falls_back() {
    let h = harness(vec![Scripted::RefusesToStart {
        error: ws_context::BackendError::Http {
            backend: "fake".into(),
            status: 529,
            message: "overloaded".to_owned(),
        },
    }]);
    h.orch
        .set_worker_fallbacks(vec![ModelRef::new("fake", "fake-2")]);
    let conv = h.conversation();
    let (tx, _rx) = mpsc::channel(64);
    let result = h.orch.run_turn(conv, tx, CancellationToken::new()).await;
    assert!(result.is_err(), "the turn fails as before");
    assert_eq!(h.backend.requests().len(), 1, "no second model was tried");
}

#[tokio::test]
async fn a_worker_whose_connection_drops_retries_the_same_model_before_falling_back() {
    let h = harness_full(
        vec![
            dispatch("d1", "worker"),
            Scripted::FailsAfter {
                deltas: vec!["half".to_owned()],
                error: "connection reset".to_owned(),
            },
            Scripted::Text(vec!["done".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        worker_agents(),
        vec![std::time::Duration::ZERO],
    );
    h.orch
        .set_worker_fallbacks(vec![ModelRef::new("fake", "fake-2")]);
    let conv = h.conversation();
    run(&h, conv, true).await;

    let requests = h.backend.requests();
    let models: Vec<&str> = requests.iter().map(|r| r.model.model_id.as_str()).collect();
    assert_eq!(
        models,
        ["fake-1", "fake-1", "fake-1", "fake-1"],
        "no fallback for a dropped line"
    );
    assert!(
        !heard(&requests[2], "half"),
        "the cut-off round starts clean"
    );
    assert_eq!(helper_retries(&h, conv), 1);
}

/// How many times helpers waited and tried a step again in `conv`.
fn helper_retries(h: &Harness, conv: ws_context::ConvId) -> usize {
    h.store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .flat_map(|e| match e.kind {
            ws_context::EventKind::HelperLog { entries, .. } => entries,
            _ => Vec::new(),
        })
        .filter(|e| matches!(e, ws_context::HelperEntry::Retry { .. }))
        .count()
}

fn rate_limit() -> Scripted {
    Scripted::RefusesToStart {
        error: ws_context::BackendError::Http {
            backend: "fake".into(),
            status: 429,
            message: "Rate limit reached on tokens per minute".to_owned(),
        },
    }
}

/// The worker's models when its first reply is `trouble`, with these fallbacks.
async fn troubled_worker(trouble: Scripted, fallbacks: Vec<ModelRef>) -> (Vec<String>, usize) {
    let h = harness_full(
        vec![
            dispatch("d1", "worker"),
            trouble,
            Scripted::Text(vec!["done".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        worker_agents(),
        vec![std::time::Duration::ZERO],
    );
    h.orch.set_worker_fallbacks(fallbacks);
    let conv = h.conversation();
    run(&h, conv, true).await;
    let models = h
        .backend
        .requests()
        .iter()
        .map(|r| r.model.model_id.clone())
        .collect();
    (models, helper_retries(&h, conv))
}

#[tokio::test]
async fn a_worker_gets_every_wait_again_for_each_step_it_is_rate_limited_on() {
    // One wait each time: a worker that spent it on its first step still
    // waits out a rate limit on a later one.
    let h = harness_full(
        vec![
            dispatch("d1", "worker"),
            rate_limit(),
            Scripted::calls("w1", "read_file", "{}"),
            rate_limit(),
            Scripted::Text(vec!["done".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        worker_agents(),
        vec![std::time::Duration::ZERO],
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    assert_eq!(helper_retries(&h, conv), 2);
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 6);
    assert!(
        heard(&requests[5], "done") && !heard(&requests[5], "Rate limit"),
        "the lead hears the worker's report, not its failure"
    );
}

#[tokio::test]
async fn a_rate_limited_worker_waits_and_retries_when_it_has_nowhere_else_to_go() {
    let (models, retries) = troubled_worker(rate_limit(), Vec::new()).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-1", "fake-1"]);
    assert_eq!(retries, 1);
}

#[tokio::test]
async fn a_rate_limited_worker_with_a_fallback_moves_on_at_once() {
    let (models, retries) =
        troubled_worker(rate_limit(), vec![ModelRef::new("fake", "fake-2")]).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-2", "fake-1"]);
    assert_eq!(retries, 0);
}

fn outage() -> Scripted {
    Scripted::RefusesToStart {
        error: ws_context::BackendError::Http {
            backend: "fake".into(),
            status: 503,
            message: "Service temporarily unavailable".to_owned(),
        },
    }
}

#[tokio::test]
async fn a_worker_waits_out_its_providers_outage_or_moves_to_a_fallback() {
    let (models, retries) = troubled_worker(outage(), Vec::new()).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-1", "fake-1"]);
    assert_eq!(retries, 1);

    let (models, retries) = troubled_worker(outage(), vec![ModelRef::new("fake", "fake-2")]).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-2", "fake-1"]);
    assert_eq!(retries, 0);
}

/// A reply that comes only after `minutes`; the tests' clock skips the wait.
fn after(minutes: u64) -> Scripted {
    Scripted::Delayed {
        delay: std::time::Duration::from_secs(minutes * 60),
        then: Box::new(Scripted::Text(vec!["late".to_owned()])),
    }
}

#[tokio::test(start_paused = true)]
async fn a_worker_whose_model_goes_silent_is_not_waited_on_for_ever() {
    let fallback = vec![ModelRef::new("fake", "fake-2")];
    let (models, _) = troubled_worker(after(60), fallback.clone()).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-2", "fake-1"]);

    let (models, retries) = troubled_worker(after(60), Vec::new()).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-1", "fake-1"]);
    assert_eq!(retries, 1);

    // Slow is not silent: a model that takes nine minutes is let finish.
    let (models, retries) = troubled_worker(after(9), fallback).await;
    assert_eq!(models, ["fake-1", "fake-1", "fake-1"]);
    assert_eq!(retries, 0);
}

#[tokio::test]
async fn a_helper_works_in_its_own_copy_and_the_coordinator_is_told_where_its_changes_are() {
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            Scripted::calls("w1", "write_file", r#"{"path":"a.rs"}"#),
            Scripted::Text(vec!["wrote a.rs".to_owned()]),
            Scripted::Text(vec!["all done".to_owned()]),
        ],
        worker_agents(),
    );
    let copy = Arc::new(FakeTools::default());
    h.tools.copy.lock().unwrap().replace(copy.clone());
    let conv = h.conversation();
    // Approvals are refused: the copy's host is a FakeTools too, so write_file
    // still asks; the call is recorded only if it went to the copy.
    run(&h, conv, true).await;

    assert!(
        h.tools.calls.lock().unwrap().is_empty(),
        "nothing ran in the project"
    );
    assert_eq!(
        copy.calls.lock().unwrap().len(),
        1,
        "the helper's call ran in its copy"
    );
    assert_eq!(*h.tools.sealed.lock().unwrap(), ["worker: do it"]);

    let requests = h.backend.requests();
    assert!(heard(requests.last().unwrap(), "on branch ws/"));
    let isolated = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .flat_map(|e| match e.kind {
            ws_context::EventKind::HelperLog { entries, .. } => entries,
            _ => Vec::new(),
        })
        .any(|e| matches!(e, ws_context::HelperEntry::Isolated { ref branch, .. } if own(branch) == "d1"));
    assert!(isolated, "the log says where it worked");
}

// ---- a coordinated turn: workers in the background, the lead in the chat ----

/// Run a coordinated turn, approving everything.
async fn run_team(h: &Harness, conv: ws_context::ConvId) -> Vec<TurnEvent> {
    let (tx, mut rx) = mpsc::channel(256);
    let orch = h.orch.clone();
    let turn =
        tokio::spawn(async move { orch.run_team_turn(conv, tx, CancellationToken::new()).await });
    let mut seen = Vec::new();
    while let Some(e) = rx.recv().await {
        if let TurnEvent::ApprovalRequired { call_id, .. } = &e {
            h.orch.resolve_approval(call_id, true);
        }
        if let TurnEvent::Question { call_id, .. } = &e {
            assert!(h.orch.answer_question(call_id, "go ahead".to_owned()));
        }
        seen.push(e);
    }
    turn.await.unwrap().unwrap();
    seen
}

/// The requests one model got, in order.
fn to_model(h: &Harness, model: &str) -> Vec<ws_context::BackendRequest> {
    h.backend
        .requests()
        .into_iter()
        .filter(|r| r.model.model_id == model)
        .collect()
}

fn later(secs: u64, then: Scripted) -> Scripted {
    Scripted::Delayed {
        delay: std::time::Duration::from_secs(secs),
        then: Box::new(then),
    }
}

#[tokio::test(start_paused = true)]
async fn a_worker_asks_the_lead_mid_task_and_works_on_with_its_answer() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(dispatch("d1", "worker"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::calls(
        "p1",
        "post_message",
        r#"{"text":"use km","to":"worker"}"#,
    ));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["all done".to_owned()]));
    worker(Scripted::calls(
        "q1",
        "post_message",
        r#"{"text":"km or mi?","to":"lead"}"#,
    ));
    worker(later(
        10,
        Scripted::calls("r1", "read_file", r#"{"path":"a.rs"}"#),
    ));
    worker(Scripted::Text(vec!["used km".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    let (lead, worker) = (to_model(&h, "fake-1"), to_model(&h, "fake-2"));
    assert_eq!((lead.len(), worker.len()), (5, 3));
    assert!(
        lead[0].tools.iter().any(|t| t.name == "wait_for_team"),
        "the lead is offered wait_for_team"
    );
    assert!(
        heard(&lead[1], "Started worker (d1)"),
        "dispatch returns at once"
    );
    assert!(heard(&lead[2], "km or mi?"), "the lead hears the question");
    assert!(
        heard(&worker[2], "from lead (to worker): use km"),
        "the worker hears the answer before its next step"
    );
    assert!(heard(&lead[4], "used km"), "the lead gets the report");
    assert!(heard(&lead[4], "No one is working now."));

    let lead_said = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .any(|e| matches!(e.kind, ws_context::EventKind::Team(p) if p.from == "lead" && p.text == "use km"));
    assert!(lead_said, "the lead's message is in the team chat");
}

#[tokio::test(start_paused = true)]
async fn a_worker_that_finishes_early_frees_the_lead_to_start_the_next() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("coder.md"),
        "---\nname: coder\ndescription: slow\nmodel: fake/fake-9\n---\nYou code.",
    )
    .unwrap();
    let h = harness_with(
        Vec::new(),
        Some(Arc::new(ws_core::Agents::load(dir.path()).with_worker())),
    );
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let start = |id: &str, agent: &str| {
        (
            id.to_owned(),
            "dispatch_agent".to_owned(),
            serde_json::json!({ "agent": agent, "prompt": "go" }).to_string(),
        )
    };
    let lead = |s| h.backend.script_for("fake-1", s);
    lead(Scripted::CallsTools(vec![
        start("d1", "worker"),
        start("d2", "coder"),
    ]));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(dispatch("d3", "worker"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::calls("w3", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["all done".to_owned()]));
    h.backend
        .script_for("fake-2", Scripted::Text(vec!["d1 done".to_owned()]));
    h.backend
        .script_for("fake-2", Scripted::Text(vec!["d3 done".to_owned()]));
    h.backend.script_for(
        "fake-9",
        later(30, Scripted::Text(vec!["d2 done".to_owned()])),
    );
    let conv = h.conversation();
    run_team(&h, conv).await;

    let lead = to_model(&h, "fake-1");
    assert_eq!(lead.len(), 6);
    assert!(heard(&lead[2], "d1 done") && heard(&lead[2], "Still working: coder (d2)"));
    assert!(!heard(&lead[2], "d2 done"), "the slow one is still going");
    assert!(heard(&lead[4], "d3 done") && heard(&lead[4], "Still working: coder (d2)"));
    assert!(heard(&lead[5], "d2 done") && heard(&lead[5], "No one is working now."));
}

#[tokio::test(start_paused = true)]
async fn a_lead_that_stops_early_still_waits_for_its_workers() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    h.backend.script_for("fake-1", dispatch("d1", "worker"));
    h.backend
        .script_for("fake-1", Scripted::Text(vec!["done already".to_owned()]));
    h.backend.script_for(
        "fake-2",
        later(5, Scripted::Text(vec!["late report".to_owned()])),
    );
    let conv = h.conversation();
    run_team(&h, conv).await;

    let reported = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .any(|e| matches!(e.kind, ws_context::EventKind::Team(p) if p.text == "late report"));
    assert!(
        reported,
        "the worker ran to its end, and its report reached the chat"
    );
}

#[tokio::test]
async fn a_coordinated_message_runs_as_a_team() {
    let h = harness_with(vec![Scripted::Text(vec!["ok".to_owned()])], worker_agents());
    let conv = h
        .orch
        .create_conversation("t", ModelRef::new("fake", "fake-1"))
        .unwrap();
    h.orch
        .append_user_message(
            conv,
            vec![
                Part::text(ws_core::skills::envelope("coordinate", "built-in", "lead")),
                Part::text("build it"),
            ],
        )
        .unwrap();
    run(&h, conv, true).await;
    let first = &h.backend.requests()[0];
    assert!(first.tools.iter().any(|t| t.name == "wait_for_team"));

    // A plain message to the same chat does not.
    h.orch
        .append_user_message(conv, vec![Part::text("thanks")])
        .unwrap();
    run(&h, conv, true).await;
    let second = &h.backend.requests()[1];
    assert!(!second.tools.iter().any(|t| t.name == "wait_for_team"));
}

#[tokio::test]
async fn rules_let_routine_calls_run_without_asking() {
    let h = harness(vec![
        Scripted::calls("w1", "write_file", r#"{"path":"a.rs"}"#),
        Scripted::Text(vec!["done".to_owned()]),
    ]);
    h.orch.set_rules(ws_core::rules::ApprovalRules {
        edits: true,
        commands: Vec::new(),
    });
    let conv = h.conversation();
    // Declining every approval: the write must not have needed one.
    let events = run(&h, conv, false).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, TurnEvent::ApprovalRequired { .. }))
    );
    assert_eq!(h.tools.calls.lock().unwrap().len(), 1, "it ran");
}

#[tokio::test(start_paused = true)]
async fn the_lead_asks_the_user_while_workers_go_on() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    lead(dispatch("d1", "worker"));
    lead(Scripted::calls(
        "a1",
        "ask_user",
        r#"{"question":"Delete the old parser?"}"#,
    ));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["all done".to_owned()]));
    h.backend
        .script_for("fake-2", Scripted::Text(vec!["worker done".to_owned()]));
    let conv = h.conversation();
    let events = run_team(&h, conv).await;

    assert!(events.iter().any(
        |e| matches!(e, TurnEvent::Question { text, .. } if text == "Delete the old parser?")
    ));
    let lead = to_model(&h, "fake-1");
    assert!(
        heard(&lead[2], "go ahead"),
        "the answer is the tool's result"
    );
    assert!(lead[0].tools.iter().any(|t| t.name == "ask_user"));
    let said: Vec<(ws_context::TeamWhat, String)> = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            ws_context::EventKind::Team(p)
                if matches!(
                    p.what,
                    ws_context::TeamWhat::Question | ws_context::TeamWhat::Answer
                ) =>
            {
                Some((p.what, p.text))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        said,
        [
            (
                ws_context::TeamWhat::Question,
                "Delete the old parser?".to_owned()
            ),
            (ws_context::TeamWhat::Answer, "go ahead".to_owned()),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_note_from_the_user_reaches_the_lead_and_the_workers() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    lead(dispatch("d1", "worker"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["all done".to_owned()]));
    let worker = |s| h.backend.script_for("fake-2", s);
    worker(later(
        5,
        Scripted::calls("r1", "read_file", r#"{"path":"a.rs"}"#),
    ));
    worker(later(5, Scripted::Text(vec!["worker done".to_owned()])));
    let conv = h.conversation();
    assert!(
        h.orch.user_note(conv, "no team yet").is_err(),
        "nothing to tell before a team runs"
    );

    let (tx, mut rx) = mpsc::channel(256);
    let orch = h.orch.clone();
    let turn =
        tokio::spawn(async move { orch.run_team_turn(conv, tx, CancellationToken::new()).await });
    let mut told = false;
    while let Some(e) = rx.recv().await {
        if !told
            && matches!(&e, TurnEvent::Team { post, .. } if post.what == ws_context::TeamWhat::Brief)
        {
            h.orch.user_note(conv, "use metric units").unwrap();
            told = true;
        }
    }
    turn.await.unwrap().unwrap();

    let (lead, worker) = (to_model(&h, "fake-1"), to_model(&h, "fake-2"));
    assert!(
        heard(&lead[2], "from you: use metric units"),
        "the lead hears it first"
    );
    assert!(
        heard(&worker[1], "from you: use metric units"),
        "and so do the workers"
    );
}

#[tokio::test(start_paused = true)]
async fn team_only_tools_reach_the_lead_and_workers_and_never_a_plain_chat() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(Scripted::calls(
        "k1",
        "rea_call",
        r#"{"tool":"binary_overview"}"#,
    ));
    lead(dispatch("d1", "worker"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::calls("k2", "rea_call", r#"{"tool":"xrefs"}"#));
    worker(Scripted::Text(vec!["found it".to_owned()]));
    let conv = h.conversation();
    let seen = run_team(&h, conv).await;
    let asked = seen
        .iter()
        .filter(|e| matches!(e, TurnEvent::ApprovalRequired { name, .. } if name == "rea_call"))
        .count();
    assert_eq!(
        asked, 2,
        "every team-only call asks, the lead's and the worker's"
    );

    let has = |r: &ws_context::BackendRequest| r.tools.iter().any(|t| t.name == "rea_call");
    let (lead, worker) = (to_model(&h, "fake-1"), to_model(&h, "fake-2"));
    assert!(has(&lead[0]), "the lead is offered the team's tools");
    assert!(has(&worker[0]), "so are its workers");
    assert!(
        heard(&lead[1], "decompiled"),
        "the lead's call ran in the kit"
    );
    assert_eq!(*h.kit.calls.lock().unwrap(), ["rea_call", "rea_call"]);
    assert!(
        h.tools.calls.lock().unwrap().is_empty(),
        "nothing went to the ordinary tools"
    );

    // The same chat without Coordinate: no team, so no team tools.
    h.backend
        .script_for("fake-1", Scripted::Text(vec!["plain".to_owned()]));
    h.orch
        .append_user_message(conv, vec![Part::text("and now?")])
        .unwrap();
    run(&h, conv, true).await;
    let last = to_model(&h, "fake-1").pop().unwrap();
    assert!(!has(&last), "a plain turn is not offered them");
}

#[tokio::test(start_paused = true)]
async fn a_role_with_its_own_model_starts_on_it_and_the_rest_use_the_worker_model() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    h.orch.set_role_models(std::collections::BTreeMap::from([(
        "tester".to_owned(),
        ModelRef::new("fake", "fake-3"),
    )]));
    let lead = |s| h.backend.script_for("fake-1", s);
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(dispatch("d2", "tester"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    h.backend
        .script_for("fake-2", Scripted::Text(vec!["built it".to_owned()]));
    h.backend
        .script_for("fake-3", Scripted::Text(vec!["tests pass".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    let system = |r: &ws_context::BackendRequest| r.view.system.clone().unwrap_or_default();
    let implementer = to_model(&h, "fake-2");
    let tester = to_model(&h, "fake-3");
    assert_eq!((implementer.len(), tester.len()), (1, 1));
    assert!(system(&implementer[0]).starts_with("You are one of the team's implementers"));
    assert!(
        system(&tester[0]).starts_with("You are the team's tester"),
        "the tester is on its own model"
    );
}

#[tokio::test(start_paused = true)]
async fn a_role_with_its_own_fallbacks_moves_down_them_not_the_shared_list() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch.set_role_models(std::collections::BTreeMap::from([(
        "tester".to_owned(),
        ModelRef::new("fake", "fake-3"),
    )]));
    h.orch
        .set_worker_fallbacks(vec![ModelRef::new("fake", "fake-2")]);
    h.orch
        .set_role_fallbacks(std::collections::BTreeMap::from([(
            "tester".to_owned(),
            vec![ModelRef::new("fake", "fake-4")],
        )]));
    let lead = |s| h.backend.script_for("fake-1", s);
    lead(dispatch("d1", "tester"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    h.backend.script_for(
        "fake-3",
        Scripted::RefusesToStart {
            error: ws_context::BackendError::Http {
                backend: "fake".into(),
                status: 529,
                message: "overloaded".to_owned(),
            },
        },
    );
    h.backend
        .script_for("fake-4", Scripted::Text(vec!["tests pass".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    assert_eq!(to_model(&h, "fake-4").len(), 1, "the tester's own fallback");
    assert!(to_model(&h, "fake-2").is_empty(), "not the shared list");
}

#[tokio::test(start_paused = true)]
async fn a_team_role_remembers_its_earlier_task_in_the_run() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(dispatch("d2", "implementer"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::Text(vec!["built the parser".to_owned()]));
    worker(Scripted::Text(vec!["fixed the parser".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    let (lead, worker) = (to_model(&h, "fake-1"), to_model(&h, "fake-2"));
    let dispatch_spec = lead[0]
        .tools
        .iter()
        .find(|t| t.name == "dispatch_agent")
        .unwrap();
    assert!(
        dispatch_spec.description.contains("docs-writer"),
        "the lead is offered the roles"
    );
    assert!(
        worker[0]
            .view
            .system
            .as_deref()
            .unwrap()
            .starts_with("You are one of the team's implementers"),
        "the role's own instructions"
    );
    assert_eq!(
        worker[1].view.messages.len(),
        3,
        "its first task, its report, the new task"
    );
    assert!(
        heard(&worker[1], "built the parser"),
        "it remembers its work"
    );
}

#[tokio::test(start_paused = true)]
async fn the_team_shares_a_board_and_a_stale_write_is_refused() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    let write = |id: &str, value: &str, version: i64| {
        Scripted::calls(
            id,
            "board_write",
            &serde_json::json!({"key": "api", "value": value, "version": version}).to_string(),
        )
    };
    lead(write("b1", "parse(s)", 0));
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::calls("r1", "board_read", "{}"));
    worker(write("b2", "parse(s, opts)", 0));
    worker(write("b3", "parse(s, opts)", 1));
    worker(Scripted::Text(vec!["changed the api".to_owned()]));
    let conv = h.conversation();
    let events = run_team(&h, conv).await;

    let (lead, worker) = (to_model(&h, "fake-1"), to_model(&h, "fake-2"));
    let offered = |r: &ws_context::BackendRequest| {
        r.tools.iter().any(|t| t.name == "board_read")
            && r.tools.iter().any(|t| t.name == "board_write")
    };
    assert!(offered(&lead[0]) && offered(&worker[0]));
    assert!(heard(&lead[1], "api is now at version 1"));
    assert!(heard(&worker[1], "api (version 1, by lead): parse(s)"));
    assert!(
        heard(&worker[2], "changed since you read it"),
        "a write from the wrong version is refused"
    );
    assert!(heard(&worker[3], "api is now at version 2"));

    let writes: Vec<(String, String)> = events
        .iter()
        .filter_map(|e| match e {
            TurnEvent::Team { post, .. } if post.what == ws_context::TeamWhat::Board => {
                Some((post.from.clone(), post.text.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        writes,
        [
            ("lead".to_owned(), "parse(s)".to_owned()),
            ("implementer".to_owned(), "parse(s, opts)".to_owned())
        ],
        "each write shows in the team chat; the refused one does not"
    );
    assert_eq!(
        h.store.lock().unwrap().team_board(conv).unwrap()[0].value,
        "parse(s, opts)",
        "the board outlasts the run, for the user to read"
    );
}

#[tokio::test(start_paused = true)]
async fn the_explorer_only_reads_even_when_it_tries_to_write() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(dispatch("d1", "explorer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(dispatch("d2", "implementer"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::calls(
        "x1",
        "write_file",
        r#"{"path":"notes.md","content":"my map"}"#,
    ));
    worker(Scripted::Text(vec!["mapped it".to_owned()]));
    worker(Scripted::Text(vec!["built it".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    let worker = to_model(&h, "fake-2");
    let offered =
        |r: &ws_context::BackendRequest, name: &str| r.tools.iter().any(|t| t.name == name);
    assert!(offered(&worker[0], "read_file") && offered(&worker[0], "board_write"));
    assert!(
        !offered(&worker[0], "write_file"),
        "the explorer is not offered a writer"
    );
    assert!(
        heard(&worker[1], "explorer only reads"),
        "and is refused one it calls"
    );
    assert!(
        h.tools.calls.lock().unwrap().is_empty(),
        "nothing was written"
    );
    assert!(
        offered(&worker[2], "write_file"),
        "an implementer still writes"
    );
}

#[tokio::test(start_paused = true)]
async fn a_role_runs_as_two_copies_at_most() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    let three = (1..=3)
        .map(|i| {
            (
                format!("d{i}"),
                "dispatch_agent".to_owned(),
                serde_json::json!({"agent": "implementer", "prompt": "do it"}).to_string(),
            )
        })
        .collect();
    lead(Scripted::CallsTools(three));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::Text(vec!["one".to_owned()]));
    worker(Scripted::Text(vec!["two".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    let lead = to_model(&h, "fake-1");
    assert!(heard(&lead[1], "Started implementer (d1)"));
    assert!(heard(&lead[1], "Started implementer-2 (d2)"));
    assert!(heard(&lead[1], "implementer is busy"), "no third copy");
    assert_eq!(to_model(&h, "fake-2").len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_team_run_shares_one_copy_and_saves_it_once_at_the_end() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    let copy = Arc::new(FakeTools {
        place: " of the copy",
        ..FakeTools::default()
    });
    h.tools.copy.lock().unwrap().replace(copy.clone());
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(Scripted::CallsTools(
        ["explorer", "implementer"]
            .iter()
            .enumerate()
            .map(|(i, role)| {
                (
                    format!("d{}", i + 1),
                    "dispatch_agent".to_owned(),
                    serde_json::json!({"agent": role, "prompt": "do it"}).to_string(),
                )
            })
            .collect(),
    ));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::Text(vec!["mapped".to_owned()]));
    worker(Scripted::Text(vec!["built".to_owned()]));
    let conv = h.conversation();
    run_team(&h, conv).await;

    assert_eq!(
        *h.tools.sealed.lock().unwrap(),
        ["Workspace team run"],
        "saved once, when the run ended"
    );
    let branches: Vec<String> = h
        .store
        .lock()
        .unwrap()
        .list_events(conv)
        .unwrap()
        .into_iter()
        .flat_map(|e| match e.kind {
            ws_context::EventKind::HelperLog { entries, .. } => entries,
            _ => Vec::new(),
        })
        .filter_map(|e| match e {
            ws_context::HelperEntry::Isolated { branch, .. } => Some(branch),
            _ => None,
        })
        .collect();
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0], branches[1], "one copy for both");
    assert_eq!(own(&branches[0]), "d1", "made for the first");
    for w in to_model(&h, "fake-2") {
        assert!(
            w.view
                .system
                .as_deref()
                .unwrap()
                .contains("OUTLINE of the copy"),
            "a worker is shown where it works, not the project"
        );
    }
    let lead = to_model(&h, "fake-1");
    assert!(heard(lead.last().unwrap(), "the team's shared copy"));
}

// ---- a team run Workspace closed on ----

/// What a kept role memory looks like: its first task and how far it got.
const KEPT_MEMORY: &str = r#"[{"role":"user","parts":[{"type":"text","text":"build the parser"}]},{"role":"assistant","parts":[{"type":"text","text":"started on the parser"}]}]"#;

#[tokio::test(start_paused = true)]
async fn a_team_run_keeps_its_copy_chat_and_memories_while_it_runs_and_forgets_them_after() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    h.tools
        .copy
        .lock()
        .unwrap()
        .replace(Arc::new(FakeTools::default()));
    let lead = |s| h.backend.script_for("fake-1", s);
    let worker = |s| h.backend.script_for("fake-2", s);
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls(
        "p1",
        "post_message",
        r#"{"text":"use the new parser"}"#,
    ));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    worker(Scripted::calls("r1", "read_file", r#"{"path":"a.rs"}"#));
    worker(later(120, Scripted::Text(vec!["built it".to_owned()])));
    let conv = h.conversation();

    let (tx, mut rx) = mpsc::channel(256);
    let orch = h.orch.clone();
    let turn =
        tokio::spawn(async move { orch.run_team_turn(conv, tx, CancellationToken::new()).await });
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    // Mid-run, while the worker waits on its model.
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    let kept = h
        .store
        .lock()
        .unwrap()
        .load_team_run(conv)
        .unwrap()
        .unwrap();
    let (copy, base) = kept.copy.unwrap();
    assert!(copy.starts_with("team-") && own(&copy) == "d1", "{copy}");
    assert_eq!(base, "abc123");
    assert!(kept.notes.iter().any(|n| n.text == "use the new parser"));
    let (copy, memory) = &kept.memories[0];
    assert_eq!(copy, "implementer");
    assert!(
        memory.contains("read_file done"),
        "kept after its first step: {memory}"
    );
    assert!(
        h.orch.interrupted_team_runs().is_empty(),
        "a run going now is not cut off"
    );

    turn.await.unwrap().unwrap();
    assert_eq!(h.store.lock().unwrap().load_team_run(conv).unwrap(), None);
}

#[tokio::test]
async fn a_lead_out_of_rounds_leaves_its_run_to_resume() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    h.tools
        .copy
        .lock()
        .unwrap()
        .replace(Arc::new(FakeTools::default()));
    let conv = h.conversation();
    let lead = |s| h.backend.script_for("fake-1", s);
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    for i in 0..78 {
        lead(Scripted::calls(&format!("c{i}"), "read_file", "{}"));
    }
    h.backend
        .script_for("fake-2", Scripted::Text(vec!["half done".to_owned()]));
    let (tx, mut rx) = mpsc::channel(1024);
    let orch = h.orch.clone();
    let turn =
        tokio::spawn(async move { orch.run_team_turn(conv, tx, CancellationToken::new()).await });
    while rx.recv().await.is_some() {}
    assert!(matches!(
        turn.await.unwrap(),
        Err(ws_core::CoreError::OutOfRounds(80))
    ));
    assert_eq!(h.orch.interrupted_team_runs(), vec![conv]);
    assert!(
        h.tools.sealed.lock().unwrap().is_empty(),
        "its copy stays open"
    );

    // Resumed: the same copy, then sealed as any finished run's is.
    lead(dispatch("d2", "implementer"));
    lead(Scripted::calls("w2", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    h.backend
        .script_for("fake-2", Scripted::Text(vec!["all done".to_owned()]));
    run_team(&h, conv).await;
    assert_eq!(h.tools.reopened.lock().unwrap().len(), 1);
    assert_eq!(*h.tools.sealed.lock().unwrap(), ["Workspace team run"]);
    assert!(h.orch.interrupted_team_runs().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_team_run_cut_off_resumes_with_its_chat_memory_and_copy() {
    let h = harness_with(Vec::new(), worker_agents());
    h.orch
        .set_worker_model(Some(ModelRef::new("fake", "fake-2")));
    h.tools
        .copy
        .lock()
        .unwrap()
        .replace(Arc::new(FakeTools::default()));
    let conv = h.conversation();
    // What a run left when Workspace closed on it.
    {
        let s = h.store.lock().unwrap();
        s.start_team_run(conv).unwrap();
        s.set_team_copy(conv, "team-d0", "abc123").unwrap();
        s.add_team_note(
            conv,
            &ws_store::TeamNote {
                sender: "implementer (d0)".to_owned(),
                recipient: None,
                text: "halfway through the parser".to_owned(),
            },
        )
        .unwrap();
        s.save_team_memory(conv, "implementer", KEPT_MEMORY)
            .unwrap();
    }
    assert_eq!(h.orch.interrupted_team_runs(), vec![conv]);

    let lead = |s| h.backend.script_for("fake-1", s);
    lead(dispatch("d1", "implementer"));
    lead(Scripted::calls("w1", "wait_for_team", "{}"));
    lead(Scripted::Text(vec!["done".to_owned()]));
    h.backend.script_for(
        "fake-2",
        Scripted::Text(vec!["finished the parser".to_owned()]),
    );
    run_team(&h, conv).await;

    let worker = to_model(&h, "fake-2");
    assert!(
        heard(&worker[0], "started on the parser"),
        "the role remembers"
    );
    assert_eq!(
        worker[0].view.messages.len(),
        3,
        "its task, its progress, the new task"
    );
    assert!(
        heard(
            to_model(&h, "fake-1").last().unwrap(),
            "halfway through the parser"
        ),
        "the lead hears the chat so far"
    );
    assert_eq!(
        *h.tools.reopened.lock().unwrap(),
        [("team-d0".to_owned(), "abc123".to_owned())],
        "the team's copy is picked up, not made again"
    );
    assert_eq!(*h.tools.sealed.lock().unwrap(), ["Workspace team run"]);
    assert!(h.orch.interrupted_team_runs().is_empty());
    assert_eq!(h.store.lock().unwrap().load_team_run(conv).unwrap(), None);
}

#[tokio::test]
async fn ending_a_cut_off_run_saves_its_copy_and_forgets_the_rest() {
    let h = harness_with(Vec::new(), worker_agents());
    h.tools
        .copy
        .lock()
        .unwrap()
        .replace(Arc::new(FakeTools::default()));
    let conv = h.conversation();
    {
        let s = h.store.lock().unwrap();
        s.start_team_run(conv).unwrap();
        s.set_team_copy(conv, "team-d0", "abc123").unwrap();
        s.save_team_memory(conv, "tester", KEPT_MEMORY).unwrap();
    }
    h.orch.end_team_run(conv).unwrap();
    assert_eq!(
        *h.tools.sealed.lock().unwrap(),
        ["Workspace team run (stopped)"]
    );
    assert!(h.orch.interrupted_team_runs().is_empty());
    assert_eq!(h.store.lock().unwrap().load_team_run(conv).unwrap(), None);
}

/// Stop works before the model has said a word, for the chat and for a worker.
#[tokio::test]
async fn stop_works_while_the_model_has_not_answered() {
    let slow = || Scripted::Delayed {
        delay: std::time::Duration::from_secs(20),
        then: Box::new(Scripted::Text(vec!["too late".to_owned()])),
    };
    let agents = Arc::new(ws_core::Agents::default().with_worker());
    for replies in [vec![slow()], vec![dispatch("d1", "worker"), slow(), slow()]] {
        let h = harness_with(replies, Some(agents.clone()));
        let conv = h.conversation();
        let cancel = CancellationToken::new();
        let (tx, mut rx) = mpsc::channel(64);
        let (orch, c) = (h.orch.clone(), cancel.clone());
        let turn = tokio::spawn(async move { orch.run_turn(conv, tx, c).await });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        cancel.cancel();
        let ended = async {
            while rx.recv().await.is_some() {}
            turn.await.unwrap().unwrap();
        };
        tokio::time::timeout(std::time::Duration::from_secs(3), ended)
            .await
            .expect("Stop waited for the model");
    }
}

/// One long turn reads far more than the model takes: what is sent stays
/// inside its window, the newest results whole.
#[tokio::test]
async fn a_long_turn_stays_inside_the_models_window() {
    let mut replies: Vec<_> = (0..78)
        .map(|i| Scripted::calls(&format!("c{i}"), "read_file", &format!(r#"{{"big":{i}}}"#)))
        .collect();
    replies.push(Scripted::Text(vec!["read it all".to_owned()]));
    let h = harness(replies);
    let conv = h.conversation();
    run(&h, conv, true).await;

    let text = |r: &ws_context::BackendRequest| -> Vec<String> {
        let parts = r.view.messages.iter().flat_map(|m| &m.parts);
        parts
            .filter_map(|p| match p {
                Part::ToolResult { content, .. } => content[0].as_text().map(str::to_owned),
                _ => None,
            })
            .collect()
    };
    let requests = h.backend.requests();
    assert_eq!(requests.len(), 79);
    let mut fresh_starts = 0;
    for (i, r) in requests.iter().enumerate() {
        let results = text(r);
        // The window is 8192 tokens: about 3 bytes each at the densest.
        let sent: usize = results.iter().map(String::len).sum();
        assert!(
            sent < 8192 * 3,
            "request {i} carries {sent} bytes of results"
        );
        if let Some(newest) = results.last() {
            assert!(
                newest.starts_with(&format!("result {}:", i - 1)),
                "{newest:.20}"
            );
        }
        // Each request repeats the one before it, which the provider has
        // cached, except now and then when old results are cut.
        if i > 0 && !results.starts_with(&text(&requests[i - 1])) {
            fresh_starts += 1;
        }
    }
    assert!(
        (1..=10).contains(&fresh_starts),
        "{fresh_starts} cache losses"
    );
    // The chat itself keeps everything.
    let kept = h.store.lock().unwrap().load_active_path(conv).unwrap();
    let whole = |m: &ws_context::Message| matches!(&m.parts[0], Part::ToolResult { content, .. } if content[0].as_text().unwrap().len() > 600);
    assert_eq!(kept.iter().filter(|m| whole(m)).count(), 78);
}

/// A local model uses tools, but has little room: it gets the file tools only,
/// and no more of a result than it can take. Coordinate does not apply to it.
#[tokio::test]
async fn a_model_that_works_alone_gets_what_fits_it() {
    let long = r#"{"lines":5000}"#;
    let h = harness_with(
        vec![
            Scripted::calls("c1", "read_file", long),
            Scripted::calls("c2", "search_files", long),
            Scripted::Text(vec!["read".to_owned()]),
        ],
        Some(Arc::new(ws_core::Agents::default().with_worker())),
    );
    h.backend.works_alone();
    let model = ModelRef::new("fake", "fake-1");
    assert!(h.orch.tools_enabled(&model) && !h.orch.teams_enabled(&model));

    let conv = h.conversation();
    h.orch
        .append_user_message(
            conv,
            vec![
                Part::text(ws_core::skills::envelope("coordinate", "built-in", "Lead.")),
                Part::text("do it"),
            ],
        )
        .unwrap();
    run(&h, conv, true).await;

    let requests = h.backend.requests();
    assert_eq!(requests.len(), 3);
    for r in &requests {
        let names: Vec<_> = r.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["read_file"]);
    }
    let result = |r: &ws_context::BackendRequest| match &r.view.messages.last().unwrap().parts[0] {
        Part::ToolResult { content, .. } => content[0].as_text().unwrap().to_owned(),
        other => panic!("{other:?}"),
    };
    // Of a file the start, and where to go on.
    let read = result(&requests[1]);
    let kept = read.lines().filter(|l| l.starts_with("line ")).count();
    assert!(
        read.len() < 8192 * 3 / 8 + 200 && kept > 100,
        "{}",
        read.len()
    );
    let left = format!("{} more lines follow", 5000 - kept);
    let next = format!("from_line {} ", kept + 1);
    assert!(read.contains(&left) && read.contains(&next), "{read}");
    // Of anything else the end too.
    let found = result(&requests[2]);
    assert!(found.starts_with("line 1\n") && found.contains("line 5000"));
    assert!(found.len() < 8192 * 3 / 8 + 200, "{}", found.len());
}

fn cut_off() -> Scripted {
    Scripted::CutOff {
        text: "Writing it now.".to_owned(),
        call: (
            "w1".to_owned(),
            "write_file".to_owned(),
            r#"{"path":"main.rs","content":"fn ma"#.to_owned(),
        ),
    }
}

/// A file that did not fit in the reply was never written: the user hears so,
/// now and on opening the chat again, and the model can go on.
#[tokio::test]
async fn a_reply_cut_off_at_its_limit_says_so() {
    let h = harness(vec![cut_off(), Scripted::Text(vec!["right".to_owned()])]);
    let conv = h.conversation();
    let events = run(&h, conv, true).await;

    assert!(h.tools.calls.lock().unwrap().is_empty());
    let failed = events.iter().any(
        |e| matches!(e, TurnEvent::Failed { error, .. } if error.contains("256 tokens") && error.contains("cut off")),
    );
    assert!(failed, "{events:?}");
    let saved = h.store.lock().unwrap().load_active_path(conv).unwrap();
    let last = saved.last().unwrap();
    assert!(
        matches!(&last.status, ws_context::MsgStatus::Failed { reason } if reason.contains("cut off"))
    );
    assert!(last.parts.contains(&Part::text("Writing it now.")));

    h.orch
        .append_user_message(conv, vec![Part::text("go on")])
        .unwrap();
    run(&h, conv, true).await;
    let request = h.backend.requests().pop().unwrap();
    for part in request.view.messages.iter().flat_map(|m| &m.parts) {
        if let Part::ToolCall { args_json, .. } = part {
            assert_eq!(
                args_json, "{}",
                "half a JSON text is refused by some servers"
            );
        }
    }
    assert!(heard(&request, "cut off"), "the model is not told why");
}

#[tokio::test]
async fn a_helper_cut_off_at_its_limit_does_not_report_success() {
    let h = harness_with(
        vec![
            dispatch("d1", "worker"),
            cut_off(),
            Scripted::Text(vec!["noted".to_owned()]),
        ],
        worker_agents(),
    );
    let conv = h.conversation();
    run(&h, conv, true).await;
    let request = h.backend.requests().pop().unwrap();
    assert!(heard(&request, "Writing it now.") && heard(&request, "cut off"));
}
