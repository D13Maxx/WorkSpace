//! What model replies used and cost.

use crate::error::Result;
use crate::store::Store;
use rusqlite::{Row, params};
use serde::Serialize;
use ws_context::{ConvId, ModelRef, UsageDetails};

/// One reply's tokens, and who it was for.
#[derive(Debug, Clone, PartialEq)]
pub struct Spent<'a> {
    /// `None`: outside any chat.
    pub conversation: Option<ConvId>,
    /// The team member and its task; empty for the chat's own model.
    pub worker: &'a str,
    pub dispatch: &'a str,
    pub model: &'a ModelRef,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub details: UsageDetails,
}

/// Replies added up.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageLine {
    pub conversation: Option<String>,
    /// The chat's title; `None` once it is deleted, or outside any chat.
    pub title: Option<String>,
    pub worker: String,
    pub dispatch: String,
    pub backend: String,
    pub model_id: String,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    /// What the provider charged; `None` when it never said.
    pub cost: Option<f64>,
    /// Tokens of the replies that came without a price.
    pub unpriced_tokens: i64,
}

const SUMS: &str = "u.conversation_id, c.title, u.backend, u.model_id, SUM(u.input_tokens), \
     SUM(u.cached_tokens), SUM(u.output_tokens), SUM(u.reasoning_tokens), SUM(u.cost), \
     SUM(CASE WHEN u.cost IS NULL THEN u.input_tokens + u.output_tokens ELSE 0 END)";
const FROM: &str = "FROM usage u LEFT JOIN conversations c ON c.id = u.conversation_id";

fn line(row: &Row<'_>) -> rusqlite::Result<UsageLine> {
    Ok(UsageLine {
        conversation: row.get(0)?,
        title: row.get(1)?,
        backend: row.get(2)?,
        model_id: row.get(3)?,
        input_tokens: row.get(4)?,
        cached_tokens: row.get(5)?,
        output_tokens: row.get(6)?,
        reasoning_tokens: row.get(7)?,
        cost: row.get(8)?,
        unpriced_tokens: row.get(9)?,
        worker: row.get(10)?,
        dispatch: row.get(11)?,
    })
}

impl Store {
    /// # Errors
    /// Fails on any database error.
    pub fn record_usage(&self, s: &Spent<'_>) -> Result<()> {
        self.connection().execute(
            "INSERT INTO usage VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                chrono::Utc::now().timestamp(),
                s.conversation.map(|c| c.to_string()),
                s.worker,
                s.dispatch,
                s.model.backend.as_str(),
                s.model.model_id,
                s.input_tokens,
                s.details.cached_tokens,
                s.details.cache_write_tokens,
                s.output_tokens,
                s.details.reasoning_tokens,
                // SQLite stores NaN as NULL, which is what it would mean.
                s.details.cost,
            ],
        )?;
        Ok(())
    }

    /// A chat's usage, by worker, task and model, in the order they started.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn chat_usage(&self, conv: ConvId) -> Result<Vec<UsageLine>> {
        let sql = format!(
            "SELECT {SUMS}, u.worker, u.dispatch {FROM} WHERE u.conversation_id = ?1 \
             GROUP BY u.worker, u.dispatch, u.backend, u.model_id ORDER BY MIN(u.rowid)"
        );
        let mut stmt = self.connection().prepare(&sql)?;
        let rows = stmt.query_map([conv.to_string()], line)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Everything used since `since` (unix seconds), by chat and model.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn usage_since(&self, since: i64) -> Result<Vec<UsageLine>> {
        let sql = format!(
            "SELECT {SUMS}, '', '' {FROM} WHERE u.at >= ?1 \
             GROUP BY u.conversation_id, u.backend, u.model_id"
        );
        let mut stmt = self.connection().prepare(&sql)?;
        let rows = stmt.query_map([since], line)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
