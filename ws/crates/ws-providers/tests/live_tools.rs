//! Live check that OpenAI and Gemini take tools and the results of their calls.
//!
//! Gated behind `live-tests` and never run in CI. It spends real tokens, a few
//! hundred for each model, and skips a provider with no key.
//!
//! Run with:
//!   cargo test -p ws-providers --features live-tests --test live_tools -- --nocapture
//!
//! Models come from the provider's list; name others with WS_LIVE_TOOLS, as
//! `openai/gpt-5-mini,gemini/gemini-3-pro`. OpenRouter speaks OpenAI's Responses
//! API too, so without an OpenAI key `openrouter/openai/gpt-5-mini` tries that
//! connection with its key; it is used only when named.
#![cfg(feature = "live-tests")]
// Tests may unwrap and expect: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use futures_util::StreamExt as _;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use ws_context::{
    BackendEvent, BackendId, BackendRequest, ChatBackend, DefaultProfiles, ModelRef, MsgId, Part,
    RenderedMessage, RenderedView, Role, ThinkingMode, ToolSpec,
};
use ws_providers::{GeminiBackend, OpenAiBackend};

fn message(role: Role, parts: Vec<Part>) -> RenderedMessage {
    RenderedMessage {
        source_id: MsgId::new(),
        role,
        parts,
    }
}

async fn ask(backend: &dyn ChatBackend, request: &BackendRequest) -> Vec<BackendEvent> {
    let started = backend.stream(request.clone(), CancellationToken::new());
    let events: Vec<_> = started.await.expect("it starts").collect().await;
    if let Some(BackendEvent::Error(e)) = events.last() {
        panic!("{}: {e}", request.model);
    }
    events
}

/// The model reads a file through a tool, then says what was in it: with the
/// stored reply sent back (a chat), its parts (a worker), and bare calls (a
/// chat that changed models).
async fn reads_a_file(backend: &dyn ChatBackend, model: ModelRef) {
    let question = "Read notes.txt with the tool, then tell me the word in it.";
    let mut request = BackendRequest {
        model: model.clone(),
        view: RenderedView {
            system: None,
            messages: vec![message(Role::User, vec![Part::text(question)])],
        },
        max_output_tokens: 2048,
        thinking: ThinkingMode::Off,
        raw_payloads: BTreeMap::new(),
        blobs: BTreeMap::new(),
        tools: vec![ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a file".to_owned(),
            // As a tool server writes them, not only what every API likes.
            input_schema: serde_json::json!({
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "lines": {"type": ["integer", "null"], "default": null},
                },
                "required": ["path"],
                "additionalProperties": false,
            }),
        }],
    };
    let (mut opaque, mut calls, mut raw) = (Vec::new(), Vec::new(), None);
    for event in ask(backend, &request).await {
        match event {
            BackendEvent::OpaqueBlock(o) => opaque.push(Part::Opaque(o)),
            BackendEvent::RawPayload(v) => raw = Some(v),
            BackendEvent::ToolCallDelta {
                call_id,
                name,
                args_delta,
            } => calls.push(Part::ToolCall {
                call_id,
                name: name.unwrap_or_default(),
                args_json: args_delta,
            }),
            _ => {}
        }
    }
    assert!(!calls.is_empty(), "{model} did not call the tool");
    eprintln!(
        "{model}: {} call(s), {} signed block(s) to send back",
        calls.len(),
        opaque.len()
    );
    let results = calls.iter().map(|c| match c {
        Part::ToolCall { call_id, .. } => Part::ToolResult {
            call_id: call_id.clone(),
            content: vec![Part::text("tangerine")],
            is_error: false,
        },
        _ => unreachable!("only calls"),
    });
    let results = message(Role::Tool, results.collect());
    for way in ["stored reply", "parts", "bare calls"] {
        let mut parts = if way == "bare calls" {
            Vec::new()
        } else {
            opaque.clone()
        };
        parts.extend(calls.clone());
        let asked = message(Role::Assistant, parts);
        request.raw_payloads.clear();
        if let Some(raw) = raw.clone().filter(|_| way == "stored reply") {
            request.raw_payloads.insert(asked.source_id, raw);
        }
        request.view.messages.truncate(1);
        request.view.messages.extend([asked, results.clone()]);
        let text: String = ask(backend, &request)
            .await
            .iter()
            .filter_map(|e| match e {
                BackendEvent::TextDelta(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            text.to_lowercase().contains("tangerine"),
            "{model}, {way}: {text}"
        );
        eprintln!("{model}, {way}: ok");
    }
}

#[tokio::test]
async fn openai_and_gemini_call_tools_and_take_the_results() {
    let openai = |id| OpenAiBackend::new(BackendId::new(id), Arc::new(DefaultProfiles));
    let gemini = GeminiBackend::new(BackendId::new("gemini"), Arc::new(DefaultProfiles));
    let backends: [Box<dyn ChatBackend>; 3] = [
        Box::new(openai("openai")),
        Box::new(gemini),
        Box::new(openai("openrouter").with_base_url("https://openrouter.ai/api")),
    ];
    let named = std::env::var("WS_LIVE_TOOLS").unwrap_or_default();
    for backend in backends {
        let id = backend.id();
        if !ws_secrets::SecretStore::new()
            .has_key(id.as_str())
            .unwrap_or(false)
        {
            eprintln!("skipping: no {id} key configured");
            continue;
        }
        let mut models: Vec<ModelRef> = named
            .split(',')
            .filter_map(|m| m.trim().strip_prefix(&format!("{id}/")))
            .map(|m| ModelRef::new(id.clone(), m))
            .collect();
        if models.is_empty() && id.as_str() != "openrouter" {
            // Small ones, the oldest and the newest: what they accept differs.
            let listed = backend.list_models().await.expect("list_models");
            models = listed.into_iter().map(|m| m.model).collect();
            models.retain(|m| {
                let small = ["mini", "flash"].iter().any(|s| m.model_id.contains(s));
                small && !m.model_id.contains("lite") && backend.supports_tools(m)
            });
            models.sort_by(|a, b| a.model_id.cmp(&b.model_id));
            let newest = models.pop();
            models.truncate(1);
            models.extend(newest);
        }
        for model in models {
            reads_a_file(backend.as_ref(), model).await;
        }
    }
}
