//! Provider adapters.
//!
//! Each adapter is three pieces: a pure request builder, a pure stream
//! decoder, and a thin HTTP client. Keeping the first two free of I/O is what
//! lets the wire protocols be tested against recorded streams rather than by
//! hoping a live call happens to exercise the right branch.

pub mod anthropic;
pub mod compat;
pub mod gemini;
pub mod http;
pub mod openai;
pub mod retry;
pub mod sse;
pub mod stream;
mod usage;

pub use anthropic::{AnthropicBackend, AnthropicDecoder};
pub use compat::{CompatBackend, CompatConfig, CompatDecoder};
pub use gemini::{GeminiBackend, GeminiDecoder};
pub use openai::{OpenAiBackend, OpenAiDecoder};
pub use retry::RetryPolicy;
pub use sse::{SseEvent, SseParser};
pub use stream::StreamDecoder;

/// Whether the same prompt will be sent again with more added. A single
/// question will not, so storing it in a cache would only cost extra.
pub(crate) fn is_conversation(req: &ws_context::BackendRequest) -> bool {
    !req.tools.is_empty() || req.view.messages.len() > 1
}

/// A tool result for an API with no error flag: plain text, an error marked.
pub(crate) fn result_text(content: &[ws_context::Part], is_error: bool) -> String {
    let body = content
        .iter()
        .filter_map(ws_context::Part::as_text)
        .collect::<Vec<_>>()
        .join("\n");
    if is_error {
        format!("Error: {body}")
    } else {
        body
    }
}
