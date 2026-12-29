//! Local file-backed credential storage.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use super::{
    CredentialError, CredentialId, CredentialInfo, CredentialStore, ExposeSecret, SecretString,
    mask_secret,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use tokio::sync::RwLock;

const CREDENTIALS_VERSION: u32 = 1;

/// File-backed credential store.
///
/// The store is re-read for every operation, so changes made by another
/// process or by a runtime update are visible to the next model request.
pub struct FileCredentialStore {
    path: PathBuf,
    lock: RwLock<()>,
}

impl FileCredentialStore {
    /// Opens a credential store at the supplied path.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialError`] when an existing credentials document is
    /// unreadable, invalid, or has permissions beyond its owner.
    pub fn open(path: PathBuf) -> Result<Self, CredentialError> {
        let _ = Self::read_document_at(&path)?;
        Ok(Self {
            path,
            lock: RwLock::new(()),
        })
    }

    /// Returns the credentials document path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_document_at(path: &Path) -> Result<CredentialsDocument, CredentialError> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(CredentialsDocument::empty());
            }
            Err(error) => {
                return Err(CredentialError::Store(format!(
                    "failed to open credentials `{}`: {error}",
                    path.display()
                )));
            }
        };
        // Inspect permissions on the already-open file descriptor before reading
        // its contents to avoid stat-then-open TOCTOU races.
        Self::ensure_owner_only_file(&file, path)?;
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|error| {
            CredentialError::Store(format!(
                "failed to read credentials `{}`: {error}",
                path.display()
            ))
        })?;
        if text.trim().is_empty() {
            return Ok(CredentialsDocument::empty());
        }
        let document: CredentialsDocument = toml::from_str(&text).map_err(|_| {
            CredentialError::Store(format!("invalid credentials document `{}`", path.display()))
        })?;
        if document.version != CREDENTIALS_VERSION {
            return Err(CredentialError::Store(format!(
                "unsupported credentials document version {} in `{}`",
                document.version,
                path.display()
            )));
        }
        Ok(document)
    }

    fn write_document_at(
        path: &Path,
        document: &CredentialsDocument,
    ) -> Result<(), CredentialError> {
        let text = toml::to_string_pretty(document).map_err(|_| {
            CredentialError::Store("failed to serialize credentials document".to_owned())
        })?;
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|error| {
            CredentialError::Store(format!(
                "failed to create credentials directory `{}`: {error}",
                parent.display()
            ))
        })?;

        let mut temporary = NamedTempFile::new_in(parent).map_err(|error| {
            CredentialError::Store(format!("failed to create credentials temp file: {error}"))
        })?;
        Self::set_owner_only(temporary.path())?;
        temporary.write_all(text.as_bytes()).map_err(|error| {
            CredentialError::Store(format!("failed to write credentials: {error}"))
        })?;
        temporary.flush().map_err(|error| {
            CredentialError::Store(format!("failed to flush credentials: {error}"))
        })?;
        temporary.as_file().sync_all().map_err(|error| {
            CredentialError::Store(format!("failed to sync credentials: {error}"))
        })?;
        temporary.persist(path).map_err(|error| {
            CredentialError::Store(format!(
                "failed to persist credentials `{}`: {error}",
                path.display()
            ))
        })?;
        Ok(())
    }

    #[cfg(unix)]
    fn set_owner_only(path: &Path) -> Result<(), CredentialError> {
        use std::os::unix::fs::PermissionsExt as _;

        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| {
            CredentialError::Store(format!(
                "failed to restrict credentials permissions `{}`: {error}",
                path.display()
            ))
        })
    }

    #[cfg(not(unix))]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "non-Unix no-op keeps the same fallible signature as the Unix implementation"
    )]
    fn set_owner_only(_path: &Path) -> Result<(), CredentialError> {
        Ok(())
    }

    #[cfg(unix)]
    fn ensure_owner_only_file(file: &File, path: &Path) -> Result<(), CredentialError> {
        use std::os::unix::fs::PermissionsExt as _;

        let metadata = file.metadata().map_err(|error| {
            CredentialError::Store(format!(
                "failed to inspect credentials `{}`: {error}",
                path.display()
            ))
        })?;
        let offending = metadata.permissions().mode() & 0o077;
        if offending != 0 {
            return Err(CredentialError::Store(format!(
                "credentials file `{}` is readable beyond its owner; run `chmod 600`",
                path.display()
            )));
        }
        Ok(())
    }

    #[cfg(not(unix))]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "non-Unix no-op keeps the same fallible signature as the Unix implementation"
    )]
    fn ensure_owner_only_file(_file: &File, _path: &Path) -> Result<(), CredentialError> {
        Ok(())
    }
    async fn read_document_async(&self) -> Result<CredentialsDocument, CredentialError> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || Self::read_document_at(&path))
            .await
            .map_err(|error| {
                CredentialError::Store(format!("credential read task failed: {error}"))
            })?
    }

    async fn write_document_async(
        &self,
        document: CredentialsDocument,
    ) -> Result<(), CredentialError> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || Self::write_document_at(&path, &document))
            .await
            .map_err(|error| {
                CredentialError::Store(format!("credential write task failed: {error}"))
            })?
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialsDocument {
    version: u32,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
}

impl fmt::Debug for CredentialsDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialsDocument")
            .field("version", &self.version)
            .field("secret_keys", &self.secrets.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl CredentialsDocument {
    const fn empty() -> Self {
        Self {
            version: CREDENTIALS_VERSION,
            secrets: BTreeMap::new(),
        }
    }
}

#[async_trait]
impl CredentialStore for FileCredentialStore {
    async fn resolve(&self, id: &CredentialId) -> Result<Option<SecretString>, CredentialError> {
        let _guard = self.lock.read().await;
        let document = self.read_document_async().await?;
        Ok(document
            .secrets
            .get(id.as_str())
            .map(|value| SecretString::from(value.clone())))
    }

    async fn set(&self, id: &CredentialId, value: SecretString) -> Result<(), CredentialError> {
        if value.expose_secret().is_empty() {
            return Err(CredentialError::Store(
                "credential value must not be empty".to_owned(),
            ));
        }
        let _guard = self.lock.write().await;
        let mut document = self.read_document_async().await?;
        document
            .secrets
            .insert(id.as_str().to_owned(), value.expose_secret().to_owned());
        self.write_document_async(document).await
    }

    async fn unset(&self, id: &CredentialId) -> Result<(), CredentialError> {
        let _guard = self.lock.write().await;
        let mut document = self.read_document_async().await?;
        if document.secrets.remove(id.as_str()).is_none() {
            return Ok(());
        }
        self.write_document_async(document).await
    }

    async fn describe(&self, id: &CredentialId) -> Result<CredentialInfo, CredentialError> {
        let _guard = self.lock.read().await;
        let document = self.read_document_async().await?;
        let Some(value) = document.secrets.get(id.as_str()) else {
            return Ok(CredentialInfo {
                configured: false,
                writable: true,
                source: None,
                masked: None,
            });
        };
        Ok(CredentialInfo {
            configured: true,
            writable: true,
            source: Some("file".to_owned()),
            masked: Some(mask_secret(value)),
        })
    }
}
