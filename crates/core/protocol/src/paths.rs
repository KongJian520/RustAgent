//! Canonical path layout separating host control-plane state from the agent workspace.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Resolved runtime paths injected into the root [`harness_kernel::Scope`].
///
/// Keeping `state_dir` outside `workspace_root` prevents agent filesystem/shell tools from
/// reading host credentials, persisted profile overlays, or server session state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessPaths {
    /// Root directory visible to agent workspace tools.
    pub workspace_root: PathBuf,
    /// Host control-plane directory storing credentials, `profile.patch.toml`, and session state.
    pub state_dir: PathBuf,
    /// Agent-visible directory for programmatic workbench scripts and `harness_host.py`.
    pub scripts_dir: PathBuf,
}

impl HarnessPaths {
    /// Resolves the default host control-plane state directory outside the workspace.
    ///
    /// Precedence:
    /// 1. `AI_HARNESS_STATE_DIR` (when non-empty)
    /// 2. `$XDG_DATA_HOME/ai-harness` (when non-empty)
    /// 3. `$HOME/.ai-harness/state` (when non-empty)
    /// 4. `.harness-state` fallback when no environment directory is available.
    #[must_use]
    pub fn resolve_default_state_dir() -> PathBuf {
        if let Some(dir) = non_empty_env_path("AI_HARNESS_STATE_DIR") {
            return dir;
        }
        if let Some(xdg) = non_empty_env_path("XDG_DATA_HOME") {
            return xdg.join("ai-harness");
        }
        if let Some(home) = non_empty_env_path("HOME") {
            return home.join(".ai-harness").join("state");
        }
        PathBuf::from(".harness-state")
    }

    /// Builds [`HarnessPaths`] for the given workspace root and optional explicit state directory.
    #[must_use]
    pub fn default_for_workspace(
        workspace_root: PathBuf,
        state_dir_override: Option<PathBuf>,
    ) -> Self {
        let state_dir = state_dir_override.unwrap_or_else(Self::resolve_default_state_dir);
        let scripts_dir = workspace_root.join(".harness").join("workbench-scripts");
        Self {
            workspace_root,
            state_dir,
            scripts_dir,
        }
    }

    /// Path to the write-only local credential store inside `state_dir`.
    #[must_use]
    pub fn credentials_path(&self) -> PathBuf {
        self.state_dir.join(".credentials.toml")
    }

    /// Path to the persisted runtime profile patch overlay inside `state_dir`.
    #[must_use]
    pub fn profile_patch_path(&self) -> PathBuf {
        self.state_dir.join("profile.patch.toml")
    }

    /// Path to the append-only built-in JSONL audit log (`AI_HARNESS_AUDIT_LOG` override or `state_dir`).
    #[must_use]
    pub fn audit_log_path(&self) -> PathBuf {
        non_empty_env_path("AI_HARNESS_AUDIT_LOG")
            .unwrap_or_else(|| self.state_dir.join("audit.jsonl"))
    }

    /// Directory storing append-only JSONL session event logs inside `state_dir`.
    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.state_dir.join("sessions")
    }

    /// Path to the SQLite runtime state database inside `state_dir`.
    #[must_use]
    pub fn state_db_path(&self) -> PathBuf {
        self.state_dir.join("state.db")
    }

    /// Path to the optional SQLite effect journal inside `state_dir`.
    #[must_use]
    pub fn effect_journal_path(&self) -> PathBuf {
        self.state_dir.join("effect-journal.sqlite")
    }
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).and_then(|val| (!val.is_empty()).then(|| PathBuf::from(val)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_for_workspace_separates_scripts_from_state_dir() {
        let paths = HarnessPaths::default_for_workspace(
            PathBuf::from("/tmp/ws"),
            Some(PathBuf::from("/tmp/host-state")),
        );
        assert_eq!(paths.workspace_root, PathBuf::from("/tmp/ws"));
        assert_eq!(paths.state_dir, PathBuf::from("/tmp/host-state"));
        assert_eq!(
            paths.scripts_dir,
            PathBuf::from("/tmp/ws/.harness/workbench-scripts")
        );
        assert_eq!(
            paths.credentials_path(),
            PathBuf::from("/tmp/host-state/.credentials.toml")
        );
        assert_eq!(
            paths.profile_patch_path(),
            PathBuf::from("/tmp/host-state/profile.patch.toml")
        );
        assert!(!paths.state_dir.starts_with(&paths.workspace_root));
        assert!(paths.scripts_dir.starts_with(&paths.workspace_root));
    }
}
