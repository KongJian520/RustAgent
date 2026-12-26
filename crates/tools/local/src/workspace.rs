//! Canonical workspace boundary enforcement for local tools.

use std::path::{Path, PathBuf};

use harness_protocol::{ProtocolError, WorkspaceAccess, WorkspaceView};

/// A root-confined [`WorkspaceView`] backed by the local filesystem.
#[derive(Debug, Clone)]
pub struct LocalWorkspace {
    root: PathBuf,
    access: WorkspaceAccess,
}

impl LocalWorkspace {
    /// Creates a workspace, creating and canonicalizing `root`.
    ///
    /// # Errors
    ///
    /// Returns filesystem errors from directory creation or canonicalization.
    pub fn new(root: impl AsRef<Path>, access: WorkspaceAccess) -> std::io::Result<Self> {
        let root = root.as_ref();
        std::fs::create_dir_all(root)?;
        let canonical = std::fs::canonicalize(root)?;
        Ok(Self {
            root: canonical,
            access,
        })
    }

    /// Wraps an already canonical root directory.
    #[must_use]
    pub const fn from_canonical(root: PathBuf, access: WorkspaceAccess) -> Self {
        Self { root, access }
    }

    /// Collapses `.` and `..` components without touching the filesystem.
    #[must_use]
    pub fn normalize_lexically(path: &Path) -> PathBuf {
        harness_protocol::normalize_lexically(path)
    }
}

impl WorkspaceView for LocalWorkspace {
    fn root(&self) -> &Path {
        &self.root
    }

    fn access(&self) -> WorkspaceAccess {
        self.access
    }

    fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
        harness_protocol::resolve_canonical_in_root(&self.root, candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("harness-ws-{tag}-{nanos}"));
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    #[test]
    fn resolves_relative_paths_and_rejects_escapes() {
        let root = temp_root("basic");
        let ws = LocalWorkspace::new(&root, WorkspaceAccess::ReadWrite).expect("ws");
        let inside = ws.resolve_path(Path::new("a/../b.txt")).expect("inside");
        assert!(inside.starts_with(ws.root()));
        assert!(inside.ends_with("b.txt"));
        assert!(matches!(
            ws.resolve_path(Path::new("../outside.txt")),
            Err(ProtocolError::WorkspaceBoundary { .. })
        ));
        assert!(matches!(
            ws.resolve_path(Path::new("/etc/passwd")),
            Err(ProtocolError::WorkspaceBoundary { .. })
        ));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let root = temp_root("symlink");
        let outside = temp_root("outside");
        std::os::unix::fs::symlink(&outside, root.join("link")).expect("symlink");
        let ws = LocalWorkspace::new(&root, WorkspaceAccess::ReadWrite).expect("ws");
        assert!(matches!(
            ws.resolve_path(Path::new("link/secret.txt")),
            Err(ProtocolError::WorkspaceBoundary { .. })
        ));
        std::fs::remove_dir_all(&root).expect("cleanup root");
        std::fs::remove_dir_all(&outside).expect("cleanup outside");
    }
}
