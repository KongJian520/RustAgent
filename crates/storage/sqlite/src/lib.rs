//! SQLite (`rusqlite` WAL) state store plugin for sessions, agents, tasks, mailbox, and approvals.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{EventId, ProtocolError, SessionId, SessionMeta, StateStore, capability};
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
