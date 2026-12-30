CREATE TABLE IF NOT EXISTS tool_audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp TEXT NOT NULL,
    session_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    tool_source TEXT NOT NULL,
    arguments_summary TEXT NOT NULL,
    decision TEXT NOT NULL,
    matched_rule TEXT,
    outcome TEXT NOT NULL,
    duration_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tool_audit_logs_session_id
    ON tool_audit_logs(session_id, id DESC);

CREATE INDEX IF NOT EXISTS idx_tool_audit_logs_tool_name
    ON tool_audit_logs(tool_name, id DESC);
