//! The canonical conversation format.
//!
//! Invariant 1: messages are immutable once persisted. Nothing in this module
//! offers interior mutability, and `ws-store` backs the rule with a trigger.
//!
//! Invariant 3: provider-native data is kept byte-for-byte in [`ProviderOpaque`]
//! alongside the neutral representation, never instead of it.

use crate::ids::{BlobRef, ConvId, EventId, MsgId};
use crate::model::{ModelRef, ProviderKind};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// How a message ended. A cancelled or failed message keeps whatever text
/// arrived before the stream stopped; it is never silently discarded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MsgStatus {
    Complete,
    Cancelled,
    Failed { reason: String },
}

/// Provider-native data that must survive a round trip unchanged.
///
/// Anthropic thinking signatures, OpenAI encrypted reasoning items and Gemini
/// thought signatures all refer cryptographically to the exact context that
/// produced them, so the payload is stored verbatim and never rebuilt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderOpaque {
    pub provider: ProviderKind,
    /// The exact model id that produced this block. Replay compares against
    /// this, not against the provider.
    pub model_id: String,
    /// e.g. `anthropic.thinking`, `anthropic.redacted_thinking`,
    /// `openai.reasoning_item`, `gemini.part_with_signature`.
    pub kind: String,
    /// Index among this message's provider-native blocks, so replay can
    /// restore original ordering.
    pub position: u32,
    pub payload: serde_json::Value,
}

/// One piece of message content.
///
/// `ToolCall` and `ToolResult` are unused in M1 but present so that adding
/// tool calling later needs no data migration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    Image {
        blob: BlobRef,
        mime: String,
        name: Option<String>,
    },
    File {
        blob: BlobRef,
        mime: String,
        name: String,
    },
    /// Human-readable reasoning the UI may show. Never sent to any model by
    /// default; the replayable form is `Opaque`.
    Reasoning {
        visible_text: Option<String>,
    },
    ToolCall {
        call_id: String,
        name: String,
        args_json: String,
    },
    ToolResult {
        call_id: String,
        content: Vec<Part>,
        is_error: bool,
    },
    Opaque(ProviderOpaque),
}

impl Part {
    #[must_use]
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text { text: s.into() }
    }

    /// Plain text carried by this part, if any. Used for token estimation and
    /// for rendering placeholders when a target lacks a capability.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }
}

/// A single message. Immutable after persistence (invariant 1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MsgId,
    pub conversation_id: ConvId,
    /// `None` only for the root of a conversation.
    pub parent_id: Option<MsgId>,
    pub role: Role,
    /// Set for assistant messages: which model wrote this.
    pub author_model: Option<ModelRef>,
    pub parts: Vec<Part>,
    pub created_at: DateTime<Utc>,
    pub status: MsgStatus,
}

impl Message {
    /// Concatenated plain text of this message, ignoring non-text parts.
    #[must_use]
    pub fn text_content(&self) -> String {
        self.parts
            .iter()
            .filter_map(Part::as_text)
            .collect::<Vec<_>>()
            .join("")
    }

    /// Provider-native blocks in stored order.
    pub fn opaque_parts(&self) -> impl Iterator<Item = &ProviderOpaque> {
        self.parts.iter().filter_map(|p| match p {
            Part::Opaque(o) => Some(o),
            _ => None,
        })
    }
}

/// A conversation. Only `active_leaf_id`, `title`, `current_model` and
/// `system_prompt` are mutable; the message tree itself is append-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: ConvId,
    pub title: String,
    pub system_prompt: Option<String>,
    /// Pointer into the message tree. The visible thread is root -> this leaf.
    pub active_leaf_id: Option<MsgId>,
    pub current_model: ModelRef,
    pub created_at: DateTime<Utc>,
}

/// Something that happened in a conversation but is not a message and is
/// never sent to a model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    ModelSwitch {
        from: ModelRef,
        to: ModelRef,
    },
    /// What a helper agent did for the `dispatch_agent` call `dispatch`.
    HelperLog {
        dispatch: String,
        agent: String,
        entries: Vec<HelperEntry>,
    },
    /// A line of the team chat, saved as it happens so the order survives.
    Team(TeamPost),
}

/// The lead briefing a helper, helpers messaging one another, or a helper's
/// report: what the team said, for the user to follow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeamPost {
    pub what: TeamWhat,
    /// `lead`, or the helper's agent name.
    pub from: String,
    /// The `dispatch_agent` call of the helper it is from, or for.
    pub dispatch: String,
    /// A helper's name or id, or `lead`; none means everyone. For a board
    /// write, the key it set.
    pub to: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamWhat {
    Brief,
    /// The lead asking the user, who must answer before it goes on.
    Question,
    /// The user's answer to a question.
    Answer,
    Note,
    Report,
    Failed,
    /// An entry set on the team's shared board: `to` is its key, `text` its value.
    Board,
}

/// One thing a helper agent did, kept so the user can follow its work.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HelperEntry {
    /// What it said; the last one is its report.
    Text { text: String },
    Call {
        call_id: String,
        name: String,
        args: String,
    },
    Result {
        call_id: String,
        is_error: bool,
        text: String,
    },
    /// Notes the other helpers sent it.
    Received { text: String },
    /// It works on this model rather than the chat's.
    Model { name: String },
    /// Its model failed, so it carried on with the next fallback.
    Switch {
        from: String,
        to: String,
        error: String,
    },
    /// Its connection dropped, so it tries the same model again after `wait_secs`.
    Retry { error: String, wait_secs: u64 },
    /// It works in its own copy of the project, on `branch`, started from
    /// `base`; its changes reach `root` only when the user merges them.
    Isolated {
        root: String,
        folder: String,
        branch: String,
        base: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversationEvent {
    pub id: EventId,
    pub conversation_id: ConvId,
    /// The event is rendered inline after this message.
    pub after_message_id: Option<MsgId>,
    pub kind: EventKind,
    pub at: DateTime<Utc>,
}
