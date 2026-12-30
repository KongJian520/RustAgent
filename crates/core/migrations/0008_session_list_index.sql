DROP INDEX IF EXISTS idx_session_events_session_seq;

CREATE INDEX IF NOT EXISTS idx_sessions_updated_at_id
ON sessions(updated_at_ms DESC, id ASC);
