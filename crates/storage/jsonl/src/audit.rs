//! Always-on built-in audit trail writer (not a plugin).

use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::mpsc::{channel, Sender};

use harness_protocol::{AuditError, AuditRecord, AuditSink};

enum AuditMessage {
    Record(AuditRecord),
    Flush(Sender<()>),
}

/// Append-only JSONL writer for the harness-wide audit trail.
///
/// `write` only enqueues on a channel; a dedicated OS thread owns the file and `BufWriter`.
/// The harness calls `flush()`/`flush_audit_sink()` after the driver returns so SIGTERM
/// shutdown does not drop the last records.
pub struct JsonlAuditSink {
    sender: Sender<AuditMessage>,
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
        let (sender, receiver) = channel::<AuditMessage>();
        std::thread::Builder::new()
            .name("harness-audit-writer".into())
            .spawn(move || {
                let mut writer = BufWriter::new(file);
                while let Ok(message) = receiver.recv() {
                    match message {
                        AuditMessage::Record(record) => {
                            if let Ok(line) = serde_json::to_string(&record) {
                                let _ = writer.write_all(line.as_bytes());
                                let _ = writer.write_all(b"\n");
                            }
                        }
                        AuditMessage::Flush(done) => {
                            let _ = writer.flush();
                            let _ = done.send(());
                        }
                    }
                }
                let _ = writer.flush();
            })?;
        Ok(Self { sender })
    }
}

impl AuditSink for JsonlAuditSink {
    fn write(&self, record: &AuditRecord) -> Result<(), AuditError> {
        self.sender
            .send(AuditMessage::Record(record.clone()))
            .map_err(|_| AuditError::SinkUnavailable)
    }

    fn flush(&self) {
        let (done, wait) = channel();
        if self.sender.send(AuditMessage::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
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
        sink.flush();
        let text = std::fs::read_to_string(&path).expect("read audit");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let parsed: AuditRecord = serde_json::from_str(lines[0]).expect("parse record");
        assert_eq!(parsed.kind, "tool.call_started");
        let _ = std::fs::remove_file(&path);
    }
}
