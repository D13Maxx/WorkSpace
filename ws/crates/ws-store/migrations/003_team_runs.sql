-- A team run in progress, kept so one Workspace closed on can resume. Rows
-- exist only while a run is going: a run that ends cleanly deletes its own.

CREATE TABLE team_runs (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    -- The id the run's shared copy of the project was made under, and the
    -- snapshot it started from; NULL until a worker needs the copy.
    copy_id         TEXT,
    copy_base       TEXT,
    started_at      TEXT NOT NULL
) STRICT;

-- The team chat, in the order it was said.
CREATE TABLE team_notes (
    conversation_id TEXT NOT NULL REFERENCES team_runs(conversation_id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    sender          TEXT NOT NULL,
    recipient       TEXT,
    text            TEXT NOT NULL,
    PRIMARY KEY (conversation_id, seq)
) STRICT;

-- What each role's copy has done this run (its conversation, as JSON).
CREATE TABLE team_memories (
    conversation_id TEXT NOT NULL REFERENCES team_runs(conversation_id) ON DELETE CASCADE,
    copy            TEXT NOT NULL,
    messages        TEXT NOT NULL,
    PRIMARY KEY (conversation_id, copy)
) STRICT;
