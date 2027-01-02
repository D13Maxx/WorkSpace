//! Building an Anthropic request body.
//!
//! Pure: a `BackendRequest` in, JSON out. Kept separate from the HTTP client so
//! the wire shape — including the replay rules, which are the easy part to get
//! wrong — is testable without a network.

use base64::Engine as _;
use serde_json::{Value, json};
use ws_context::{BackendRequest, Part, RenderedMessage, Role, ThinkingMode};

use crate::is_conversation;

/// The `anthropic-version` header value this build targets.
pub const API_VERSION: &str = "2023-06-01";

/// Anthropic accepts only `user` and `assistant` in `messages`; the system
/// prompt is a separate top-level field.
fn role_str(role: Role) -> &'static str {
    match role {
        Role::Assistant => "assistant",
        // System messages never reach here: the context builder puts the system
        // prompt in `RenderedView::system`. Tool results are sent as user
        // content, which is Anthropic's shape for them.
        Role::User | Role::System | Role::Tool => "user",
    }
}

fn encode_part(part: &Part, req: &BackendRequest) -> Option<Value> {
    match part {
        // Refused by the API, which then refuses the whole chat: a reply stopped
        // before its first word, an empty file a tool read.
        Part::Text { text } if text.trim().is_empty() => None,
        Part::Text { text } => Some(json!({"type": "text", "text": text})),

        Part::Image { blob, mime, name } => match req.blobs.get(blob) {
            Some(inline) => Some(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": inline.mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(&inline.bytes),
                }
            })),
            // The orchestrator should have resolved this. Say so in the
            // transcript rather than dropping it silently, so a missing blob
            // is visible to the user instead of quietly changing the question.
            None => {
                let label = name.as_deref().unwrap_or("image");
                tracing::warn!(%blob, %mime, "image blob was not resolved for the request");
                Some(json!({
                    "type": "text",
                    "text": format!("[Image \"{label}\" could not be loaded]"),
                }))
            }
        },

        // A provider-native block is replayed exactly as it was received.
        Part::Opaque(o) => Some(o.payload.clone()),

        // Never sent to any model. The replayable form of
        // reasoning is the opaque block above.
        Part::Reasoning { .. } => None,

        Part::File { name, .. } => Some(json!({
            "type": "text",
            "text": format!("[File \"{name}\" — not readable by this model]"),
        })),

        // Unused in M1; shaped now so tool support needs no format change.
        Part::ToolCall {
            call_id,
            name,
            args_json,
        } => Some(json!({
            "type": "tool_use",
            "id": call_id,
            "name": name,
            "input": serde_json::from_str::<Value>(args_json).unwrap_or(json!({})),
        })),
        Part::ToolResult {
            call_id,
            content,
            is_error,
        } => {
            let inner: Vec<Value> = content.iter().filter_map(|p| encode_part(p, req)).collect();
            Some(json!({
                "type": "tool_result",
                "tool_use_id": call_id,
                "is_error": is_error,
                "content": inner,
            }))
        }
    }
}

fn encode_message(msg: &RenderedMessage, req: &BackendRequest) -> Option<Value> {
    // Replay an assistant turn from the provider's own stored response rather
    // than rebuilding it. Anthropic signs thinking blocks against the exact
    // content they were produced with, and a reconstruction that reorders or
    // omits one is rejected.
    if msg.role == Role::Assistant {
        if let Some(raw) = req.raw_payloads.get(&msg.source_id) {
            // One with nothing in it is not accepted back: see `encode_part`.
            let empty = |b: &Value| {
                b["type"] == "text" && b["text"].as_str().is_some_and(|t| t.trim().is_empty())
            };
            if let Some(content) = raw.get("content").and_then(Value::as_array) {
                let kept: Vec<&Value> = content.iter().filter(|b| !empty(b)).collect();
                return (!kept.is_empty()).then(|| json!({"role": "assistant", "content": kept}));
            }
        }
    }

    let content: Vec<Value> = msg
        .parts
        .iter()
        .filter_map(|p| encode_part(p, req))
        .collect();
    if content.is_empty() {
        // An empty content array is rejected; such a message carried nothing
        // sendable (reasoning only, say) and is simply omitted.
        return None;
    }
    Some(json!({"role": role_str(msg.role), "content": content}))
}

/// The models that think only within a budget. Those after them decide for
/// themselves how much to think, and refuse a budget from 4.7 on, so no new
/// model joins this list.
const BUDGET_ONLY: [&str; 9] = [
    "claude-3",
    "claude-opus-4-0",
    "claude-opus-4-1",
    "claude-opus-4-2",
    "claude-opus-4-5",
    "claude-sonnet-4-0",
    "claude-sonnet-4-2",
    "claude-sonnet-4-5",
    "claude-haiku-4-5",
];

fn thinking_value(req: &BackendRequest) -> Option<Value> {
    let by_budget = BUDGET_ONLY
        .iter()
        .any(|m| req.model.model_id.starts_with(m));
    let budget = match req.thinking {
        ThinkingMode::Off => return None,
        _ if !by_budget => return Some(json!({"type": "adaptive"})),
        ThinkingMode::Adaptive => 4096,
        ThinkingMode::Enabled { budget_tokens } => budget_tokens,
    };
    // It comes out of the reply, which needs room for the answer too, and the
    // API takes no less than 1,024.
    let budget = budget.min(req.max_output_tokens / 4 * 3).max(1024);
    (budget < req.max_output_tokens).then(|| json!({"type": "enabled", "budget_tokens": budget}))
}

/// Build the JSON body for `POST /v1/messages`.
#[must_use]
pub fn build_body(req: &BackendRequest, stream: bool) -> Value {
    let messages: Vec<Value> = req
        .view
        .messages
        .iter()
        .filter_map(|m| encode_message(m, req))
        .collect();

    let mut body = json!({
        "model": req.model.model_id,
        "max_tokens": req.max_output_tokens,
        "messages": messages,
        "stream": stream,
    });

    if let Some(system) = &req.view.system {
        if !system.is_empty() {
            body["system"] = json!(system);
        }
    }
    if !req.tools.is_empty() {
        body["tools"] = req
            .tools
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.input_schema}))
            .collect();
    }
    // Claude caches only when asked. This moves along as the chat grows, so
    // each step reads all but its newest part from the cache.
    if is_conversation(req) {
        body["cache_control"] = json!({"type": "ephemeral"});
    }
    if let Some(thinking) = thinking_value(req) {
        body["thinking"] = thinking;
        // Thinking requires temperature to be left at its default; the API
        // rejects an explicit temperature alongside it.
    }
    body
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::collections::BTreeMap;
    use ws_context::{
        BlobRef, InlineBlob, ModelRef, MsgId, ProviderKind, ProviderOpaque, RenderedView,
    };

    fn request(messages: Vec<RenderedMessage>, system: Option<&str>) -> BackendRequest {
        BackendRequest {
            model: ModelRef::new("anthropic", "claude-test-1"),
            view: RenderedView {
                system: system.map(str::to_owned),
                messages,
            },
            max_output_tokens: 1024,
            thinking: ThinkingMode::Off,
            raw_payloads: BTreeMap::new(),
            blobs: BTreeMap::new(),
            tools: Vec::new(),
        }
    }

    fn user(text: &str) -> RenderedMessage {
        RenderedMessage {
            source_id: MsgId::new(),
            role: Role::User,
            parts: vec![Part::text(text)],
        }
    }

    #[test]
    fn a_conversation_is_cached_and_a_single_question_is_not() {
        let once = build_body(&request(vec![user("hi")], None), true);
        assert!(once.get("cache_control").is_none());
        let chat = build_body(&request(vec![user("hi"), user("and?")], None), true);
        assert_eq!(chat["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn a_simple_turn_becomes_the_documented_shape() {
        let body = build_body(&request(vec![user("hello")], Some("be brief")), true);

        assert_eq!(body["model"], "claude-test-1");
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["stream"], true);
        assert_eq!(body["system"], "be brief");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"][0]["type"], "text");
        assert_eq!(body["messages"][0]["content"][0]["text"], "hello");
    }

    #[test]
    fn no_system_field_is_sent_when_there_is_no_system_prompt() {
        let body = build_body(&request(vec![user("hi")], None), true);
        assert!(body.get("system").is_none());
    }

    #[test]
    fn thinking_is_omitted_when_off_and_shaped_correctly_otherwise() {
        let mut req = request(vec![user("hi")], None);
        assert!(build_body(&req, true).get("thinking").is_none());

        req.thinking = ThinkingMode::Adaptive;
        assert_eq!(build_body(&req, true)["thinking"]["type"], "adaptive");
    }

    /// Each model refuses the kind of thinking it does not know.
    #[test]
    fn thinking_is_sent_in_the_form_the_model_takes() {
        let sent = |model: &str, thinking, max_tokens| {
            let mut req = request(vec![user("hi")], None);
            req.model = ModelRef::new("anthropic", model);
            req.thinking = thinking;
            req.max_output_tokens = max_tokens;
            build_body(&req, true)["thinking"].clone()
        };
        let budget = |budget_tokens| ThinkingMode::Enabled { budget_tokens };
        let adaptive = json!({"type": "adaptive"});
        let enabled = |tokens: u32| json!({"type": "enabled", "budget_tokens": tokens});
        for new in ["claude-opus-5-6", "claude-sonnet-4-6", "claude-haiku-5-5"] {
            assert_eq!(sent(new, budget(4096), 32_768), adaptive, "{new}");
        }
        let old = "claude-haiku-4-5-20251001";
        assert_eq!(sent(old, budget(8192), 32_768), enabled(8192));
        assert_eq!(sent(old, ThinkingMode::Adaptive, 32_768), enabled(4096));
        // The budget must leave room for the answer, and be 1,024 at least.
        assert_eq!(sent(old, budget(4096), 4096), enabled(3072));
        assert_eq!(sent(old, budget(4096), 1024), Value::Null);
    }

    #[test]
    fn an_assistant_turn_is_replayed_from_the_stored_provider_response() {
        // The whole point of keeping raw payloads: send back exactly what came
        // out, not a reconstruction.
        let id = MsgId::new();
        let mut req = request(
            vec![RenderedMessage {
                source_id: id,
                role: Role::Assistant,
                parts: vec![Part::text("rebuilt text that must not be used")],
            }],
            None,
        );
        req.raw_payloads.insert(
            id,
            json!({"content": [
                {"type": "thinking", "thinking": "step", "signature": "sig-abc"},
                {"type": "text", "text": "original text"}
            ]}),
        );

        let body = build_body(&req, true);
        let content = &body["messages"][0]["content"];
        assert_eq!(content[0]["type"], "thinking");
        assert_eq!(content[0]["signature"], "sig-abc");
        assert_eq!(content[1]["text"], "original text");
        assert_eq!(
            content.as_array().unwrap().len(),
            2,
            "the stored response is sent whole, in order"
        );
    }

    #[test]
    fn an_opaque_part_is_sent_back_byte_for_byte() {
        let payload = json!({"type": "thinking", "thinking": "x", "signature": "sig-xyz"});
        let req = request(
            vec![RenderedMessage {
                source_id: MsgId::new(),
                role: Role::Assistant,
                parts: vec![
                    Part::Opaque(ProviderOpaque {
                        provider: ProviderKind::Anthropic,
                        model_id: "claude-test-1".to_owned(),
                        kind: "anthropic.thinking".to_owned(),
                        position: 0,
                        payload: payload.clone(),
                    }),
                    Part::text("answer"),
                ],
            }],
            None,
        );

        let body = build_body(&req, true);
        assert_eq!(body["messages"][0]["content"][0], payload);
    }

    #[test]
    fn reasoning_text_is_never_sent() {
        let req = request(
            vec![RenderedMessage {
                source_id: MsgId::new(),
                role: Role::Assistant,
                parts: vec![
                    Part::Reasoning {
                        visible_text: Some("internal".to_owned()),
                    },
                    Part::text("visible"),
                ],
            }],
            None,
        );

        let body = build_body(&req, true);
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["text"], "visible");
    }

    #[test]
    fn a_message_left_with_nothing_to_send_is_omitted_entirely() {
        let req = request(
            vec![
                user("real question"),
                RenderedMessage {
                    source_id: MsgId::new(),
                    role: Role::Assistant,
                    parts: vec![Part::Reasoning {
                        visible_text: Some("only reasoning".to_owned()),
                    }],
                },
            ],
            None,
        );

        let body = build_body(&req, true);
        assert_eq!(
            body["messages"].as_array().unwrap().len(),
            1,
            "an empty content array is rejected by the API"
        );
    }

    /// The API refuses a request with empty text anywhere in it, so one reply
    /// stopped before its first word would block the whole chat.
    #[test]
    fn empty_text_is_never_sent() {
        let (stopped, silent) = (MsgId::new(), MsgId::new());
        let says = |id, role, parts| RenderedMessage {
            source_id: id,
            role,
            parts,
        };
        let mut req = request(
            vec![
                user("real question"),
                says(stopped, Role::Assistant, vec![Part::text("")]),
                says(silent, Role::Assistant, vec![Part::text("\n")]),
                says(
                    MsgId::new(),
                    Role::Tool,
                    vec![Part::ToolResult {
                        call_id: "c1".to_owned(),
                        content: vec![Part::text("")],
                        is_error: false,
                    }],
                ),
            ],
            None,
        );
        // A reply that ended on its own, saying nothing.
        req.raw_payloads
            .insert(silent, json!({"content": [{"type": "text", "text": ""}]}));

        let body = build_body(&req, true);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2, "{messages:?}");
        let result = &messages[1]["content"][0];
        assert_eq!(
            result["tool_use_id"], "c1",
            "its call still needs an answer"
        );
        assert_eq!(result["content"], json!([]));
    }

    #[test]
    fn an_image_is_inlined_as_base64_from_the_resolved_blob() {
        let blob = BlobRef::new("a".repeat(64));
        let mut req = request(
            vec![RenderedMessage {
                source_id: MsgId::new(),
                role: Role::User,
                parts: vec![Part::Image {
                    blob: blob.clone(),
                    mime: "image/png".to_owned(),
                    name: Some("shot.png".to_owned()),
                }],
            }],
            None,
        );
        req.blobs.insert(
            blob,
            InlineBlob {
                mime: "image/png".to_owned(),
                bytes: vec![1, 2, 3],
            },
        );

        let body = build_body(&req, true);
        let part = &body["messages"][0]["content"][0];
        assert_eq!(part["type"], "image");
        assert_eq!(part["source"]["media_type"], "image/png");
        assert_eq!(part["source"]["data"], "AQID");
    }

    #[test]
    fn an_unresolved_image_becomes_a_visible_note_rather_than_vanishing() {
        let req = request(
            vec![RenderedMessage {
                source_id: MsgId::new(),
                role: Role::User,
                parts: vec![Part::Image {
                    blob: BlobRef::new("b".repeat(64)),
                    mime: "image/png".to_owned(),
                    name: Some("missing.png".to_owned()),
                }],
            }],
            None,
        );

        let body = build_body(&req, true);
        let part = &body["messages"][0]["content"][0];
        assert_eq!(part["type"], "text");
        assert!(
            part["text"].as_str().unwrap().contains("missing.png"),
            "a dropped image must be visible in the transcript"
        );
    }

    #[test]
    fn tools_are_sent_in_anthropics_shape_and_omitted_when_there_are_none() {
        let mut req = request(vec![], None);
        assert!(build_body(&req, true).get("tools").is_none());

        req.tools = vec![ws_context::ToolSpec {
            name: "serena__find_symbol".to_owned(),
            description: "Find a symbol".to_owned(),
            input_schema: json!({"type": "object", "properties": {"name_path": {"type": "string"}}}),
        }];
        let body = build_body(&req, true);
        assert_eq!(body["tools"][0]["name"], "serena__find_symbol");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }
}
