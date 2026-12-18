//! SQLite (`rusqlite` WAL) state store plugin for sessions, agents, tasks, mailbox, and approvals.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{
    AgentId, AgentMessage, AgentRecord, ApprovalMemoryEntry, ApprovalScope, EventId, ProtocolError,
    SessionId, SessionMeta, StateStore, TaskId, TaskItem, TaskStatus, capability,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

/// Canonical plugin identifier for the SQLite state store.
pub const PLUGIN_ID: &str = "storage.sqlite";

const DB_QUEUE_CAPACITY: usize = 256;

fn default_db_path() -> PathBuf {
    PathBuf::from(".harness/state.db")
}

/// Configuration table deserialized for `storage.sqlite`.
#[derive(Debug, Clone, Deserialize)]
pub struct SqliteStorageConfig {
    /// Path to the SQLite database file.
    #[serde(default = "default_db_path")]
    pub db_path: PathBuf,
}

impl Default for SqliteStorageConfig {
    fn default() -> Self {
        Self {
            db_path: default_db_path(),
        }
    }
}

enum DbCommand {
    UpsertSession {
        meta: SessionMeta,
        reply: oneshot::Sender<Result<(), ProtocolError>>,
    },
    GetSession {
        session_id: SessionId,
        reply: oneshot::Sender<Result<Option<SessionMeta>, ProtocolError>>,
    },
    ListSessions {
        reply: oneshot::Sender<Result<Vec<SessionMeta>, ProtocolError>>,
    },
    UpsertAgent {
        record: AgentRecord,
        reply: oneshot::Sender<Result<(), ProtocolError>>,
    },
    ListAgents {
        session_id: SessionId,
        reply: oneshot::Sender<Result<Vec<AgentRecord>, ProtocolError>>,
    },
    SaveApprovalMemory {
        entry: ApprovalMemoryEntry,
        reply: oneshot::Sender<Result<(), ProtocolError>>,
    },
    ListApprovalMemories {
        scope: ApprovalScope,
        session_id: Option<SessionId>,
        reply: oneshot::Sender<Result<Vec<ApprovalMemoryEntry>, ProtocolError>>,
    },
    InsertTask {
        task: TaskItem,
        reply: oneshot::Sender<Result<(), ProtocolError>>,
    },
    ListTasks {
        session_id: SessionId,
        reply: oneshot::Sender<Result<Vec<TaskItem>, ProtocolError>>,
    },
    TransitionTask {
        task_id: TaskId,
        status: TaskStatus,
        owner: Option<AgentId>,
        result: Option<String>,
        expected_version: u64,
        reply: oneshot::Sender<Result<TaskItem, ProtocolError>>,
    },
    AppendMailboxMessage {
        message: AgentMessage,
        reply: oneshot::Sender<Result<(), ProtocolError>>,
    },
    ListMailboxMessages {
        session_id: SessionId,
        reply: oneshot::Sender<Result<Vec<AgentMessage>, ProtocolError>>,
    },
    Shutdown,
}

/// Async handle communicating with a dedicated single-writer `rusqlite` WAL thread.
#[derive(Debug)]
pub struct SqliteStateStore {
    tx: mpsc::Sender<DbCommand>,
    db_path: PathBuf,
}

impl SqliteStateStore {
    /// Opens or creates the SQLite database at `db_path`, initializes WAL and schema,
    /// and starts the dedicated worker thread.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if directory creation, database opening, or schema
    /// initialization fails.
    pub fn open(db_path: impl Into<PathBuf>) -> Result<Self, ProtocolError> {
        let path = db_path.into();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| ProtocolError::Storage {
                message: format!("failed to create directory {}: {err}", parent.display()),
            })?;
        }

        let conn = open_and_migrate(&path)?;
        let (tx, mut rx) = mpsc::channel::<DbCommand>(DB_QUEUE_CAPACITY);

        thread::Builder::new()
            .name("harness-sqlite".into())
            .spawn(move || {
                while let Some(cmd) = rx.blocking_recv() {
                    if matches!(cmd, DbCommand::Shutdown) {
                        break;
                    }
                    handle_command(&conn, cmd);
                }
            })
            .map_err(|err| ProtocolError::Storage {
                message: format!("failed to spawn sqlite worker thread: {err}"),
            })?;

        Ok(Self { tx, db_path: path })
    }

    /// Returns the configured SQLite database file path.
    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Signals the background SQLite thread to close gracefully.
    pub async fn shutdown(&self) {
        let _ = self.tx.send(DbCommand::Shutdown).await;
    }

    async fn dispatch<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, ProtocolError>>) -> DbCommand,
    ) -> Result<T, ProtocolError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(build(reply_tx))
            .await
            .map_err(|_| ProtocolError::Storage {
                message: "sqlite worker channel closed".into(),
            })?;
        reply_rx.await.map_err(|_| ProtocolError::Storage {
            message: "sqlite worker dropped reply channel".into(),
        })?
    }
}

impl StateStore for SqliteStateStore {
    fn upsert_session<'a>(
        &'a self,
        meta: &'a SessionMeta,
    ) -> BoxFuture<'a, Result<(), ProtocolError>> {
        let meta = meta.clone();
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::UpsertSession { meta, reply })
                .await
        })
    }

    fn get_session(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Option<SessionMeta>, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::GetSession { session_id, reply })
                .await
        })
    }

    fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionMeta>, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::ListSessions { reply })
                .await
        })
    }

    fn upsert_agent<'a>(
        &'a self,
        record: &'a AgentRecord,
    ) -> BoxFuture<'a, Result<(), ProtocolError>> {
        let record = record.clone();
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::UpsertAgent { record, reply })
                .await
        })
    }

    fn list_agents(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<AgentRecord>, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::ListAgents { session_id, reply })
                .await
        })
    }

    fn save_approval_memory<'a>(
        &'a self,
        entry: &'a ApprovalMemoryEntry,
    ) -> BoxFuture<'a, Result<(), ProtocolError>> {
        let entry = entry.clone();
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::SaveApprovalMemory { entry, reply })
                .await
        })
    }

    fn list_approval_memories(
        &self,
        scope: ApprovalScope,
        session_id: Option<SessionId>,
    ) -> BoxFuture<'_, Result<Vec<ApprovalMemoryEntry>, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::ListApprovalMemories {
                scope,
                session_id,
                reply,
            })
            .await
        })
    }

    fn insert_task<'a>(&'a self, task: &'a TaskItem) -> BoxFuture<'a, Result<(), ProtocolError>> {
        let task = task.clone();
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::InsertTask { task, reply })
                .await
        })
    }

    fn list_tasks(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<TaskItem>, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::ListTasks { session_id, reply })
                .await
        })
    }

    fn transition_task(
        &self,
        task_id: TaskId,
        status: TaskStatus,
        owner: Option<AgentId>,
        result: Option<String>,
        expected_version: u64,
    ) -> BoxFuture<'_, Result<TaskItem, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::TransitionTask {
                task_id,
                status,
                owner,
                result,
                expected_version,
                reply,
            })
            .await
        })
    }

    fn append_mailbox_message<'a>(
        &'a self,
        message: &'a AgentMessage,
    ) -> BoxFuture<'a, Result<(), ProtocolError>> {
        let message = message.clone();
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::AppendMailboxMessage { message, reply })
                .await
        })
    }

    fn list_mailbox_messages(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Vec<AgentMessage>, ProtocolError>> {
        Box::pin(async move {
            self.dispatch(|reply| DbCommand::ListMailboxMessages { session_id, reply })
                .await
        })
    }
}

/// Kernel plugin mounting [`SqliteStateStore`] under [`capability::STATE_STORE`].
#[derive(Debug, Default)]
pub struct SqliteStoragePlugin;

impl SqliteStoragePlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for SqliteStoragePlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: SqliteStorageConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::STATE_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: SqliteStorageConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id.clone(),
                        source,
                    })?;

            let store = Arc::new(
                SqliteStateStore::open(&cfg.db_path)
                    .map_err(|err| KernelError::mount_failed(id, err))?,
            );

            tracing::info!(db_path = %cfg.db_path.display(), "mounted storage.sqlite");
            scope.provide::<dyn StateStore>(Arc::clone(&store) as Arc<dyn StateStore>)?;
            let shutdown_ref = Arc::clone(&store);
            scope.on_dispose_async(move || async move {
                shutdown_ref.shutdown().await;
            })?;
            Ok(())
        })
    }
}

fn open_and_migrate(path: &Path) -> Result<Connection, ProtocolError> {
    let conn = Connection::open(path).map_err(storage_err)?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS sessions (
            session_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            head_event_id TEXT,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS agents (
            agent_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            record_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_agents_session ON agents(session_id, created_at_ms);

        CREATE TABLE IF NOT EXISTS approval_memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL,
            session_id TEXT,
            tool TEXT NOT NULL,
            pattern TEXT NOT NULL,
            entry_json TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_approvals_scope ON approval_memories(scope, session_id);

        CREATE TABLE IF NOT EXISTS tasks (
            task_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            version INTEGER NOT NULL,
            task_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_tasks_session ON tasks(session_id);

        CREATE TABLE IF NOT EXISTS mailbox_messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            timestamp_ms INTEGER NOT NULL,
            message_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_mailbox_session ON mailbox_messages(session_id, id);
        ",
    )
    .map_err(storage_err)?;
    Ok(conn)
}

fn handle_command(conn: &Connection, cmd: DbCommand) {
    match cmd {
        DbCommand::UpsertSession { meta, reply } => {
            let _ = reply.send(exec_upsert_session(conn, &meta));
        }
        DbCommand::GetSession { session_id, reply } => {
            let _ = reply.send(exec_get_session(conn, session_id));
        }
        DbCommand::ListSessions { reply } => {
            let _ = reply.send(exec_list_sessions(conn));
        }
        DbCommand::UpsertAgent { record, reply } => {
            let _ = reply.send(exec_upsert_agent(conn, &record));
        }
        DbCommand::ListAgents { session_id, reply } => {
            let _ = reply.send(exec_list_agents(conn, session_id));
        }
        DbCommand::SaveApprovalMemory { entry, reply } => {
            let _ = reply.send(exec_save_approval_memory(conn, &entry));
        }
        DbCommand::ListApprovalMemories {
            scope,
            session_id,
            reply,
        } => {
            let _ = reply.send(exec_list_approval_memories(conn, scope, session_id));
        }
        DbCommand::InsertTask { task, reply } => {
            let _ = reply.send(exec_insert_task(conn, &task));
        }
        DbCommand::ListTasks { session_id, reply } => {
            let _ = reply.send(exec_list_tasks(conn, session_id));
        }
        DbCommand::TransitionTask {
            task_id,
            status,
            owner,
            result,
            expected_version,
            reply,
        } => {
            let _ = reply.send(exec_transition_task(
                conn,
                task_id,
                status,
                owner,
                result,
                expected_version,
            ));
        }
        DbCommand::AppendMailboxMessage { message, reply } => {
            let _ = reply.send(exec_append_mailbox_message(conn, &message));
        }
        DbCommand::ListMailboxMessages { session_id, reply } => {
            let _ = reply.send(exec_list_mailbox_messages(conn, session_id));
        }
        DbCommand::Shutdown => {}
    }
}

fn storage_err(err: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::Storage {
        message: err.to_string(),
    }
}

fn exec_upsert_session(conn: &Connection, meta: &SessionMeta) -> Result<(), ProtocolError> {
    conn.execute(
        "INSERT INTO sessions (session_id, title, head_event_id, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id) DO UPDATE SET
            title = excluded.title,
            head_event_id = excluded.head_event_id,
            updated_at_ms = excluded.updated_at_ms",
        params![
            meta.session_id.to_string(),
            meta.title,
            meta.head_event_id.map(|id| id.to_string()),
            meta.created_at_ms,
            meta.updated_at_ms,
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn row_to_session(row: &rusqlite::Row<'_>) -> Result<SessionMeta, rusqlite::Error> {
    let raw_id: String = row.get(0)?;
    let title: String = row.get(1)?;
    let raw_head: Option<String> = row.get(2)?;
    let created_at_ms: i64 = row.get(3)?;
    let updated_at_ms: i64 = row.get(4)?;

    let session_id = raw_id.parse::<SessionId>().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let head_event_id = match raw_head {
        Some(raw) => Some(raw.parse::<EventId>().map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(err))
        })?),
        None => None,
    };

    Ok(SessionMeta {
        session_id,
        title,
        head_event_id,
        created_at_ms,
        updated_at_ms,
    })
}

fn exec_get_session(
    conn: &Connection,
    session_id: SessionId,
) -> Result<Option<SessionMeta>, ProtocolError> {
    conn.query_row(
        "SELECT session_id, title, head_event_id, created_at_ms, updated_at_ms
         FROM sessions WHERE session_id = ?1",
        params![session_id.to_string()],
        row_to_session,
    )
    .optional()
    .map_err(storage_err)
}

fn exec_list_sessions(conn: &Connection) -> Result<Vec<SessionMeta>, ProtocolError> {
    let mut stmt = conn
        .prepare(
            "SELECT session_id, title, head_event_id, created_at_ms, updated_at_ms
             FROM sessions ORDER BY updated_at_ms DESC, session_id DESC",
        )
        .map_err(storage_err)?;
    let rows = stmt
        .query_map([], row_to_session)
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;
    Ok(rows)
}

fn exec_upsert_agent(conn: &Connection, record: &AgentRecord) -> Result<(), ProtocolError> {
    let json = serde_json::to_string(record).map_err(storage_err)?;
    conn.execute(
        "INSERT INTO agents (agent_id, session_id, created_at_ms, record_json)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(agent_id) DO UPDATE SET record_json = excluded.record_json",
        params![
            record.agent_id.to_string(),
            record.session_id.to_string(),
            record.created_at_ms,
            json,
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn exec_list_agents(
    conn: &Connection,
    session_id: SessionId,
) -> Result<Vec<AgentRecord>, ProtocolError> {
    let mut stmt = conn
        .prepare(
            "SELECT record_json FROM agents WHERE session_id = ?1 ORDER BY created_at_ms ASC, agent_id ASC",
        )
        .map_err(storage_err)?;
    let raw_rows: Vec<String> = stmt
        .query_map(params![session_id.to_string()], |row| row.get(0))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;
    raw_rows
        .into_iter()
        .map(|raw| serde_json::from_str(&raw).map_err(storage_err))
        .collect()
}

fn exec_save_approval_memory(
    conn: &Connection,
    entry: &ApprovalMemoryEntry,
) -> Result<(), ProtocolError> {
    let scope_key = serde_json::to_string(&entry.scope).map_err(storage_err)?;
    let json = serde_json::to_string(entry).map_err(storage_err)?;
    conn.execute(
        "INSERT INTO approval_memories (scope, session_id, tool, pattern, entry_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            scope_key,
            entry.session_id.map(|id| id.to_string()),
            entry.tool,
            entry.pattern,
            json,
            entry.created_at_ms,
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn exec_list_approval_memories(
    conn: &Connection,
    scope: ApprovalScope,
    session_id: Option<SessionId>,
) -> Result<Vec<ApprovalMemoryEntry>, ProtocolError> {
    let scope_key = serde_json::to_string(&scope).map_err(storage_err)?;
    let raw_rows: Vec<String> = if let Some(sid) = session_id {
        let mut stmt = conn
            .prepare(
                "SELECT entry_json FROM approval_memories
                 WHERE scope = ?1 AND session_id = ?2 ORDER BY id ASC",
            )
            .map_err(storage_err)?;
        stmt.query_map(params![scope_key, sid.to_string()], |row| row.get(0))
            .map_err(storage_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_err)?
    } else {
        let mut stmt = conn
            .prepare(
                "SELECT entry_json FROM approval_memories
                 WHERE scope = ?1 AND session_id IS NULL ORDER BY id ASC",
            )
            .map_err(storage_err)?;
        stmt.query_map(params![scope_key], |row| row.get(0))
            .map_err(storage_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage_err)?
    };
    raw_rows
        .into_iter()
        .map(|raw| serde_json::from_str(&raw).map_err(storage_err))
        .collect()
}

fn exec_insert_task(conn: &Connection, task: &TaskItem) -> Result<(), ProtocolError> {
    let json = serde_json::to_string(task).map_err(storage_err)?;
    let version = i64::try_from(task.version).map_err(storage_err)?;
    conn.execute(
        "INSERT INTO tasks (task_id, session_id, version, task_json) VALUES (?1, ?2, ?3, ?4)",
        params![
            task.task_id.to_string(),
            task.session_id.to_string(),
            version,
            json,
        ],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn exec_list_tasks(
    conn: &Connection,
    session_id: SessionId,
) -> Result<Vec<TaskItem>, ProtocolError> {
    let mut stmt = conn
        .prepare("SELECT task_json FROM tasks WHERE session_id = ?1 ORDER BY task_id ASC")
        .map_err(storage_err)?;
    let raw_rows: Vec<String> = stmt
        .query_map(params![session_id.to_string()], |row| row.get(0))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;
    raw_rows
        .into_iter()
        .map(|raw| serde_json::from_str(&raw).map_err(storage_err))
        .collect()
}

fn exec_transition_task(
    conn: &Connection,
    task_id: TaskId,
    status: TaskStatus,
    owner: Option<AgentId>,
    result: Option<String>,
    expected_version: u64,
) -> Result<TaskItem, ProtocolError> {
    let raw_existing: Option<String> = conn
        .query_row(
            "SELECT task_json FROM tasks WHERE task_id = ?1",
            params![task_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_err)?;

    let Some(raw) = raw_existing else {
        return Err(ProtocolError::Task {
            task_id,
            message: "task not found".into(),
        });
    };

    let mut task: TaskItem = serde_json::from_str(&raw).map_err(storage_err)?;
    if task.version != expected_version {
        return Err(ProtocolError::Task {
            task_id,
            message: format!(
                "version conflict: expected {expected_version}, found {}",
                task.version
            ),
        });
    }

    task.status = status;
    if owner.is_some() {
        task.owner = owner;
    }
    if result.is_some() {
        task.result = result;
    }
    task.version = expected_version.saturating_add(1);

    let updated_json = serde_json::to_string(&task).map_err(storage_err)?;
    let expected_i64 = i64::try_from(expected_version).map_err(storage_err)?;
    let next_i64 = i64::try_from(task.version).map_err(storage_err)?;
    let rows_affected = conn
        .execute(
            "UPDATE tasks SET version = ?1, task_json = ?2 WHERE task_id = ?3 AND version = ?4",
            params![next_i64, updated_json, task_id.to_string(), expected_i64],
        )
        .map_err(storage_err)?;

    if rows_affected == 0 {
        return Err(ProtocolError::Task {
            task_id,
            message: "concurrent modification during transition".into(),
        });
    }

    Ok(task)
}

fn exec_append_mailbox_message(
    conn: &Connection,
    message: &AgentMessage,
) -> Result<(), ProtocolError> {
    let json = serde_json::to_string(message).map_err(storage_err)?;
    conn.execute(
        "INSERT INTO mailbox_messages (session_id, timestamp_ms, message_json)
         VALUES (?1, ?2, ?3)",
        params![message.session_id.to_string(), message.timestamp_ms, json],
    )
    .map_err(storage_err)?;
    Ok(())
}

fn exec_list_mailbox_messages(
    conn: &Connection,
    session_id: SessionId,
) -> Result<Vec<AgentMessage>, ProtocolError> {
    let mut stmt = conn
        .prepare("SELECT message_json FROM mailbox_messages WHERE session_id = ?1 ORDER BY id ASC")
        .map_err(storage_err)?;
    let raw_rows: Vec<String> = stmt
        .query_map(params![session_id.to_string()], |row| row.get(0))
        .map_err(storage_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_err)?;
    raw_rows
        .into_iter()
        .map(|raw| serde_json::from_str(&raw).map_err(storage_err))
        .collect()
}

#[cfg(test)]
mod tests {
    use harness_protocol::{PolicyVerdict, now_unix_ms};

    use super::*;

    #[tokio::test]
    async fn persists_sessions_approvals_and_optimistic_locked_tasks() {
        let tmp = std::env::temp_dir().join(format!("harness-sqlite-{}.db", SessionId::new()));
        let store = SqliteStateStore::open(&tmp).expect("open sqlite");

        let sid = SessionId::new();
        let now = now_unix_ms();
        let meta = SessionMeta {
            session_id: sid,
            title: "First chat".into(),
            head_event_id: None,
            created_at_ms: now,
            updated_at_ms: now,
        };
        store.upsert_session(&meta).await.expect("upsert");
        assert_eq!(store.get_session(sid).await.expect("get"), Some(meta));
        assert_eq!(store.list_sessions().await.expect("list").len(), 1);

        let approval = ApprovalMemoryEntry {
            scope: ApprovalScope::Session,
            session_id: Some(sid),
            tool: "shell_exec".into(),
            pattern: "cargo test*".into(),
            verdict: PolicyVerdict::Allow,
            created_at_ms: now,
        };
        store
            .save_approval_memory(&approval)
            .await
            .expect("save approval");
        assert_eq!(
            store
                .list_approval_memories(ApprovalScope::Session, Some(sid))
                .await
                .expect("list approvals"),
            vec![approval]
        );

        let tid = TaskId::new();
        let aid = AgentId::new();
        let task = TaskItem {
            task_id: tid,
            session_id: sid,
            title: "Audit kernel".into(),
            description: "Check scope cleanup".into(),
            status: TaskStatus::Pending,
            owner: None,
            depends_on: Vec::new(),
            result: None,
            version: 0,
        };
        store.insert_task(&task).await.expect("insert task");

        let claimed = store
            .transition_task(tid, TaskStatus::InProgress, Some(aid), None, 0)
            .await
            .expect("claim v0");
        assert_eq!(claimed.version, 1);
        assert_eq!(claimed.owner, Some(aid));

        // Stale version fails cleanly.
        assert!(matches!(
            store
                .transition_task(tid, TaskStatus::Done, None, Some("done".into()), 0)
                .await,
            Err(ProtocolError::Task { .. })
        ));

        store.shutdown().await;
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(format!("{}-wal", tmp.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp.display()));
    }
}
