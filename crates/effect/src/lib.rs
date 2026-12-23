//! Durable side-effect journal and single-ownership guard (`WP4b`).
//!
//! Guarantees that non-idempotent (`EffectClass::SideEffecting`) tool calls:
//! - Persist `Prepared` *before* dispatch;
//! - Enforce single-owner lease semantics per idempotency key;
//! - Return cached bounded results for `Completed` keys without re-executing;
//! - Refuse automatic replay for `Dispatched` / `Unknown` keys (returning the `EffectId`
//!   for reconciliation);
//! - Never store raw unredacted arguments (only canonical argument hash + bounded summary).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use harness_kernel::BoxFuture;
use harness_protocol::sha256::{canonical_json_string, sha256_hex};
use harness_protocol::{
    AgentId, Clock, EffectClass, EffectId, GuardedToolExecutor, ProtocolError, SessionId,
    SystemClock, Tool, ToolExecContext, ToolInvocation, ToolOutput, ToolStatus, event_kind,
    record_audit,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Lifecycle state of a journaled side effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectState {
    /// Persisted prior to invoking the side-effecting tool.
    Prepared,
    /// Dispatched to the external tool; outcome not yet confirmed.
    Dispatched,
    /// Confirmed completed with a bounded result summary.
    Completed,
    /// Confirmed failed (retryability governed by the tool's contract).
    Failed,
    /// Outcome became uncertain after disconnect, restart, or post-dispatch cancellation.
    Unknown,
}

impl EffectState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Dispatched => "dispatched",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    fn from_str(raw: &str) -> Result<Self, ProtocolError> {
        match raw {
            "prepared" => Ok(Self::Prepared),
            "dispatched" => Ok(Self::Dispatched),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "unknown" => Ok(Self::Unknown),
            other => Err(ProtocolError::Storage {
                message: format!("unknown effect state `{other}`"),
            }),
        }
    }
}

/// Durable journal record for one logical side effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectRecord {
    /// Unique effect identifier.
    pub id: EffectId,
    /// Stable cross-process idempotency key.
    pub idempotency_key: String,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Tool name.
    pub tool: String,
    /// SHA-256 hash of canonical arguments (never raw unredacted arguments).
    pub args_hash: String,
    /// Agent currently holding the single-ownership lease.
    pub owner: AgentId,
    /// Lease expiry timestamp in Unix epoch milliseconds.
    pub lease_expires_at_ms: i64,
    /// Current effect lifecycle state.
    pub state: EffectState,
    /// Bounded redacted result summary when `Completed` or `Failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounded_result: Option<String>,
    /// Optional artifact path associated with the effect output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<PathBuf>,
    /// Whether a `Failed` state may be retried under the same key.
    #[serde(default)]
    pub retryable_on_failure: bool,
    /// Last update timestamp in Unix epoch milliseconds.
    pub updated_at_ms: i64,
}

/// Decision returned when attempting to prepare a side-effecting call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareDecision {
    /// Safe to proceed with execution under this prepared record.
    Proceed(EffectRecord),
    /// Logical effect already completed; return cached bounded result without re-executing.
    ReplayCompleted(EffectRecord),
    /// Effect is in-flight or outcome is unknown; automatic replay is forbidden.
    RejectReconciliationRequired {
        /// Existing effect identifier to reconcile.
        effect_id: EffectId,
        /// Current uncertain or in-flight state.
        state: EffectState,
    },
    /// Effect previously failed and is not retryable under the same key.
    RejectNonRetryableFailure {
        /// Existing effect identifier.
        effect_id: EffectId,
        /// Stored bounded failure summary.
        summary: String,
    },
    /// Another owner currently holds an active lease for this effect.
    RejectOwnershipConflict {
        /// Existing effect identifier.
        effect_id: EffectId,
        /// Current lease owner.
        owner: AgentId,
    },
}

/// Parameters for [`EffectJournal::prepare_or_lookup`].
#[derive(Debug, Clone)]
pub struct PrepareParams<'a> {
    /// Stable idempotency key.
    pub idempotency_key: &'a str,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Tool name.
    pub tool: &'a str,
    /// Canonical argument hash.
    pub args_hash: &'a str,
    /// Claiming agent identifier.
    pub owner: AgentId,
    /// Lease duration in milliseconds.
    pub lease_ms: i64,
    /// Whether failed executions may be retried under the same key.
    pub retryable_on_failure: bool,
    /// Current wall-clock timestamp in Unix milliseconds.
    pub now_ms: i64,
}

/// Persistence contract for the side-effect journal.
pub trait EffectJournal: Send + Sync + 'static {
    /// Atomically prepares a new effect record or returns the conflict/replay decision
    /// for an existing entry sharing `params.idempotency_key`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on backend persistence errors.
    fn prepare_or_lookup(
        &self,
        params: &PrepareParams<'_>,
    ) -> Result<PrepareDecision, ProtocolError>;

    /// Transitions an effect from `Prepared` to `Dispatched`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if the record does not exist or cannot be updated.
    fn mark_dispatched(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError>;

    /// Transitions an effect to `Completed` with a bounded result summary and optional artifact.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn mark_completed(
        &self,
        id: &EffectId,
        bounded_result: String,
        artifact_path: Option<PathBuf>,
        now_ms: i64,
    ) -> Result<(), ProtocolError>;

    /// Transitions an effect to `Failed` with a bounded diagnostic summary.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn mark_failed(
        &self,
        id: &EffectId,
        bounded_summary: String,
        now_ms: i64,
    ) -> Result<(), ProtocolError>;

    /// Transitions an effect to `Unknown` (e.g., disconnect or post-dispatch cancellation).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn mark_unknown(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError>;

    /// Marks every `Dispatched` effect as `Unknown` during crash/restart recovery.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on persistence failure.
    fn recover_dispatched_as_unknown(&self, now_ms: i64) -> Result<usize, ProtocolError>;

    /// Looks up a journal record by its idempotency key.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] on backend failure.
    fn get_by_key(&self, idempotency_key: &str) -> Result<Option<EffectRecord>, ProtocolError>;
}

/// In-memory [`EffectJournal`] implementation for deterministic unit tests.
#[derive(Debug, Default, Clone)]
pub struct InMemoryEffectJournal {
    records: Arc<Mutex<BTreeMap<String, EffectRecord>>>,
}

impl InMemoryEffectJournal {
    /// Creates an empty in-memory effect journal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl EffectJournal for InMemoryEffectJournal {
    fn prepare_or_lookup(&self, req: &PrepareParams<'_>) -> Result<PrepareDecision, ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = map.get_mut(req.idempotency_key) {
            return Ok(evaluate_existing_record(
                existing,
                req.owner,
                req.lease_ms,
                req.now_ms,
            ));
        }
        let rec = EffectRecord {
            id: EffectId::new(),
            idempotency_key: req.idempotency_key.to_owned(),
            session_id: req.session_id,
            tool: req.tool.to_owned(),
            args_hash: req.args_hash.to_owned(),
            owner: req.owner,
            lease_expires_at_ms: req.now_ms.saturating_add(req.lease_ms.max(1)),
            state: EffectState::Prepared,
            bounded_result: None,
            artifact_path: None,
            retryable_on_failure: req.retryable_on_failure,
            updated_at_ms: req.now_ms,
        };
        map.insert(req.idempotency_key.to_owned(), rec.clone());
        Ok(PrepareDecision::Proceed(rec))
    }

    fn mark_dispatched(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Dispatched;
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn mark_completed(
        &self,
        id: &EffectId,
        bounded_result: String,
        artifact_path: Option<PathBuf>,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Completed;
        rec.bounded_result = Some(bounded_result);
        rec.artifact_path = artifact_path;
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn mark_failed(
        &self,
        id: &EffectId,
        bounded_summary: String,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Failed;
        rec.bounded_result = Some(bounded_summary);
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn mark_unknown(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let rec = map
            .values_mut()
            .find(|r| r.id == *id)
            .ok_or_else(|| ProtocolError::Storage {
                message: format!("effect `{id}` not found"),
            })?;
        rec.state = EffectState::Unknown;
        rec.updated_at_ms = now_ms;
        Ok(())
    }

    fn recover_dispatched_as_unknown(&self, now_ms: i64) -> Result<usize, ProtocolError> {
        let mut map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        let mut count = 0usize;
        for rec in map.values_mut() {
            if rec.state == EffectState::Dispatched {
                rec.state = EffectState::Unknown;
                rec.updated_at_ms = now_ms;
                count += 1;
            }
        }
        Ok(count)
    }

    fn get_by_key(&self, idempotency_key: &str) -> Result<Option<EffectRecord>, ProtocolError> {
        let map = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(map.get(idempotency_key).cloned())
    }
}

fn evaluate_existing_record(
    existing: &mut EffectRecord,
    owner: AgentId,
    lease_ms: i64,
    now_ms: i64,
) -> PrepareDecision {
    match existing.state {
        EffectState::Completed => PrepareDecision::ReplayCompleted(existing.clone()),
        EffectState::Dispatched | EffectState::Unknown => {
            PrepareDecision::RejectReconciliationRequired {
                effect_id: existing.id,
                state: existing.state,
            }
        }
        EffectState::Prepared => {
            if existing.owner != owner && existing.lease_expires_at_ms > now_ms {
                PrepareDecision::RejectOwnershipConflict {
                    effect_id: existing.id,
                    owner: existing.owner,
                }
            } else {
                existing.owner = owner;
                existing.lease_expires_at_ms = now_ms.saturating_add(lease_ms.max(1));
                existing.updated_at_ms = now_ms;
                PrepareDecision::Proceed(existing.clone())
            }
        }
        EffectState::Failed => {
            if existing.retryable_on_failure {
                existing.owner = owner;
                existing.lease_expires_at_ms = now_ms.saturating_add(lease_ms.max(1));
                existing.state = EffectState::Prepared;
                existing.updated_at_ms = now_ms;
                PrepareDecision::Proceed(existing.clone())
            } else {
                PrepareDecision::RejectNonRetryableFailure {
                    effect_id: existing.id,
                    summary: existing
                        .bounded_result
                        .clone()
                        .unwrap_or_else(|| "previous effect failed".into()),
                }
            }
        }
    }
}

/// Transactional SQLite-backed [`EffectJournal`] surviving process restarts.
pub struct SqliteEffectJournal {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for SqliteEffectJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteEffectJournal")
            .finish_non_exhaustive()
    }
}

impl SqliteEffectJournal {
    /// Opens or initializes a SQLite effect journal at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if opening the database or creating the schema fails.
    pub fn open(path: &Path) -> Result<Self, ProtocolError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| ProtocolError::Storage {
                message: format!("failed to create effect journal directory: {err}"),
            })?;
        }
        let conn = Connection::open(path).map_err(|err| sqlite_err(&err))?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens an in-memory SQLite effect journal (useful for fast transactional tests).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if initializing SQLite fails.
    pub fn open_in_memory() -> Result<Self, ProtocolError> {
        let conn = Connection::open_in_memory().map_err(|err| sqlite_err(&err))?;
        Self::init_schema(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn init_schema(conn: &Connection) -> Result<(), ProtocolError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS effect_journal (
                id TEXT NOT NULL UNIQUE,
                idempotency_key TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                tool TEXT NOT NULL,
                args_hash TEXT NOT NULL,
                owner TEXT NOT NULL,
                lease_expires_at_ms INTEGER NOT NULL,
                state TEXT NOT NULL,
                bounded_result TEXT,
                artifact_path TEXT,
                retryable_on_failure INTEGER NOT NULL DEFAULT 0,
                updated_at_ms INTEGER NOT NULL
            );",
        )
        .map_err(|err| sqlite_err(&err))
    }

    fn query_by_key(
        conn: &Connection,
        idempotency_key: &str,
    ) -> Result<Option<EffectRecord>, ProtocolError> {
        conn.query_row(
            "SELECT id, idempotency_key, session_id, tool, args_hash, owner,
                    lease_expires_at_ms, state, bounded_result, artifact_path,
                    retryable_on_failure, updated_at_ms
             FROM effect_journal WHERE idempotency_key = ?1",
            params![idempotency_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                ))
            },
        )
        .optional()
        .map_err(|err| sqlite_err(&err))?
        .map(row_to_record)
        .transpose()
    }
}

type RawRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

fn row_to_record(row: RawRow) -> Result<EffectRecord, ProtocolError> {
    let id = row
        .0
        .parse::<EffectId>()
        .map_err(|err| ProtocolError::Storage {
            message: format!("invalid effect_id in journal: {err}"),
        })?;
    let session_id = row
        .2
        .parse::<SessionId>()
        .map_err(|err| ProtocolError::Storage {
            message: format!("invalid session_id in journal: {err}"),
        })?;
    let owner = row
        .5
        .parse::<AgentId>()
        .map_err(|err| ProtocolError::Storage {
            message: format!("invalid agent_id in journal: {err}"),
        })?;
    Ok(EffectRecord {
        id,
        idempotency_key: row.1,
        session_id,
        tool: row.3,
        args_hash: row.4,
        owner,
        lease_expires_at_ms: row.6,
        state: EffectState::from_str(&row.7)?,
        bounded_result: row.8,
        artifact_path: row.9.map(PathBuf::from),
        retryable_on_failure: row.10 != 0,
        updated_at_ms: row.11,
    })
}

fn sqlite_err(err: &rusqlite::Error) -> ProtocolError {
    ProtocolError::Storage {
        message: format!("sqlite effect journal error: {err}"),
    }
}

impl EffectJournal for SqliteEffectJournal {
    fn prepare_or_lookup(&self, req: &PrepareParams<'_>) -> Result<PrepareDecision, ProtocolError> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction().map_err(|err| sqlite_err(&err))?;
        if let Some(mut existing) = Self::query_by_key(&tx, req.idempotency_key)? {
            let decision =
                evaluate_existing_record(&mut existing, req.owner, req.lease_ms, req.now_ms);
            if matches!(decision, PrepareDecision::Proceed(_)) {
                tx.execute(
                    "UPDATE effect_journal
                     SET owner = ?1, lease_expires_at_ms = ?2, state = ?3, updated_at_ms = ?4
                     WHERE idempotency_key = ?5",
                    params![
                        existing.owner.to_string(),
                        existing.lease_expires_at_ms,
                        existing.state.as_str(),
                        existing.updated_at_ms,
                        req.idempotency_key
                    ],
                )
                .map_err(|err| sqlite_err(&err))?;
            }
            tx.commit().map_err(|err| sqlite_err(&err))?;
            return Ok(decision);
        }

        let rec = EffectRecord {
            id: EffectId::new(),
            idempotency_key: req.idempotency_key.to_owned(),
            session_id: req.session_id,
            tool: req.tool.to_owned(),
            args_hash: req.args_hash.to_owned(),
            owner: req.owner,
            lease_expires_at_ms: req.now_ms.saturating_add(req.lease_ms.max(1)),
            state: EffectState::Prepared,
            bounded_result: None,
            artifact_path: None,
            retryable_on_failure: req.retryable_on_failure,
            updated_at_ms: req.now_ms,
        };
        tx.execute(
            "INSERT INTO effect_journal (
                id, idempotency_key, session_id, tool, args_hash, owner,
                lease_expires_at_ms, state, bounded_result, artifact_path,
                retryable_on_failure, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                rec.id.to_string(),
                rec.idempotency_key,
                rec.session_id.to_string(),
                rec.tool,
                rec.args_hash,
                rec.owner.to_string(),
                rec.lease_expires_at_ms,
                rec.state.as_str(),
                rec.bounded_result,
                rec.artifact_path.as_ref().map(|p| p.display().to_string()),
                i64::from(rec.retryable_on_failure),
                rec.updated_at_ms,
            ],
        )
        .map_err(|err| sqlite_err(&err))?;
        tx.commit().map_err(|err| sqlite_err(&err))?;
        Ok(PrepareDecision::Proceed(rec))
    }

    fn mark_dispatched(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![EffectState::Dispatched.as_str(), now_ms, id.to_string()],
        )
        .map_err(|err| sqlite_err(&err))?;
        Ok(())
    }

    fn mark_completed(
        &self,
        id: &EffectId,
        bounded_result: String,
        artifact_path: Option<PathBuf>,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal
             SET state = ?1, bounded_result = ?2, artifact_path = ?3, updated_at_ms = ?4
             WHERE id = ?5",
            params![
                EffectState::Completed.as_str(),
                bounded_result,
                artifact_path.as_ref().map(|p| p.display().to_string()),
                now_ms,
                id.to_string()
            ],
        )
        .map_err(|err| sqlite_err(&err))?;
        Ok(())
    }

    fn mark_failed(
        &self,
        id: &EffectId,
        bounded_summary: String,
        now_ms: i64,
    ) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal
             SET state = ?1, bounded_result = ?2, updated_at_ms = ?3
             WHERE id = ?4",
            params![
                EffectState::Failed.as_str(),
                bounded_summary,
                now_ms,
                id.to_string()
            ],
        )
        .map_err(|err| sqlite_err(&err))?;
        Ok(())
    }

    fn mark_unknown(&self, id: &EffectId, now_ms: i64) -> Result<(), ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        conn.execute(
            "UPDATE effect_journal SET state = ?1, updated_at_ms = ?2 WHERE id = ?3",
            params![EffectState::Unknown.as_str(), now_ms, id.to_string()],
        )
        .map_err(|err| sqlite_err(&err))?;
        Ok(())
    }

    fn recover_dispatched_as_unknown(&self, now_ms: i64) -> Result<usize, ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let updated = conn
            .execute(
                "UPDATE effect_journal SET state = ?1, updated_at_ms = ?2 WHERE state = ?3",
                params![
                    EffectState::Unknown.as_str(),
                    now_ms,
                    EffectState::Dispatched.as_str()
                ],
            )
            .map_err(|err| sqlite_err(&err))?;
        Ok(updated)
    }

    fn get_by_key(&self, idempotency_key: &str) -> Result<Option<EffectRecord>, ProtocolError> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        Self::query_by_key(&conn, idempotency_key)
    }
}

/// Runtime guard wrapping tool execution with durable effect journaling.
pub struct EffectGuard {
    journal: Arc<dyn EffectJournal>,
    clock: Arc<dyn Clock>,
    lease_ms: i64,
    max_result_bytes: usize,
}

impl std::fmt::Debug for EffectGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectGuard")
            .field("lease_ms", &self.lease_ms)
            .field("max_result_bytes", &self.max_result_bytes)
            .finish_non_exhaustive()
    }
}

impl GuardedToolExecutor for EffectGuard {
    fn execute_guarded<'a>(
        &'a self,
        tool: &'a dyn Tool,
        invocation: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move { Self::execute_guarded(self, tool, invocation, ctx).await })
    }
}

impl EffectGuard {
    /// Creates a new [`EffectGuard`] backed by `journal` and `clock`.
    #[must_use]
    pub fn new(
        journal: Arc<dyn EffectJournal>,
        clock: Arc<dyn Clock>,
        lease_ms: i64,
        max_result_bytes: usize,
    ) -> Self {
        Self {
            journal,
            clock,
            lease_ms: lease_ms.max(1_000),
            max_result_bytes: max_result_bytes.max(128),
        }
    }

    /// Creates an [`EffectGuard`] using [`SystemClock`] with sensible defaults (60s lease, 2KiB summary).
    #[must_use]
    pub fn with_defaults(journal: Arc<dyn EffectJournal>) -> Self {
        Self::new(journal, Arc::new(SystemClock), 60_000, 2_048)
    }

    /// Determines the effect class and enforces the idempotency-key contract.
    fn classify_and_key(
        tool: &dyn Tool,
        inv: &ToolInvocation,
    ) -> Result<Option<String>, ProtocolError> {
        let class = tool.effect_class();
        let maybe_key = tool.idempotency_key(inv);
        match (class, maybe_key) {
            (EffectClass::Pure | EffectClass::Idempotent, _) => Ok(None),
            (EffectClass::SideEffecting, Some(key)) if !key.trim().is_empty() => Ok(Some(key)),
            (EffectClass::SideEffecting, _) => Err(ProtocolError::Tool {
                tool: inv.tool.clone(),
                call_id: Some(inv.call_id.clone()),
                message:
                    "SideEffecting tool violated contract by returning empty/None idempotency_key"
                        .into(),
            }),
            _ => Err(ProtocolError::Tool {
                tool: inv.tool.clone(),
                call_id: Some(inv.call_id.clone()),
                message: "unsupported effect class; refusing unguarded execution".into(),
            }),
        }
    }

    /// Executes `tool` through the effect journal when `tool.effect_class() == SideEffecting`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Tool`] if a `SideEffecting` tool returns `None` for its
    /// idempotency key, or propagates journal/tool errors.
    pub async fn execute_guarded(
        &self,
        tool: &dyn Tool,
        inv: ToolInvocation,
        ctx: harness_protocol::ToolExecContext,
    ) -> Result<ToolOutput, ProtocolError> {
        let Some(key) = Self::classify_and_key(tool, &inv)? else {
            return tool.execute(inv, ctx).await;
        };

        let now = self.clock.now_unix_ms();
        let args_hash = sha256_hex(canonical_json_string(&inv.arguments).as_bytes());
        let decision = self.journal.prepare_or_lookup(&PrepareParams {
            idempotency_key: &key,
            session_id: inv.session_id,
            tool: &inv.tool,
            args_hash: &args_hash,
            owner: inv.agent_id,
            lease_ms: self.lease_ms,
            retryable_on_failure: tool.retryable_on_effect_failure(),
            now_ms: now,
        })?;

        let record = match decision {
            PrepareDecision::Proceed(rec) => rec,
            PrepareDecision::ReplayCompleted(rec) => {
                return Ok(ToolOutput {
                    status: ToolStatus::Success,
                    content: rec.bounded_result.unwrap_or_default(),
                    artifact_path: rec.artifact_path,
                    progress_updates: Vec::new(),
                });
            }
            PrepareDecision::RejectReconciliationRequired { effect_id, state } => {
                return Ok(ToolOutput::error(format!(
                    "side-effect `{effect_id}` is already in `{state:?}` state; automatic replay is forbidden—reconcile external state first"
                )));
            }
            PrepareDecision::RejectNonRetryableFailure { effect_id, summary } => {
                return Ok(ToolOutput::error(format!(
                    "side-effect `{effect_id}` previously failed and is non-retryable: {summary}"
                )));
            }
            PrepareDecision::RejectOwnershipConflict { effect_id, owner } => {
                return Ok(ToolOutput::error(format!(
                    "side-effect `{effect_id}` is currently leased by another owner `{owner}`"
                )));
            }
        };

        record_audit(
            event_kind::EFFECT_PREPARED,
            Some(inv.session_id),
            Some(inv.agent_id),
            None,
            serde_json::json!({
                "effect_id": record.id,
                "tool": inv.tool,
                "args_hash": args_hash,
            }),
        );

        let dispatch_ts = self.clock.now_unix_ms();
        self.journal.mark_dispatched(&record.id, dispatch_ts)?;
        record_audit(
            event_kind::EFFECT_DISPATCHED,
            Some(inv.session_id),
            Some(inv.agent_id),
            None,
            serde_json::json!({
                "effect_id": record.id,
                "tool": inv.tool,
            }),
        );

        match tool.execute(inv.clone(), ctx).await {
            Ok(out) => self.finalize_output(&record, &inv, out),
            Err(ProtocolError::Cancelled) => {
                let finish_ts = self.clock.now_unix_ms();
                self.mark_unknown(&record, &inv, finish_ts)?;
                Err(ProtocolError::Cancelled)
            }
            Err(err) => {
                let finish_ts = self.clock.now_unix_ms();
                self.journal.mark_failed(
                    &record.id,
                    bound_and_redact(&err.to_string(), self.max_result_bytes),
                    finish_ts,
                )?;
                Err(err)
            }
        }
    }

    fn finalize_output(
        &self,
        record: &EffectRecord,
        inv: &ToolInvocation,
        out: ToolOutput,
    ) -> Result<ToolOutput, ProtocolError> {
        let finish_ts = self.clock.now_unix_ms();
        let summary = bound_and_redact(&out.content, self.max_result_bytes);
        match out.status {
            ToolStatus::Success => {
                self.journal.mark_completed(
                    &record.id,
                    summary,
                    out.artifact_path.clone(),
                    finish_ts,
                )?;
                record_audit(
                    event_kind::EFFECT_COMPLETED,
                    Some(inv.session_id),
                    Some(inv.agent_id),
                    None,
                    serde_json::json!({ "effect_id": record.id, "tool": inv.tool }),
                );
            }
            ToolStatus::Cancelled => {
                self.mark_unknown(record, inv, finish_ts)?;
            }
            _ => {
                self.journal.mark_failed(&record.id, summary, finish_ts)?;
            }
        }
        Ok(out)
    }

    fn mark_unknown(
        &self,
        record: &EffectRecord,
        inv: &ToolInvocation,
        finish_ts: i64,
    ) -> Result<(), ProtocolError> {
        self.journal.mark_unknown(&record.id, finish_ts)?;
        record_audit(
            event_kind::EFFECT_UNKNOWN,
            Some(inv.session_id),
            Some(inv.agent_id),
            None,
            serde_json::json!({ "effect_id": record.id, "reason": "cancelled_after_dispatch" }),
        );
        Ok(())
    }
}

fn bound_and_redact(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &text[..end];
    if slice.contains("Bearer ") || slice.contains("sk-") {
        "[REDACTED_SUMMARY]".into()
    } else {
        slice.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use harness_protocol::{
        ConcurrencyClass, ToolCallId, ToolMutability, ToolSpec, WorkspaceAccess, WorkspaceView,
    };
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct DummyWorkspace(PathBuf);
    impl WorkspaceView for DummyWorkspace {
        fn root(&self) -> &Path {
            &self.0
        }
        fn access(&self) -> WorkspaceAccess {
            WorkspaceAccess::ReadWrite
        }
        fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
            Ok(self.0.join(candidate))
        }
    }

    struct SideEffectTool {
        runs: Arc<AtomicUsize>,
        cancel_after_start: bool,
        custom_key: Option<String>,
    }

    impl Tool for SideEffectTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "send_webhook".into(),
                description: "non-idempotent webhook".into(),
                input_schema: serde_json::json!({"type": "object"}),
                mutability: ToolMutability::Network,
                concurrency: ConcurrencyClass::Serial,
            }
        }

        fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
            self.custom_key
                .clone()
                .or_else(|| Some(harness_protocol::default_side_effect_idempotency_key(inv)))
        }

        fn execute(
            &self,
            _call: ToolInvocation,
            _ctx: ToolExecContext,
        ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let cancel = self.cancel_after_start;
            Box::pin(async move {
                if cancel {
                    Err(ProtocolError::Cancelled)
                } else {
                    Ok(ToolOutput::ok("sent:200"))
                }
            })
        }
    }

    fn dummy_ctx(session_id: SessionId, agent_id: AgentId) -> ToolExecContext {
        ToolExecContext {
            session_id,
            agent_id,
            workspace: Arc::new(DummyWorkspace(std::env::temp_dir())),
            cancel: CancellationToken::new(),
            output_sink: None,
            interceptors: None,
            tool_registry: None,
            tool_executor: None,
        }
    }

    #[tokio::test]
    async fn completed_effect_replays_cached_result_across_new_call_ids_and_arg_key_orders() {
        let journal = Arc::new(SqliteEffectJournal::open_in_memory().expect("sqlite"));
        let guard = EffectGuard::with_defaults(journal);
        let runs = Arc::new(AtomicUsize::new(0));
        let tool = SideEffectTool {
            runs: Arc::clone(&runs),
            cancel_after_start: false,
            custom_key: None,
        };

        let sid = SessionId::new();
        let aid = AgentId::new();
        let inv1 = ToolInvocation {
            call_id: ToolCallId::new("call_1"),
            tool: "send_webhook".into(),
            arguments: serde_json::json!({ "b": 2, "a": 1 }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::Network,
        };
        let inv2 = ToolInvocation {
            call_id: ToolCallId::new("call_2_after_reconnect"),
            tool: "send_webhook".into(),
            arguments: serde_json::json!({ "a": 1, "b": 2 }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::Network,
        };

        let out1 = guard
            .execute_guarded(&tool, inv1, dummy_ctx(sid, aid))
            .await
            .expect("first");
        let out2 = guard
            .execute_guarded(&tool, inv2, dummy_ctx(sid, aid))
            .await
            .expect("second");

        assert_eq!(out1.content, "sent:200");
        assert_eq!(out2.content, "sent:200");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn post_dispatch_cancellation_marks_unknown_and_forbids_auto_replay() {
        let journal = Arc::new(InMemoryEffectJournal::new());
        let guard = EffectGuard::with_defaults(Arc::clone(&journal) as Arc<dyn EffectJournal>);
        let runs = Arc::new(AtomicUsize::new(0));
        let tool = SideEffectTool {
            runs: Arc::clone(&runs),
            cancel_after_start: true,
            custom_key: Some("biz-order-42".into()),
        };

        let sid = SessionId::new();
        let aid = AgentId::new();
        let inv = ToolInvocation {
            call_id: ToolCallId::new("c1"),
            tool: "send_webhook".into(),
            arguments: serde_json::json!({ "order": 42 }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::Network,
        };

        let err = guard
            .execute_guarded(&tool, inv.clone(), dummy_ctx(sid, aid))
            .await
            .expect_err("cancelled");
        assert!(matches!(err, ProtocolError::Cancelled));

        let rec = journal
            .get_by_key("biz-order-42")
            .expect("lookup")
            .expect("record");
        assert_eq!(rec.state, EffectState::Unknown);

        let retry = guard
            .execute_guarded(&tool, inv, dummy_ctx(sid, aid))
            .await
            .expect("refused");
        assert_eq!(retry.status, ToolStatus::Error);
        assert!(retry.content.contains("automatic replay is forbidden"));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn sqlite_restart_recovery_marks_dispatched_as_unknown_and_enforces_single_owner() {
        let journal = SqliteEffectJournal::open_in_memory().expect("sqlite");
        let sid = SessionId::new();
        let owner_a = AgentId::new();
        let owner_b = AgentId::new();

        let p1 = journal
            .prepare_or_lookup(&PrepareParams {
                idempotency_key: "k1",
                session_id: sid,
                tool: "deploy",
                args_hash: "hash",
                owner: owner_a,
                lease_ms: 30_000,
                retryable_on_failure: false,
                now_ms: 1_000,
            })
            .expect("p1");
        let PrepareDecision::Proceed(rec) = p1 else {
            panic!("expected proceed");
        };

        let p2 = journal
            .prepare_or_lookup(&PrepareParams {
                idempotency_key: "k1",
                session_id: sid,
                tool: "deploy",
                args_hash: "hash",
                owner: owner_b,
                lease_ms: 30_000,
                retryable_on_failure: false,
                now_ms: 2_000,
            })
            .expect("p2");
        assert!(matches!(
            p2,
            PrepareDecision::RejectOwnershipConflict { .. }
        ));

        journal.mark_dispatched(&rec.id, 2_500).expect("dispatch");
        let recovered = journal
            .recover_dispatched_as_unknown(3_000)
            .expect("recover");
        assert_eq!(recovered, 1);

        let after = journal.get_by_key("k1").expect("get").expect("exists");
        assert_eq!(after.state, EffectState::Unknown);
    }
}
