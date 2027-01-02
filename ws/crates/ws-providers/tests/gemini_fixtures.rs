//! Gemini decoder tests over recorded streams.

// Tests may unwrap and expect: a panic is the failure report.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use ws_context::{
    BackendError, BackendEvent, BackendId, BackendRequest, ModelRef, MsgId, Part, ProviderKind,
    RenderedMessage, RenderedView, Role, StopReason, ThinkingMode,
};
use ws_providers::gemini::build_body;
use ws_providers::stream::decode_body;
use ws_providers::{GeminiDecoder, StreamDecoder as _};

fn fixture(name: &str) -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/sse/gemini/");
    std::fs::read_to_string(format!("{path}{name}"))
        .unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

fn decode_chunked(name: &str, chunk_size: usize) -> (Vec<BackendEvent>, GeminiDecoder) {
    let body = fixture(name);
    let mut decoder = GeminiDecoder::new(BackendId::new("gemini"), "gemini-test-2026");
    let events = decode_body(&body, &mut decoder, chunk_size);
    (events, decoder)
}

fn decode(name: &str) -> (Vec<BackendEvent>, GeminiDecoder) {
    decode_chunked(name, usize::MAX)
}

fn text_of(events: &[BackendEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            BackendEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn reasoning_of(events: &[BackendEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            BackendEvent::ReasoningDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn opaque_of(events: &[BackendEvent]) -> Vec<&ws_context::ProviderOpaque> {
    events
        .iter()
        .filter_map(|e| match e {
            BackendEvent::OpaqueBlock(o) => Some(o),
            _ => None,
        })
        .collect()
}

#[test]
fn a_plain_reply_streams_its_text_and_finishes() {
    let (events, _) = decode("text_only.sse");

    assert_eq!(text_of(&events), "Hello, world!");
    assert!(opaque_of(&events).is_empty());
    assert!(matches!(
        events.last(),
        Some(BackendEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    ));
}

#[test]
fn consecutive_text_chunks_merge_into_one_part() {
    // Gemini sends a whole response per event, so a naive decoder produces one
    // part per chunk and replays a fragmented parts array.
    let (_, decoder) = decode("text_only.sse");
    let raw = decoder.raw_payload();
    let parts = raw["content"]["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 1, "three chunks, one part: {parts:#?}");
    assert_eq!(parts[0]["text"], "Hello, world!");
}

#[test]
fn thought_parts_are_reasoning_and_their_signature_is_replayable() {
    let (events, decoder) = decode("thinking_with_signature.sse");

    assert_eq!(reasoning_of(&events), "Let me multiply 127 by 43.");
    assert_eq!(text_of(&events), "The answer is 5461.");

    let opaque = opaque_of(&events);
    assert_eq!(opaque.len(), 1);
    assert_eq!(opaque[0].provider, ProviderKind::Gemini);
    assert_eq!(opaque[0].kind, "gemini.part_with_signature");
    assert_eq!(
        opaque[0]
            .payload
            .get("thoughtSignature")
            .and_then(|v| v.as_str()),
        Some("CtEBAVSoXO9sig-thinking-abc123")
    );

    // The signed part is kept byte-for-byte and not merged with its
    // neighbours, because the signature is validated against the exact array.
    let parts = decoder.raw_payload()["content"]["parts"]
        .as_array()
        .unwrap()
        .clone();
    let signed: Vec<_> = parts
        .iter()
        .filter(|p| p.get("thoughtSignature").is_some())
        .collect();
    assert_eq!(signed.len(), 1);
}

#[test]
fn a_signature_on_an_ordinary_part_is_kept_and_its_text_stays_visible() {
    // The case that breaks a naive decoder. `thoughtSignature` can appear on
    // any part; it is not a marker of thinking. Keying on it would hide
    // ordinary text as reasoning, and ignoring it on non-thought parts would
    // drop a signature that must be replayed.
    let (events, decoder) = decode("signature_on_plain_part.sse");

    assert_eq!(
        text_of(&events),
        "Here is the plan: step one.",
        "signed text is still the user's answer, not reasoning"
    );
    assert_eq!(
        reasoning_of(&events),
        "",
        "a signature alone must not mark content as thinking"
    );

    let opaque = opaque_of(&events);
    assert_eq!(opaque.len(), 1, "the signature must still be captured");
    assert_eq!(
        opaque[0]
            .payload
            .get("thoughtSignature")
            .and_then(|v| v.as_str()),
        Some("CtEBsig-on-ordinary-part-xyz789")
    );
    assert!(
        opaque[0].payload.get("thought").is_none(),
        "the stored part must not claim to be a thought"
    );

    let parts = decoder.raw_payload()["content"]["parts"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        parts[0]["thoughtSignature"],
        "CtEBsig-on-ordinary-part-xyz789"
    );
}

#[test]
fn hitting_the_output_cap_is_reported_as_max_tokens() {
    let (events, _) = decode("max_tokens.sse");
    assert_eq!(text_of(&events), "It begins but never");
    assert!(matches!(
        events.last(),
        Some(BackendEvent::Done {
            stop_reason: StopReason::MaxTokens
        })
    ));
}

#[test]
fn an_error_after_text_has_streamed_is_reported_and_not_retryable() {
    let (events, decoder) = decode("error_mid_stream.sse");

    assert_eq!(text_of(&events), "Partial answer that");
    assert!(decoder.has_started());

    let Some(BackendEvent::Error(BackendError::Http {
        status, message, ..
    })) = events.last()
    else {
        panic!("expected a trailing HTTP error, got {:?}", events.last());
    };
    assert_eq!(*status, 429);
    assert!(message.contains("quota"));
}

#[test]
fn a_stream_ending_without_a_finish_reason_is_a_protocol_error() {
    let body = fixture("text_only.sse");
    let truncated = &body[..body.find("finishReason").unwrap()];

    let mut decoder = GeminiDecoder::new(BackendId::new("gemini"), "gemini-test-2026");
    let mut events = decode_body(truncated, &mut decoder, usize::MAX);
    events.extend(decoder.finish());

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, BackendEvent::Done { .. })),
        "a truncated stream must not look like a clean finish"
    );
    assert!(matches!(
        events.last(),
        Some(BackendEvent::Error(BackendError::Protocol { .. }))
    ));
}

#[test]
fn decoding_is_identical_however_the_body_is_chunked() {
    for name in [
        "text_only.sse",
        "thinking_with_signature.sse",
        "signature_on_plain_part.sse",
        "max_tokens.sse",
    ] {
        let (whole, whole_dec) = decode(name);
        for chunk_size in [1, 3, 17, 64] {
            let (chunked, chunked_dec) = decode_chunked(name, chunk_size);
            assert_eq!(
                whole, chunked,
                "{name} decoded differently at chunk size {chunk_size}"
            );
            assert_eq!(
                whole_dec.raw_payload(),
                chunked_dec.raw_payload(),
                "{name} raw payload differed at chunk size {chunk_size}"
            );
        }
    }
}

/// Round trip: a recorded turn, stored, then replayed must
/// go back as the same parts array it arrived in.
#[test]
fn a_stored_turn_round_trips_into_the_next_requests_contents() {
    let (_, decoder) = decode("thinking_with_signature.sse");
    let raw = decoder.raw_payload();
    let original_parts = raw["content"]["parts"].clone();

    let assistant_id = MsgId::new();
    let mut req = BackendRequest {
        model: ModelRef::new("gemini", "gemini-test-2026"),
        view: RenderedView {
            system: Some("be brief".to_owned()),
            messages: vec![
                RenderedMessage {
                    source_id: MsgId::new(),
                    role: Role::User,
                    parts: vec![Part::text("what is 127 * 43")],
                },
                RenderedMessage {
                    source_id: assistant_id,
                    role: Role::Assistant,
                    parts: vec![Part::text("The answer is 5461.")],
                },
                RenderedMessage {
                    source_id: MsgId::new(),
                    role: Role::User,
                    parts: vec![Part::text("and plus one?")],
                },
            ],
        },
        max_output_tokens: 1024,
        thinking: ThinkingMode::Adaptive,
        raw_payloads: BTreeMap::new(),
        blobs: BTreeMap::new(),
        tools: Vec::new(),
    };
    req.raw_payloads.insert(assistant_id, raw.clone());

    let body = build_body(&req);
    let contents = body["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 3);
    assert_eq!(contents[0]["role"], "user");
    assert_eq!(contents[1]["role"], "model");
    assert_eq!(contents[2]["role"], "user");

    // The model turn goes back exactly as stored, signature and position
    // intact: Gemini validates the signature against this array.
    assert_eq!(
        contents[1]["parts"], original_parts,
        "the stored parts array must be replayed unchanged"
    );
    assert_eq!(body["systemInstruction"]["parts"][0]["text"], "be brief");
}

#[test]
fn the_raw_payload_records_the_model_version_the_response_reports() {
    let (_, decoder) = decode("text_only.sse");
    assert_eq!(
        decoder.raw_payload()["model"].as_str(),
        Some("gemini-test-2026")
    );
}

// ---- tools ------------------------------------------------------------

fn calls_of(events: &[BackendEvent]) -> Vec<(&str, Option<&str>, &str)> {
    events
        .iter()
        .filter_map(|e| match e {
            BackendEvent::ToolCallDelta {
                call_id,
                name,
                args_delta,
            } => Some((call_id.as_str(), name.as_deref(), args_delta.as_str())),
            _ => None,
        })
        .collect()
}

fn message(role: Role, parts: Vec<Part>) -> RenderedMessage {
    RenderedMessage {
        source_id: MsgId::new(),
        role,
        parts,
    }
}

fn call(id: &str, name: &str, args: &str) -> Part {
    Part::ToolCall {
        call_id: id.to_owned(),
        name: name.to_owned(),
        args_json: args.to_owned(),
    }
}

fn result(id: &str, text: &str, is_error: bool) -> Part {
    Part::ToolResult {
        call_id: id.to_owned(),
        content: vec![Part::text(text)],
        is_error,
    }
}

fn request(model: &str, messages: Vec<RenderedMessage>) -> BackendRequest {
    BackendRequest {
        model: ModelRef::new("test", model),
        view: RenderedView {
            system: None,
            messages,
        },
        max_output_tokens: 1024,
        thinking: ThinkingMode::Off,
        raw_payloads: BTreeMap::new(),
        blobs: BTreeMap::new(),
        tools: vec![ws_context::ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a file".to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "additionalProperties": false,
            }),
        }],
    }
}

/// The parts of message `n` in the request.
fn parts(body: &serde_json::Value, n: usize) -> Vec<serde_json::Value> {
    body["contents"][n]["parts"].as_array().unwrap().clone()
}

#[test]
fn function_calls_arrive_whole_and_end_the_reply_as_tool_use() {
    for chunk in [usize::MAX, 7] {
        let (events, decoder) = decode_chunked("function_calls.sse", chunk);
        assert_eq!(text_of(&events), "Let me look.");
        assert_eq!(
            calls_of(&events),
            [
                ("fc-a", Some("read_file"), r#"{"path":"main.rs"}"#),
                ("fc-b", Some("list_dir"), "{}"),
            ]
        );
        assert!(events.contains(&BackendEvent::Done {
            stop_reason: StopReason::ToolUse
        }));
        let kept = &decoder.raw_payload()["content"]["parts"];
        assert_eq!(kept[1]["thoughtSignature"], "CtEBsig-on-first-call");
        assert_eq!(kept[2]["functionCall"]["name"], "list_dir");
    }
}

#[test]
fn a_calls_signature_goes_back_on_that_call() {
    let results = || {
        message(
            Role::Tool,
            vec![
                result("fc-a", "fn main() {}", false),
                result("fc-b", "no folder", true),
            ],
        )
    };
    let (events, decoder) = decode("function_calls.sse");
    let mut asked = vec![Part::text("Let me look.")];
    asked.extend(opaque_of(&events).into_iter().cloned().map(Part::Opaque));
    asked.extend([
        call("fc-a", "read_file", r#"{"path":"main.rs"}"#),
        call("fc-b", "list_dir", "{}"),
    ]);
    // A worker keeps the parts; a chat keeps the whole stored turn.
    let worker = request(
        "gemini-3-test",
        vec![message(Role::Assistant, asked), results()],
    );
    let mut chat = worker.clone();
    let id = chat.view.messages[0].source_id;
    chat.raw_payloads.insert(id, decoder.raw_payload());

    for body in [build_body(&worker), build_body(&chat)] {
        let sent = parts(&body, 0);
        assert_eq!(sent.len(), 3, "each call once: {sent:#?}");
        assert_eq!(sent[0]["text"], "Let me look.");
        assert_eq!(sent[1]["functionCall"]["id"], "fc-a");
        assert_eq!(sent[1]["thoughtSignature"], "CtEBsig-on-first-call");
        assert_eq!(sent[2]["functionCall"]["id"], "fc-b");
        assert!(sent[2].get("thoughtSignature").is_none());

        // Both results in one message, each naming its function.
        assert_eq!(body["contents"][1]["role"], "user");
        let back = parts(&body, 1);
        assert_eq!(
            back[0]["functionResponse"],
            serde_json::json!({"id": "fc-a", "name": "read_file", "response": {"output": "fn main() {}"}})
        );
        assert_eq!(
            back[1]["functionResponse"],
            serde_json::json!({"id": "fc-b", "name": "list_dir", "response": {"error": "no folder"}})
        );
    }
    let tool = &build_body(&worker)["tools"][0]["functionDeclarations"][0];
    assert_eq!(tool["name"], "read_file");
    // Whole JSON Schemas, as tool servers send them; `parameters` takes a subset.
    assert_eq!(tool["parametersJsonSchema"]["additionalProperties"], false);
    assert!(tool.get("parameters").is_none());
}

#[test]
fn a_call_whose_signature_is_gone_is_still_accepted() {
    // History summarised, or from another provider. Gemini 3 and later refuse
    // a call without a signature, and document this value for such calls.
    let asked = vec![
        call("x", "read_file", r#"{"path":"a"}"#),
        call("y", "read_file", r#"{"path":"b"}"#),
    ];
    let of = |model: &str| {
        parts(
            &build_body(&request(
                model,
                vec![message(Role::Assistant, asked.clone())],
            )),
            0,
        )
    };
    let sent = of("gemini-3-test");
    assert_eq!(
        sent[0]["thoughtSignature"],
        "skip_thought_signature_validator"
    );
    assert!(sent[1].get("thoughtSignature").is_none(), "the first only");
    assert!(of("gemini-2.5-flash")[0].get("thoughtSignature").is_none());
}

#[test]
fn a_call_that_came_without_an_id_goes_back_without_one() {
    // Gemini 2.5 pairs results by name and order.
    let body = r#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"read_file","args":{"path":"a"}}},{"functionCall":{"name":"read_file","args":{"path":"b"}}}]},"finishReason":"STOP"}],"modelVersion":"gemini-2.5-flash"}

"#;
    let mut decoder = GeminiDecoder::new(BackendId::new("gemini"), "gemini-2.5-flash");
    let events = decode_body(body, &mut decoder, usize::MAX);
    let calls = calls_of(&events);
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].0, calls[1].0, "told apart here");

    let asked = calls
        .iter()
        .map(|(id, name, args)| call(id, name.unwrap(), args))
        .collect();
    let answers = calls
        .iter()
        .map(|(id, ..)| result(id, "text", false))
        .collect();
    let body = build_body(&request(
        "gemini-2.5-flash",
        vec![
            message(Role::Assistant, asked),
            message(Role::Tool, answers),
        ],
    ));
    assert!(parts(&body, 0)[1]["functionCall"].get("id").is_none());
    let back = &parts(&body, 1)[1]["functionResponse"];
    assert!(
        back.get("id").is_none() && back["name"] == "read_file",
        "{back}"
    );
}

#[test]
fn a_call_gemini_could_not_finish_is_an_error_not_a_silent_end() {
    let body = r#"data: {"candidates":[{"finishReason":"MALFORMED_FUNCTION_CALL","finishMessage":"Malformed function call: read_file("}]}

"#;
    let mut decoder = GeminiDecoder::new(BackendId::new("gemini"), "gemini-3-test");
    let events = decode_body(body, &mut decoder, usize::MAX);
    assert!(
        matches!(events.last(), Some(BackendEvent::Error(e)) if e.to_string().contains("MALFORMED_FUNCTION_CALL")),
        "{events:?}"
    );
}

#[test]
fn thinking_is_asked_for_in_the_words_each_generation_takes() {
    let config = |model: &str, thinking: ThinkingMode| {
        let mut req = request(model, vec![message(Role::User, vec![Part::text("hi")])]);
        req.thinking = thinking;
        build_body(&req)["generationConfig"]
            .get("thinkingConfig")
            .cloned()
    };
    let budget = |budget_tokens| ThinkingMode::Enabled { budget_tokens };
    // Only these can turn it off; the rest refuse, so they are not asked to.
    let off = Some(serde_json::json!({"thinkingBudget": 0}));
    assert_eq!(config("gemini-2.5-flash", ThinkingMode::Off), off);
    assert_eq!(config("gemini-2.5-flash-lite", ThinkingMode::Off), off);
    for model in [
        "gemini-2.5-pro",
        "gemini-3-pro",
        "gemini-2.0-flash",
        "gemma-4",
    ] {
        assert_eq!(config(model, ThinkingMode::Off), None, "{model}");
    }
    // From Gemini 3 on it is a level, not a budget.
    assert_eq!(
        config("gemini-3-pro", ThinkingMode::Adaptive),
        Some(serde_json::json!({"includeThoughts": true}))
    );
    assert_eq!(
        config("gemini-3-pro", budget(1024)),
        Some(serde_json::json!({"includeThoughts": true, "thinkingLevel": "low"}))
    );
    assert_eq!(
        config("gemini-3-pro", budget(16_384)).unwrap()["thinkingLevel"],
        "high"
    );
    assert_eq!(
        config("gemini-2.5-pro", budget(1024)).unwrap()["thinkingBudget"],
        1024
    );
}
