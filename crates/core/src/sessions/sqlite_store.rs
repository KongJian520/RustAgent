//! Single-writer SQLite implementation of [`SessionStore`].
//!
//! All reads and writes are serialized through a dedicated OS thread owning a
//! single `rusqlite::Connection`. Async callers communicate over bounded
//! `mpsc` + `oneshot` channels so blocking SQL never runs on Tokio workers.

use std::path::{Path, PathBuf};
use std::thread;

use crate::{
    CompactionRecord, ContextUsage, EventEnvelope, EventPage, Message, ModelId, ModelRef, PresetId,
    ProviderId, SessionEvent, SessionId, SessionRecord, SessionStatus, SessionStore,
    SessionStoreError, SessionSummary, SessionUsage, TurnId, TurnStatus,
};
use async_trait::async_trait;
use jiff::Timestamp;
use rusqlite::{
    Connection, Error as SqliteError, ErrorCode, OptionalExtension as _, Transaction,
    TransactionBehavior, params,
};
use tokio::sync::{mpsc, oneshot};

use super::repair::{synthetic_tool_result, unresolved_tool_calls};
use super::sqlite_codec::SqliteCodec;
use super::sqlite_schema::{backend_err, configure_connection, migrate};

const DB_COMMAND_BUFFER: usize = 128;
const RESTART_ERROR_MESSAGE: &str = "runtime restarted before turn completed";

/// Durable [`SessionStore`] backed by a single-writer SQLite thread.
#[derive(Clone)]
pub struct SqliteSessionStore {
    tx: mpsc::Sender<DbCommand>,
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

        thread::Builder::new()
            .name("sqlite-session-store".to_owned())
            .spawn(
                move || match SqliteWorker::open(&path, &legacy_workspace_root) {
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

        Ok(Self { tx })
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
        self.call(|reply| DbCommand::ListSessions {
            offset,
            limit,
            reply,
        })
        .await
    }

    async fn load_session(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionRecord>, SessionStoreError> {
        let id = id.clone();
        self.call(|reply| DbCommand::LoadSession { id, reply })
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
        let session_id = session_id.clone();
        self.call(|reply| DbCommand::ListEvents {
            session_id,
            after_seq,
            limit,
            reply,
        })
        .await
    }
}

struct SqliteWorker {
    conn: Connection,
}

struct StoredSessionRow {
    title: Option<String>,
    status: String,
    turn_status: String,
    active_turn_id: Option<String>,
    messages_json: String,
    usage_json: Option<String>,
    compaction_json: Option<String>,
    provider_id: String,
    model_id: String,
    preset_id: String,
    workspace_root: String,
    extra_roots_json: String,
    system_prompt_override: Option<String>,
}

struct SessionProjection {
    title: Option<String>,
    status: SessionStatus,
    turn_status: TurnStatus,
    active_turn_id: Option<String>,
    messages: Vec<Message>,
    usage: SessionUsage,
    compaction: Option<CompactionRecord>,
    provider_id: String,
    model_id: String,
    preset_id: PresetId,
    workspace_root: String,
    extra_roots: Vec<PathBuf>,
    system_prompt_override: Option<String>,
}

impl SqliteWorker {
    fn open(path: &Path, legacy_workspace_root: &Path) -> Result<Self, SessionStoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(backend_err)?;
        }
        let mut conn = Connection::open(path).map_err(backend_err)?;
        configure_connection(&conn)?;
        migrate(&mut conn, &legacy_workspace_root.to_string_lossy())?;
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
            let messages = SqliteCodec::decode_messages(&messages_json)?;
            // A crash can leave an assistant tool call without its result. Record
            // the synthetic error results before closing the turn so the next
            // model request has a structurally valid history.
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
        let limit_i64 = match limit {
            Some(limit) => i64::try_from(limit).map_err(backend_err)?,
            None => -1,
        };
        let offset_i64 = i64::try_from(offset).map_err(backend_err)?;
        let mut stmt = self
            .conn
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

    fn load_session(&self, id: &SessionId) -> Result<Option<SessionRecord>, SessionStoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, title, status, turn_status, provider_id, model_id, created_at_ms, updated_at_ms, last_seq, messages_json, usage_json, preset_id, compaction_json, workspace_root, extra_roots_json, system_prompt_override, active_turn_id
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
        )) = row
        else {
            return Ok(None);
        };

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
            messages: SqliteCodec::decode_messages(&messages_json)?,
            usage: SqliteCodec::decode_usage(usage_json.as_deref())?,
            compaction: SqliteCodec::decode_compaction(compaction_json.as_deref())?,
            active_turn_id: active_turn_id
                .map(|raw| TurnId::new(raw).map_err(backend_err))
                .transpose()?,
            last_seq: u64::try_from(last_seq).map_err(backend_err)?,
        }))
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
                session.workspace_root.to_string_lossy(),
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

        let deleted = tx
            .execute("DELETE FROM sessions WHERE id = ?1", params![id.as_str()])
            .map_err(backend_err)?;
        if deleted == 0 {
            return Err(SessionStoreError::NotFound(id.clone()));
        }

        // Retain historical events in session_events and record the deletion event.
        let timestamp = Timestamp::now();
        let event = SessionEvent::SessionDeleted;
        let seq = Self::insert_event(&tx, id, &event, timestamp.as_millisecond())?;
        tx.commit().map_err(backend_err)?;

        Ok(EventEnvelope {
            seq,
            session_id: id.clone(),
            timestamp,
            event,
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
                "SELECT title, status, turn_status, active_turn_id, messages_json, usage_json, compaction_json, provider_id, model_id, preset_id, workspace_root, extra_roots_json, system_prompt_override
                 FROM sessions
                 WHERE id = ?1",
                params![id.as_str()],
                |row| {
                    Ok(StoredSessionRow {
                        title: row.get(0)?,
                        status: row.get(1)?,
                        turn_status: row.get(2)?,
                        active_turn_id: row.get(3)?,
                        messages_json: row.get(4)?,
                        usage_json: row.get(5)?,
                        compaction_json: row.get(6)?,
                        provider_id: row.get(7)?,
                        model_id: row.get(8)?,
                        preset_id: row.get(9)?,
                        workspace_root: row.get(10)?,
                        extra_roots_json: row.get(11)?,
                        system_prompt_override: row.get(12)?,
                    })
                },
            )
            .optional()
            .map_err(backend_err)?;

        let Some(row) = row else {
            return Err(SessionStoreError::NotFound(id.clone()));
        };

        let mut projection = SessionProjection {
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
            messages: SqliteCodec::decode_messages(&row.messages_json)?,
            usage: SqliteCodec::decode_usage(row.usage_json.as_deref())?,
            compaction: SqliteCodec::decode_compaction(row.compaction_json.as_deref())?,
            provider_id: row.provider_id,
            model_id: row.model_id,
            preset_id: PresetId::new(row.preset_id).map_err(backend_err)?,
            workspace_root: row.workspace_root,
            extra_roots: SqliteCodec::decode_roots(&row.extra_roots_json)?,
            system_prompt_override: row.system_prompt_override,
        };

        let timestamp = Timestamp::now();
        let ts_ms = timestamp.as_millisecond();
        let seq = Self::insert_event(&tx, id, &event, ts_ms)?;

        Self::apply_event(&event, &mut projection);

        let updated_messages = SqliteCodec::encode_messages(&projection.messages)?;
        let updated_usage = SqliteCodec::encode_usage(&projection.usage)?;
        let updated_compaction = projection
            .compaction
            .as_ref()
            .map(SqliteCodec::encode_compaction)
            .transpose()?;
        let updated_extra_roots = SqliteCodec::encode_roots(&projection.extra_roots)?;
        tx.execute(
            "UPDATE sessions
             SET title = ?1, status = ?2, turn_status = ?3, active_turn_id = ?4, updated_at_ms = ?5, last_seq = ?6, messages_json = ?7, usage_json = ?8, compaction_json = ?9, provider_id = ?10, model_id = ?11, preset_id = ?12, workspace_root = ?13, extra_roots_json = ?14, system_prompt_override = ?15
             WHERE id = ?16",
            params![
                projection.title.as_deref(),
                projection.status.as_str(),
                projection.turn_status.as_str(),
                projection.active_turn_id.as_deref(),
                ts_ms,
                i64::try_from(seq).map_err(backend_err)?,
                updated_messages,
                updated_usage,
                updated_compaction,
                projection.provider_id,
                projection.model_id,
                projection.preset_id.as_str(),
                projection.workspace_root,
                updated_extra_roots,
                projection.system_prompt_override.as_deref(),
                id.as_str(),
            ],
        )
        .map_err(backend_err)?;

        tx.commit().map_err(backend_err)?;

        Ok(EventEnvelope {
            seq,
            session_id: id.clone(),
            timestamp,
            event,
        })
    }

    fn apply_event(event: &SessionEvent, projection: &mut SessionProjection) {
        match event {
            SessionEvent::TurnStarted {
                turn_id,
                user_message,
            } => {
                projection.turn_status = TurnStatus::Running;
                projection.active_turn_id = Some(turn_id.as_str().to_owned());
                projection.messages.push(user_message.clone());
            }
            SessionEvent::MessageAdded { message, .. } => {
                projection.messages.push(message.clone());
            }
            SessionEvent::ConversationRewound { keep_messages } => {
                projection.messages.truncate(*keep_messages);
                let retained = projection.messages.len();
                if projection
                    .compaction
                    .as_ref()
                    .is_some_and(|compaction| compaction.compacted_messages > retained)
                {
                    projection.compaction = None;
                }
            }
            SessionEvent::ModelUsageRecorded {
                turn_id,
                model,
                usage: call_usage,
            } => {
                projection.usage.total.accumulate(*call_usage);
                projection.usage.last_context = Some(ContextUsage {
                    turn_id: turn_id.clone(),
                    model: model.clone(),
                    usage: *call_usage,
                });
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
                projection.compaction = Some(CompactionRecord {
                    summary: summary.clone(),
                    compacted_messages: *compacted_messages,
                    tokens_before: *tokens_before,
                    tokens_after: *tokens_after,
                });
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
                projection.workspace_root.clear();
                projection
                    .workspace_root
                    .push_str(&workspace_root.to_string_lossy());
                projection.extra_roots.clone_from(extra_roots);
                projection
                    .system_prompt_override
                    .clone_from(system_prompt_override);
            }
            SessionEvent::SessionCreated { .. }
            | SessionEvent::SessionDeleted
            | SessionEvent::ToolCallStarted { .. }
            | SessionEvent::ToolCallFinished { .. } => {}
        }
    }

    fn list_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<EventPage, SessionStoreError> {
        let high_water_i64: i64 = self
            .conn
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

        let mut stmt = self
            .conn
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
                Self::row_to_event,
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
