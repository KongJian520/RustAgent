//! Canonical workspace root resolution for tool execution.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Errors returned while resolving a workspace root.
#[derive(Debug, Error)]
pub enum WorkspaceError {
    /// The supplied path does not exist.
    #[error("workspace root `{path}` does not exist")]
    NotFound {
        /// Path as supplied by the caller.
        path: PathBuf,
    },
    /// The supplied path exists but is not a directory.
    #[error("workspace root `{path}` is not a directory")]
    NotDirectory {
        /// Path as supplied by the caller.
        path: PathBuf,
    },
    /// The supplied path's metadata could not be read.
    #[error("failed to inspect workspace root `{path}`: {source}")]
    Inaccessible {
        /// Path as supplied by the caller.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The directory path could not be canonicalized.
    #[error("failed to canonicalize workspace root `{path}`: {source}")]
    Canonicalize {
        /// Path as supplied by the caller.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
}

/// Canonical directory path that bounds file tool access for one workspace.
///
/// Canonicalization resolves relative components and symlinks once at
/// construction time, so later containment checks compare canonical paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRoot {
    path: PathBuf,
}

impl WorkspaceRoot {
    /// Resolves an existing directory into a canonical workspace root.
    ///
    /// Relative paths are resolved against the current working directory.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`] when `path` does not exist,
    /// [`WorkspaceError::NotDirectory`] when it exists but is not a directory,
    /// [`WorkspaceError::Inaccessible`] when metadata cannot be read, and
    /// [`WorkspaceError::Canonicalize`] when canonicalization fails.
    pub fn resolve(path: impl AsRef<Path>) -> Result<Self, WorkspaceError> {
        let path = path.as_ref();
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return Err(WorkspaceError::NotFound {
                    path: path.to_path_buf(),
                });
            }
            Err(source) => {
                return Err(WorkspaceError::Inaccessible {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        if !metadata.is_dir() {
            return Err(WorkspaceError::NotDirectory {
                path: path.to_path_buf(),
            });
        }
        let canonical = fs::canonicalize(path).map_err(|source| WorkspaceError::Canonicalize {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Self { path: canonical })
    }

    /// Returns the canonical workspace directory path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Consumes the root and returns the canonical workspace directory path.
    #[must_use]
    pub fn into_path(self) -> PathBuf {
        self.path
    }
}

impl AsRef<Path> for WorkspaceRoot {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl fmt::Display for WorkspaceRoot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.path.display().fmt(formatter)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::{WorkspaceError, WorkspaceRoot};

    #[test]
    fn resolve_canonicalizes_existing_directory() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let expected = fs::canonicalize(temp.path()).expect("canonical temp dir");

        let root = WorkspaceRoot::resolve(temp.path()).expect("resolve temp dir");

        assert_eq!(root.path(), expected.as_path());
        assert_eq!(root.as_ref(), expected.as_path());
        assert_eq!(root.to_string(), expected.display().to_string());
        assert_eq!(root.clone().into_path(), expected);
    }

    #[test]
    fn resolve_relative_directory_against_current_dir() {
        let expected = fs::canonicalize(".").expect("canonical current dir");

        let root = WorkspaceRoot::resolve(".").expect("resolve current dir");

        assert_eq!(root.path(), expected.as_path());
    }

    #[test]
    fn resolve_rejects_missing_path() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let missing: PathBuf = temp.path().join("missing");

        let error = WorkspaceRoot::resolve(&missing).expect_err("missing path must fail");

        assert!(
            matches!(error, WorkspaceError::NotFound { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("does not exist"), "{error}");
    }

    #[test]
    fn resolve_rejects_file_path() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let file = temp.path().join("note.txt");
        fs::write(&file, "content").expect("write file");

        let error = WorkspaceRoot::resolve(&file).expect_err("file path must fail");

        assert!(
            matches!(error, WorkspaceError::NotDirectory { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("not a directory"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn resolve_follows_symlink_to_canonical_directory() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let target = temp.path().join("real");
        let link = temp.path().join("link");
        fs::create_dir(&target).expect("create target dir");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");
        let expected = fs::canonicalize(&target).expect("canonical target");

        let root = WorkspaceRoot::resolve(&link).expect("resolve symlink");

        assert_eq!(root.path(), expected.as_path());
    }
}
