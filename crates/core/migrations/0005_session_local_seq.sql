CREATE TABLE session_events_v5 (
    session_id      TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    turn_id         TEXT,
    created_at_ms   INTEGER NOT NULL,
    event_type      TEXT NOT NULL,
    event_json      TEXT NOT NULL,
    PRIMARY KEY (session_id, seq)
);

INSERT INTO session_events_v5 (
    session_id, seq, turn_id, created_at_ms, event_type, event_json
)
SELECT
    session_id,
    ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY seq),
    turn_id, created_at_ms, event_type, event_json
FROM session_events;

DROP TABLE session_events;
ALTER TABLE session_events_v5 RENAME TO session_events;

CREATE INDEX IF NOT EXISTS idx_session_events_session_seq
ON session_events(session_id, seq);

UPDATE sessions
SET last_seq = COALESCE(
    (SELECT MAX(seq) FROM session_events
     WHERE session_events.session_id = sessions.id),
    0
);
