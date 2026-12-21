//! Always-on built-in audit trail writer (not a plugin).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use harness_protocol::{AuditRecord, AuditSink};

/// Append-only JSONL writer for the harness-wide audit trail.
#[derive(Debug)]
pub struct JsonlAuditSink {
    file: Mutex<File>,
}

impl JsonlAuditSink {
    /// Opens (creating parent directories as needed) the audit log at `path`.
    ///
    /// # Errors
    ///
    /// Returns filesystem errors from directory creation or opening the append-only file.
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            file: Mutex::new(file),
        })
    }
}

impl AuditSink for JsonlAuditSink {
    fn write(&self, record: &AuditRecord) -> Result<(), String> {
        let mut line = serde_json::to_string(record).map_err(|err| err.to_string())?;
        line.push('\n');
        let mut file = self
            .file
            .lock()
            .map_err(|_| "audit log lock poisoned".to_owned())?;
        file.write_all(line.as_bytes())
            .map_err(|err| err.to_string())?;
        file.flush().map_err(|err| err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_serialized_audit_records() {
        let path = std::env::temp_dir().join(format!(
            "harness-audit-{}.jsonl",
            harness_protocol::SessionId::new()
        ));
        let sink = JsonlAuditSink::open(&path).expect("open audit sink");
        let record = AuditRecord {
            timestamp_ms: 42,
            kind: "tool.call_started".into(),
            session_id: None,
            agent_id: None,
            scope_id: None,
            data: serde_json::json!({"tool": "exec_command"}),
        };
        sink.write(&record).expect("write record");
        let text = std::fs::read_to_string(&path).expect("read audit");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let parsed: AuditRecord = serde_json::from_str(lines[0]).expect("parse record");
        assert_eq!(parsed.kind, "tool.call_started");
        let _ = std::fs::remove_file(&path);
    }
}
