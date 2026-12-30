CREATE TABLE IF NOT EXISTS sessions (
    id              TEXT PRIMARY KEY NOT NULL,
    title           TEXT,
    status          TEXT NOT NULL,
    turn_status     TEXT NOT NULL,
    active_turn_id  TEXT,
    provider_id     TEXT NOT NULL,
    model_id        TEXT NOT NULL,
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    last_seq        INTEGER NOT NULL DEFAULT 0,
    messages_json   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS session_events (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL,
    turn_id         TEXT,
    created_at_ms   INTEGER NOT NULL,
    event_type      TEXT NOT NULL,
    event_json      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_events_session_seq
ON session_events(session_id, seq);
