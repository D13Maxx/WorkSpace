//! A team run in progress, kept so a run Workspace closed on can resume:
//! its shared copy, its chat and what each role has done. A run that ends
//! deletes its rows; any left at launch are runs that were cut off.

use crate::error::{Result, StoreError};
use crate::store::Store;
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use std::str::FromStr;
use ws_context::ConvId;

/// One line of the team chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamNote {
    pub sender: String,
    pub recipient: Option<String>,
    pub text: String,
}

/// One entry on a run's shared board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardEntry {
    pub key: String,
    pub value: String,
    /// 1 when first written, one more with each write.
    pub version: i64,
    pub author: String,
}

/// Everything kept of a run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TeamRun {
    /// The id its shared copy was made under, and the snapshot it started from.
    pub copy: Option<(String, String)>,
    pub notes: Vec<TeamNote>,
    /// Each role's copy name and its conversation, as the caller saved it (JSON).
    pub memories: Vec<(String, String)>,
}

impl Store {
    /// Note that `conv`'s team run has started; a run already kept (one
    /// resuming) stays as it is. A new run starts with an empty board.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn start_team_run(&self, conv: ConvId) -> Result<()> {
        let c = self.connection();
        let new = c.execute(
            "INSERT OR IGNORE INTO team_runs (conversation_id, started_at) VALUES (?1, ?2)",
            params![conv.to_string(), Utc::now()],
        )? == 1;
        if new {
            c.execute(
                "DELETE FROM team_board WHERE conversation_id = ?1",
                params![conv.to_string()],
            )?;
        }
        Ok(())
    }

    /// # Errors
    /// Fails on any database error.
    pub fn set_team_copy(&self, conv: ConvId, id: &str, base: &str) -> Result<()> {
        self.connection().execute(
            "UPDATE team_runs SET copy_id = ?2, copy_base = ?3 WHERE conversation_id = ?1",
            params![conv.to_string(), id, base],
        )?;
        Ok(())
    }

    /// Add a line to the run's chat. Nothing is kept for a run not started.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn add_team_note(&self, conv: ConvId, note: &TeamNote) -> Result<()> {
        self.connection().execute(
            "INSERT INTO team_notes (conversation_id, seq, sender, recipient, text)
             SELECT ?1, COALESCE((SELECT MAX(seq) + 1 FROM team_notes WHERE conversation_id = ?1), 0), ?2, ?3, ?4
             WHERE EXISTS (SELECT 1 FROM team_runs WHERE conversation_id = ?1)",
            params![conv.to_string(), note.sender, note.recipient, note.text],
        )?;
        Ok(())
    }

    /// Keep what role copy `copy` has done so far, over what was kept before.
    /// Nothing is kept for a run not started.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn save_team_memory(&self, conv: ConvId, copy: &str, messages: &str) -> Result<()> {
        self.connection().execute(
            "INSERT INTO team_memories (conversation_id, copy, messages)
             SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM team_runs WHERE conversation_id = ?1)
             ON CONFLICT(conversation_id, copy) DO UPDATE SET messages = excluded.messages",
            params![conv.to_string(), copy, messages],
        )?;
        Ok(())
    }

    /// # Errors
    /// Fails on any database error.
    pub fn load_team_run(&self, conv: ConvId) -> Result<Option<TeamRun>> {
        let c = self.connection();
        let id = conv.to_string();
        let Some(copy) = c
            .query_row(
                "SELECT copy_id, copy_base FROM team_runs WHERE conversation_id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let notes = c
            .prepare("SELECT sender, recipient, text FROM team_notes WHERE conversation_id = ?1 ORDER BY seq")?
            .query_map(params![id], |r| {
                Ok(TeamNote {
                    sender: r.get(0)?,
                    recipient: r.get(1)?,
                    text: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let memories = c
            .prepare(
                "SELECT copy, messages FROM team_memories WHERE conversation_id = ?1 ORDER BY copy",
            )?
            .query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(TeamRun {
            copy: copy.0.zip(copy.1),
            notes,
            memories,
        }))
    }

    /// Every conversation with a run kept.
    ///
    /// # Errors
    /// Fails on any database error, or if a stored id is malformed.
    pub fn team_runs(&self) -> Result<Vec<ConvId>> {
        let ids: Vec<String> = self
            .connection()
            .prepare("SELECT conversation_id FROM team_runs ORDER BY started_at")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.iter()
            .map(|s| ConvId::from_str(s).map_err(|_| StoreError::BadId(s.clone())))
            .collect()
    }

    /// The run's shared board, by key.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn team_board(&self, conv: ConvId) -> Result<Vec<BoardEntry>> {
        Ok(self
            .connection()
            .prepare(
                "SELECT key, value, version, author FROM team_board WHERE conversation_id = ?1 ORDER BY key",
            )?
            .query_map(params![conv.to_string()], |r| {
                Ok(BoardEntry {
                    key: r.get(0)?,
                    value: r.get(1)?,
                    version: r.get(2)?,
                    author: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Set `key` on the run's board if it is still at `version` (0: not on
    /// the board yet). Returns the new version, or `None` if someone changed
    /// it since: nothing is written then.
    ///
    /// # Errors
    /// Fails on any database error, as when the run was not started.
    pub fn write_team_board(
        &self,
        conv: ConvId,
        key: &str,
        value: &str,
        author: &str,
        version: i64,
    ) -> Result<Option<i64>> {
        let c = self.connection();
        let id = conv.to_string();
        // One connection behind the caller's lock: nothing writes between the two.
        let current: i64 = c
            .query_row(
                "SELECT version FROM team_board WHERE conversation_id = ?1 AND key = ?2",
                params![id, key],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        if current != version {
            return Ok(None);
        }
        c.execute(
            "INSERT INTO team_board (conversation_id, key, value, version, author) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(conversation_id, key) DO UPDATE SET value = excluded.value, version = excluded.version, author = excluded.author",
            params![id, key, value, version + 1, author],
        )?;
        Ok(Some(version + 1))
    }

    /// Forget `conv`'s run: its chat and memories go with it.
    ///
    /// # Errors
    /// Fails on any database error.
    pub fn end_team_run(&self, conv: ConvId) -> Result<()> {
        self.connection().execute(
            "DELETE FROM team_runs WHERE conversation_id = ?1",
            params![conv.to_string()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    // Tests may unwrap and expect: a panic is the failure report.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use ws_context::{BackendId, Conversation, ModelRef};

    fn store_with_conv() -> (Store, ConvId) {
        let store = Store::open_in_memory().unwrap();
        let conv = Conversation {
            id: ConvId::new(),
            title: "team".to_owned(),
            system_prompt: None,
            active_leaf_id: None,
            current_model: ModelRef::new(BackendId::new("anthropic"), "m"),
            created_at: Utc::now(),
        };
        store.create_conversation(&conv).unwrap();
        (store, conv.id)
    }

    #[test]
    fn a_run_keeps_its_copy_chat_and_memories_until_it_ends() {
        let (store, conv) = store_with_conv();
        // Nothing is kept for a run not started.
        let note = |s: &str| TeamNote {
            sender: s.to_owned(),
            recipient: None,
            text: format!("hello from {s}"),
        };
        store.add_team_note(conv, &note("early")).unwrap();
        store.save_team_memory(conv, "tester", "[]").unwrap();
        assert_eq!(store.load_team_run(conv).unwrap(), None);

        store.start_team_run(conv).unwrap();
        store.set_team_copy(conv, "team-call_1", "abc123").unwrap();
        store.add_team_note(conv, &note("implementer")).unwrap();
        store
            .add_team_note(
                conv,
                &TeamNote {
                    sender: "lead".to_owned(),
                    recipient: Some("implementer".to_owned()),
                    text: "use the parser".to_owned(),
                },
            )
            .unwrap();
        store.save_team_memory(conv, "implementer", "[1]").unwrap();
        store
            .save_team_memory(conv, "implementer", "[1,2]")
            .unwrap();
        store.save_team_memory(conv, "tester", "[3]").unwrap();
        // Starting again (a resume) keeps what is there.
        store.start_team_run(conv).unwrap();

        let run = store.load_team_run(conv).unwrap().unwrap();
        assert_eq!(
            run.copy,
            Some(("team-call_1".to_owned(), "abc123".to_owned()))
        );
        assert_eq!(run.notes.len(), 2);
        assert_eq!(run.notes[0].sender, "implementer");
        assert_eq!(run.notes[1].recipient.as_deref(), Some("implementer"));
        assert_eq!(
            run.memories,
            vec![
                ("implementer".to_owned(), "[1,2]".to_owned()),
                ("tester".to_owned(), "[3]".to_owned())
            ]
        );
        assert_eq!(store.team_runs().unwrap(), vec![conv]);

        store.end_team_run(conv).unwrap();
        assert_eq!(store.load_team_run(conv).unwrap(), None);
        assert!(store.team_runs().unwrap().is_empty());
        let left: i64 = store
            .connection()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM team_notes) + (SELECT COUNT(*) FROM team_memories)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_board_write_needs_the_version_it_read_and_the_board_lasts_until_the_next_run() {
        let (store, conv) = store_with_conv();
        store.start_team_run(conv).unwrap();
        assert_eq!(
            store
                .write_team_board(conv, "api", "parse(s) -> Ast", "explorer", 0)
                .unwrap(),
            Some(1)
        );
        // Written as new again, or from a version that is gone: refused.
        assert_eq!(
            store
                .write_team_board(conv, "api", "other", "tester", 0)
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .write_team_board(conv, "api", "parse(s, opts) -> Ast", "implementer", 1)
                .unwrap(),
            Some(2)
        );
        assert_eq!(
            store
                .write_team_board(conv, "api", "stale", "tester", 1)
                .unwrap(),
            None
        );
        store
            .write_team_board(conv, "owner", "implementer: src/parse.rs", "lead", 0)
            .unwrap();

        let board = store.team_board(conv).unwrap();
        assert_eq!(
            board[0],
            BoardEntry {
                key: "api".to_owned(),
                value: "parse(s, opts) -> Ast".to_owned(),
                version: 2,
                author: "implementer".to_owned(),
            }
        );
        assert_eq!(board.len(), 2);

        // A resume keeps it, the run ending too; the next run starts afresh.
        store.start_team_run(conv).unwrap();
        store.end_team_run(conv).unwrap();
        assert_eq!(store.team_board(conv).unwrap().len(), 2);
        store.start_team_run(conv).unwrap();
        assert!(store.team_board(conv).unwrap().is_empty());
    }

    #[test]
    fn deleting_the_chat_deletes_its_run() {
        let (store, conv) = store_with_conv();
        store.start_team_run(conv).unwrap();
        store.write_team_board(conv, "k", "v", "lead", 0).unwrap();
        store.delete_conversation(conv).unwrap();
        assert!(store.team_runs().unwrap().is_empty());
        assert!(store.team_board(conv).unwrap().is_empty());
    }
}
