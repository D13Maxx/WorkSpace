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

/// The most of a model's window to use when its maker sells it directly. The
/// whole chat is sent again with every message, so filling a window of a
/// million tokens would make each one cost a fortune. Raise it in Settings.
const MAX_WINDOW: u32 = 200_000;

/// The largest reply to ask for; few need more.
const MAX_REPLY: u32 = 32_768;

/// What a model takes, given its window and its longest reply.
fn limits(context_window: u32, reply: u32) -> ws_context::ModelCapabilities {
    ws_context::ModelCapabilities {
        context_window,
        // At most a quarter of the window, since the reply's room comes out of
        // it before the chat gets any.
        max_output_tokens: reply.min(context_window / 4).clamp(256, MAX_REPLY),
        ..ws_context::ModelCapabilities::default()
    }
}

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
