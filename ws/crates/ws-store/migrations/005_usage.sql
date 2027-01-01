-- What each model reply used and cost, one row per reply. Not tied to its
-- chat or message: what was spent stays spent after a chat is deleted.

CREATE TABLE usage (
    at                 INTEGER NOT NULL, -- unix seconds
    conversation_id    TEXT,             -- NULL: outside any chat (the Workshop)
    -- The team member, and the task it was on; empty for the chat's own model.
    worker             TEXT NOT NULL,
    dispatch           TEXT NOT NULL,
    backend            TEXT NOT NULL,
    model_id           TEXT NOT NULL,
    input_tokens       INTEGER NOT NULL, -- cached ones included
    cached_tokens      INTEGER NOT NULL,
    cache_write_tokens INTEGER NOT NULL,
    output_tokens      INTEGER NOT NULL, -- reasoning included
    reasoning_tokens   INTEGER NOT NULL,
    cost               REAL              -- US dollars; NULL: the provider did not say
) STRICT;

CREATE INDEX usage_by_conversation ON usage(conversation_id);
CREATE INDEX usage_by_time ON usage(at);
