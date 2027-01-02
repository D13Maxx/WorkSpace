//! A real model, told of a tool: it must call it, and use what it gives.
//!
//! Gated behind `live-model`, and skipped without a model, as in CI. Run with the path of a Llama
//! 3.1+ or Qwen instruct GGUF, and `--release`, or it takes very long:
//!   WS_TEST_GGUF=path/to/model.gguf cargo test -p ws-engine --release \
//!     --features live-model --test live_model -- --nocapture
#![cfg(feature = "live-model")]
// Tests may unwrap and expect: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use futures_util::StreamExt as _;
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use ws_context::backend::{BackendEvent, BackendRequest, ChatBackend as _, StopReason};
use ws_context::ids::MsgId;
use ws_context::view::{RenderedMessage, RenderedView};
use ws_context::{Part, Role, ThinkingMode, ToolSpec};
use ws_engine::{LoadOptions, LocalBackend};

fn message(role: Role, parts: Vec<Part>) -> RenderedMessage {
    RenderedMessage {
        source_id: MsgId::new(),
        role,
        parts,
    }
}

fn tool(name: &str, description: &str, properties: serde_json::Value) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: serde_json::json!({
            "type": "object", "properties": properties, "required": ["path"]
        }),
    }
}

#[tokio::test]
async fn a_real_model_reads_and_writes_through_tools() {
    let Ok(path) = std::env::var("WS_TEST_GGUF") else {
        eprintln!("skipping: WS_TEST_GGUF names no model");
        return;
    };
    let backend = LocalBackend::start(None).unwrap();
    let began = Instant::now();
    let info = backend
        .load(path.into(), LoadOptions::default())
        .await
        .unwrap();
    eprintln!(
        "loaded in {:.1}s: {} context, calls {:?}, {} MiB",
        began.elapsed().as_secs_f32(),
        info.context_cap,
        info.calls,
        info.memory.total_mib()
    );
    let model = backend.loaded_model_ref().unwrap();
    assert!(
        backend.supports_tools(&model),
        "its template shows no tools"
    );

    let text = serde_json::json!({"type": "string"});
    let mut request = BackendRequest {
        model,
        view: RenderedView {
            system: Some("You work on the user's files with the tools.".to_owned()),
            messages: vec![message(
                Role::User,
                vec![Part::text(
                    "Read notes.txt. It names a fruit. Then write that fruit, in capital letters, to fruit.txt.",
                )],
            )],
        },
        max_output_tokens: 512,
        thinking: ThinkingMode::Off,
        raw_payloads: std::collections::BTreeMap::new(),
        blobs: std::collections::BTreeMap::new(),
        tools: vec![
            tool(
                "list_dir",
                "List one folder of the project.",
                serde_json::json!({"path": text}),
            ),
            tool(
                "read_file",
                "Read a text file.",
                serde_json::json!({"path": text}),
            ),
            tool(
                "write_file",
                "Create or overwrite a text file with the full content given.",
                serde_json::json!({"path": text, "content": text}),
            ),
        ],
    };
    let mut written = None;
    for round in 0..6 {
        let began = Instant::now();
        let mut events = backend
            .stream(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        let (mut said, mut calls, mut stop, mut reuse) = (String::new(), Vec::new(), None, (0, 0));
        while let Some(event) = events.next().await {
            match event {
                BackendEvent::TextDelta(t) => said.push_str(&t),
                BackendEvent::ToolCallDelta {
                    call_id,
                    name,
                    args_delta,
                } => {
                    calls.push((call_id, name.unwrap(), args_delta));
                }
                BackendEvent::PrefillProgress {
                    reused_tokens,
                    total_tokens,
                    ..
                } => {
                    reuse = (reused_tokens, total_tokens);
                }
                BackendEvent::Done { stop_reason } => stop = Some(stop_reason),
                BackendEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        eprintln!(
            "round {round}, {:.1}s, {} of {} prompt tokens kept: {said:?} {calls:?}",
            began.elapsed().as_secs_f32(),
            reuse.0,
            reuse.1
        );
        if calls.is_empty() {
            assert_eq!(stop, Some(StopReason::EndTurn));
            break;
        }
        assert_eq!(stop, Some(StopReason::ToolUse));
        let mut asked = vec![Part::text(said)];
        let mut results = Vec::new();
        for (call_id, name, args_json) in calls {
            let args: serde_json::Value = serde_json::from_str(&args_json).unwrap();
            let given = match name.as_str() {
                "read_file" => "Remember to buy a tangerine.".to_owned(),
                "write_file" => {
                    written = Some((args["path"].clone(), args["content"].clone()));
                    "written".to_owned()
                }
                "list_dir" => "notes.txt".to_owned(),
                other => format!("there is no tool called {other}"),
            };
            asked.push(Part::ToolCall {
                call_id: call_id.clone(),
                name,
                args_json,
            });
            results.push(Part::ToolResult {
                call_id,
                content: vec![Part::text(given)],
                is_error: false,
            });
        }
        request.view.messages.push(message(Role::Assistant, asked));
        request.view.messages.push(message(Role::Tool, results));
    }
    let (path, content) = written.expect("it wrote the file");
    assert_eq!(path, "fruit.txt");
    assert_eq!(content.as_str().unwrap().trim(), "TANGERINE");
}
