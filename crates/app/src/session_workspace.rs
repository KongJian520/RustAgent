//! Per-session managed workspace directory provisioning and lifecycle helpers.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_core::{SessionId, WorkspaceError, WorkspaceRoot};
use tempfile::TempDir;
use tracing::warn;

const WORKSPACE_LEAF: &str = "workspace";

/// Manages per-session default workspace directories and custom path expansion.
#[derive(Clone, Debug)]
pub struct SessionWorkspaces {
    base_dir: PathBuf,
    // Keeps temporary directories alive for in-memory test states until dropped.
    _temp_guard: Option<Arc<TempDir>>,
}

/// Outcome of provisioning a session's default managed workspace directory.
#[derive(Debug)]
pub struct ProvisionedWorkspace {
    path: PathBuf,
    created: bool,
}

impl ProvisionedWorkspace {
    /// Returns the canonical path of the provisioned workspace directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Consumes the handle and returns the canonical workspace directory path.
    #[must_use]
    pub fn into_path(self) -> PathBuf {
        self.path
    }

    /// Removes the newly created empty directory if session persistence failed.
    ///
    /// Uses non-recursive `remove_dir` so pre-existing directories or files are
    /// never deleted on rollback.
    pub fn rollback(&self, workspaces: &SessionWorkspaces, session_id: &SessionId) {
        if !self.created {
            return;
        }
        let session_dir = workspaces.session_dir(session_id);
        let workspace_dir = session_dir.join(WORKSPACE_LEAF);
        let _ = fs::remove_dir(&workspace_dir);
        let _ = fs::remove_dir(&session_dir);
    }
}

impl SessionWorkspaces {
    /// Creates a workspace manager rooted at `base_dir`.
    #[must_use]
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
            _temp_guard: None,
        }
    }

    /// Creates an isolated ephemeral workspace manager for in-memory or test
    /// states.
    #[must_use]
    pub fn ephemeral() -> Self {
        match tempfile::tempdir() {
            Ok(dir) => Self {
                base_dir: dir.path().to_path_buf(),
                _temp_guard: Some(Arc::new(dir)),
            },
            Err(_) => Self {
                base_dir: std::env::temp_dir().join("ai-harness-session-workspaces"),
                _temp_guard: None,
            },
        }
    }

    /// Returns the configured base directory for managed session workspaces.
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Resolves a user-supplied custom workspace path, expanding a leading `~`
    /// to the current user's home directory before canonicalizing.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError`] when the path does not exist, is not a
    /// directory, or cannot be canonicalized.
    pub fn resolve_custom(raw: &str) -> Result<PathBuf, WorkspaceError> {
        let expanded = Self::expand_user_path(raw);
        WorkspaceRoot::resolve(&expanded).map(WorkspaceRoot::into_path)
    }

    /// Creates (if absent) and canonicalizes the managed empty workspace folder
    /// `<base_dir>/<session_id>/workspace`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the directory cannot be created, canonicalized,
    /// or fails containment verification under `base_dir`.
    pub fn provision_default(
        &self,
        session_id: &SessionId,
    ) -> Result<ProvisionedWorkspace, io::Error> {
        let session_dir = self.session_dir(session_id);
        let workspace_dir = session_dir.join(WORKSPACE_LEAF);
        fs::create_dir_all(&session_dir)?;

        let created = match fs::create_dir(&workspace_dir) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error),
        };

        let canonical_base = fs::canonicalize(&self.base_dir)?;
        let canonical_workspace = fs::canonicalize(&workspace_dir)?;
        if !canonical_workspace.starts_with(&canonical_base) {
            if created {
                let _ = fs::remove_dir(&workspace_dir);
                let _ = fs::remove_dir(&session_dir);
            }
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "managed session workspace escaped configured base directory",
            ));
        }

        Ok(ProvisionedWorkspace {
            path: canonical_workspace,
            created,
        })
    }

    /// Returns `true` when `workspace_root` points to this session's managed
    /// workspace directory (`<base_dir>/<session_id>/workspace`).
    #[must_use]
    pub fn is_managed(&self, session_id: &SessionId, workspace_root: &Path) -> bool {
        let expected = self.expected_workspace_path(session_id);
        let actual =
            fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        actual == expected
    }

    /// Deletes `<base_dir>/<session_id>` when `workspace_root` is this
    /// session's managed workspace. Never touches external custom directories.
    pub fn cleanup_if_managed(&self, session_id: &SessionId, workspace_root: &Path) {
        if !self.is_managed(session_id, workspace_root) {
            return;
        }
        let session_dir = self.session_dir(session_id);
        if let Err(error) = fs::remove_dir_all(&session_dir)
            && error.kind() != io::ErrorKind::NotFound
        {
            warn!(
                session_id = %session_id,
                path = %session_dir.display(),
                error = %error,
                "failed to clean up managed session workspace"
            );
        }
    }

    fn session_dir(&self, session_id: &SessionId) -> PathBuf {
        self.base_dir.join(session_id.as_str())
    }

    fn expected_workspace_path(&self, session_id: &SessionId) -> PathBuf {
        let base = fs::canonicalize(&self.base_dir).unwrap_or_else(|_| self.base_dir.clone());
        base.join(session_id.as_str()).join(WORKSPACE_LEAF)
    }

    /// Expands a leading `~` to the current user's home directory.
    #[must_use]
    pub fn expand_user_path(raw: &str) -> PathBuf {
        if raw == "~" {
            return dirs::home_dir().unwrap_or_else(|| PathBuf::from(raw));
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
            && let Some(home) = dirs::home_dir()
        {
            return home.join(rest);
        }
        PathBuf::from(raw)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use harness_core::SessionId;

    use super::SessionWorkspaces;

    #[test]
    fn provision_default_creates_empty_workspace_and_detects_managed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let workspaces = SessionWorkspaces::new(temp.path());
        let id = SessionId::new("sess-1").expect("session id");

        let provisioned = workspaces
            .provision_default(&id)
            .expect("provision default workspace");
        let path = provisioned.into_path();

        assert!(path.is_dir());
        assert_eq!(
            fs::read_dir(&path).expect("read dir").count(),
            0,
            "default workspace should start empty"
        );
        assert!(workspaces.is_managed(&id, &path));

        let other_id = SessionId::new("sess-2").expect("other id");
        assert!(!workspaces.is_managed(&other_id, &path));
    }

    #[test]
    fn rollback_removes_newly_created_empty_directory_only() {
        let temp = tempfile::tempdir().expect("tempdir");
        let workspaces = SessionWorkspaces::new(temp.path());
        let id = SessionId::new("sess-rollback").expect("session id");

        let provisioned = workspaces
            .provision_default(&id)
            .expect("provision default workspace");
        let path = provisioned.path.clone();
        assert!(path.is_dir());

        provisioned.rollback(&workspaces, &id);
        assert!(!path.exists());
        assert!(!temp.path().join("sess-rollback").exists());
    }

    #[test]
    fn cleanup_if_managed_removes_managed_tree_but_preserves_custom_dir() {
        let base = tempfile::tempdir().expect("base tempdir");
        let custom = tempfile::tempdir().expect("custom tempdir");
        let custom_file = custom.path().join("keep.txt");
        fs::write(&custom_file, "important").expect("write custom file");

        let workspaces = SessionWorkspaces::new(base.path());
        let managed_id = SessionId::new("managed-sess").expect("managed id");
        let managed_path = workspaces
            .provision_default(&managed_id)
            .expect("provision")
            .into_path();
        fs::write(managed_path.join("scratch.txt"), "temp").expect("write scratch");

        workspaces.cleanup_if_managed(&managed_id, &managed_path);
        assert!(!base.path().join("managed-sess").exists());

        let custom_id = SessionId::new("custom-sess").expect("custom id");
        workspaces.cleanup_if_managed(&custom_id, custom.path());
        assert!(
            custom_file.exists(),
            "custom workspace must never be deleted"
        );
    }

    #[test]
    fn resolve_custom_expands_tilde_to_home_directory() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let expected = fs::canonicalize(&home).expect("canonical home");
        let resolved = SessionWorkspaces::resolve_custom("~").expect("resolve ~");
        assert_eq!(resolved, expected);
    }
}
