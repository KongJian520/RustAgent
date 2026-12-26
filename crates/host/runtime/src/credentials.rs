//! Local file-backed [`CredentialStore`] plugin (`credentials.local`).
//!
//! Stores secrets in a dedicated `0600` TOML file (`<state_dir>/.credentials.toml`) with
//! deterministic precedence: managed store > process environment variable.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingsScope,
    SettingsSection, SettingsSectionSchema, define_settings,
};
use harness_protocol::{
    CredentialInfo, CredentialSource, CredentialStore, HarnessPaths, ProtocolError, capability,
    mask_secret_preview,
};
use serde::{Deserialize, Serialize};

/// Canonical plugin identifier for the local file-backed credential store.
pub const CREDENTIAL_PLUGIN_ID: &str = "credentials.local";

define_settings! {
    /// Configuration for the local file-backed credential store (`credentials.local`).
    pub struct LocalCredentialConfig {
        plugin = CREDENTIAL_PLUGIN_ID,
        scope = SettingsScope::HostControlPlane,
        fields {
            /// Optional explicit path for `.credentials.toml`; defaults to `<state_dir>/.credentials.toml`.
            pub path: Option<PathBuf> = None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CredentialsFile {
    version: u32,
    #[serde(default)]
    refs: BTreeMap<String, String>,
}

impl Default for CredentialsFile {
    fn default() -> Self {
        Self {
            version: 1,
            refs: BTreeMap::new(),
        }
    }
}

/// File-backed [`CredentialStore`] keeping secrets isolated from declarative profile files.
pub struct LocalCredentialStore {
    path: PathBuf,
    refs: RwLock<BTreeMap<String, String>>,
}

impl std::fmt::Debug for LocalCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .refs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        f.debug_struct("LocalCredentialStore")
            .field("path", &self.path)
            .field("stored_refs", &count)
            .finish()
    }
}

impl LocalCredentialStore {
    /// Opens or initializes a local credential store at `path`.
    ///
    /// # Errors
    ///
    /// Returns an I/O or TOML parse error if an existing file is unreadable or malformed.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, std::io::Error> {
        let path = path.into();
        let refs = if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let doc: CredentialsFile = toml::from_str(&raw).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "malformed credentials file (content omitted for safety)",
                )
            })?;
            if doc.version != 1 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("unsupported credentials file version: {}", doc.version),
                ));
            }
            doc.refs
                .into_iter()
                .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path,
            refs: RwLock::new(refs),
        })
    }

    fn persist_locked(path: &Path, refs: &BTreeMap<String, String>) -> Result<(), ProtocolError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| ProtocolError::Storage {
                message: format!("failed to create credentials directory: {err}"),
            })?;
        }
        let doc = CredentialsFile {
            version: 1,
            refs: refs.clone(),
        };
        let encoded = toml::to_string_pretty(&doc).map_err(|err| ProtocolError::Storage {
            message: format!("failed to serialize credentials file: {err}"),
        })?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, encoded).map_err(|err| ProtocolError::Storage {
            message: format!("failed to write temporary credentials file: {err}"),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            ProtocolError::Storage {
                message: format!("failed to commit credentials file: {err}"),
            }
        })?;
        Ok(())
    }
}

impl CredentialStore for LocalCredentialStore {
    fn resolve(&self, key_ref: &str) -> Option<String> {
        let trimmed = key_ref.trim();
        if trimmed.is_empty() {
            return None;
        }
        {
            let guard = self
                .refs
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(val) = guard.get(trimmed)
                && !val.trim().is_empty()
            {
                return Some(val.clone());
            }
        }
        std::env::var(trimmed).ok().filter(|v| !v.trim().is_empty())
    }

    fn describe(&self, key_ref: &str) -> CredentialInfo {
        let trimmed = key_ref.trim();
        if trimmed.is_empty() {
            return CredentialInfo {
                key_ref: String::new(),
                configured: false,
                source: CredentialSource::None,
                masked_preview: None,
                writable: true,
            };
        }
        {
            let guard = self
                .refs
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(val) = guard.get(trimmed)
                && !val.trim().is_empty()
            {
                return CredentialInfo {
                    key_ref: trimmed.to_owned(),
                    configured: true,
                    source: CredentialSource::Store,
                    masked_preview: Some(mask_secret_preview(val)),
                    writable: true,
                };
            }
        }
        if std::env::var(trimmed).is_ok_and(|v| !v.trim().is_empty()) {
            return CredentialInfo {
                key_ref: trimmed.to_owned(),
                configured: true,
                source: CredentialSource::Env,
                masked_preview: None,
                writable: true,
            };
        }
        CredentialInfo {
            key_ref: trimmed.to_owned(),
            configured: false,
            source: CredentialSource::None,
            masked_preview: None,
            writable: true,
        }
    }

    fn set(&self, key_ref: &str, secret: &str) -> Result<(), ProtocolError> {
        let k = key_ref.trim();
        let v = secret.trim();
        if k.is_empty() {
            return Err(ProtocolError::Storage {
                message: "credential reference name must not be empty".into(),
            });
        }
        if v.is_empty() {
            return Err(ProtocolError::Storage {
                message: "credential secret must not be empty; use unset to clear".into(),
            });
        }
        let mut guard = self
            .refs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(k.to_owned(), v.to_owned());
        Self::persist_locked(&self.path, &guard)
    }

    fn unset(&self, key_ref: &str) -> Result<(), ProtocolError> {
        let k = key_ref.trim();
        let mut guard = self
            .refs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.remove(k).is_some() {
            Self::persist_locked(&self.path, &guard)?;
        }
        Ok(())
    }

    fn list_refs(&self) -> Vec<CredentialInfo> {
        let guard = self
            .refs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .map(|(k, v)| CredentialInfo {
                key_ref: k.clone(),
                configured: true,
                source: CredentialSource::Store,
                masked_preview: Some(mask_secret_preview(v)),
                writable: true,
            })
            .collect()
    }
}

/// Kernel plugin mounting [`LocalCredentialStore`] under [`capability::CREDENTIAL_STORE`].
#[derive(Debug, Default)]
pub struct LocalCredentialPlugin;

impl LocalCredentialPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CREDENTIAL_PLUGIN_ID)
    }
}

impl Plugin for LocalCredentialPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        Ok(PluginManifest::new(Self::plugin_id())
            .provides(capability::key(capability::CREDENTIAL_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: LocalCredentialConfig = toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
            let cred_path = cfg.path.unwrap_or_else(|| {
                scope.resolve::<HarnessPaths>().map_or_else(
                    || HarnessPaths::resolve_default_state_dir().join(".credentials.toml"),
                    |paths| paths.credentials_path(),
                )
            });
            let store = LocalCredentialStore::open(&cred_path)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            scope.provide::<dyn CredentialStore>(Arc::new(store))?;
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(LocalCredentialConfig::schema())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_sets_masks_and_unsets_credentials_with_0600_mode() {
        let tmp = std::env::temp_dir().join(format!(
            "rustagent-cred-test-{}.toml",
            harness_protocol::now_unix_ms()
        ));
        let store = LocalCredentialStore::open(&tmp).expect("open fresh store");
        store
            .set("TEST_API_KEY", "sk-1234567890abcdefghijklmnop")
            .expect("set key");

        let info = store.describe("TEST_API_KEY");
        assert!(info.configured);
        assert_eq!(info.source, CredentialSource::Store);
        assert!(
            info.masked_preview
                .as_deref()
                .is_some_and(|p| p.contains("••••••"))
        );
        assert_eq!(
            store.resolve("TEST_API_KEY").as_deref(),
            Some("sk-1234567890abcdefghijklmnop")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&tmp).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Reload from disk
        let reopened = LocalCredentialStore::open(&tmp).expect("reopen store");
        assert_eq!(
            reopened.resolve("TEST_API_KEY").as_deref(),
            Some("sk-1234567890abcdefghijklmnop")
        );

        reopened.unset("TEST_API_KEY").expect("unset");
        assert!(reopened.resolve("TEST_API_KEY").is_none());
        let _ = fs::remove_file(&tmp);
    }
}
