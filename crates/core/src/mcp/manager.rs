//! Lazy-connecting MCP server manager with disk-backed tool catalog cache.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::CredentialStore;

use super::client::{McpCallOutput, McpClient, McpToolInfo};
use super::config::{McpConfig, McpConfigStore, McpError, McpServerConfig};

/// Live connection and catalog status for one configured MCP server.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct McpServerStatus {
    /// Server configuration.
    pub config: McpServerConfig,
    /// Whether an active client connection is currently open.
    pub connected: bool,
    /// Cached tool descriptors discovered from this server.
    pub cached_tools: Vec<McpToolInfo>,
    /// Last connection or discovery error, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error: Option<String>,
}

/// Result of testing connectivity and refreshing the tool catalog for one server.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
pub struct McpTestResult {
    /// Tested server identifier.
    pub server_id: String,
    /// Tools discovered from `tools/list`.
    pub tools: Vec<McpToolInfo>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CatalogDocument {
    version: u32,
    servers: BTreeMap<String, Vec<McpToolInfo>>,
}

struct LiveServer {
    config: McpServerConfig,
    client: Arc<McpClient>,
}

/// Manages lazy connections and cached tool catalogs across all configured MCP servers.
pub struct McpManager {
    config_store: Arc<McpConfigStore>,
    credentials: Option<Arc<dyn CredentialStore>>,
    catalog_path: Option<PathBuf>,
    live: AsyncMutex<BTreeMap<String, LiveServer>>,
    catalog: StdMutex<BTreeMap<String, Vec<McpToolInfo>>>,
    last_errors: StdMutex<BTreeMap<String, String>>,
}

impl McpManager {
    /// Creates a lazy-loading MCP manager backed by `config_store`.
    ///
    /// No child processes or HTTP connections are opened until a server is
    /// explicitly tested or invoked by a tool call.
    #[must_use]
    pub fn new(
        config_store: Arc<McpConfigStore>,
        credentials: Option<Arc<dyn CredentialStore>>,
    ) -> Self {
        let catalog_path = config_store
            .path()
            .map(|path| path.with_file_name("mcp_catalog.json"));
        let initial_catalog = catalog_path
            .as_deref()
            .and_then(load_catalog_file)
            .unwrap_or_default();
        Self {
            config_store,
            credentials,
            catalog_path,
            live: AsyncMutex::new(BTreeMap::new()),
            catalog: StdMutex::new(initial_catalog),
            last_errors: StdMutex::new(BTreeMap::new()),
        }
    }

    /// Returns the underlying hot-reloading MCP configuration store.
    #[must_use]
    pub fn config_store(&self) -> &Arc<McpConfigStore> {
        &self.config_store
    }

    /// Lists all configured servers with their current connection state and cached tools.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when reading `mcp_servers.toml` fails.
    pub async fn list_statuses(&self) -> Result<Vec<McpServerStatus>, McpError> {
        let config = self.config_store.snapshot()?;
        let live_ids: std::collections::BTreeSet<String> = {
            let guard = self.live.lock().await;
            guard.keys().cloned().collect()
        };
        let catalog = self
            .catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let errors = self
            .last_errors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        Ok(config
            .servers
            .into_iter()
            .map(|server| {
                let connected = live_ids.contains(&server.id);
                let cached_tools = catalog.get(&server.id).cloned().unwrap_or_default();
                let last_error = errors.get(&server.id).cloned();
                McpServerStatus {
                    config: server,
                    connected,
                    cached_tools,
                    last_error,
                }
            })
            .collect())
    }

    /// Replaces the MCP configuration and disconnects any removed, disabled, or
    /// modified servers so their next call reconnects cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when validation or persistence fails.
    pub async fn replace_config(&self, config: McpConfig) -> Result<McpConfig, McpError> {
        let updated = self.config_store.replace(config)?;
        let by_id: BTreeMap<String, McpServerConfig> = updated
            .servers
            .iter()
            .cloned()
            .map(|s| (s.id.clone(), s))
            .collect();

        let to_shutdown: Vec<Arc<McpClient>> = {
            let mut live = self.live.lock().await;
            let mut stale_ids = Vec::new();
            for (id, entry) in live.iter() {
                let keep = by_id
                    .get(id)
                    .is_some_and(|cfg| cfg.enabled && cfg == &entry.config);
                if !keep {
                    stale_ids.push(id.clone());
                }
            }
            stale_ids
                .into_iter()
                .filter_map(|id| live.remove(&id).map(|entry| entry.client))
                .collect()
        };
        for client in to_shutdown {
            client.shutdown().await;
        }
        Ok(updated)
    }

    /// Connects to `server_id`, refreshes `tools/list`, updates the cached
    /// catalog, and returns the discovered tools.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when the server is missing, disabled, or fails to connect.
    pub async fn test_server(&self, server_id: &str) -> Result<McpTestResult, McpError> {
        let tools = self.discover_tools(server_id, true, None).await?;
        Ok(McpTestResult {
            server_id: server_id.to_owned(),
            tools,
        })
    }

    /// Returns tools for `server_id`, serving from disk/memory cache unless
    /// `force_refresh` is set or no cached catalog exists yet.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when the server is missing, disabled, or discovery fails.
    pub async fn discover_tools(
        &self,
        server_id: &str,
        force_refresh: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<McpToolInfo>, McpError> {
        let server_cfg = self.find_enabled_server(server_id)?;
        if !force_refresh {
            let cached = self
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&server_cfg.id)
                .cloned();
            if let Some(tools) = cached
                && !tools.is_empty()
            {
                return Ok(tools);
            }
        }

        let client = self.get_or_connect(&server_cfg).await?;
        let tools = match client.list_tools(cancel).await {
            Ok(tools) => {
                self.clear_error(&server_cfg.id);
                tools
            }
            Err(error) => {
                self.record_error(&server_cfg.id, &error.to_string());
                self.drop_live(&server_cfg.id).await;
                return Err(error);
            }
        };
        self.save_catalog_entry(&server_cfg.id, tools.clone());
        Ok(tools)
    }

    /// Lazily connects to `server_id` and executes `tool_name` with `arguments`.
    ///
    /// If an existing stdio child process exited, transparently reconnects once.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when the server is missing, disabled, or the call fails.
    pub async fn call_tool(
        &self,
        server_id: &str,
        tool_name: &str,
        arguments: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<McpCallOutput, McpError> {
        let server_cfg = self.find_enabled_server(server_id)?;
        let client = self.get_or_connect(&server_cfg).await?;
        match client.call_tool(tool_name, arguments.clone(), cancel).await {
            Ok(output) => {
                self.clear_error(&server_cfg.id);
                Ok(output)
            }
            Err(first_err) => {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return Err(first_err);
                }
                // Reconnect once in case the stdio child process exited while idle.
                self.drop_live(&server_cfg.id).await;
                let fresh = match self.get_or_connect(&server_cfg).await {
                    Ok(client) => client,
                    Err(err) => {
                        self.record_error(&server_cfg.id, &err.to_string());
                        return Err(err);
                    }
                };
                match fresh.call_tool(tool_name, arguments, cancel).await {
                    Ok(output) => {
                        self.clear_error(&server_cfg.id);
                        Ok(output)
                    }
                    Err(err) => {
                        self.record_error(&server_cfg.id, &err.to_string());
                        Err(err)
                    }
                }
            }
        }
    }

    /// Gracefully shuts down all live MCP server connections and child processes.
    pub async fn shutdown(&self) {
        let clients: Vec<Arc<McpClient>> = {
            let mut live = self.live.lock().await;
            std::mem::take(&mut *live)
                .into_values()
                .map(|entry| entry.client)
                .collect()
        };
        for client in clients {
            client.shutdown().await;
        }
    }

    fn find_enabled_server(&self, server_id: &str) -> Result<McpServerConfig, McpError> {
        let config = self.config_store.snapshot()?;
        config
            .servers
            .into_iter()
            .find(|s| s.id == server_id && s.enabled)
            .ok_or_else(|| McpError::NotFound(server_id.to_owned()))
    }

    async fn get_or_connect(&self, config: &McpServerConfig) -> Result<Arc<McpClient>, McpError> {
        {
            let guard = self.live.lock().await;
            if let Some(existing) = guard.get(&config.id)
                && &existing.config == config
            {
                return Ok(Arc::clone(&existing.client));
            }
        }

        let client = match McpClient::connect(config, self.credentials.as_ref()).await {
            Ok(client) => Arc::new(client),
            Err(error) => {
                self.record_error(&config.id, &error.to_string());
                return Err(error);
            }
        };
        self.clear_error(&config.id);

        let replaced = {
            let mut guard = self.live.lock().await;
            guard.insert(
                config.id.clone(),
                LiveServer {
                    config: config.clone(),
                    client: Arc::clone(&client),
                },
            )
        };
        if let Some(old) = replaced {
            old.client.shutdown().await;
        }
        Ok(client)
    }

    async fn drop_live(&self, server_id: &str) {
        let removed = {
            let mut guard = self.live.lock().await;
            guard.remove(server_id)
        };
        if let Some(entry) = removed {
            entry.client.shutdown().await;
        }
    }

    fn record_error(&self, server_id: &str, message: &str) {
        let mut guard = self
            .last_errors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(server_id.to_owned(), message.to_owned());
    }

    fn clear_error(&self, server_id: &str) {
        let mut guard = self
            .last_errors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(server_id);
    }

    fn save_catalog_entry(&self, server_id: &str, tools: Vec<McpToolInfo>) {
        let snapshot = {
            let mut guard = self
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.insert(server_id.to_owned(), tools);
            guard.clone()
        };
        if let Some(path) = &self.catalog_path {
            let _ = write_catalog_file(path, &snapshot);
        }
    }
}

fn load_catalog_file(path: &Path) -> Option<BTreeMap<String, Vec<McpToolInfo>>> {
    let raw = fs::read_to_string(path).ok()?;
    let doc: CatalogDocument = serde_json::from_str(&raw).ok()?;
    if doc.version != 1 {
        return None;
    }
    Some(doc.servers)
}

fn write_catalog_file(
    path: &Path,
    servers: &BTreeMap<String, Vec<McpToolInfo>>,
) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let doc = CatalogDocument {
        version: 1,
        servers: servers.clone(),
    };
    let encoded = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(encoded.as_bytes())
        .map_err(|e| e.to_string())?;
    temp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;

    use super::McpManager;
    use crate::mcp::{
        DEFAULT_CALL_TIMEOUT_MS, DEFAULT_STARTUP_TIMEOUT_MS, McpConfig, McpConfigStore,
        McpServerConfig, McpToolLoading, McpTransportConfig,
    };

    #[tokio::test]
    async fn manager_starts_in_lazy_standby_and_persists_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("mcp_servers.toml");
        let store = Arc::new(McpConfigStore::open(&path).expect("open"));
        let manager = McpManager::new(Arc::clone(&store), None);

        let cfg = McpConfig {
            servers: vec![McpServerConfig {
                id: "demo".to_owned(),
                enabled: true,
                description: "Demo server".to_owned(),
                transport: McpTransportConfig::Stdio {
                    command: "nonexistent-binary-not-spawned-at-startup".to_owned(),
                    args: Vec::new(),
                    cwd: None,
                    env: BTreeMap::new(),
                },
                tool_loading: McpToolLoading::OnDemand,
                startup_timeout_ms: DEFAULT_STARTUP_TIMEOUT_MS,
                call_timeout_ms: DEFAULT_CALL_TIMEOUT_MS,
            }],
        };
        manager.replace_config(cfg).await.expect("replace");

        // Must be in standby (not connected) without spawning the command.
        let statuses = manager.list_statuses().await.expect("statuses");
        assert_eq!(statuses.len(), 1);
        assert!(!statuses[0].connected);
        assert_eq!(statuses[0].cached_tools.len(), 0);
    }

    #[tokio::test]
    #[ignore = "requires local D:\\zword-v0.2.7-x86_64-pc-windows-msvc\\zword-mcp.exe"]
    async fn live_zword_mcp_stdio_handshake_discovery_and_catalog_cache() {
        let exe = Path::new(r"D:\zword-v0.2.7-x86_64-pc-windows-msvc\zword-mcp.exe");
        assert!(exe.exists(), "zword-mcp.exe must exist for live test");

        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("mcp_servers.toml");
        let store_dir = dir.path().join("zword-store");
        let config_store = Arc::new(McpConfigStore::open(&config_path).expect("open"));
        let manager = McpManager::new(Arc::clone(&config_store), None);

        manager
            .replace_config(McpConfig {
                servers: vec![McpServerConfig {
                    id: "zword".to_owned(),
                    enabled: true,
                    description: "Zword reverse engineering engine".to_owned(),
                    transport: McpTransportConfig::Stdio {
                        command: exe.to_string_lossy().into_owned(),
                        args: vec![
                            "--store".to_owned(),
                            store_dir.to_string_lossy().into_owned(),
                            "--tools".to_owned(),
                            "compact".to_owned(),
                        ],
                        cwd: Some(r"D:\zword-v0.2.7-x86_64-pc-windows-msvc".to_owned()),
                        env: BTreeMap::new(),
                    },
                    tool_loading: McpToolLoading::OnDemand,
                    startup_timeout_ms: 30_000,
                    call_timeout_ms: 30_000,
                }],
            })
            .await
            .expect("save zword config");

        let tested = manager.test_server("zword").await.expect("connect zword");
        assert!(
            !tested.tools.is_empty(),
            "zword-mcp should advertise at least one tool"
        );
        eprintln!(
            "LIVE zword-mcp discovered {} tools: {:?}",
            tested.tools.len(),
            tested
                .tools
                .iter()
                .take(8)
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
        );

        // Shut down live process, create a fresh manager, and verify disk catalog cache!
        manager.shutdown().await;
        let fresh_manager = McpManager::new(config_store, None);
        let cached = fresh_manager
            .discover_tools("zword", false, None)
            .await
            .expect("read cached catalog without spawning");
        assert_eq!(cached.len(), tested.tools.len());
        let statuses = fresh_manager.list_statuses().await.expect("statuses");
        assert!(
            !statuses[0].connected,
            "reading disk cache must not spawn child process"
        );
    }
}
