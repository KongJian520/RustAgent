//! SQLite implementation of [`SessionStore`] with single-writer serialization
//! and bounded WAL read-only connection pooling.
//!
//! Writes are serialized through a dedicated OS thread owning a single
//! `rusqlite::Connection`, while read queries run concurrently on Tokio
//! blocking threads via a bounded `SQLITE_OPEN_READ_ONLY` pool.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::{
    CompactionRecord, ContextUsage, EventEnvelope, EventPage, ModelId, ModelRef, NewToolAuditEntry,
    PresetId, ProviderId, SessionEvent, SessionId, SessionRecord, SessionStatus, SessionStore,
    SessionStoreError, SessionSummary, SessionUsage, ToolAuditDecision, ToolAuditEntry,
    ToolAuditFilter, ToolAuditOutcome, ToolAuditPage, ToolAuditStore, TurnId, TurnStatus,
};
use async_trait::async_trait;
use jiff::Timestamp;
use rusqlite::{
    Connection, Error as SqliteError, ErrorCode, OpenFlags, OptionalExtension as _, Transaction,
    TransactionBehavior, params,
};
use tokio::sync::{mpsc, oneshot};

use super::repair::{synthetic_tool_result, unresolved_tool_calls};
use super::sqlite_codec::SqliteCodec;
use super::sqlite_schema::{backend_err, configure_connection, migrate};

const DB_COMMAND_BUFFER: usize = 128;
const MAX_READ_CONNECTIONS: usize = 4;
const RESTART_ERROR_MESSAGE: &str = "runtime restarted before turn completed";

/// Durable [`SessionStore`] backed by a single-writer SQLite thread and a
/// bounded WAL read-only connection pool.
#[derive(Clone)]
pub struct SqliteSessionStore {
    tx: mpsc::Sender<DbCommand>,
    read_pool: Option<Arc<ReadPoolHandle>>,
}

struct ReadPoolHandle(Arc<SqliteReadPool>);

impl Drop for ReadPoolHandle {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct ReadPoolState {
    idle: Vec<Connection>,
    active: usize,
    closed: bool,
}

struct SqliteReadPool {
    path: PathBuf,
    state: Mutex<ReadPoolState>,
    available: Condvar,
}

struct PooledReadConn {
    pool: Arc<SqliteReadPool>,
    conn: Option<Connection>,
}

impl Deref for PooledReadConn {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        // `conn` is always `Some` until `Drop` takes it.
        match &self.conn {
            Some(conn) => conn,
            None => unreachable!("pooled connection taken before drop"),
        }
    }
}

impl Drop for PooledReadConn {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        let mut state = self
            .pool
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active = state.active.saturating_sub(1);
        if !state.closed && state.idle.len() < MAX_READ_CONNECTIONS {
            state.idle.push(conn);
        } else {
            drop(conn);
        }
        drop(state);
        self.pool.available.notify_one();
    }
}

impl SqliteReadPool {
    fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path,
            state: Mutex::new(ReadPoolState {
                idle: Vec::with_capacity(MAX_READ_CONNECTIONS),
                active: 0,
                closed: false,
            }),
            available: Condvar::new(),
        })
    }

    fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.closed = true;
        state.idle.clear();
        drop(state);
        self.available.notify_all();
    }

    fn acquire(self: &Arc<Self>) -> Result<PooledReadConn, SessionStoreError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if state.closed {
                return Err(SessionStoreError::Backend(
                    "sqlite read pool closed".to_owned(),
                ));
            }
            if let Some(conn) = state.idle.pop() {
                state.active += 1;
                return Ok(PooledReadConn {
                    pool: Arc::clone(self),
                    conn: Some(conn),
                });
            }
            if state.active < MAX_READ_CONNECTIONS {
                state.active += 1;
                drop(state);
                match open_read_only_connection(&self.path) {
                    Ok(conn) => {
                        return Ok(PooledReadConn {
                            pool: Arc::clone(self),
                            conn: Some(conn),
                        });
                    }
                    Err(error) => {
                        let mut guard = self
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard.active = guard.active.saturating_sub(1);
                        drop(guard);
                        self.available.notify_one();
                        return Err(error);
                    }
                }
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    #[cfg(test)]
    fn metrics(&self) -> (usize, usize) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.active, state.idle.len())
    }
}

fn open_read_only_connection(path: &Path) -> Result<Connection, SessionStoreError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(backend_err)?;
    conn.execute_batch(
        "PRAGMA query_only = ON;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(backend_err)?;
    Ok(conn)
}

fn supports_read_pool(path: &Path) -> bool {
    path.to_str()
        .is_none_or(|raw| raw != ":memory:" && !raw.starts_with("file::memory:"))
}

fn require_utf8_path<'a>(path: &'a Path, label: &str) -> Result<&'a str, SessionStoreError> {
    path.to_str().ok_or_else(|| {
        SessionStoreError::Backend(format!(
            "{label} `{}` is not valid UTF-8 and cannot be persisted losslessly",
            path.display()
        ))
    })
}

enum DbCommand {
    ListSessions {
        offset: usize,
        limit: Option<usize>,
        reply: oneshot::Sender<Result<Vec<SessionSummary>, SessionStoreError>>,
    },
    LoadSession {
        id: SessionId,
        reply: oneshot::Sender<Result<Option<SessionRecord>, SessionStoreError>>,
    },
    CreateSession {
        session: Box<SessionSummary>,
        reply: oneshot::Sender<Result<EventEnvelope, SessionStoreError>>,
    },
    DeleteSession {
        id: SessionId,
        reply: oneshot::Sender<Result<EventEnvelope, SessionStoreError>>,
    },
    AppendEvent {
        id: SessionId,
        event: Box<SessionEvent>,
        reply: oneshot::Sender<Result<EventEnvelope, SessionStoreError>>,
    },
    ListEvents {
        session_id: SessionId,
        after_seq: u64,
        limit: usize,
        reply: oneshot::Sender<Result<EventPage, SessionStoreError>>,
    },
    AppendAudit {
        entry: Box<NewToolAuditEntry>,
        reply: oneshot::Sender<Result<(), SessionStoreError>>,
    },
    QueryAudit {
        filter: ToolAuditFilter,
        reply: oneshot::Sender<Result<ToolAuditPage, SessionStoreError>>,
    },
}

impl SqliteSessionStore {
    /// Opens a SQLite database file on a dedicated OS thread, creates missing
    /// parent directories, runs migrations, and recovers any turns left in
    /// `Running` status from a previous process.
    ///
    /// # Errors
    ///
    /// Returns [`SessionStoreError`] when the database thread cannot be spawned
    /// or initialization fails.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self, SessionStoreError> {
        let fallback = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::open_with_legacy_workspace(path, fallback).await
    }

    /// Opens a SQLite database and backfills legacy sessions with the supplied
    /// workspace root when migrating from schema v5 or earlier.
    ///
    /// # Errors
    ///
    /// Returns [`SessionStoreError`] when the database cannot be opened,
    /// migrated, or recovered.
    pub async fn open_with_legacy_workspace(
        path: impl AsRef<Path>,
        legacy_workspace_root: impl AsRef<Path>,
    ) -> Result<Self, SessionStoreError> {
        let path = path.as_ref().to_path_buf();
        let legacy_workspace_root = legacy_workspace_root.as_ref().to_path_buf();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (tx, rx) = mpsc::channel(DB_COMMAND_BUFFER);

        let worker_path = path.clone();
        thread::Builder::new()
            .name("sqlite-session-store".to_owned())
            .spawn(
                move || match SqliteWorker::open(&worker_path, &legacy_workspace_root) {
                    Ok(worker) => {
                        if ready_tx.send(Ok(())).is_err() {
                            return;
                        }
                        worker.run(rx);
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                    }
                },
            )
            .map_err(backend_err)?;

        ready_rx.await.map_err(|_| {
            SessionStoreError::Backend(
                "sqlite initialization thread exited unexpectedly".to_owned(),
            )
        })??;

        let read_pool =
            supports_read_pool(&path).then(|| Arc::new(ReadPoolHandle(SqliteReadPool::new(path))));

        Ok(Self { tx, read_pool })
    }

    async fn read_with<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Connection) -> Result<T, SessionStoreError> + Send + 'static,
        fallback: impl FnOnce(oneshot::Sender<Result<T, SessionStoreError>>) -> DbCommand,
    ) -> Result<T, SessionStoreError> {
        if let Some(handle) = &self.read_pool {
            let pool = Arc::clone(&handle.0);
            return tokio::task::spawn_blocking(move || {
                let conn = pool.acquire()?;
                op(&conn)
            })
            .await
            .map_err(|error| {
                SessionStoreError::Backend(format!("sqlite read task failed: {error}"))
            })?;
        }
        self.call(fallback).await
    }

    async fn call<T>(
        &self,
        make_cmd: impl FnOnce(oneshot::Sender<Result<T, SessionStoreError>>) -> DbCommand,
    ) -> Result<T, SessionStoreError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(make_cmd(reply_tx))
            .await
            .map_err(|_| SessionStoreError::Backend("sqlite store thread closed".to_owned()))?;
        reply_rx
            .await
            .map_err(|_| SessionStoreError::Backend("sqlite store thread closed".to_owned()))?
    }
}

#[async_trait]
impl SessionStore for SqliteSessionStore {
    async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SessionStoreError> {
        self.list_sessions_page(0, None).await
    }

    async fn list_sessions_page(
        &self,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<Vec<SessionSummary>, SessionStoreError> {
        self.read_with(
            move |conn| query_sessions_page(conn, offset, limit),
            |reply| DbCommand::ListSessions {
                offset,
                limit,
                reply,
            },
        )
        .await
    }

    async fn load_session(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionRecord>, SessionStoreError> {
        let id_for_read = id.clone();
        let id_for_fallback = id.clone();
        self.read_with(
            move |conn| query_session(conn, &id_for_read),
            |reply| DbCommand::LoadSession {
                id: id_for_fallback,
                reply,
            },
        )
        .await
    }

    async fn create_session(
        &self,
        session: SessionSummary,
    ) -> Result<EventEnvelope, SessionStoreError> {
        self.call(|reply| DbCommand::CreateSession {
            session: Box::new(session),
            reply,
        })
        .await
    }

    async fn delete_session(&self, id: &SessionId) -> Result<EventEnvelope, SessionStoreError> {
        let id = id.clone();
        self.call(|reply| DbCommand::DeleteSession { id, reply })
            .await
    }

    async fn append_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventEnvelope, SessionStoreError> {
        let id = id.clone();
        self.call(|reply| DbCommand::AppendEvent {
            id,
            event: Box::new(event),
            reply,
        })
        .await
    }

    async fn list_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<EventPage, SessionStoreError> {
        let id_for_read = session_id.clone();
        let id_for_fallback = session_id.clone();
        self.read_with(
            move |conn| query_events(conn, &id_for_read, after_seq, limit),
            |reply| DbCommand::ListEvents {
                session_id: id_for_fallback,
                after_seq,
                limit,
                reply,
            },
        )
        .await
    }
}

#[async_trait]
impl ToolAuditStore for SqliteSessionStore {
    async fn append_audit(&self, entry: NewToolAuditEntry) -> Result<(), SessionStoreError> {
        self.call(|reply| DbCommand::AppendAudit {
            entry: Box::new(entry),
            reply,
        })
        .await
    }

    async fn query_audit(
        &self,
        filter: &ToolAuditFilter,
    ) -> Result<ToolAuditPage, SessionStoreError> {
        let filter_read = filter.clone();
        let filter_fallback = filter.clone();
        self.read_with(
            move |conn| query_audit_entries(conn, &filter_read),
            |reply| DbCommand::QueryAudit {
                filter: filter_fallback,
                reply,
            },
        )
        .await
    }
}

struct SqliteWorker {
    conn: Connection,
}

struct ScalarSessionRow {
    title: Option<String>,
    status: String,
    turn_status: String,
    active_turn_id: Option<String>,
    provider_id: String,
    model_id: String,
    preset_id: String,
    workspace_root: String,
    system_prompt_override: Option<String>,
}

struct ScalarProjection {
    title: Option<String>,
    status: SessionStatus,
    turn_status: TurnStatus,
    active_turn_id: Option<String>,
    provider_id: String,
    model_id: String,
    preset_id: PresetId,
    workspace_root: String,
    system_prompt_override: Option<String>,
}

#[derive(Default)]
enum CompactionUpdate {
    #[default]
    Unchanged,
    Clear,
    Set(String),
}

#[derive(Default)]
struct JsonColumnUpdates {
    messages: Option<String>,
    tree: Option<String>,
    usage: Option<String>,
    compaction: CompactionUpdate,
    extra_roots: Option<String>,
    todos: Option<String>,
}

impl SqliteWorker {
    fn open(path: &Path, legacy_workspace_root: &Path) -> Result<Self, SessionStoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(backend_err)?;
        }
        let legacy_root = require_utf8_path(legacy_workspace_root, "legacy workspace root")?;
        let mut conn = Connection::open(path).map_err(backend_err)?;
        configure_connection(&conn)?;
        migrate(&mut conn, legacy_root)?;
        let mut worker = Self { conn };
        worker.recover_interrupted_turns()?;
        Ok(worker)
    }

    fn run(mut self, mut rx: mpsc::Receiver<DbCommand>) {
        while let Some(command) = rx.blocking_recv() {
            match command {
                DbCommand::ListSessions {
                    offset,
                    limit,
                    reply,
                } => {
                    let _ = reply.send(self.list_sessions(offset, limit));
                }
                DbCommand::LoadSession { id, reply } => {
                    let _ = reply.send(self.load_session(&id));
                }
                DbCommand::CreateSession { session, reply } => {
                    let _ = reply.send(self.create_session(*session));
                }
                DbCommand::DeleteSession { id, reply } => {
                    let _ = reply.send(self.delete_session(&id));
                }
                DbCommand::AppendEvent { id, event, reply } => {
                    let _ = reply.send(self.append_event(&id, *event));
                }
                DbCommand::ListEvents {
                    session_id,
                    after_seq,
                    limit,
                    reply,
                } => {
                    let _ = reply.send(self.list_events(&session_id, after_seq, limit));
                }
                DbCommand::AppendAudit { entry, reply } => {
                    let _ = reply.send(insert_audit_entry(&self.conn, &entry));
                }
                DbCommand::QueryAudit { filter, reply } => {
                    let _ = reply.send(query_audit_entries(&self.conn, &filter));
                }
            }
        }
    }

    /// Converts any session left in `Running` status after an ungraceful restart
    /// into `Failed` by appending a normal durable `TurnFailed` event.
    ///
    /// Idempotent: subsequent startups see no `Running` rows and append nothing.
    fn recover_interrupted_turns(&mut self) -> Result<usize, SessionStoreError> {
        let running: Vec<(SessionId, String, String)> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, active_turn_id, messages_json FROM sessions WHERE turn_status = 'running'",
                )
                .map_err(backend_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let id: String = row.get(0)?;
                    let turn_id: Option<String> = row.get(1)?;
                    let messages_json: String = row.get(2)?;
                    Ok((id, turn_id, messages_json))
                })
                .map_err(backend_err)?;

            let mut list = Vec::new();
            for row in rows {
                let (id, turn_id, messages_json) = row.map_err(backend_err)?;
                let id = SessionId::new(id).map_err(backend_err)?;
                let turn_id = turn_id.unwrap_or_else(|| "turn-unknown".to_owned());
                list.push((id, turn_id, messages_json));
            }
            list
        };

        let mut recovered = 0;
        for (session_id, turn_id, messages_json) in running {
            let turn_id = TurnId::new(turn_id).map_err(backend_err)?;
            match SqliteCodec::decode_messages(&messages_json) {
                Ok(messages) => {
                    // A crash can leave an assistant tool call without its result.
                    // Record synthetic error results before closing the turn so the
                    // next model request has a structurally valid history.
                    for call in unresolved_tool_calls(&messages) {
                        let mut message = synthetic_tool_result(&call);
                        message.turn_id = Some(turn_id.clone());
                        self.append_event(
                            &session_id,
                            SessionEvent::MessageAdded {
                                turn_id: turn_id.clone(),
                                message,
                            },
                        )?;
                    }
                }
                Err(error) => {
                    // Preserve the original corrupted `messages_json` untouched for
                    // diagnostics, and still transition the session out of `running`
                    // so a single corrupted row never blocks server startup.
                    tracing::error!(
                        session_id = %session_id,
                        error = %error,
                        "corrupted messages_json while recovering interrupted turn; \
                         preserving raw payload and marking turn failed"
                    );
                }
            }
            self.append_event(
                &session_id,
                SessionEvent::TurnFailed {
                    turn_id,
                    error: RESTART_ERROR_MESSAGE.to_owned(),
                },
            )?;
            recovered += 1;
        }
        Ok(recovered)
    }

    fn list_sessions(
        &self,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<Vec<SessionSummary>, SessionStoreError> {
        query_sessions_page(&self.conn, offset, limit)
    }

    fn load_session(&self, id: &SessionId) -> Result<Option<SessionRecord>, SessionStoreError> {
        query_session(&self.conn, id)
    }

    fn create_session(
        &mut self,
        session: SessionSummary,
    ) -> Result<EventEnvelope, SessionStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;

        let event = SessionEvent::SessionCreated {
            preset_id: session.preset_id.clone(),
            model: session.model.clone(),
            workspace_root: session.workspace_root.clone(),
            extra_roots: session.extra_roots.clone(),
            system_prompt_override: session.system_prompt_override.clone(),
            title: session.title.clone(),
        };
        let created_ms = session.created_at.as_millisecond();
        let updated_ms = session.updated_at.as_millisecond();
        let empty_messages = SqliteCodec::encode_messages(&[])?;
        let empty_usage = SqliteCodec::encode_usage(&SessionUsage::default())?;
        let extra_roots_json = SqliteCodec::encode_roots(&session.extra_roots)?;

        let workspace_root = require_utf8_path(&session.workspace_root, "workspace_root")?;
        match tx.execute(
            "INSERT INTO sessions (id, title, status, turn_status, active_turn_id, provider_id, model_id, created_at_ms, updated_at_ms, last_seq, messages_json, usage_json, preset_id, compaction_json, workspace_root, extra_roots_json, system_prompt_override)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, NULL, ?12, ?13, ?14)",
            params![
                session.id.as_str(),
                session.title.as_deref(),
                session.status.as_str(),
                session.turn_status.as_str(),
                session.model.provider_id.as_str(),
                session.model.model_id.as_str(),
                created_ms,
                updated_ms,
                empty_messages,
                empty_usage,
                session.preset_id.as_str(),
                workspace_root,
                extra_roots_json,
                session.system_prompt_override.as_deref(),
            ],
        ) {
            Ok(_) => {}
            Err(SqliteError::SqliteFailure(err, _))
                if err.code == ErrorCode::ConstraintViolation =>
            {
                return Err(SessionStoreError::AlreadyExists(session.id));
            }
            Err(error) => return Err(backend_err(error)),
        }

        let seq = Self::insert_event(&tx, &session.id, &event, created_ms)?;
        tx.execute(
            "UPDATE sessions SET last_seq = ?1 WHERE id = ?2",
            params![
                i64::try_from(seq).map_err(backend_err)?,
                session.id.as_str()
            ],
        )
        .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;

        Ok(EventEnvelope {
            seq,
            session_id: session.id,
            timestamp: session.created_at,
            event,
        })
    }

    fn delete_session(&mut self, id: &SessionId) -> Result<EventEnvelope, SessionStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;

        let last_seq: i64 = match tx.query_row(
            "SELECT last_seq FROM sessions WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        ) {
            Ok(seq) => seq,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                return Err(SessionStoreError::NotFound(id.clone()));
            }
            Err(error) => return Err(backend_err(error)),
        };

        tx.execute("DELETE FROM sessions WHERE id = ?1", params![id.as_str()])
            .map_err(backend_err)?;
        tx.execute(
            "DELETE FROM session_events WHERE session_id = ?1",
            params![id.as_str()],
        )
        .map_err(backend_err)?;
        tx.commit().map_err(backend_err)?;

        let seq = u64::try_from(last_seq)
            .map_err(backend_err)?
            .saturating_add(1);
        Ok(EventEnvelope {
            seq,
            session_id: id.clone(),
            timestamp: Timestamp::now(),
            event: SessionEvent::SessionDeleted,
        })
    }

    fn append_event(
        &mut self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventEnvelope, SessionStoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(backend_err)?;

        let row = tx
            .query_row(
                "SELECT title, status, turn_status, active_turn_id, provider_id, model_id, preset_id, workspace_root, system_prompt_override
                 FROM sessions
                 WHERE id = ?1",
                params![id.as_str()],
                |row| {
                    Ok(ScalarSessionRow {
                        title: row.get(0)?,
                        status: row.get(1)?,
                        turn_status: row.get(2)?,
                        active_turn_id: row.get(3)?,
                        provider_id: row.get(4)?,
                        model_id: row.get(5)?,
                        preset_id: row.get(6)?,
                        workspace_root: row.get(7)?,
                        system_prompt_override: row.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(backend_err)?;

        let Some(row) = row else {
            return Err(SessionStoreError::NotFound(id.clone()));
        };

        let mut projection = ScalarProjection {
            title: row.title,
            status: row
                .status
                .parse::<SessionStatus>()
                .map_err(SessionStoreError::Backend)?,
            turn_status: row
                .turn_status
                .parse::<TurnStatus>()
                .map_err(SessionStoreError::Backend)?,
            active_turn_id: row.active_turn_id,
            provider_id: row.provider_id,
            model_id: row.model_id,
            preset_id: PresetId::new(row.preset_id).map_err(backend_err)?,
            workspace_root: row.workspace_root,
            system_prompt_override: row.system_prompt_override,
        };

        let timestamp = Timestamp::now();
        let ts_ms = timestamp.as_millisecond();
        let seq = Self::insert_event(&tx, id, &event, ts_ms)?;

        let json_updates = Self::apply_event(&tx, id, &event, &mut projection)?;

        tx.execute(
            "UPDATE sessions
             SET title = ?1, status = ?2, turn_status = ?3, active_turn_id = ?4, updated_at_ms = ?5, last_seq = ?6, provider_id = ?7, model_id = ?8, preset_id = ?9, workspace_root = ?10, system_prompt_override = ?11
             WHERE id = ?12",
            params![
                projection.title.as_deref(),
                projection.status.as_str(),
                projection.turn_status.as_str(),
                projection.active_turn_id.as_deref(),
                ts_ms,
                i64::try_from(seq).map_err(backend_err)?,
                projection.provider_id,
                projection.model_id,
                projection.preset_id.as_str(),
                projection.workspace_root,
                projection.system_prompt_override.as_deref(),
                id.as_str(),
            ],
        )
        .map_err(backend_err)?;

        Self::apply_json_column_updates(&tx, id, &json_updates)?;

        tx.commit().map_err(backend_err)?;

        Ok(EventEnvelope {
            seq,
            session_id: id.clone(),
            timestamp,
            event,
        })
    }

    fn apply_json_column_updates(
        tx: &Transaction<'_>,
        id: &SessionId,
        updates: &JsonColumnUpdates,
    ) -> Result<(), SessionStoreError> {
        if let Some(messages_json) = &updates.messages {
            tx.execute(
                "UPDATE sessions SET messages_json = ?1 WHERE id = ?2",
                params![messages_json, id.as_str()],
            )
            .map_err(backend_err)?;
        }
        if let Some(tree_json) = &updates.tree {
            tx.execute(
                "UPDATE sessions SET tree_json = ?1 WHERE id = ?2",
                params![tree_json, id.as_str()],
            )
            .map_err(backend_err)?;
        }
        if let Some(usage_json) = &updates.usage {
            tx.execute(
                "UPDATE sessions SET usage_json = ?1 WHERE id = ?2",
                params![usage_json, id.as_str()],
            )
            .map_err(backend_err)?;
        }
        match &updates.compaction {
            CompactionUpdate::Unchanged => {}
            CompactionUpdate::Clear => {
                tx.execute(
                    "UPDATE sessions SET compaction_json = NULL WHERE id = ?1",
                    params![id.as_str()],
                )
                .map_err(backend_err)?;
            }
            CompactionUpdate::Set(compaction_json) => {
                tx.execute(
                    "UPDATE sessions SET compaction_json = ?1 WHERE id = ?2",
                    params![compaction_json, id.as_str()],
                )
                .map_err(backend_err)?;
            }
        }
        if let Some(extra_roots_json) = &updates.extra_roots {
            tx.execute(
                "UPDATE sessions SET extra_roots_json = ?1 WHERE id = ?2",
                params![extra_roots_json, id.as_str()],
            )
            .map_err(backend_err)?;
        }
        if let Some(todos_json) = &updates.todos {
            tx.execute(
                "UPDATE sessions SET todos_json = ?1 WHERE id = ?2",
                params![todos_json, id.as_str()],
            )
            .map_err(backend_err)?;
        }
        Ok(())
    }

    fn load_tree_and_messages_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
    ) -> Result<(crate::sessions::ConversationTree, Vec<crate::Message>), SessionStoreError> {
        let (raw_messages, raw_tree): (String, Option<String>) = tx
            .query_row(
                "SELECT messages_json, tree_json FROM sessions WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(backend_err)?;
        let messages = SqliteCodec::decode_messages(&raw_messages)?;
        let mut tree = SqliteCodec::decode_tree(raw_tree.as_deref())?;
        tree.ensure_bootstrapped(&messages);
        Ok((tree, messages))
    }

    fn turn_started_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        turn_id: &TurnId,
        user_message: &crate::Message,
    ) -> Result<(String, String), SessionStoreError> {
        let (mut tree, _) = Self::load_tree_and_messages_in_tx(tx, id)?;
        tree.record_turn_started(turn_id, user_message.clone());
        let messages_json = SqliteCodec::encode_messages(&tree.active_messages())?;
        let tree_json = SqliteCodec::encode_tree(&tree)?;
        Ok((messages_json, tree_json))
    }

    fn message_added_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        turn_id: &TurnId,
        message: &crate::Message,
    ) -> Result<(String, String), SessionStoreError> {
        let (mut tree, _) = Self::load_tree_and_messages_in_tx(tx, id)?;
        tree.record_message_added(Some(turn_id), message.clone());
        let messages_json = SqliteCodec::encode_messages(&tree.active_messages())?;
        let tree_json = SqliteCodec::encode_tree(&tree)?;
        Ok((messages_json, tree_json))
    }

    fn rewind_messages_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        keep_messages: usize,
    ) -> Result<(String, String, CompactionUpdate), SessionStoreError> {
        let (raw_messages, raw_compaction): (String, Option<String>) = tx
            .query_row(
                "SELECT messages_json, compaction_json FROM sessions WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(backend_err)?;
        let mut messages = SqliteCodec::decode_messages(&raw_messages)?;
        messages.truncate(keep_messages);
        let retained = messages.len();
        let tree = crate::sessions::ConversationTree::from_linear_messages(&messages);
        let encoded = SqliteCodec::encode_messages(&messages)?;
        let tree_json = SqliteCodec::encode_tree(&tree)?;
        let compaction = SqliteCodec::decode_compaction(raw_compaction.as_deref())?;
        let compaction_update = if compaction
            .as_ref()
            .is_some_and(|record| record.compacted_messages > retained)
        {
            CompactionUpdate::Clear
        } else {
            CompactionUpdate::Unchanged
        };
        Ok((encoded, tree_json, compaction_update))
    }

    fn prepare_branch_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        parent_turn_id: Option<&TurnId>,
    ) -> Result<(String, String, CompactionUpdate), SessionStoreError> {
        let (mut tree, _) = Self::load_tree_and_messages_in_tx(tx, id)?;
        tree.prepare_branch(parent_turn_id);
        let prefix = tree.prefix_messages_through(parent_turn_id.map(TurnId::as_str));
        let retained = prefix.len();
        let messages_json = SqliteCodec::encode_messages(&prefix)?;
        let tree_json = SqliteCodec::encode_tree(&tree)?;
        let raw_compaction: Option<String> = tx
            .query_row(
                "SELECT compaction_json FROM sessions WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .map_err(backend_err)?;
        let compaction = SqliteCodec::decode_compaction(raw_compaction.as_deref())?;
        let compaction_update = if compaction
            .as_ref()
            .is_some_and(|record| record.compacted_messages > retained)
        {
            CompactionUpdate::Clear
        } else {
            CompactionUpdate::Unchanged
        };
        Ok((messages_json, tree_json, compaction_update))
    }

    fn select_branch_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<(String, String, CompactionUpdate), SessionStoreError> {
        let (mut tree, _) = Self::load_tree_and_messages_in_tx(tx, id)?;
        tree.select_branch(turn_id.as_str());
        let messages_json = SqliteCodec::encode_messages(&tree.active_messages())?;
        let tree_json = SqliteCodec::encode_tree(&tree)?;
        Ok((messages_json, tree_json, CompactionUpdate::Clear))
    }

    fn prune_branch_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        turn_id: &TurnId,
    ) -> Result<(String, String, CompactionUpdate), SessionStoreError> {
        let (mut tree, _) = Self::load_tree_and_messages_in_tx(tx, id)?;
        tree.prune_branch(turn_id.as_str());
        let messages_json = SqliteCodec::encode_messages(&tree.active_messages())?;
        let tree_json = SqliteCodec::encode_tree(&tree)?;
        Ok((messages_json, tree_json, CompactionUpdate::Clear))
    }

    fn record_usage_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        turn_id: &TurnId,
        model: &ModelRef,
        call_usage: crate::TokenUsage,
    ) -> Result<String, SessionStoreError> {
        let raw_usage: Option<String> = tx
            .query_row(
                "SELECT usage_json FROM sessions WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .map_err(backend_err)?;
        let mut usage = SqliteCodec::decode_usage(raw_usage.as_deref())?;
        usage.total.accumulate(call_usage);
        usage.last_context = Some(ContextUsage {
            turn_id: turn_id.clone(),
            model: model.clone(),
            usage: call_usage,
        });
        SqliteCodec::encode_usage(&usage)
    }

    fn record_subagent_usage_in_tx(
        tx: &Transaction<'_>,
        id: &SessionId,
        call_usage: crate::TokenUsage,
    ) -> Result<String, SessionStoreError> {
        let raw_usage: Option<String> = tx
            .query_row(
                "SELECT usage_json FROM sessions WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .map_err(backend_err)?;
        let mut usage = SqliteCodec::decode_usage(raw_usage.as_deref())?;
        usage.total.accumulate(call_usage);
        SqliteCodec::encode_usage(&usage)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive SQLite projection match over all SessionEvent variants"
    )]
    fn apply_event(
        tx: &Transaction<'_>,
        id: &SessionId,
        event: &SessionEvent,
        projection: &mut ScalarProjection,
    ) -> Result<JsonColumnUpdates, SessionStoreError> {
        let mut updates = JsonColumnUpdates::default();
        match event {
            SessionEvent::TurnStarted {
                turn_id,
                user_message,
            } => {
                projection.turn_status = TurnStatus::Running;
                projection.active_turn_id = Some(turn_id.as_str().to_owned());
                let (messages_json, tree_json) =
                    Self::turn_started_in_tx(tx, id, turn_id, user_message)?;
                updates.messages = Some(messages_json);
                updates.tree = Some(tree_json);
            }
            SessionEvent::MessageAdded { turn_id, message } => {
                let (messages_json, tree_json) =
                    Self::message_added_in_tx(tx, id, turn_id, message)?;
                updates.messages = Some(messages_json);
                updates.tree = Some(tree_json);
            }
            SessionEvent::ConversationRewound { keep_messages } => {
                let (encoded, tree_json, compaction_update) =
                    Self::rewind_messages_in_tx(tx, id, *keep_messages)?;
                updates.messages = Some(encoded);
                updates.tree = Some(tree_json);
                updates.compaction = compaction_update;
            }
            SessionEvent::BranchPrepared { parent_turn_id } => {
                let (encoded, tree_json, compaction_update) =
                    Self::prepare_branch_in_tx(tx, id, parent_turn_id.as_ref())?;
                updates.messages = Some(encoded);
                updates.tree = Some(tree_json);
                updates.compaction = compaction_update;
            }
            SessionEvent::BranchSelected { turn_id } => {
                let (encoded, tree_json, compaction_update) =
                    Self::select_branch_in_tx(tx, id, turn_id)?;
                updates.messages = Some(encoded);
                updates.tree = Some(tree_json);
                updates.compaction = compaction_update;
            }
            SessionEvent::BranchPruned { turn_id } => {
                let (encoded, tree_json, compaction_update) =
                    Self::prune_branch_in_tx(tx, id, turn_id)?;
                updates.messages = Some(encoded);
                updates.tree = Some(tree_json);
                updates.compaction = compaction_update;
            }
            SessionEvent::TodoUpdated { todos } => {
                updates.todos = Some(SqliteCodec::encode_todos(todos)?);
            }
            SessionEvent::ModelUsageRecorded {
                turn_id,
                model,
                usage: call_usage,
            } => {
                updates.usage = Some(Self::record_usage_in_tx(
                    tx,
                    id,
                    turn_id,
                    model,
                    *call_usage,
                )?);
            }
            SessionEvent::SubagentUsageRecorded {
                usage: call_usage, ..
            } => {
                updates.usage = Some(Self::record_subagent_usage_in_tx(tx, id, *call_usage)?);
            }
            SessionEvent::TurnCompleted { .. } => {
                projection.turn_status = TurnStatus::Completed;
                projection.active_turn_id = None;
            }
            SessionEvent::TurnCancelled { .. } => {
                projection.turn_status = TurnStatus::Cancelled;
                projection.active_turn_id = None;
            }
            SessionEvent::TurnFailed { .. } => {
                projection.turn_status = TurnStatus::Failed;
                projection.active_turn_id = None;
            }
            SessionEvent::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            } => {
                let record = CompactionRecord {
                    summary: summary.clone(),
                    compacted_messages: *compacted_messages,
                    tokens_before: *tokens_before,
                    tokens_after: *tokens_after,
                };
                updates.compaction =
                    CompactionUpdate::Set(SqliteCodec::encode_compaction(&record)?);
            }
            SessionEvent::ModelChanged { model } => {
                projection.provider_id.clear();
                projection.provider_id.push_str(model.provider_id.as_str());
                projection.model_id.clear();
                projection.model_id.push_str(model.model_id.as_str());
            }
            SessionEvent::SessionUpdated {
                title,
                status,
                model,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
            } => {
                projection.title.clone_from(title);
                projection.status = *status;
                projection.provider_id.clear();
                projection.provider_id.push_str(model.provider_id.as_str());
                projection.model_id.clear();
                projection.model_id.push_str(model.model_id.as_str());
                projection.preset_id = preset_id.clone();
                let workspace_root_str = require_utf8_path(workspace_root, "workspace_root")?;
                projection.workspace_root.clear();
                projection.workspace_root.push_str(workspace_root_str);
                projection
                    .system_prompt_override
                    .clone_from(system_prompt_override);
                updates.extra_roots = Some(SqliteCodec::encode_roots(extra_roots)?);
            }
            SessionEvent::SessionCreated { .. }
            | SessionEvent::SessionDeleted
            | SessionEvent::ToolCallStarted { .. }
            | SessionEvent::ToolCallFinished { .. } => {}
        }
        Ok(updates)
    }

    fn list_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<EventPage, SessionStoreError> {
        query_events(&self.conn, session_id, after_seq, limit)
    }

    fn insert_event(
        tx: &Transaction<'_>,
        session_id: &SessionId,
        event: &SessionEvent,
        created_at_ms: i64,
    ) -> Result<u64, SessionStoreError> {
        let payload = SqliteCodec::encode_event(event)?;
        let seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM session_events WHERE session_id = ?1",
                params![session_id.as_str()],
                |row| row.get(0),
            )
            .map_err(backend_err)?;
        tx.execute(
            "INSERT INTO session_events (session_id, seq, turn_id, created_at_ms, event_type, event_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session_id.as_str(),
                seq,
                SqliteCodec::event_turn_id(event),
                created_at_ms,
                SqliteCodec::event_type(event),
                payload,
            ],
        )
        .map_err(backend_err)?;
        u64::try_from(seq).map_err(backend_err)
    }

    fn row_to_event(
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<Result<EventEnvelope, SessionStoreError>> {
        let seq: i64 = row.get(0)?;
        let session_id: String = row.get(1)?;
        let created_ms: i64 = row.get(2)?;
        let event_json: String = row.get(3)?;
        Ok((|| {
            Ok(EventEnvelope {
                seq: u64::try_from(seq).map_err(backend_err)?,
                session_id: SessionId::new(session_id).map_err(backend_err)?,
                timestamp: Timestamp::from_millisecond(created_ms).map_err(backend_err)?,
                event: SqliteCodec::decode_event(&event_json)?,
            })
        })())
    }
}

fn query_sessions_page(
    conn: &Connection,
    offset: usize,
    limit: Option<usize>,
) -> Result<Vec<SessionSummary>, SessionStoreError> {
    let limit_i64 = match limit {
        Some(value) => i64::try_from(value).map_err(backend_err)?,
        None => -1,
    };
    let offset_i64 = i64::try_from(offset).map_err(backend_err)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, title, status, turn_status, provider_id, model_id, created_at_ms, updated_at_ms, preset_id, workspace_root, extra_roots_json, system_prompt_override
             FROM sessions
             ORDER BY updated_at_ms DESC, id ASC
             LIMIT ?1 OFFSET ?2",
        )
        .map_err(backend_err)?;
    let rows = stmt
        .query_map(params![limit_i64, offset_i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, Option<String>>(11)?,
            ))
        })
        .map_err(backend_err)?;

    let mut sessions = Vec::new();
    for row in rows {
        let (
            id,
            title,
            status,
            turn_status,
            provider_id,
            model_id,
            created_ms,
            updated_ms,
            preset_id,
            workspace_root,
            extra_roots_json,
            system_prompt_override,
        ) = row.map_err(backend_err)?;
        sessions.push(SessionSummary {
            id: SessionId::new(id).map_err(backend_err)?,
            preset_id: PresetId::new(preset_id).map_err(backend_err)?,
            workspace_root: PathBuf::from(workspace_root),
            extra_roots: SqliteCodec::decode_roots(&extra_roots_json)?,
            system_prompt_override,
            title,
            status: status
                .parse::<SessionStatus>()
                .map_err(SessionStoreError::Backend)?,
            turn_status: turn_status
                .parse::<TurnStatus>()
                .map_err(SessionStoreError::Backend)?,
            model: ModelRef::new(
                ProviderId::new(provider_id).map_err(backend_err)?,
                ModelId::new(model_id).map_err(backend_err)?,
            ),
            created_at: Timestamp::from_millisecond(created_ms).map_err(backend_err)?,
            updated_at: Timestamp::from_millisecond(updated_ms).map_err(backend_err)?,
        });
    }
    Ok(sessions)
}

fn query_session(
    conn: &Connection,
    id: &SessionId,
) -> Result<Option<SessionRecord>, SessionStoreError> {
    let row = conn
        .query_row(
            "SELECT id, title, status, turn_status, provider_id, model_id, created_at_ms, updated_at_ms, last_seq, messages_json, usage_json, preset_id, compaction_json, workspace_root, extra_roots_json, system_prompt_override, active_turn_id, tree_json, todos_json
             FROM sessions
             WHERE id = ?1",
            params![id.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, String>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, String>(13)?,
                    row.get::<_, String>(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, Option<String>>(16)?,
                    row.get::<_, Option<String>>(17)?,
                    row.get::<_, Option<String>>(18)?,
                ))
            },
        )
        .optional()
        .map_err(backend_err)?;

    let Some((
        id,
        title,
        status,
        turn_status,
        provider_id,
        model_id,
        created_ms,
        updated_ms,
        last_seq,
        messages_json,
        usage_json,
        preset_id,
        compaction_json,
        workspace_root,
        extra_roots_json,
        system_prompt_override,
        active_turn_id,
        tree_json,
        todos_json,
    )) = row
    else {
        return Ok(None);
    };

    let messages = SqliteCodec::decode_messages(&messages_json)?;
    let mut tree = SqliteCodec::decode_tree(tree_json.as_deref())?;
    tree.ensure_bootstrapped(&messages);

    Ok(Some(SessionRecord {
        summary: SessionSummary {
            id: SessionId::new(id).map_err(backend_err)?,
            preset_id: PresetId::new(preset_id).map_err(backend_err)?,
            workspace_root: PathBuf::from(workspace_root),
            extra_roots: SqliteCodec::decode_roots(&extra_roots_json)?,
            system_prompt_override,
            title,
            status: status
                .parse::<SessionStatus>()
                .map_err(SessionStoreError::Backend)?,
            turn_status: turn_status
                .parse::<TurnStatus>()
                .map_err(SessionStoreError::Backend)?,
            model: ModelRef::new(
                ProviderId::new(provider_id).map_err(backend_err)?,
                ModelId::new(model_id).map_err(backend_err)?,
            ),
            created_at: Timestamp::from_millisecond(created_ms).map_err(backend_err)?,
            updated_at: Timestamp::from_millisecond(updated_ms).map_err(backend_err)?,
        },
        messages,
        tree,
        usage: SqliteCodec::decode_usage(usage_json.as_deref())?,
        compaction: SqliteCodec::decode_compaction(compaction_json.as_deref())?,
        todos: SqliteCodec::decode_todos(todos_json.as_deref())?,
        active_turn_id: active_turn_id
            .map(|raw| TurnId::new(raw).map_err(backend_err))
            .transpose()?,
        last_seq: u64::try_from(last_seq).map_err(backend_err)?,
    }))
}

fn query_events(
    conn: &Connection,
    session_id: &SessionId,
    after_seq: u64,
    limit: usize,
) -> Result<EventPage, SessionStoreError> {
    let high_water_i64: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM session_events WHERE session_id = ?1",
            params![session_id.as_str()],
            |row| row.get(0),
        )
        .map_err(backend_err)?;
    let high_water_seq = u64::try_from(high_water_i64).map_err(backend_err)?;
    let after_i64 = i64::try_from(after_seq).map_err(backend_err)?;
    let fetch_limit = i64::try_from(limit.max(1).saturating_add(1)).map_err(backend_err)?;

    let mut events = Vec::new();
    let mut has_more = false;

    let mut stmt = conn
        .prepare(
            "SELECT seq, session_id, created_at_ms, event_json
             FROM session_events
             WHERE session_id = ?1 AND seq > ?2
             ORDER BY seq ASC
             LIMIT ?3",
        )
        .map_err(backend_err)?;
    let rows = stmt
        .query_map(
            params![session_id.as_str(), after_i64, fetch_limit],
            SqliteWorker::row_to_event,
        )
        .map_err(backend_err)?;
    for row in rows {
        if events.len() == limit.max(1) {
            has_more = true;
            break;
        }
        events.push(row.map_err(backend_err)??);
    }

    Ok(EventPage {
        events,
        high_water_seq,
        has_more,
        resync_required: false,
    })
}

fn insert_audit_entry(
    conn: &Connection,
    entry: &NewToolAuditEntry,
) -> Result<(), SessionStoreError> {
    let duration_i64 = i64::try_from(entry.duration_ms).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO tool_audit_logs (
            timestamp, session_id, turn_id, call_id, tool_name, tool_source,
            arguments_summary, decision, matched_rule, outcome, duration_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            entry.timestamp,
            entry.session_id,
            entry.turn_id,
            entry.call_id,
            entry.tool_name,
            entry.tool_source,
            entry.arguments_summary,
            entry.decision.as_str(),
            entry.matched_rule,
            entry.outcome.as_str(),
            duration_i64,
        ],
    )
    .map_err(backend_err)?;
    Ok(())
}

fn query_audit_entries(
    conn: &Connection,
    filter: &ToolAuditFilter,
) -> Result<ToolAuditPage, SessionStoreError> {
    let limit = filter.limit.clamp(1, 500);
    let mut clauses: Vec<&'static str> = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();

    if let Some(session_id) = &filter.session_id {
        clauses.push("session_id = ?");
        values.push(rusqlite::types::Value::Text(session_id.clone()));
    }
    if let Some(tool_name) = &filter.tool_name {
        clauses.push("tool_name = ?");
        values.push(rusqlite::types::Value::Text(tool_name.clone()));
    }
    if let Some(decision) = filter.decision {
        clauses.push("decision = ?");
        values.push(rusqlite::types::Value::Text(decision.as_str().to_owned()));
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };

    let count_sql = format!("SELECT COUNT(*) FROM tool_audit_logs{where_sql}");
    let total_i64: i64 = conn
        .query_row(
            &count_sql,
            rusqlite::params_from_iter(values.iter()),
            |row| row.get(0),
        )
        .map_err(backend_err)?;
    let total = usize::try_from(total_i64).unwrap_or(0);

    let limit_i64 = i64::try_from(limit).unwrap_or(100);
    let offset_i64 = i64::try_from(filter.offset).unwrap_or(0);
    let mut page_values = values;
    page_values.push(rusqlite::types::Value::Integer(limit_i64));
    page_values.push(rusqlite::types::Value::Integer(offset_i64));

    let select_sql = format!(
        "SELECT id, timestamp, session_id, turn_id, call_id, tool_name, tool_source, \
         arguments_summary, decision, matched_rule, outcome, duration_ms \
         FROM tool_audit_logs{where_sql} ORDER BY id DESC LIMIT ? OFFSET ?"
    );
    let mut stmt = conn.prepare(&select_sql).map_err(backend_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(page_values.iter()), |row| {
            let decision_raw: String = row.get(8)?;
            let outcome_raw: String = row.get(10)?;
            let duration_raw: i64 = row.get(11)?;
            Ok(ToolAuditEntry {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                session_id: row.get(2)?,
                turn_id: row.get(3)?,
                call_id: row.get(4)?,
                tool_name: row.get(5)?,
                tool_source: row.get(6)?,
                arguments_summary: row.get(7)?,
                decision: ToolAuditDecision::from_db_str(&decision_raw)
                    .unwrap_or(ToolAuditDecision::AutoAllowed),
                matched_rule: row.get(9)?,
                outcome: ToolAuditOutcome::from_db_str(&outcome_raw)
                    .unwrap_or(ToolAuditOutcome::Error),
                duration_ms: u64::try_from(duration_raw).unwrap_or(0),
            })
        })
        .map_err(backend_err)?;

    let mut entries = Vec::new();
    for row in rows {
        entries.push(row.map_err(backend_err)?);
    }
    let has_more = filter.offset.saturating_add(entries.len()) < total;

    Ok(ToolAuditPage {
        entries,
        total,
        has_more,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use jiff::Timestamp;
    use rusqlite::{Connection, params};

    use super::{MAX_READ_CONNECTIONS, SqliteSessionStore};
    use crate::{
        Message, ModelId, ModelRef, PresetId, ProviderId, SessionEvent, SessionId, SessionStatus,
        SessionStore as _, SessionSummary, TokenUsage, ToolCall, TurnId, TurnStatus,
    };

    fn make_summary(id: &str) -> SessionSummary {
        let now = Timestamp::now();
        SessionSummary {
            id: SessionId::new(id).expect("session id"),
            preset_id: PresetId::default(),
            workspace_root: PathBuf::from("."),
            extra_roots: Vec::new(),
            system_prompt_override: None,
            title: Some(format!("Title {id}")),
            status: SessionStatus::Active,
            turn_status: TurnStatus::Idle,
            model: ModelRef::new(
                ProviderId::new("openai").expect("provider"),
                ModelId::new("gpt-test").expect("model"),
            ),
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn non_message_events_do_not_touch_or_decode_messages_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.sqlite3");
        let store = SqliteSessionStore::open(&db_path).await.expect("open");
        let id = SessionId::new("corrupt-msg-session").expect("id");
        store
            .create_session(make_summary("corrupt-msg-session"))
            .await
            .expect("create");

        let corrupted = "{corrupted-messages-json";
        {
            let conn = Connection::open(&db_path).expect("raw open");
            conn.execute(
                "UPDATE sessions SET messages_json = ?1 WHERE id = ?2",
                params![corrupted, id.as_str()],
            )
            .expect("corrupt messages_json");
        }

        let turn_id = TurnId::new("turn-1").expect("turn id");
        store
            .append_event(
                &id,
                SessionEvent::ToolCallStarted {
                    turn_id: turn_id.clone(),
                    step: 1,
                    call: ToolCall {
                        call_id: "call-1".to_owned(),
                        name: "read".to_owned(),
                        arguments: serde_json::json!({"file_path": "a.txt"}),
                    },
                },
            )
            .await
            .expect("ToolCallStarted must not decode messages_json");

        store
            .append_event(
                &id,
                SessionEvent::ModelUsageRecorded {
                    turn_id: turn_id.clone(),
                    model: ModelRef::new(
                        ProviderId::new("openai").expect("p"),
                        ModelId::new("gpt-test").expect("m"),
                    ),
                    usage: TokenUsage {
                        prompt_tokens: 10,
                        completion_tokens: 5,
                        total_tokens: 15,
                        cached_tokens: 0,
                        cache_creation_tokens: 0,
                        reasoning_tokens: 0,
                    },
                },
            )
            .await
            .expect("ModelUsageRecorded must not decode messages_json");

        store
            .append_event(
                &id,
                SessionEvent::TurnFailed {
                    turn_id,
                    error: "boom".to_owned(),
                },
            )
            .await
            .expect("TurnFailed must not decode messages_json");

        let conn = Connection::open(&db_path).expect("raw open");
        let raw_messages: String = conn
            .query_row(
                "SELECT messages_json FROM sessions WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .expect("read messages_json");
        assert_eq!(raw_messages, corrupted);
    }

    fn snapshot_json_cols(
        db: &std::path::Path,
        id: &SessionId,
    ) -> (String, Option<String>, Option<String>, String) {
        let conn = Connection::open(db).expect("raw open");
        conn.query_row(
            "SELECT messages_json, usage_json, compaction_json, extra_roots_json FROM sessions WHERE id = ?1",
            params![id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("query cols")
    }

    fn test_model_ref() -> ModelRef {
        ModelRef::new(
            ProviderId::new("openai").expect("p"),
            ModelId::new("gpt-test").expect("m"),
        )
    }

    async fn seed_compacted_session(store: &SqliteSessionStore, id: &SessionId, turn_id: &TurnId) {
        store
            .create_session(make_summary(id.as_str()))
            .await
            .expect("create");
        store
            .append_event(
                id,
                SessionEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    user_message: Message::user("hello"),
                },
            )
            .await
            .expect("turn started");
        store
            .append_event(
                id,
                SessionEvent::MessageAdded {
                    turn_id: turn_id.clone(),
                    message: Message::assistant(vec![crate::ContentPart::Text("hi".to_owned())]),
                },
            )
            .await
            .expect("assistant msg");
        store
            .append_event(
                id,
                SessionEvent::ContextCompacted {
                    summary: "summary".to_owned(),
                    compacted_messages: 2,
                    tokens_before: 100,
                    tokens_after: 20,
                },
            )
            .await
            .expect("compact");
    }

    #[tokio::test]
    async fn json_column_update_isolation_and_compaction_null_clear() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.sqlite3");
        let store = SqliteSessionStore::open(&db_path).await.expect("open");
        let id = SessionId::new("isolation").expect("id");
        let turn_id = TurnId::new("turn-1").expect("turn id");
        seed_compacted_session(&store, &id, &turn_id).await;

        let before_tool = snapshot_json_cols(&db_path, &id);
        assert!(before_tool.2.is_some());

        store
            .append_event(
                &id,
                SessionEvent::ToolCallStarted {
                    turn_id: turn_id.clone(),
                    step: 1,
                    call: ToolCall {
                        call_id: "c1".to_owned(),
                        name: "current_time".to_owned(),
                        arguments: serde_json::json!({}),
                    },
                },
            )
            .await
            .expect("tool started");
        assert_eq!(snapshot_json_cols(&db_path, &id), before_tool);

        store
            .append_event(
                &id,
                SessionEvent::ModelUsageRecorded {
                    turn_id,
                    model: test_model_ref(),
                    usage: TokenUsage {
                        prompt_tokens: 42,
                        completion_tokens: 8,
                        total_tokens: 50,
                        cached_tokens: 0,
                        cache_creation_tokens: 0,
                        reasoning_tokens: 0,
                    },
                },
            )
            .await
            .expect("usage");
        let after_usage = snapshot_json_cols(&db_path, &id);
        assert_eq!(after_usage.0, before_tool.0);
        assert_ne!(after_usage.1, before_tool.1);
        assert_eq!(after_usage.2, before_tool.2);
        assert_eq!(after_usage.3, before_tool.3);

        store
            .append_event(
                &id,
                SessionEvent::SessionUpdated {
                    title: Some("Renamed".to_owned()),
                    status: SessionStatus::Active,
                    model: test_model_ref(),
                    preset_id: PresetId::default(),
                    workspace_root: PathBuf::from("."),
                    extra_roots: vec![PathBuf::from("/tmp")],
                    system_prompt_override: None,
                },
            )
            .await
            .expect("session updated");
        let after_update = snapshot_json_cols(&db_path, &id);
        assert_eq!(after_update.0, after_usage.0);
        assert_eq!(after_update.1, after_usage.1);
        assert_eq!(after_update.2, after_usage.2);
        assert_ne!(after_update.3, after_usage.3);

        store
            .append_event(&id, SessionEvent::ConversationRewound { keep_messages: 1 })
            .await
            .expect("rewind");
        let after_rewind = snapshot_json_cols(&db_path, &id);
        assert_ne!(after_rewind.0, after_update.0);
        assert_eq!(after_rewind.1, after_update.1);
        assert_eq!(after_rewind.2, None, "compaction_json must be SQL NULL");
        assert_eq!(after_rewind.3, after_update.3);
    }

    #[tokio::test]
    async fn startup_recovery_tolerates_corrupted_running_session_and_preserves_raw_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.sqlite3");
        let bad_id = SessionId::new("corrupted-running").expect("bad id");
        let good_id = SessionId::new("healthy-session").expect("good id");
        let corrupted = "not valid json [";

        {
            let store = SqliteSessionStore::open(&db_path).await.expect("open");
            store
                .create_session(make_summary("corrupted-running"))
                .await
                .expect("create bad");
            store
                .create_session(make_summary("healthy-session"))
                .await
                .expect("create good");
            store
                .append_event(
                    &bad_id,
                    SessionEvent::TurnStarted {
                        turn_id: TurnId::new("turn-bad").expect("t"),
                        user_message: Message::user("hi"),
                    },
                )
                .await
                .expect("start bad turn");
            drop(store);

            let conn = Connection::open(&db_path).expect("raw open");
            conn.execute(
                "UPDATE sessions SET messages_json = ?1 WHERE id = ?2",
                params![corrupted, bad_id.as_str()],
            )
            .expect("corrupt running row");
        }

        let reopened = SqliteSessionStore::open(&db_path)
            .await
            .expect("reopen must tolerate single corrupted running session");
        let healthy = reopened
            .load_session(&good_id)
            .await
            .expect("load healthy")
            .expect("healthy exists");
        assert_eq!(healthy.summary.id, good_id);

        let conn = Connection::open(&db_path).expect("raw open");
        let (turn_status, raw_messages): (String, String) = conn
            .query_row(
                "SELECT turn_status, messages_json FROM sessions WHERE id = ?1",
                params![bad_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read recovered row");
        assert_eq!(turn_status, "failed");
        assert_eq!(
            raw_messages, corrupted,
            "corrupted messages_json must be preserved untouched for diagnostics"
        );
    }

    #[tokio::test]
    async fn schema_v8_drops_redundant_index_and_uses_updated_at_index_for_listing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.sqlite3");
        let _store = SqliteSessionStore::open(&db_path).await.expect("open");

        let conn = Connection::open(&db_path).expect("raw open");
        let redundant_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_session_events_session_seq'",
                [],
                |row| row.get(0),
            )
            .expect("check redundant index");
        assert_eq!(redundant_count, 0);

        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT id, title, status, turn_status, provider_id, model_id, created_at_ms, updated_at_ms, preset_id, workspace_root, extra_roots_json, system_prompt_override
                 FROM sessions
                 ORDER BY updated_at_ms DESC, id ASC
                 LIMIT 20 OFFSET 0",
            )
            .expect("prepare explain");
        let plan_lines: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(3))
            .expect("query plan")
            .map(|r| r.expect("plan row"))
            .collect();
        let joined = plan_lines.join(" | ");
        assert!(
            joined.contains("idx_sessions_updated_at_id"),
            "expected list_sessions query plan to use idx_sessions_updated_at_id, got: {joined}"
        );
        assert!(
            !joined.contains("TEMP B-TREE"),
            "expected no temp B-tree sort, got: {joined}"
        );
    }

    #[tokio::test]
    async fn wal_read_pool_handles_concurrent_reads_and_writes_within_bounds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.sqlite3");
        let store = Arc::new(SqliteSessionStore::open(&db_path).await.expect("open"));
        let id = SessionId::new("concurrent-wal").expect("id");
        store
            .create_session(make_summary("concurrent-wal"))
            .await
            .expect("create");

        let mut tasks = Vec::new();
        for i in 0..16_u32 {
            let store = Arc::clone(&store);
            let id = id.clone();
            tasks.push(tokio::spawn(async move {
                let turn_id = TurnId::new(format!("turn-{i}")).expect("turn id");
                store
                    .append_event(
                        &id,
                        SessionEvent::MessageAdded {
                            turn_id,
                            message: Message::user(format!("msg-{i}")),
                        },
                    )
                    .await
                    .expect("append");
            }));
        }

        for _ in 0..24 {
            let store = Arc::clone(&store);
            let id = id.clone();
            tasks.push(tokio::spawn(async move {
                let _ = store.list_sessions().await.expect("list sessions");
                let _ = store.load_session(&id).await.expect("load session");
                let _ = store.list_events(&id, 0, 50).await.expect("list events");
            }));
        }

        for task in tasks {
            task.await.expect("task joined");
        }

        let record = store
            .load_session(&id)
            .await
            .expect("final load")
            .expect("exists");
        assert_eq!(record.messages.len(), 16);
        assert_eq!(record.last_seq, 17);

        let pool = &store.read_pool.as_ref().expect("read pool").0;
        let (active, idle) = pool.metrics();
        assert_eq!(active, 0, "all borrowed read connections must be returned");
        assert!(
            idle <= MAX_READ_CONNECTIONS,
            "idle connections ({idle}) must never exceed pool bound ({MAX_READ_CONNECTIONS})"
        );
    }

    #[tokio::test]
    async fn delete_session_purges_session_events_without_affecting_other_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sessions.sqlite3");
        let store = SqliteSessionStore::open(&db_path).await.expect("open");
        let doomed = SessionId::new("doomed").expect("doomed");
        let keeper = SessionId::new("keeper").expect("keeper");

        store
            .create_session(make_summary("doomed"))
            .await
            .expect("create doomed");
        store
            .create_session(make_summary("keeper"))
            .await
            .expect("create keeper");
        store
            .append_event(
                &doomed,
                SessionEvent::TurnStarted {
                    turn_id: TurnId::new("t1").expect("t1"),
                    user_message: Message::user("bye"),
                },
            )
            .await
            .expect("append doomed");
        store
            .append_event(
                &keeper,
                SessionEvent::TurnStarted {
                    turn_id: TurnId::new("t2").expect("t2"),
                    user_message: Message::user("stay"),
                },
            )
            .await
            .expect("append keeper");

        let deleted = store.delete_session(&doomed).await.expect("delete doomed");
        assert_eq!(deleted.seq, 3);
        assert!(matches!(deleted.event, SessionEvent::SessionDeleted));

        let conn = Connection::open(&db_path).expect("raw open");
        let doomed_events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_events WHERE session_id = ?1",
                params![doomed.as_str()],
                |row| row.get(0),
            )
            .expect("count doomed events");
        let keeper_events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_events WHERE session_id = ?1",
                params![keeper.as_str()],
                |row| row.get(0),
            )
            .expect("count keeper events");
        assert_eq!(
            doomed_events, 0,
            "deleted session must leave zero orphan events"
        );
        assert_eq!(
            keeper_events, 2,
            "sibling session events must remain intact"
        );
    }

    #[test]
    fn require_utf8_path_accepts_valid_and_rejects_non_utf8_paths() {
        use std::path::Path;

        use super::require_utf8_path;

        assert_eq!(
            require_utf8_path(Path::new("/tmp/workspace"), "workspace_root").expect("utf8 path"),
            "/tmp/workspace"
        );

        #[cfg(windows)]
        {
            use std::ffi::OsString;
            use std::os::windows::ffi::OsStringExt;

            // Unpaired UTF-16 surrogate cannot be encoded as valid UTF-8.
            let invalid = PathBuf::from(OsString::from_wide(&[
                u16::from(b'C'),
                u16::from(b':'),
                0xD800,
            ]));
            let error = require_utf8_path(&invalid, "workspace_root")
                .expect_err("non-UTF-8 path must be rejected");
            assert!(
                error.to_string().contains("not valid UTF-8"),
                "unexpected error: {error}"
            );
        }

        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;

            let invalid = PathBuf::from(OsStr::from_bytes(b"/tmp/\xffinvalid"));
            let error = require_utf8_path(&invalid, "workspace_root")
                .expect_err("non-UTF-8 path must be rejected");
            assert!(
                error.to_string().contains("not valid UTF-8"),
                "unexpected error: {error}"
            );
        }
    }
}
