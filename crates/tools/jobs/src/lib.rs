//! Explicit background job execution and lifecycle tools (`WP5b`).
//!
//! Provides bounded, non-interactive background job management (`job_start`, `job_status`,
//! `job_list`, `job_wait`, `job_cancel`) with cross-platform process-group / job-object
//! termination, bounded inline output + artifact spill, session cancellation cascading,
//! [`SessionInbox`] completion notifications, and external wait-resolution callbacks.
//!
//! Long-lived interactive PTYs remain handled by `session_*` tools; no automatic
//! 3-second backgrounding is performed here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use harness_kernel::BoxFuture;
use harness_protocol::{
    Clock, ConcurrencyClass, ControlMessage, ControlPriority, ControlSource, EffectClass, JobId,
    ProtocolError, SessionId, SessionInbox, StateStore, SystemClock, Tool, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolSpec, event_kind, record_audit,
};
#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{KillOnDrop, TokioCommandWrap};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Lifecycle state of an explicit background job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    /// Accepted and awaiting process spawn.
    Queued,
    /// Child process is actively running.
    Running,
    /// Exited with status code 0.
    Completed,
    /// Exited with non-zero status, spawn error, or timeout.
    Failed,
    /// Terminated by explicit `job_cancel` or parent session cancellation.
    Cancelled,
    /// Previous process state could not be re-attached after a runtime restart.
    Lost,
}

impl JobStatus {
    /// Returns `true` if the job has reached a terminal state.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Lost
        )
    }
}

/// Snapshot of a managed background job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRecord {
    /// Unique job identifier.
    pub id: JobId,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Executable program invoked directly (no shell interpolation).
    pub command: String,
    /// Direct argument vector passed to `command`.
    pub args: Vec<String>,
    /// Working directory inside the workspace.
    pub cwd: PathBuf,
    /// Current lifecycle state.
    pub status: JobStatus,
    /// Process exit code once terminated, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Job start timestamp in Unix epoch milliseconds.
    pub started_at_ms: i64,
    /// Job completion timestamp in Unix epoch milliseconds, if terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// Bounded inline stdout/stderr summary.
    #[serde(default)]
    pub bounded_output: String,
    /// Optional path to full spilled output artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<PathBuf>,
}

/// Callback invoked whenever a job reaches a terminal state (e.g. to resolve `waiting_on`).
pub type JobCompletionCallback = Arc<dyn Fn(&JobRecord) + Send + Sync>;

/// Runtime bounds for [`JobManager`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobConfig {
    /// Maximum concurrently running jobs permitted per session.
    pub max_concurrent_per_session: usize,
    /// Default timeout in milliseconds when the caller omits `timeout_ms`.
    pub default_timeout_ms: u64,
    /// Hard upper bound on any job timeout in milliseconds.
    pub max_timeout_ms: u64,
    /// Maximum inline output bytes retained in [`JobRecord::bounded_output`].
    pub max_inline_output_bytes: usize,
    /// Optional directory where oversized job output is spilled as an artifact file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_dir: Option<PathBuf>,
}

impl Default for JobConfig {
    fn default() -> Self {
        Self {
            max_concurrent_per_session: 4,
            default_timeout_ms: 120_000,
            max_timeout_ms: 600_000,
            max_inline_output_bytes: 4_096,
            artifact_dir: None,
        }
    }
}

struct ManagedJob {
    record: JobRecord,
    cancel: CancellationToken,
    done: Arc<Notify>,
}

#[derive(Clone)]
struct JobPersistence {
    store: Arc<dyn StateStore>,
    namespace: String,
    key: String,
    latest_seq: Arc<AtomicU64>,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for JobPersistence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobPersistence")
            .field("namespace", &self.namespace)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

fn persist_jobs_snapshot(
    jobs: &Arc<Mutex<BTreeMap<JobId, ManagedJob>>>,
    persistence: &Arc<Mutex<Option<JobPersistence>>>,
) {
    let persistence = persistence
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(persistence) = persistence else {
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let seq = persistence.latest_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let records: Vec<JobRecord> = {
        let guard = jobs.lock().unwrap_or_else(PoisonError::into_inner);
        guard.values().map(|entry| entry.record.clone()).collect()
    };
    let Ok(json) = serde_json::to_string(&records) else {
        return;
    };
    handle.spawn(async move {
        let _write_guard = persistence.write_lock.lock().await;
        if persistence.latest_seq.load(Ordering::SeqCst) != seq {
            return;
        }
        let _ = persistence
            .store
            .save_runtime_state(&persistence.namespace, &persistence.key, &json)
            .await;
    });
}

struct CompletionContext {
    jobs: Arc<Mutex<BTreeMap<JobId, ManagedJob>>>,
    clock: Arc<dyn Clock>,
    inbox: Option<Arc<SessionInbox>>,
    on_complete: Option<JobCompletionCallback>,
    max_inline: usize,
    artifact_dir: Option<PathBuf>,
    persistence: Arc<Mutex<Option<JobPersistence>>>,
}

impl CompletionContext {
    fn finish(
        &self,
        id: JobId,
        outcome: &(JobStatus, Option<i32>, Option<String>),
        out_bytes: &[u8],
        err_bytes: &[u8],
        done: &Notify,
    ) {
        let combined = combine_streams(out_bytes, err_bytes, outcome.2.as_deref());
        let (bounded_output, artifact_path) =
            bound_and_spill(id, &combined, self.max_inline, self.artifact_dir.as_deref());

        let finished_at_ms = self.clock.now_unix_ms();
        let final_record = {
            let mut guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = guard.get_mut(&id) {
                entry.record.status = outcome.0;
                entry.record.exit_code = outcome.1;
                entry.record.finished_at_ms = Some(finished_at_ms);
                entry.record.bounded_output = bounded_output;
                entry.record.artifact_path = artifact_path;
                Some(entry.record.clone())
            } else {
                None
            }
        };

        persist_jobs_snapshot(&self.jobs, &self.persistence);
        done.notify_waiters();

        if let Some(rec) = final_record {
            let kind = match rec.status {
                JobStatus::Completed => event_kind::JOB_COMPLETED,
                JobStatus::Cancelled => event_kind::JOB_CANCELLED,
                _ => event_kind::JOB_FAILED,
            };
            record_audit(
                kind,
                Some(rec.session_id),
                None,
                None,
                serde_json::json!({
                    "job_id": rec.id,
                    "status": rec.status,
                    "exit_code": rec.exit_code,
                }),
            );
            if let Some(ref cb) = self.on_complete {
                cb(&rec);
            }
            if let Some(ref session_inbox) = self.inbox {
                let msg = ControlMessage::new(
                    ControlSource::Background,
                    ControlPriority::Normal,
                    format!(
                        "Background job {} ({}) finished with status {:?} (exit {:?}).",
                        rec.id, rec.command, rec.status, rec.exit_code
                    ),
                    finished_at_ms,
                )
                .with_dedupe_key(format!("job:done:{}", rec.id));
                session_inbox.enqueue(msg);
            }
        }
    }
}

/// Manages explicit background jobs with process-group cleanup and completion signaling.
pub struct JobManager {
    config: JobConfig,
    clock: Arc<dyn Clock>,
    jobs: Arc<Mutex<BTreeMap<JobId, ManagedJob>>>,
    inbox: Option<Arc<SessionInbox>>,
    on_complete: Option<JobCompletionCallback>,
    persistence: Arc<Mutex<Option<JobPersistence>>>,
}

impl std::fmt::Debug for JobManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobManager")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl JobManager {
    /// Creates a new [`JobManager`] with the given configuration and clock.
    #[must_use]
    pub fn new(config: JobConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            clock,
            jobs: Arc::new(Mutex::new(BTreeMap::new())),
            inbox: None,
            on_complete: None,
            persistence: Arc::new(Mutex::new(None)),
        }
    }

    /// Creates a [`JobManager`] with default configuration and [`SystemClock`].
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(JobConfig::default(), Arc::new(SystemClock))
    }

    /// Attaches a [`SessionInbox`] to receive typed job completion notifications.
    #[must_use]
    pub fn with_inbox(mut self, inbox: Arc<SessionInbox>) -> Self {
        self.inbox = Some(inbox);
        self
    }

    /// Attaches a completion callback (for example, to resolve `WaitCondition::Job` in a plan).
    #[must_use]
    pub fn with_on_complete(mut self, callback: JobCompletionCallback) -> Self {
        self.on_complete = Some(callback);
        self
    }

    /// Enables best-effort persistence of job records in a [`StateStore`].
    #[must_use]
    pub fn with_state_store(
        self,
        store: Arc<dyn StateStore>,
        namespace: impl Into<String>,
        key: impl Into<String>,
    ) -> Self {
        *self
            .persistence
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(JobPersistence {
            store,
            namespace: namespace.into(),
            key: key.into(),
            latest_seq: Arc::new(AtomicU64::new(0)),
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        });
        self
    }

    /// Restores persisted records; non-terminal jobs are marked [`JobStatus::Lost`].
    ///
    /// # Errors
    ///
    /// Returns a storage error when the stored JSON cannot be read or decoded.
    pub async fn restore_from_state_store(&self, now_ms: i64) -> Result<usize, ProtocolError> {
        let persistence = self
            .persistence
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(persistence) = persistence else {
            return Ok(0);
        };
        let Some(raw) = persistence
            .store
            .load_runtime_state(&persistence.namespace, &persistence.key)
            .await?
        else {
            return Ok(0);
        };
        let mut records: Vec<JobRecord> =
            serde_json::from_str(&raw).map_err(|err| ProtocolError::Storage {
                message: format!("invalid persisted job snapshot: {err}"),
            })?;
        let now = self.clock.now_unix_ms().max(now_ms);
        let mut restored = 0usize;
        {
            let mut guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            for mut record in records.drain(..) {
                if !record.status.is_terminal() {
                    record.status = JobStatus::Lost;
                    record.finished_at_ms = Some(now);
                }
                restored += 1;
                let id = record.id;
                guard.insert(
                    id,
                    ManagedJob {
                        record,
                        cancel: CancellationToken::new(),
                        done: Arc::new(Notify::new()),
                    },
                );
            }
        }
        persist_jobs_snapshot(&self.jobs, &self.persistence);
        Ok(restored)
    }

    /// Persists the current job-record snapshot immediately.
    ///
    /// # Errors
    ///
    /// Returns a serialization or storage error when the snapshot cannot be written.
    pub async fn flush_persistence(&self) -> Result<(), ProtocolError> {
        let persistence = self
            .persistence
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(persistence) = persistence else {
            return Ok(());
        };
        let _write_guard = persistence.write_lock.lock().await;
        let _ = persistence.latest_seq.fetch_add(1, Ordering::SeqCst);
        let records: Vec<JobRecord> = {
            let guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            guard.values().map(|entry| entry.record.clone()).collect()
        };
        let json = serde_json::to_string(&records).map_err(|err| ProtocolError::Storage {
            message: format!("failed to serialize job snapshot: {err}"),
        })?;
        persistence
            .store
            .save_runtime_state(&persistence.namespace, &persistence.key, &json)
            .await
    }

    /// Starts a new background job with direct argv execution (no shell).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Tool`] if `command` is empty, the per-session concurrency limit
    /// is exceeded, or spawning the process fails.
    pub fn start(
        &self,
        session_id: SessionId,
        command: String,
        args: Vec<String>,
        cwd: PathBuf,
        timeout_ms: Option<u64>,
        session_cancel: &CancellationToken,
    ) -> Result<JobRecord, ProtocolError> {
        self.validate_new_job(session_id, &command)?;

        let effective_timeout_ms = timeout_ms
            .unwrap_or(self.config.default_timeout_ms)
            .clamp(100, self.config.max_timeout_ms.max(100));

        let mut cmd = Self::build_job_command(&command, &args, &cwd);

        let id = JobId::new();
        let started_at_ms = self.clock.now_unix_ms();
        let job_cancel = session_cancel.child_token();
        let done = Arc::new(Notify::new());

        let mut child = cmd.spawn().map_err(|err| ProtocolError::Tool {
            tool: "job_start".into(),
            call_id: None,
            message: format!("failed to spawn `{command}`: {err}"),
        })?;

        let stdout = child.stdout().take();
        let stderr = child.stderr().take();

        let record = JobRecord {
            id,
            session_id,
            command,
            args,
            cwd,
            status: JobStatus::Running,
            exit_code: None,
            started_at_ms,
            finished_at_ms: None,
            bounded_output: String::new(),
            artifact_path: None,
        };

        {
            let mut guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            guard.insert(
                id,
                ManagedJob {
                    record: record.clone(),
                    cancel: job_cancel.clone(),
                    done: Arc::clone(&done),
                },
            );
        }
        persist_jobs_snapshot(&self.jobs, &self.persistence);

        record_audit(
            event_kind::JOB_STARTED,
            Some(session_id),
            None,
            None,
            serde_json::json!({ "job_id": id, "command": record.command }),
        );

        let completion = CompletionContext {
            jobs: Arc::clone(&self.jobs),
            clock: Arc::clone(&self.clock),
            inbox: self.inbox.clone(),
            on_complete: self.on_complete.clone(),
            max_inline: self.config.max_inline_output_bytes.max(128),
            artifact_dir: self.config.artifact_dir.clone(),
            persistence: Arc::clone(&self.persistence),
        };
        let max_inline = completion.max_inline;

        tokio::spawn(async move {
            let stdout_task = tokio::spawn(read_stream_capped(stdout, max_inline * 8));
            let stderr_task = tokio::spawn(read_stream_capped(stderr, max_inline * 8));

            let outcome = tokio::select! {
                res = Box::into_pin(child.wait()) => {
                    match res {
                        Ok(status) => {
                            let code = status.code();
                            if status.success() {
                                (JobStatus::Completed, code, None)
                            } else {
                                (JobStatus::Failed, code, None)
                            }
                        }
                        Err(err) => (JobStatus::Failed, None, Some(format!("wait error: {err}"))),
                    }
                }
                () = job_cancel.cancelled() => {
                    let _ = Box::into_pin(child.kill()).await;
                    let _ = Box::into_pin(child.wait()).await;
                    (JobStatus::Cancelled, None, Some("job cancelled".into()))
                }
                () = tokio::time::sleep(Duration::from_millis(effective_timeout_ms)) => {
                    let _ = Box::into_pin(child.kill()).await;
                    let _ = Box::into_pin(child.wait()).await;
                    (
                        JobStatus::Failed,
                        None,
                        Some(format!("job timed out after {effective_timeout_ms}ms")),
                    )
                }
            };

            let out_bytes = stdout_task.await.unwrap_or_default();
            let err_bytes = stderr_task.await.unwrap_or_default();
            completion.finish(id, &outcome, &out_bytes, &err_bytes, &done);
        });

        Ok(record)
    }

    fn build_job_command(command: &str, args: &[String], cwd: &Path) -> TokioCommandWrap {
        let mut process = tokio::process::Command::new(command);
        process
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut cmd: TokioCommandWrap = process.into();
        #[cfg(unix)]
        cmd.wrap(ProcessGroup::leader());
        #[cfg(windows)]
        cmd.wrap(JobObject);
        cmd.wrap(KillOnDrop);
        cmd
    }

    fn validate_new_job(&self, session_id: SessionId, command: &str) -> Result<(), ProtocolError> {
        if command.trim().is_empty() {
            return Err(ProtocolError::Tool {
                tool: "job_start".into(),
                call_id: None,
                message: "command must not be empty".into(),
            });
        }
        let guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let active = guard
            .values()
            .filter(|m| m.record.session_id == session_id && !m.record.status.is_terminal())
            .count();
        let limit = self.config.max_concurrent_per_session.max(1);
        if active >= limit {
            return Err(ProtocolError::Tool {
                tool: "job_start".into(),
                call_id: None,
                message: format!(
                    "session already has {active} active background jobs (limit {limit})"
                ),
            });
        }
        Ok(())
    }

    /// Returns the current snapshot of a job by identifier.
    #[must_use]
    pub fn status(&self, id: &JobId) -> Option<JobRecord> {
        let guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        guard.get(id).map(|m| m.record.clone())
    }

    /// Lists all jobs, optionally filtered to a single session.
    #[must_use]
    pub fn list(&self, session_id: Option<SessionId>) -> Vec<JobRecord> {
        let guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .values()
            .filter(|m| session_id.is_none_or(|sid| m.record.session_id == sid))
            .map(|m| m.record.clone())
            .collect()
    }

    /// Waits for a job to reach a terminal state, up to `timeout_ms`.
    pub async fn wait(&self, id: &JobId, timeout_ms: u64) -> Option<JobRecord> {
        let done = {
            let guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = guard.get(id)?;
            if entry.record.status.is_terminal() {
                return Some(entry.record.clone());
            }
            Arc::clone(&entry.done)
        };
        let clamped = timeout_ms.clamp(50, self.config.max_timeout_ms.max(50));
        let _ = tokio::time::timeout(Duration::from_millis(clamped), done.notified()).await;
        self.status(id)
    }

    /// Cancels a running job and its process group.
    #[must_use]
    pub fn cancel(&self, id: &JobId) -> Option<JobRecord> {
        let guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = guard.get(id)?;
        entry.cancel.cancel();
        Some(entry.record.clone())
    }

    /// Marks all non-terminal jobs as [`JobStatus::Lost`] (used during process restart recovery).
    #[must_use]
    pub fn mark_running_as_lost(&self) -> usize {
        let now = self.clock.now_unix_ms();
        let count = {
            let mut guard = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            let mut count = 0usize;
            for entry in guard.values_mut() {
                if !entry.record.status.is_terminal() {
                    entry.record.status = JobStatus::Lost;
                    entry.record.finished_at_ms = Some(now);
                    entry.cancel.cancel();
                    entry.done.notify_waiters();
                    count += 1;
                }
            }
            count
        };
        if count > 0 {
            persist_jobs_snapshot(&self.jobs, &self.persistence);
        }
        count
    }
}

async fn read_stream_capped<R>(stream: Option<R>, cap: usize) -> Vec<u8>
where
    R: AsyncRead + Unpin,
{
    let Some(mut reader) = stream else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < cap {
                    let remain = cap - out.len();
                    out.extend_from_slice(&buf[..n.min(remain)]);
                }
            }
        }
    }
    out
}

fn combine_streams(stdout: &[u8], stderr: &[u8], note: Option<&str>) -> String {
    let mut out = String::new();
    let s_out = String::from_utf8_lossy(stdout);
    let s_err = String::from_utf8_lossy(stderr);
    if !s_out.is_empty() {
        out.push_str(&s_out);
    }
    if !s_err.is_empty() {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("[stderr]\n");
        out.push_str(&s_err);
    }
    if let Some(n) = note {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(n);
    }
    out
}

fn bound_and_spill(
    id: JobId,
    combined: &str,
    max_inline: usize,
    artifact_dir: Option<&std::path::Path>,
) -> (String, Option<PathBuf>) {
    if combined.len() <= max_inline {
        return (combined.to_owned(), None);
    }
    let artifact_path = artifact_dir.and_then(|dir| {
        std::fs::create_dir_all(dir).ok()?;
        let path = dir.join(format!("job-{id}.log"));
        std::fs::write(&path, combined).ok()?;
        Some(path)
    });
    let mut end = max_inline.min(combined.len());
    while end > 0 && !combined.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = combined[..end].to_owned();
    bounded.push_str("\n...[output truncated]");
    (bounded, artifact_path)
}

/// Returns the full set of explicit background job tools wired to `manager`.
#[must_use]
pub fn job_tools(manager: Arc<JobManager>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(JobStartTool::new(Arc::clone(&manager))),
        Arc::new(JobStatusTool::new(Arc::clone(&manager))),
        Arc::new(JobListTool::new(Arc::clone(&manager))),
        Arc::new(JobWaitTool::new(Arc::clone(&manager))),
        Arc::new(JobCancelTool::new(manager)),
    ]
}

fn parse_job_id(args: &serde_json::Value) -> Result<JobId, String> {
    let raw = args
        .get("job_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "missing required string field `job_id`".to_owned())?;
    raw.parse::<JobId>()
        .map_err(|err| format!("invalid job_id `{raw}`: {err}"))
}

fn ok_json<T: Serialize>(value: &T) -> ToolOutput {
    match serde_json::to_string_pretty(value) {
        Ok(s) => ToolOutput::ok(s),
        Err(err) => ToolOutput::error(format!("failed to serialize job output: {err}")),
    }
}

/// Tool starting a bounded background job (`job_start`).
pub struct JobStartTool {
    manager: Arc<JobManager>,
}

impl JobStartTool {
    /// Creates a new `job_start` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobStartTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_start".into(),
            description:
                "Start a bounded non-interactive background job with direct argv execution.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Executable name or path." },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "cwd": { "type": "string", "description": "Optional relative working directory." },
                    "timeout_ms": { "type": "integer", "minimum": 100 }
                },
                "required": ["command"]
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::Idempotent
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let Some(command) = call
                .arguments
                .get("command")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
            else {
                return Ok(ToolOutput::error("missing required string field `command`"));
            };
            let args = call
                .arguments
                .get("args")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let cwd = match call
                .arguments
                .get("cwd")
                .and_then(serde_json::Value::as_str)
            {
                Some(rel) => match ctx.workspace.resolve_path(std::path::Path::new(rel)) {
                    Ok(p) => p,
                    Err(err) => return Ok(ToolOutput::error(err.to_string())),
                },
                None => ctx.workspace.root().to_path_buf(),
            };
            let timeout_ms = call
                .arguments
                .get("timeout_ms")
                .and_then(serde_json::Value::as_u64);
            match self
                .manager
                .start(call.session_id, command, args, cwd, timeout_ms, &ctx.cancel)
            {
                Ok(rec) => Ok(ok_json(&rec)),
                Err(err) => Ok(ToolOutput::error(err.to_string())),
            }
        })
    }
}

/// Tool querying a background job's current status (`job_status`).
pub struct JobStatusTool {
    manager: Arc<JobManager>,
}

impl JobStatusTool {
    /// Creates a new `job_status` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobStatusTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_status".into(),
            description: "Inspect the status and bounded output of a background job.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "job_id": { "type": "string" } },
                "required": ["job_id"]
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let id = match parse_job_id(&call.arguments) {
                Ok(id) => id,
                Err(msg) => return Ok(ToolOutput::error(msg)),
            };
            match self.manager.status(&id) {
                Some(rec) => {
                    let mut out = ok_json(&rec);
                    out.artifact_path = rec.artifact_path;
                    Ok(out)
                }
                None => Ok(ToolOutput::error(format!("job `{id}` not found"))),
            }
        })
    }
}

/// Tool listing background jobs in the current session (`job_list`).
pub struct JobListTool {
    manager: Arc<JobManager>,
}

impl JobListTool {
    /// Creates a new `job_list` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_list".into(),
            description: "List background jobs for the current session.".into(),
            input_schema: serde_json::json!({ "type": "object", "properties": {} }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let records = self.manager.list(Some(call.session_id));
            Ok(ok_json(&records))
        })
    }
}

/// Tool waiting up to `timeout_ms` for a background job to finish (`job_wait`).
pub struct JobWaitTool {
    manager: Arc<JobManager>,
}

impl JobWaitTool {
    /// Creates a new `job_wait` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobWaitTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_wait".into(),
            description: "Wait up to timeout_ms for a background job to reach a terminal state."
                .into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" },
                    "timeout_ms": { "type": "integer", "minimum": 50 }
                },
                "required": ["job_id"]
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let id = match parse_job_id(&call.arguments) {
                Ok(id) => id,
                Err(msg) => return Ok(ToolOutput::error(msg)),
            };
            let timeout_ms = call
                .arguments
                .get("timeout_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(5_000);
            match self.manager.wait(&id, timeout_ms).await {
                Some(rec) => {
                    let mut out = ok_json(&rec);
                    out.artifact_path = rec.artifact_path;
                    Ok(out)
                }
                None => Ok(ToolOutput::error(format!("job `{id}` not found"))),
            }
        })
    }
}

/// Tool cancelling a running background job (`job_cancel`).
pub struct JobCancelTool {
    manager: Arc<JobManager>,
}

impl JobCancelTool {
    /// Creates a new `job_cancel` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobCancelTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_cancel".into(),
            description: "Cancel a running background job and clean up its process group.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "job_id": { "type": "string" } },
                "required": ["job_id"]
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::Idempotent
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let id = match parse_job_id(&call.arguments) {
                Ok(id) => id,
                Err(msg) => return Ok(ToolOutput::error(msg)),
            };
            match self.manager.cancel(&id) {
                Some(rec) => Ok(ok_json(&rec)),
                None => Ok(ToolOutput::error(format!("job `{id}` not found"))),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use harness_protocol::SessionMeta;

    use super::*;

    #[derive(Default)]
    struct MemoryStateStore {
        values: Mutex<HashMap<(String, String), String>>,
    }

    impl StateStore for MemoryStateStore {
        fn upsert_session<'a>(
            &'a self,
            _meta: &'a SessionMeta,
        ) -> BoxFuture<'a, Result<(), ProtocolError>> {
            Box::pin(async { Ok(()) })
        }

        fn get_session(
            &self,
            _session_id: SessionId,
        ) -> BoxFuture<'_, Result<Option<SessionMeta>, ProtocolError>> {
            Box::pin(async { Ok(None) })
        }

        fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<SessionMeta>, ProtocolError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn load_runtime_state<'a>(
            &'a self,
            namespace: &'a str,
            key: &'a str,
        ) -> BoxFuture<'a, Result<Option<String>, ProtocolError>> {
            let value = self
                .values
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&(namespace.to_owned(), key.to_owned()))
                .cloned();
            Box::pin(async move { Ok(value) })
        }

        fn save_runtime_state<'a>(
            &'a self,
            namespace: &'a str,
            key: &'a str,
            value: &'a str,
        ) -> BoxFuture<'a, Result<(), ProtocolError>> {
            let value = value.to_owned();
            Box::pin(async move {
                self.values
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert((namespace.to_owned(), key.to_owned()), value);
                Ok(())
            })
        }
    }

    fn echo_cmd() -> (String, Vec<String>) {
        #[cfg(windows)]
        {
            ("cmd".into(), vec!["/C".into(), "echo hello-job".into()])
        }
        #[cfg(not(windows))]
        {
            ("echo".into(), vec!["hello-job".into()])
        }
    }

    fn sleep_cmd() -> (String, Vec<String>) {
        #[cfg(windows)]
        {
            (
                "ping".into(),
                vec!["-n".into(), "10".into(), "127.0.0.1".into()],
            )
        }
        #[cfg(not(windows))]
        {
            ("sleep".into(), vec!["10".into()])
        }
    }

    #[tokio::test]
    async fn start_wait_notifies_inbox_and_completion_callback() {
        let inbox = Arc::new(SessionInbox::new(16));
        let callback_hits = Arc::new(AtomicUsize::new(0));
        let hits = Arc::clone(&callback_hits);
        let manager = JobManager::with_defaults()
            .with_inbox(Arc::clone(&inbox))
            .with_on_complete(Arc::new(move |_| {
                hits.fetch_add(1, Ordering::SeqCst);
            }));

        let sid = SessionId::new();
        let (cmd, args) = echo_cmd();
        let rec = manager
            .start(
                sid,
                cmd,
                args,
                std::env::temp_dir(),
                Some(5_000),
                &CancellationToken::new(),
            )
            .expect("start");
        let finished = manager.wait(&rec.id, 5_000).await.expect("wait");
        assert_eq!(finished.status, JobStatus::Completed);
        assert!(finished.bounded_output.contains("hello-job"));
        assert_eq!(callback_hits.load(Ordering::SeqCst), 1);

        let drained = inbox.drain_ready(i64::MAX, 10);
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].source, ControlSource::Background);
    }

    #[tokio::test]
    async fn cancel_and_session_cancel_terminate_running_job() {
        let manager = JobManager::with_defaults();
        let sid = SessionId::new();
        let session_cancel = CancellationToken::new();
        let (cmd, args) = sleep_cmd();
        let rec = manager
            .start(
                sid,
                cmd,
                args,
                std::env::temp_dir(),
                Some(30_000),
                &session_cancel,
            )
            .expect("start");
        session_cancel.cancel();
        let finished = manager.wait(&rec.id, 5_000).await.expect("wait");
        assert_eq!(finished.status, JobStatus::Cancelled);
    }

    #[tokio::test]
    async fn mark_running_as_lost_transitions_active_jobs() {
        let manager = JobManager::with_defaults();
        let sid = SessionId::new();
        let (cmd, args) = sleep_cmd();
        let rec = manager
            .start(
                sid,
                cmd,
                args,
                std::env::temp_dir(),
                Some(30_000),
                &CancellationToken::new(),
            )
            .expect("start");
        let lost = manager.mark_running_as_lost();
        assert_eq!(lost, 1);
        let after = manager.status(&rec.id).expect("status");
        assert_eq!(after.status, JobStatus::Lost);
    }

    #[tokio::test]
    async fn jobs_snapshot_roundtrips_through_state_store() {
        let store = Arc::new(MemoryStateStore::default());
        let manager = JobManager::with_defaults().with_state_store(
            Arc::clone(&store) as Arc<dyn StateStore>,
            "test",
            "jobs",
        );
        let (cmd, args) = echo_cmd();
        let rec = manager
            .start(
                SessionId::new(),
                cmd,
                args,
                std::env::temp_dir(),
                Some(5_000),
                &CancellationToken::new(),
            )
            .expect("start");
        let finished = manager.wait(&rec.id, 5_000).await.expect("wait");
        assert_eq!(finished.status, JobStatus::Completed);
        manager.flush_persistence().await.expect("flush jobs");

        let restored = JobManager::with_defaults().with_state_store(store, "test", "jobs");
        assert_eq!(
            restored
                .restore_from_state_store(i64::MAX)
                .await
                .expect("restore"),
            1
        );
        let record = restored.status(&rec.id).expect("restored status");
        assert_eq!(record.status, JobStatus::Completed);
        assert!(record.bounded_output.contains("hello-job"));
    }
}
