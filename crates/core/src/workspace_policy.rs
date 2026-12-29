//! System-wide workspace allowlist policy with atomic persistence and hot reload.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::WorkspaceRoot;

const POLICY_VERSION: u32 = 1;

/// Errors returned while loading, validating, or persisting workspace policy.
#[derive(Debug, Error)]
pub enum WorkspacePolicyError {
    /// One of the supplied directory paths is invalid or inaccessible.
    #[error("{0}")]
    InvalidPath(String),
    /// Reading, parsing, or writing the policy file failed.
    #[error("{0}")]
    Store(String),
}

/// System-wide workspace allowlist shared across every session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspacePolicy {
    /// Canonical directories automatically accessible to every session.
    pub global_allowed_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug, Default)]
struct CachedPolicy {
    stamp: Option<FileStamp>,
    policy: WorkspacePolicy,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyDocument {
    version: u32,
    #[serde(default)]
    global_allowed_roots: Vec<String>,
}

/// Thread-safe, hot-reloading store for [`WorkspacePolicy`].
///
/// When backed by a TOML file, reads check the file metadata and automatically
/// reload whenever the file is modified on disk. Writes validate every path,
/// canonicalize and deduplicate entries, and persist atomically.
pub struct WorkspacePolicyStore {
    path: Option<PathBuf>,
    cache: RwLock<CachedPolicy>,
}

impl Default for WorkspacePolicyStore {
    fn default() -> Self {
        Self::in_memory(WorkspacePolicy::default())
    }
}

impl WorkspacePolicyStore {
    /// Creates an in-memory policy store without disk persistence.
    #[must_use]
    pub fn in_memory(policy: WorkspacePolicy) -> Self {
        Self {
            path: None,
            cache: RwLock::new(CachedPolicy {
                stamp: None,
                policy,
            }),
        }
    }

    /// Opens a file-backed policy store at `path`.
    ///
    /// A missing file is treated as an empty allowlist (deny-by-default).
    ///
    /// # Errors
    ///
    /// Returns [`WorkspacePolicyError`] when an existing policy file cannot be
    /// read, parsed, or validated.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, WorkspacePolicyError> {
        let store = Self {
            path: Some(path.into()),
            cache: RwLock::new(CachedPolicy::default()),
        };
        let _ = store.snapshot()?;
        Ok(store)
    }

    /// Returns the backing file path, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the latest [`WorkspacePolicy`], hot-reloading from disk if the
    /// backing file changed.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspacePolicyError`] when the backing file is unreadable,
    /// invalid TOML, or contains invalid directory paths.
    pub fn snapshot(&self) -> Result<WorkspacePolicy, WorkspacePolicyError> {
        let Some(path) = &self.path else {
            let guard = self
                .cache
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Ok(guard.policy.clone());
        };

        let disk_stamp = read_stamp(path)?;
        {
            let guard = self
                .cache
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stamp == disk_stamp {
                return Ok(guard.policy.clone());
            }
        }

        let mut guard = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let disk_stamp = read_stamp(path)?;
        if guard.stamp == disk_stamp {
            return Ok(guard.policy.clone());
        }

        let policy = match &disk_stamp {
            None => WorkspacePolicy::default(),
            Some(_) => load_policy_file(path)?,
        };
        guard.stamp = disk_stamp;
        guard.policy = policy.clone();
        Ok(policy)
    }

    /// Validates, canonicalizes, deduplicates, and persists a replacement
    /// `global_allowed_roots` list.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspacePolicyError::InvalidPath`] if any path does not exist
    /// or is not a directory, or [`WorkspacePolicyError::Store`] if atomic
    /// persistence fails.
    pub fn replace(&self, roots: Vec<PathBuf>) -> Result<WorkspacePolicy, WorkspacePolicyError> {
        let canonical = canonicalize_roots(roots)?;
        let policy = WorkspacePolicy {
            global_allowed_roots: canonical,
        };

        let mut guard = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(path) = &self.path {
            write_policy_file(path, &policy)?;
            guard.stamp = read_stamp(path)?;
        }
        guard.policy = policy.clone();
        Ok(policy)
    }
}

/// Canonicalizes and deduplicates a list of directory paths while preserving
/// their first-seen order.
///
/// # Errors
///
/// Returns [`WorkspacePolicyError::InvalidPath`] when any entry is not an
/// existing accessible directory.
pub fn canonicalize_roots(roots: Vec<PathBuf>) -> Result<Vec<PathBuf>, WorkspacePolicyError> {
    let mut out = Vec::with_capacity(roots.len());
    for raw in roots {
        let resolved = WorkspaceRoot::resolve(&raw)
            .map_err(|error| WorkspacePolicyError::InvalidPath(error.to_string()))?
            .into_path();
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    Ok(out)
}

fn read_stamp(path: &Path) -> Result<Option<FileStamp>, WorkspacePolicyError> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(FileStamp {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(WorkspacePolicyError::Store(format!(
            "failed to inspect workspace policy `{}`: {error}",
            path.display()
        ))),
    }
}

fn load_policy_file(path: &Path) -> Result<WorkspacePolicy, WorkspacePolicyError> {
    let text = fs::read_to_string(path).map_err(|error| {
        WorkspacePolicyError::Store(format!(
            "failed to read workspace policy `{}`: {error}",
            path.display()
        ))
    })?;
    if text.trim().is_empty() {
        return Ok(WorkspacePolicy::default());
    }
    let document: PolicyDocument = toml::from_str(&text).map_err(|error| {
        WorkspacePolicyError::Store(format!(
            "invalid workspace policy `{}`: {error}",
            path.display()
        ))
    })?;
    if document.version != POLICY_VERSION {
        return Err(WorkspacePolicyError::Store(format!(
            "unsupported workspace policy version {} in `{}`",
            document.version,
            path.display()
        )));
    }
    let roots = document
        .global_allowed_roots
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let global_allowed_roots = canonicalize_roots(roots)?;
    Ok(WorkspacePolicy {
        global_allowed_roots,
    })
}

fn write_policy_file(path: &Path, policy: &WorkspacePolicy) -> Result<(), WorkspacePolicyError> {
    let mut serialized_roots = Vec::with_capacity(policy.global_allowed_roots.len());
    for root in &policy.global_allowed_roots {
        let text = root.to_str().ok_or_else(|| {
            WorkspacePolicyError::InvalidPath(format!(
                "workspace policy path `{}` is not valid UTF-8",
                root.display()
            ))
        })?;
        serialized_roots.push(text.to_owned());
    }
    let document = PolicyDocument {
        version: POLICY_VERSION,
        global_allowed_roots: serialized_roots,
    };
    let text = toml::to_string_pretty(&document).map_err(|error| {
        WorkspacePolicyError::Store(format!("failed to serialize workspace policy: {error}"))
    })?;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        WorkspacePolicyError::Store(format!(
            "failed to create workspace policy directory `{}`: {error}",
            parent.display()
        ))
    })?;

    let mut temporary = NamedTempFile::new_in(parent).map_err(|error| {
        WorkspacePolicyError::Store(format!("failed to create policy temp file: {error}"))
    })?;
    temporary.write_all(text.as_bytes()).map_err(|error| {
        WorkspacePolicyError::Store(format!("failed to write workspace policy: {error}"))
    })?;
    temporary.flush().map_err(|error| {
        WorkspacePolicyError::Store(format!("failed to flush workspace policy: {error}"))
    })?;
    temporary.as_file().sync_all().map_err(|error| {
        WorkspacePolicyError::Store(format!("failed to sync workspace policy: {error}"))
    })?;
    temporary.persist(path).map_err(|error| {
        WorkspacePolicyError::Store(format!(
            "failed to persist workspace policy `{}`: {error}",
            path.display()
        ))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{WorkspacePolicy, WorkspacePolicyStore};

    #[test]
    fn missing_file_defaults_to_empty_allowlist_and_reloads_when_created() {
        let dir = tempfile::tempdir().expect("tempdir");
        let policy_path = dir.path().join("workspace_policy.toml");
        let allowed_dir = tempfile::tempdir().expect("allowed dir");
        let canonical_allowed = fs::canonicalize(allowed_dir.path()).expect("canonical");

        let store = WorkspacePolicyStore::open(&policy_path).expect("open missing policy");
        assert_eq!(
            store.snapshot().expect("initial snapshot"),
            WorkspacePolicy::default()
        );

        let toml_text = format!(
            "version = 1\nglobal_allowed_roots = [{}]\n",
            serde_json::to_string(&allowed_dir.path().display().to_string()).expect("escape path")
        );
        fs::write(&policy_path, toml_text).expect("write policy file");

        let reloaded = store.snapshot().expect("hot-reloaded snapshot");
        assert_eq!(reloaded.global_allowed_roots, vec![canonical_allowed]);
    }

    #[test]
    fn replace_canonicalizes_deduplicates_and_persists_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let policy_path = dir.path().join("workspace_policy.toml");
        let first = tempfile::tempdir().expect("first dir");
        let second = tempfile::tempdir().expect("second dir");
        let canonical_first = fs::canonicalize(first.path()).expect("canonical first");
        let canonical_second = fs::canonicalize(second.path()).expect("canonical second");

        let store = WorkspacePolicyStore::open(&policy_path).expect("open");
        let saved = store
            .replace(vec![
                first.path().to_path_buf(),
                first.path().to_path_buf(),
                second.path().to_path_buf(),
            ])
            .expect("replace policy");
        assert_eq!(
            saved.global_allowed_roots,
            vec![canonical_first.clone(), canonical_second.clone()]
        );

        let reopened = WorkspacePolicyStore::open(&policy_path).expect("reopen");
        assert_eq!(
            reopened.snapshot().expect("snapshot").global_allowed_roots,
            vec![canonical_first, canonical_second]
        );
    }

    #[test]
    fn replace_rejects_nonexistent_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = WorkspacePolicyStore::default();
        let missing = dir.path().join("does-not-exist");
        let error = store
            .replace(vec![missing])
            .expect_err("missing directory must fail");
        assert!(error.to_string().contains("does not exist"), "{error}");
    }
}
