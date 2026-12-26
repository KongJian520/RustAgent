//! Append-only JSONL event-log plugin serving as the durable Session Tree source of truth.

pub mod audit;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use harness_kernel::{
    define_settings, BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope,
    SettingsScope, SettingsSection, SettingsSectionSchema,
};
use harness_protocol::{
    capability, EventEnvelope, EventId, EventLogStore, HarnessPaths, ProtocolError, SessionId,
};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

pub use audit::JsonlAuditSink;

/// Canonical plugin identifier for the JSONL event log store.
pub const PLUGIN_ID: &str = "storage.jsonl";

const MAX_CACHED_SESSION_LOCKS: usize = 64;

define_settings! {
    /// Configuration table deserialized for `storage.jsonl`.
    pub struct JsonlStorageConfig {
        plugin = PLUGIN_ID,
        scope = SettingsScope::HostControlPlane,
        fields {
            /// Directory where per-session `.jsonl` files are written; defaults to `<state_dir>/sessions`.
            pub data_dir: Option<PathBuf> = None,
        }
    }
}

/// Append-only JSONL implementation of [`EventLogStore`].
#[derive(Debug)]
pub struct JsonlEventLogStore {
    data_dir: PathBuf,
    dir_ready: AtomicBool,
    write_locks: std::sync::Mutex<HashMap<SessionId, Arc<Mutex<()>>>>,
}

impl JsonlEventLogStore {
    /// Creates a store writing session logs inside `data_dir`.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            dir_ready: AtomicBool::new(false),
            write_locks: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Returns the configured directory storing session `.jsonl` files.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn session_file(&self, session_id: SessionId) -> PathBuf {
        self.data_dir.join(format!("{session_id}.jsonl"))
    }

    fn acquire_session_lock(&self, session_id: SessionId) -> Arc<Mutex<()>> {
        let mut locks = self
            .write_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if locks.len() >= MAX_CACHED_SESSION_LOCKS {
            locks.retain(|id, lock| *id == session_id || Arc::strong_count(lock) > 1);
        }
        Arc::clone(
            locks
                .entry(session_id)
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    async fn ensure_data_dir(&self) -> Result<(), ProtocolError> {
        if self.dir_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        fs::create_dir_all(&self.data_dir)
            .await
            .map_err(|err| ProtocolError::Storage {
                message: format!("failed to create session directory: {err}"),
            })?;
        self.dir_ready.store(true, Ordering::Release);
        Ok(())
    }
}

impl EventLogStore for JsonlEventLogStore {
    fn append<'a>(&'a self, event: &'a EventEnvelope) -> BoxFuture<'a, Result<(), ProtocolError>> {
        Box::pin(async move {
            let Some(session_id) = event.session_id else {
                return Err(ProtocolError::Storage {
                    message: "cannot append event without session_id to session jsonl log".into(),
                });
            };

            let mut line = serde_json::to_string(event).map_err(|err| ProtocolError::Storage {
                message: format!("failed to serialize event envelope: {err}"),
            })?;
            line.push('\n');

            let lock = self.acquire_session_lock(session_id);
            let _guard = lock.lock().await;
            self.ensure_data_dir().await?;

            let path = self.session_file(session_id);
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .await
                .map_err(|err| ProtocolError::Storage {
                    message: format!("failed to open {}: {err}", path.display()),
                })?;

            file.write_all(line.as_bytes())
                .await
                .map_err(|err| ProtocolError::Storage {
                    message: format!("failed to write {}: {err}", path.display()),
                })?;
            file.flush().await.map_err(|err| ProtocolError::Storage {
                message: format!("failed to flush {}: {err}", path.display()),
            })?;

            Ok(())
        })
    }

    fn read_session(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<EventEnvelope>, ProtocolError>> {
        Box::pin(async move {
            let path = self.session_file(session_id);
            let content = match fs::read_to_string(&path).await {
                Ok(text) => text,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(err) => {
                    return Err(ProtocolError::Storage {
                        message: format!("failed to read {}: {err}", path.display()),
                    });
                }
            };

            let mut events = Vec::new();
            for (idx, line) in content.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let envelope: EventEnvelope =
                    serde_json::from_str(trimmed).map_err(|err| ProtocolError::Storage {
                        message: format!(
                            "corrupted jsonl record at {}:{}: {err}",
                            path.display(),
                            idx + 1
                        ),
                    })?;
                events.push(envelope);
            }

            Ok(events)
        })
    }

    fn read_branch(
        &self,
        session_id: SessionId,
        leaf_event_id: EventId,
    ) -> BoxFuture<'_, Result<Vec<EventEnvelope>, ProtocolError>> {
        Box::pin(async move {
            let all = self.read_session(session_id).await?;
            let by_id: HashMap<EventId, EventEnvelope> = all
                .into_iter()
                .map(|event| (event.event_id, event))
                .collect();

            let mut branch = Vec::new();
            let mut visited = HashSet::new();
            let mut cursor = Some(leaf_event_id);

            while let Some(id) = cursor {
                if !visited.insert(id) {
                    return Err(ProtocolError::Storage {
                        message: format!("cycle detected in session event tree at {id}"),
                    });
                }
                let Some(record) = by_id.get(&id) else {
                    if branch.is_empty() {
                        return Err(ProtocolError::Storage {
                            message: format!("leaf event `{leaf_event_id}` not found"),
                        });
                    }
                    break;
                };
                cursor = record.parent_id;
                branch.push(record.clone());
            }

            branch.reverse();
            Ok(branch)
        })
    }
}

/// Kernel plugin mounting [`JsonlEventLogStore`] under [`capability::EVENT_LOG_STORE`].
#[derive(Debug, Default)]
pub struct JsonlStoragePlugin;

impl JsonlStoragePlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for JsonlStoragePlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: JsonlStorageConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::EVENT_LOG_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: JsonlStorageConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id,
                        source,
                    })?;

            let data_dir = cfg.data_dir.unwrap_or_else(|| {
                scope.resolve::<HarnessPaths>().map_or_else(
                    || HarnessPaths::resolve_default_state_dir().join("sessions"),
                    |paths| paths.sessions_dir(),
                )
            });

            fs::create_dir_all(&data_dir)
                .await
                .map_err(|err| KernelError::PluginMountFailed {
                    plugin_id: Self::plugin_id(),
                    message: format!("failed to prepare {}: {err}", data_dir.display()),
                    source: Some(Box::new(err)),
                })?;

            tracing::info!(data_dir = %data_dir.display(), "mounted storage.jsonl");
            let store = Arc::new(JsonlEventLogStore::new(data_dir));
            scope.provide::<dyn EventLogStore>(store)?;
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(JsonlStorageConfig::schema())
    }
}

#[cfg(test)]
mod tests {
    use harness_kernel::ScopeId;
    use harness_protocol::{ChatMessage, HarnessEvent, TurnId};

    use super::*;

    fn make_event(
        session_id: SessionId,
        parent_id: Option<EventId>,
        seq: u64,
        text: &str,
    ) -> EventEnvelope {
        EventEnvelope {
            event_id: EventId::new(),
            parent_id,
            seq,
            timestamp_ms: 1_766_050_000_000,
            session_id: Some(session_id),
            parent_session_id: None,
            agent_id: None,
            scope_id: ScopeId::new(1),
            payload: HarnessEvent::MessageRecorded {
                turn_id: TurnId::new(),
                step_id: None,
                message: ChatMessage::user(text),
            },
        }
    }

    #[tokio::test]
    async fn appends_reads_and_resolves_forked_session_branches() {
        let tmp = std::env::temp_dir().join(format!("harness-jsonl-{}", SessionId::new()));
        let store = JsonlEventLogStore::new(&tmp);
        let session_id = SessionId::new();

        let e1 = make_event(session_id, None, 1, "root");
        let e2a = make_event(session_id, Some(e1.event_id), 2, "branch-a");
        let e2b = make_event(session_id, Some(e1.event_id), 3, "branch-b");
        let e3b = make_event(session_id, Some(e2b.event_id), 4, "branch-b-leaf");

        for evt in [&e1, &e2a, &e2b, &e3b] {
            store.append(evt).await.expect("append");
        }

        let all = store.read_session(session_id).await.expect("read all");
        assert_eq!(all.len(), 4);

        let branch_b = store
            .read_branch(session_id, e3b.event_id)
            .await
            .expect("read branch b");
        let ids: Vec<EventId> = branch_b.into_iter().map(|e| e.event_id).collect();
        assert_eq!(ids, vec![e1.event_id, e2b.event_id, e3b.event_id]);

        let _ = fs::remove_dir_all(&tmp).await;
    }

    #[tokio::test]
    async fn write_lock_map_evicts_idle_sessions() {
        let tmp = std::env::temp_dir().join(format!("harness-jsonl-evict-{}", SessionId::new()));
        let store = JsonlEventLogStore::new(&tmp);
        for idx in 0..80_u64 {
            let sid = SessionId::new();
            let evt = make_event(sid, None, idx, "ping");
            store.append(&evt).await.expect("append");
        }
        let cached = store
            .write_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert!(
            cached <= MAX_CACHED_SESSION_LOCKS,
            "expected bounded session lock map, got {cached}"
        );
        let _ = fs::remove_dir_all(&tmp).await;
    }
}
