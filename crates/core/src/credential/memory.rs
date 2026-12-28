//! In-memory credential store for tests and embedded usage.

use std::collections::HashMap;
use std::sync::RwLock;

use async_trait::async_trait;

use super::{
    CredentialError, CredentialId, CredentialInfo, CredentialStore, ExposeSecret, SecretString,
    mask_secret,
};

/// In-memory credential store for tests and embedded usage.
#[derive(Default)]
pub struct MemoryCredentialStore {
    secrets: RwLock<HashMap<CredentialId, SecretString>>,
}

impl MemoryCredentialStore {
    /// Creates an empty credential store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CredentialStore for MemoryCredentialStore {
    async fn resolve(&self, id: &CredentialId) -> Result<Option<SecretString>, CredentialError> {
        let secrets = self
            .secrets
            .read()
            .map_err(|_| CredentialError::Store("credential lock poisoned".to_owned()))?;
        Ok(secrets.get(id).cloned())
    }

    async fn set(&self, id: &CredentialId, value: SecretString) -> Result<(), CredentialError> {
        if value.expose_secret().is_empty() {
            return Err(CredentialError::Store(
                "credential value must not be empty".to_owned(),
            ));
        }
        let mut secrets = self
            .secrets
            .write()
            .map_err(|_| CredentialError::Store("credential lock poisoned".to_owned()))?;
        secrets.insert(id.clone(), value);
        Ok(())
    }

    async fn unset(&self, id: &CredentialId) -> Result<(), CredentialError> {
        let mut secrets = self
            .secrets
            .write()
            .map_err(|_| CredentialError::Store("credential lock poisoned".to_owned()))?;
        secrets.remove(id);
        Ok(())
    }

    async fn describe(&self, id: &CredentialId) -> Result<CredentialInfo, CredentialError> {
        let secrets = self
            .secrets
            .read()
            .map_err(|_| CredentialError::Store("credential lock poisoned".to_owned()))?;
        let Some(value) = secrets.get(id) else {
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
            source: Some("memory".to_owned()),
            masked: Some(mask_secret(value.expose_secret())),
        })
    }
}
