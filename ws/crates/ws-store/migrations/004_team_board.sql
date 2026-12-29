-- The team's shared board: short facts every agent in a run reads and
-- writes, each under a key. A write names the version it read, so one agent
-- cannot overwrite what another changed meanwhile. It outlasts its run, so
-- the user can read it after; the chat's next team run starts a fresh one.

CREATE TABLE team_board (
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    key             TEXT NOT NULL,
    value           TEXT NOT NULL,
    version         INTEGER NOT NULL,
    author          TEXT NOT NULL,
    PRIMARY KEY (conversation_id, key)
) STRICT;
