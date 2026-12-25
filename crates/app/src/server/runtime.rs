//! Shared workbench server state, per-session runtime handle, and snapshot persistence.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use harness_kernel::{Kernel, ProfileDocument};
use harness_protocol::{SessionId, SessionInbox, now_unix_ms};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::driver::ModeRegistry;
use super::event_bus::push_audit;
use super::types::{
    ChatMessageRecord, DispatcherTunables, MessagePartRecord, ServerSseEvent, SessionStatus,
    WorkbenchSession,
};

/// Shared Axum application state across all HTTP routes and mode drivers.
#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) kernel: Arc<Kernel>,
    pub(crate) profile: Arc<tokio::sync::RwLock<ProfileDocument>>,
    pub(crate) dispatcher_defaults: Arc<RwLock<DispatcherTunables>>,
    pub(crate) state_dir: PathBuf,
    pub(crate) sessions: Arc<RwLock<HashMap<String, Arc<SessionRuntime>>>>,
    pub(crate) by_session_id: Arc<RwLock<HashMap<SessionId, String>>>,
    pub(crate) active_solve_session: Arc<RwLock<Option<String>>>,
    pub(crate) modes: ModeRegistry,
}

pub(crate) struct SessionRuntime {
    pub(crate) session_id: SessionId,
    pub(crate) public_id: String,
    pub(crate) board_path: PathBuf,
    pub(crate) session_path: PathBuf,
    pub(crate) workspace_dir: PathBuf,
    pub(crate) snapshot: RwLock<WorkbenchSession>,
    pub(crate) inbox: Arc<SessionInbox>,
    pub(crate) tx: broadcast::Sender<ServerSseEvent>,
    pub(crate) cancel: RwLock<CancellationToken>,
    pub(crate) task_handle: RwLock<Option<tokio::task::JoinHandle<()>>>,
    pub(crate) active_scope_cancel: RwLock<Option<CancellationToken>>,
}

impl SessionRuntime {
    pub(crate) fn emit(&self, event: ServerSseEvent) {
        let _ = self.tx.send(event);
    }

    pub(crate) fn read_snapshot(&self) -> WorkbenchSession {
        self.snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn persist_snapshot_locked(path: &PathBuf, snap: &WorkbenchSession) {
        if let Some(parent) = path.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            tracing::warn!(path = %parent.display(), error = %err, "failed to create session directory");
            return;
        }
        match serde_json::to_string_pretty(snap) {
            Ok(json) => {
                if let Err(err) = std::fs::write(path, json) {
                    tracing::warn!(path = %path.display(), error = %err, "failed to persist session.json");
                }
            }
            Err(err) => {
                tracing::warn!(session_id = %snap.id, error = %err, "failed to serialize session snapshot");
            }
        }
    }

    pub(crate) fn update_snapshot(&self, f: impl FnOnce(&mut WorkbenchSession)) {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard);
        guard.context_pct = estimate_context_pct(&guard);
        guard.updated_at = time_label();
        Self::persist_snapshot_locked(&self.session_path, &guard);
    }

    pub(crate) fn current_cancel(&self) -> CancellationToken {
        self.cancel
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn reset_cancel(&self) -> CancellationToken {
        let next = CancellationToken::new();
        *self
            .cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
        next
    }

    pub(crate) fn set_task_handle(&self, handle: tokio::task::JoinHandle<()>) {
        let mut guard = self
            .task_handle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = guard.replace(handle) {
            prev.abort();
        }
    }

    pub(crate) fn clear_task_handle(&self) {
        let _ = self
            .task_handle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let _ = self
            .active_scope_cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    pub(crate) fn set_scope_cancel(&self, token: CancellationToken) {
        *self
            .active_scope_cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(token);
    }

    pub(crate) fn abort_active_task(&self) -> bool {
        self.current_cancel().cancel();
        if let Some(scope_cancel) = self
            .active_scope_cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            scope_cancel.cancel();
        }
        if let Some(handle) = self
            .task_handle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let was_running = !handle.is_finished();
            handle.abort();
            return was_running;
        }
        false
    }
}

pub(crate) fn clear_active_solve_session(state: &AppState, session_id: &str) {
    let mut active = state
        .active_solve_session
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if active.as_deref() == Some(session_id) {
        *active = None;
    }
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


pub(crate) fn load_dispatcher_tunables(state_dir: &PathBuf) -> DispatcherTunables {
    let path = state_dir.join("topology.json");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DispatcherTunables>(&raw).ok())
        .unwrap_or_default()
}

pub(crate) fn save_dispatcher_tunables(state_dir: &PathBuf, tunables: &DispatcherTunables) {
    let _ = std::fs::create_dir_all(state_dir);
    if let Ok(raw) = serde_json::to_string_pretty(tunables) {
        let _ = std::fs::write(state_dir.join("topology.json"), raw);
    }
}

/// Builds the Axum [`Router`] for the workbench HTTP + SSE API and optional static UI assets.

pub(crate) fn finish_with_error(rt: &SessionRuntime, message: &str) {
    tracing::error!(session_id = %rt.public_id, error = %message, "session execution failed");
    let msg_id = format!("err-{}", now_unix_ms());
    rt.update_snapshot(|s| {
        s.status = SessionStatus::Error;
        s.messages.push(ChatMessageRecord {
            id: msg_id.clone(),
            role: "assistant".to_owned(),
            tag: Some("错误".to_owned()),
            text: format!("执行失败：{message}"),
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts: vec![MessagePartRecord::Text {
                text: format!("执行失败：{message}"),
            }],
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        });
    });
    rt.emit(ServerSseEvent::TokenDelta {
        session_id: rt.public_id.clone(),
        message_id: msg_id,
        delta: format!("执行失败：{message}"),
        channel: "text",
    });
    rt.emit(ServerSseEvent::SessionStatus {
        session_id: rt.public_id.clone(),
        status: SessionStatus::Error,
    });
    push_audit(rt, "SessionError", message.to_owned());
}


pub(crate) fn load_persisted_sessions(
    state_dir: &PathBuf,
    modes: &ModeRegistry,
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
        let board_path = dir.join("board.json");
        if let Some(driver) = modes.get(snap.mode.as_driver_id()) {
            driver.on_restore(&mut snap, &dir);
        }
        snap.context_pct = estimate_context_pct(&snap);
        let public_id = snap.id.clone();
        let workspace_dir = dir.join("workspace");
        let _ = std::fs::create_dir_all(&workspace_dir);
        let (tx, _rx) = broadcast::channel(256);
        out.insert(
            public_id.clone(),
            Arc::new(SessionRuntime {
                session_id: SessionId::new(),
                public_id,
                board_path,
                session_path,
                workspace_dir,
                snapshot: RwLock::new(snap),
                inbox: Arc::new(SessionInbox::default()),
                tx,
                cancel: RwLock::new(CancellationToken::new()),
                task_handle: RwLock::new(None),
                active_scope_cancel: RwLock::new(None),
            }),
        );
    }
    out
}
