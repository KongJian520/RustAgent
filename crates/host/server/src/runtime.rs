//! Shared workbench server state, per-session runtime handle, and snapshot persistence.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use harness_kernel::{Kernel, ProfileDocument};
use harness_protocol::{now_unix_ms, SessionId, SessionInbox};
use tokio_util::sync::CancellationToken;

use super::driver::ModeRegistry;
use super::event_bus::push_audit;
use super::event_stream::EventStreamHub;
use super::types::{
    ChatMessageRecord, CoreSseEvent, DispatcherTunables, ServerSseEvent, SessionStatus,
    WorkbenchSession,
};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Debounce window for high-frequency streaming deltas before checkpointing `session.json`.
const DELTA_PERSIST_DEBOUNCE: Duration = Duration::from_millis(1500);

/// Consolidated session lookup directory guarded by a single lock so session insertion,
/// removal, and `SessionId` reverse lookup stay consistent.
#[derive(Default)]
pub(crate) struct SessionDirectory {
    sessions: HashMap<String, Arc<SessionRuntime>>,
    by_session_id: HashMap<SessionId, String>,
}

impl SessionDirectory {
    pub(crate) fn from_sessions(sessions: HashMap<String, Arc<SessionRuntime>>) -> Self {
        let by_session_id = sessions
            .iter()
            .map(|(public_id, rt)| (rt.session_id, public_id.clone()))
            .collect();
        Self {
            sessions,
            by_session_id,
        }
    }
}

/// Shared Axum application state across all core HTTP routes.
#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) kernel: Arc<Kernel>,
    pub(crate) profile: Arc<tokio::sync::RwLock<ProfileDocument>>,
    pub(crate) dispatcher_defaults: Arc<RwLock<DispatcherTunables>>,
    pub(crate) state_dir: PathBuf,
    pub(crate) directory: Arc<RwLock<SessionDirectory>>,
    pub(crate) modes: ModeRegistry,
    pub(crate) events: Arc<EventStreamHub>,
    pub(crate) shutdown: CancellationToken,
}

impl AppState {
    pub(crate) fn get_session(&self, public_id: &str) -> Option<Arc<SessionRuntime>> {
        self.directory
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .sessions
            .get(public_id)
            .cloned()
    }

    pub(crate) fn list_snapshots(&self) -> Vec<WorkbenchSession> {
        let dir = self
            .directory
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<WorkbenchSession> =
            dir.sessions.values().map(|rt| rt.read_snapshot()).collect();
        out.sort_by(|a, b| b.id.cmp(&a.id));
        out
    }

    pub(crate) fn insert_session(&self, rt: Arc<SessionRuntime>) {
        let mut dir = self
            .directory
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        dir.by_session_id
            .insert(rt.session_id, rt.public_id.clone());
        dir.sessions.insert(rt.public_id.clone(), rt);
    }

    pub(crate) fn remove_session(&self, public_id: &str) -> Option<Arc<SessionRuntime>> {
        let mut dir = self
            .directory
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let removed = dir.sessions.remove(public_id)?;
        dir.by_session_id.remove(&removed.session_id);
        Some(removed)
    }

    pub(crate) fn resolve_target_session(
        &self,
        session_id: Option<SessionId>,
        parent_session_id: Option<SessionId>,
    ) -> Option<Arc<SessionRuntime>> {
        let dir = self
            .directory
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        for candidate in [session_id, parent_session_id].into_iter().flatten() {
            if let Some(public_id) = dir.by_session_id.get(&candidate)
                && let Some(rt) = dir.sessions.get(public_id)
            {
                return Some(Arc::clone(rt));
            }
        }
        None
    }

    pub(crate) fn resolve_session_by_workspace(
        &self,
        workspace_root: &Path,
    ) -> Option<Arc<SessionRuntime>> {
        let canonical =
            std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        let dir = self
            .directory
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        dir.sessions
            .values()
            .find(|rt| {
                let rt_canon = std::fs::canonicalize(&rt.workspace_dir)
                    .unwrap_or_else(|_| rt.workspace_dir.clone());
                rt_canon == canonical
            })
            .cloned()
    }
}

struct ActiveTaskState {
    cancel: CancellationToken,
    task_handle: Option<tokio::task::JoinHandle<()>>,
    active_scope_cancel: Option<CancellationToken>,
}

impl Default for ActiveTaskState {
    fn default() -> Self {
        Self {
            cancel: CancellationToken::new(),
            task_handle: None,
            active_scope_cancel: None,
        }
    }
}

pub(crate) struct SessionRuntime {
    pub(crate) session_id: SessionId,
    pub(crate) public_id: String,
    pub(crate) session_path: PathBuf,
    pub(crate) workspace_dir: PathBuf,
    snapshot: Arc<RwLock<WorkbenchSession>>,
    pub(crate) inbox: Arc<SessionInbox>,
    events: Arc<EventStreamHub>,
    task_state: RwLock<ActiveTaskState>,
    persist_revision: Arc<AtomicU64>,
    persisted_revision: Arc<AtomicU64>,
    persist_flush_scheduled: Arc<AtomicBool>,
    persist_io_lock: Arc<Mutex<()>>,
}

impl SessionRuntime {
    pub(crate) fn new(
        session_id: SessionId,
        public_id: String,
        session_path: PathBuf,
        workspace_dir: PathBuf,
        snapshot: WorkbenchSession,
        events: Arc<EventStreamHub>,
    ) -> Self {
        Self {
            session_id,
            public_id,
            session_path,
            workspace_dir,
            snapshot: Arc::new(RwLock::new(snapshot)),
            inbox: Arc::new(SessionInbox::default()),
            events,
            task_state: RwLock::new(ActiveTaskState::default()),
            persist_revision: Arc::new(AtomicU64::new(0)),
            persisted_revision: Arc::new(AtomicU64::new(0)),
            persist_flush_scheduled: Arc::new(AtomicBool::new(false)),
            persist_io_lock: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn emit(&self, event: impl Into<ServerSseEvent>) {
        let _ = self.events.publish(event.into());
    }

    pub(crate) fn with_snapshot<R>(&self, f: impl FnOnce(&WorkbenchSession) -> R) -> R {
        let guard = self.snapshot.read().unwrap_or_else(PoisonError::into_inner);
        f(&guard)
    }

    pub(crate) fn read_snapshot(&self) -> WorkbenchSession {
        self.with_snapshot(Clone::clone)
    }

    pub(crate) fn persist_snapshot(path: &Path, snap: &WorkbenchSession) {
        if let Err(err) = write_json_atomic(path, snap) {
            tracing::warn!(
                session_id = %snap.id,
                path = %path.display(),
                error = %err,
                "failed to persist session.json"
            );
        }
    }

    fn bump_persist_revision(&self) -> Option<u64> {
        let mut prev = self.persist_revision.load(Ordering::Acquire);
        loop {
            if prev == u64::MAX {
                return None;
            }
            let next = prev.saturating_add(1);
            match self.persist_revision.compare_exchange_weak(
                prev,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(next),
                Err(observed) => prev = observed,
            }
        }
    }

    fn schedule_persist_parts(
        path: PathBuf,
        rev_counter: Arc<AtomicU64>,
        persisted_counter: Arc<AtomicU64>,
        io_lock: Arc<Mutex<()>>,
        snap: WorkbenchSession,
        rev: u64,
    ) {
        let write_latest = move || {
            let _io = io_lock.lock().unwrap_or_else(PoisonError::into_inner);
            if rev_counter.load(Ordering::Acquire) != rev {
                return;
            }
            Self::persist_snapshot(&path, &snap);
            persisted_counter.store(rev, Ordering::Release);
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            drop(handle.spawn_blocking(write_latest));
        } else {
            write_latest();
        }
    }

    fn schedule_persist(&self, snap: WorkbenchSession, rev: u64) {
        Self::schedule_persist_parts(
            self.session_path.clone(),
            Arc::clone(&self.persist_revision),
            Arc::clone(&self.persisted_revision),
            Arc::clone(&self.persist_io_lock),
            snap,
            rev,
        );
    }

    /// Mutates the in-memory session snapshot and immediately schedules an atomic `session.json`
    /// write. Use for structural/lifecycle transitions (turns, tools, status, inbox).
    pub(crate) fn update_snapshot(&self, f: impl FnOnce(&mut WorkbenchSession)) {
        let (snap, rev) = {
            let mut guard = self
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            f(&mut guard);
            guard.context_pct = estimate_context_pct(&guard);
            guard.updated_at = time_label();
            let Some(next_rev) = self.bump_persist_revision() else {
                return;
            };
            (guard.clone(), next_rev)
        };
        self.schedule_persist(snap, rev);
    }

    /// Mutates the in-memory session snapshot without cloning on every delta, coalescing disk
    /// checkpoints to at most once per [`DELTA_PERSIST_DEBOUNCE`]. Use for streaming token/output
    /// deltas where immediate lifecycle boundaries still call [`Self::update_snapshot`].
    pub(crate) fn update_snapshot_throttled(&self, f: impl FnOnce(&mut WorkbenchSession)) {
        let rev = {
            let mut guard = self
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            f(&mut guard);
            guard.context_pct = estimate_context_pct(&guard);
            guard.updated_at = time_label();
            let Some(next_rev) = self.bump_persist_revision() else {
                return;
            };
            next_rev
        };

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            let snap = self.read_snapshot();
            self.schedule_persist(snap, rev);
            return;
        };

        if self
            .persist_flush_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let snapshot = Arc::clone(&self.snapshot);
        let path = self.session_path.clone();
        let rev_counter = Arc::clone(&self.persist_revision);
        let persisted_counter = Arc::clone(&self.persisted_revision);
        let flush_flag = Arc::clone(&self.persist_flush_scheduled);
        let io_lock = Arc::clone(&self.persist_io_lock);

        handle.spawn(async move {
            tokio::time::sleep(DELTA_PERSIST_DEBOUNCE).await;
            flush_flag.store(false, Ordering::Release);
            let latest_rev = rev_counter.load(Ordering::Acquire);
            if latest_rev == u64::MAX || latest_rev == persisted_counter.load(Ordering::Acquire) {
                return;
            }
            let snap = snapshot
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            Self::schedule_persist_parts(
                path,
                rev_counter,
                persisted_counter,
                io_lock,
                snap,
                latest_rev,
            );
        });
    }

    /// Marks this session as tombstoned so no queued background persistence can recreate its
    /// directory, waits for any in-flight write to finish, and removes `dir`.
    pub(crate) async fn tombstone_and_remove_dir(&self, dir: PathBuf) {
        self.persist_revision.store(u64::MAX, Ordering::Release);
        let io_lock = Arc::clone(&self.persist_io_lock);
        let remove = move || {
            let _io = io_lock.lock().unwrap_or_else(PoisonError::into_inner);
            if dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
        };
        let _ = tokio::task::spawn_blocking(remove).await;
    }

    pub(crate) fn current_cancel(&self) -> CancellationToken {
        self.task_state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .cancel
            .clone()
    }

    pub(crate) fn reset_cancel(&self) -> CancellationToken {
        let next = CancellationToken::new();
        self.task_state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .cancel = next.clone();
        next
    }

    pub(crate) fn set_task_handle(&self, handle: tokio::task::JoinHandle<()>) {
        let mut state = self
            .task_state
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(prev) = state.task_handle.replace(handle) {
            prev.abort();
        }
    }

    pub(crate) fn clear_task_handle(&self) {
        let mut state = self
            .task_state
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let _ = state.task_handle.take();
        let _ = state.active_scope_cancel.take();
    }

    pub(crate) fn set_scope_cancel(&self, token: CancellationToken) {
        self.task_state
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .active_scope_cancel = Some(token);
    }

    pub(crate) fn abort_active_task(&self) -> bool {
        let (cancel, scope_cancel, handle) = {
            let mut state = self
                .task_state
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            (
                state.cancel.clone(),
                state.active_scope_cancel.take(),
                state.task_handle.take(),
            )
        };
        cancel.cancel();
        if let Some(scope_cancel) = scope_cancel {
            scope_cancel.cancel();
        }
        if let Some(handle) = handle {
            let was_running = !handle.is_finished();
            handle.abort();
            return was_running;
        }
        false
    }
}

/// Atomically writes a JSON-serialized value to `path` using a sibling temp file and rename.
pub(crate) fn write_json_atomic<T: serde::Serialize>(
    path: &Path,
    value: &T,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(value)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));
    if let Err(err) = std::fs::write(&tmp_path, json) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn time_label() -> String {
    let secs = (now_unix_ms() / 1000).rem_euclid(86_400);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub(crate) fn estimate_context_pct(sess: &WorkbenchSession) -> u8 {
    let msg_chars: usize = sess
        .messages
        .iter()
        .map(|m| {
            m.text.len()
                + m.reasoning.as_ref().map_or(0, String::len)
                + m.tools
                    .iter()
                    .map(|t| {
                        t.summary.len()
                            + t.args_json.as_ref().map_or(0, String::len)
                            + t.output.as_ref().map_or(0, String::len)
                    })
                    .sum::<usize>()
        })
        .sum();
    let board_chars: usize = sess
        .board
        .facts
        .iter()
        .map(|f| f.key.len() + f.val.len())
        .sum();
    let total_chars = msg_chars + board_chars;
    if total_chars == 0 {
        return 0;
    }
    let approx_tokens = total_chars / 4;
    let pct = ((approx_tokens * 100) / 128_000).max(1);
    u8::try_from(pct.min(100)).unwrap_or(100)
}

pub(crate) fn load_dispatcher_tunables(
    state_dir: &Path,
    default_tunables: DispatcherTunables,
) -> DispatcherTunables {
    let path = state_dir.join("topology.json");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DispatcherTunables>(&raw).ok())
        .unwrap_or(default_tunables)
}

pub(crate) fn save_dispatcher_tunables(state_dir: &Path, tunables: &DispatcherTunables) {
    let path = state_dir.join("topology.json");
    if let Err(err) = write_json_atomic(&path, tunables) {
        tracing::warn!(path = %path.display(), error = %err, "failed to persist topology.json");
    }
}

pub(crate) fn finish_with_error(rt: &SessionRuntime, message: &str) {
    tracing::error!(session_id = %rt.public_id, error = %message, "session execution failed");
    let msg_id = format!("err-{}", now_unix_ms());
    rt.update_snapshot(|s| {
        s.status = SessionStatus::Error;
        s.messages.push(ChatMessageRecord::assistant_text(
            msg_id.clone(),
            Some("错误".to_owned()),
            format!("执行失败：{message}"),
        ));
    });
    rt.emit(CoreSseEvent::TokenDelta {
        session_id: rt.public_id.clone(),
        message_id: msg_id,
        delta: format!("执行失败：{message}"),
        channel: "text",
    });
    rt.emit(CoreSseEvent::SessionStatus {
        session_id: rt.public_id.clone(),
        status: SessionStatus::Error,
    });
    push_audit(rt, "SessionError", message.to_owned());
}

pub(crate) fn load_persisted_sessions(
    state_dir: &Path,
    modes: &ModeRegistry,
    events: &Arc<EventStreamHub>,
) -> HashMap<String, Arc<SessionRuntime>> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(state_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let session_path = dir.join("session.json");
        let Ok(raw) = std::fs::read_to_string(&session_path) else {
            continue;
        };
        let Ok(mut snap) = serde_json::from_str::<WorkbenchSession>(&raw) else {
            continue;
        };
        if snap.status == SessionStatus::Running {
            snap.status = SessionStatus::Paused;
        }
        if let Some(driver) = modes.get(snap.mode.as_driver_id()) {
            driver.on_restore(&mut snap, &dir);
        }
        snap.context_pct = estimate_context_pct(&snap);
        let public_id = snap.id.clone();
        let restored_session_id = snap
            .kernel_session_id
            .or_else(|| public_id.parse::<SessionId>().ok())
            .unwrap_or_else(SessionId::new);
        snap.kernel_session_id = Some(restored_session_id);
        let workspace_dir = dir.join("workspace");
        let _ = std::fs::create_dir_all(&workspace_dir);
        out.insert(
            public_id.clone(),
            Arc::new(SessionRuntime::new(
                restored_session_id,
                public_id,
                session_path,
                workspace_dir,
                snap,
                Arc::clone(events),
            )),
        );
    }
    out
}
