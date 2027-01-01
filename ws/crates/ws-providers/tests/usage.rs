//! What each provider says a reply used, read into one shape: input with the
//! cached part in it, output with the reasoning in it, and a cost only when
//! the provider gives one.
#![allow(clippy::unwrap_used)]

use ws_context::{BackendEvent, BackendId, UsageDetails};
use ws_providers::stream::{StreamDecoder, decode_body};
use ws_providers::{AnthropicDecoder, CompatDecoder, GeminiDecoder, OpenAiDecoder};

fn used<D: StreamDecoder>(body: &str, mut decoder: D) -> (u32, u32, UsageDetails) {
    decode_body(body, &mut decoder, 64)
        .into_iter()
        .rev()
        .find_map(|e| match e {
            BackendEvent::Usage {
                input_tokens,
                output_tokens,
                details,
            } => Some((input_tokens, output_tokens, details)),
            _ => None,
        })
        .unwrap()
}

fn openrouter(usage: &str) -> (u32, u32, UsageDetails) {
    // An event's data is one line.
    let usage = usage.replace('\n', "");
    let body = format!(
        "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"hi\"}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: {{\"choices\":[],\"usage\":{usage}}}\n\ndata: [DONE]\n\n"
    );
    used(&body, CompatDecoder::new(BackendId::new("openrouter"), "m"))
}

#[test]
fn openrouter_says_what_a_reply_cost() {
    let (input, output, d) = openrouter(
        r#"{"prompt_tokens":10339,"completion_tokens":60,"cost":0.0125,"is_byok":false,
            "prompt_tokens_details":{"cached_tokens":10318,"cache_write_tokens":7},
            "completion_tokens_details":{"reasoning_tokens":40},
            "cost_details":{"upstream_inference_cost":0.01}}"#,
    );
    assert_eq!((input, output), (10339, 60));
    assert_eq!(
        (d.cached_tokens, d.cache_write_tokens, d.reasoning_tokens),
        (10318, 7, 40)
    );
    assert_eq!(d.cost, Some(0.0125), "what the account was charged");
}

#[test]
fn with_the_users_own_provider_key_its_bill_is_added_to_the_fee() {
    let (.., d) = openrouter(
        r#"{"prompt_tokens":1,"completion_tokens":1,"cost":0.5,"is_byok":true,
            "cost_details":{"upstream_inference_cost":10.0}}"#,
    );
    assert_eq!(d.cost, Some(10.5));
}

#[test]
fn a_server_that_says_no_price_gets_none() {
    let (input, output, d) = openrouter(r#"{"prompt_tokens":14,"completion_tokens":3}"#);
    assert_eq!((input, output, d), (14, 3, UsageDetails::default()));
}

#[test]
fn claudes_input_counts_what_it_read_from_and_stored_in_the_cache() {
    let body = "event: message_start\n\
        data: {\"type\":\"message_start\",\"message\":{\"model\":\"c\",\"usage\":{\"input_tokens\":20,\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":300,\"output_tokens\":1}}}\n\n\
        event: message_delta\n\
        data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":50}}\n\n\
        event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let (input, output, d) = used(
        body,
        AnthropicDecoder::new(BackendId::new("anthropic"), "c"),
    );
    assert_eq!((input, output), (1320, 50));
    assert_eq!((d.cached_tokens, d.cache_write_tokens), (1000, 300));
    assert_eq!(d.cost, None);
}

#[test]
fn openai_and_gemini_report_reasoning_and_cached_tokens() {
    let body = "event: response.completed\n\
        data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":30,\"input_tokens_details\":{\"cached_tokens\":80},\"output_tokens_details\":{\"reasoning_tokens\":25}}}}\n\n";
    let (input, output, d) = used(body, OpenAiDecoder::new(BackendId::new("openai"), "g"));
    assert_eq!((input, output), (100, 30));
    assert_eq!((d.cached_tokens, d.reasoning_tokens), (80, 25));

    // Gemini counts reasoning apart from the answer.
    let body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":100,\"candidatesTokenCount\":5,\"thoughtsTokenCount\":25,\"cachedContentTokenCount\":80}}\n\n";
    let (input, output, d) = used(body, GeminiDecoder::new(BackendId::new("gemini"), "g"));
    assert_eq!((input, output), (100, 30));
    assert_eq!((d.cached_tokens, d.reasoning_tokens), (80, 25));
}
