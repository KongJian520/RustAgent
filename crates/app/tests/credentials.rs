use harness_app::credentials::FileCredentialStore;
use harness_core::{CredentialId, CredentialStore, ExposeSecret, SecretString};
use tempfile::tempdir;

#[tokio::test]
async fn file_store_persists_and_rotates_credentials() {
    let directory = tempdir().expect("tempdir");
    let path = directory.path().join("credentials.toml");
    let store = FileCredentialStore::open(path.clone()).expect("open credential store");
    let id = CredentialId::new("local-ai").expect("credential id");

    assert!(store.resolve(&id).await.expect("resolve").is_none());

    store
        .set(&id, SecretString::from("sk-first-secret-1234"))
        .await
        .expect("set first secret");
    let first = store
        .resolve(&id)
        .await
        .expect("resolve")
        .expect("configured");
    assert_eq!(first.expose_secret(), "sk-first-secret-1234");

    let info = store.describe(&id).await.expect("describe");
    assert!(info.configured);
    assert!(info.writable);
    assert_eq!(info.source.as_deref(), Some("file"));
    assert!(
        info.masked
            .as_deref()
            .is_some_and(|masked| !masked.contains("first-secret"))
    );

    store
        .set(&id, SecretString::from("sk-rotated-secret-5678"))
        .await
        .expect("rotate secret");
    let reopened = FileCredentialStore::open(path.clone()).expect("reopen credential store");
    let rotated = reopened
        .resolve(&id)
        .await
        .expect("resolve after reopen")
        .expect("configured");
    assert_eq!(rotated.expose_secret(), "sk-rotated-secret-5678");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let mode = std::fs::metadata(&path)
            .expect("credentials metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    reopened.unset(&id).await.expect("unset secret");
    assert!(reopened.resolve(&id).await.expect("resolve").is_none());
}

#[tokio::test]
async fn file_store_rejects_empty_secret() {
    let directory = tempdir().expect("tempdir");
    let store = FileCredentialStore::open(directory.path().join("credentials.toml"))
        .expect("open credential store");
    let id = CredentialId::new("local-ai").expect("credential id");

    let error = store
        .set(&id, SecretString::from(""))
        .await
        .expect_err("empty secret must fail");
    assert!(error.to_string().contains("must not be empty"));
}
