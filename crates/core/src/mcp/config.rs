//! Hot-reloading TOML configuration store for MCP servers (`mcp_servers.toml`),
//! inspired by DSH's `on-demand` / `eager` server configuration model.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;
use ts_rs::TS;

const MCP_CONFIG_VERSION: u32 = 1;
/// Default startup/handshake timeout in milliseconds (matches DSH default).
pub const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 30_000;
/// Default per-tool-call timeout in milliseconds.
pub const DEFAULT_CALL_TIMEOUT_MS: u64 = 90_000;

/// Errors returned while loading, validating, persisting, or invoking MCP servers.
#[derive(Debug, Error)]
pub enum McpError {
    /// Server configuration is invalid.
    #[error("{0}")]
    InvalidConfig(String),
    /// Reading, parsing, or writing `mcp_servers.toml` failed.
    #[error("{0}")]
    Store(String),
    /// Referenced MCP server does not exist or is disabled.
    #[error("MCP server `{0}` not found")]
    NotFound(String),
    /// Transport, handshake, or protocol failure.
    #[error("{0}")]
    Transport(String),
}

/// Strategy for exposing an MCP server's tools to the model (DSH-inspired).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum McpToolLoading {
    /// Lazy-load schemas via `mcp_list_tools` and invoke via `mcp_call` (default).
    #[default]
    OnDemand,
    /// Eagerly advertise discovered tools directly when connected.
    Eager,
}

/// Transport configuration for connecting to an MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransportConfig {
    /// Local child process communicating over newline-delimited JSON-RPC on stdio.
    Stdio {
        /// Executable path or command name.
        command: String,
        /// Command-line arguments.
        #[serde(default)]
        args: Vec<String>,
        /// Optional working directory for the child process.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        cwd: Option<String>,
        /// Additional environment variables passed to the child process.
        #[serde(default)]
        #[ts(type = "Record<string, string>")]
        env: BTreeMap<String, String>,
    },
    /// Remote or local Streamable HTTP MCP endpoint.
    Http {
        /// Endpoint URL (for example `http://127.0.0.1:8765/mcp`).
        url: String,
        /// Optional credential ID resolved via `CredentialStore` as `Authorization: Bearer`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        credential_id: Option<String>,
        /// Optional non-secret HTTP headers.
        #[serde(default)]
        #[ts(type = "Record<string, string>")]
        headers: BTreeMap<String, String>,
    },
}

/// Configuration for a single MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    /// Stable identifier used in `mcp__<id>__<tool>` namespaces (`[a-zA-Z0-9_-]`).
    pub id: String,
    /// Whether this server is enabled for agent use.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Optional human-readable description shown to the model during discovery.
    #[serde(default)]
    pub description: String,
    /// Connection transport (`stdio` or `http`).
    pub transport: McpTransportConfig,
    /// Tool schema loading strategy (`on_demand` by default).
    #[serde(default)]
    pub tool_loading: McpToolLoading,
    /// Handshake timeout in milliseconds.
    #[serde(default = "default_startup_timeout_ms")]
    #[ts(type = "number")]
    pub startup_timeout_ms: u64,
    /// Per-call timeout in milliseconds.
    #[serde(default = "default_call_timeout_ms")]
    #[ts(type = "number")]
    pub call_timeout_ms: u64,
}

const fn default_enabled() -> bool {
    true
}

const fn default_startup_timeout_ms() -> u64 {
    DEFAULT_STARTUP_TIMEOUT_MS
}

const fn default_call_timeout_ms() -> u64 {
    DEFAULT_CALL_TIMEOUT_MS
}

impl McpServerConfig {
    /// Validates and normalizes a server configuration.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::InvalidConfig`] when the server ID or transport is invalid.
    pub fn normalize(mut self) -> Result<Self, McpError> {
        self.id = self.id.trim().to_owned();
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(McpError::InvalidConfig(format!(
                "MCP server id `{}` must match ^[A-Za-z0-9_-]{{1,64}}$",
                self.id
            )));
        }
        self.description = self.description.trim().to_owned();
        self.startup_timeout_ms = self.startup_timeout_ms.clamp(1_000, 300_000);
        self.call_timeout_ms = self.call_timeout_ms.clamp(1_000, 600_000);

        match &mut self.transport {
            McpTransportConfig::Stdio { command, cwd, .. } => {
                *command = command.trim().to_owned();
                if command.is_empty() {
                    return Err(McpError::InvalidConfig(format!(
                        "MCP server `{}` stdio `command` must not be empty",
                        self.id
                    )));
                }
                if let Some(dir) = cwd {
                    let trimmed = dir.trim().to_owned();
                    if trimmed.is_empty() {
                        *cwd = None;
                    } else {
                        *cwd = Some(trimmed);
                    }
                }
            }
            McpTransportConfig::Http {
                url, credential_id, ..
            } => {
                *url = url.trim().to_owned();
                let parsed = url::Url::parse(url).map_err(|error| {
                    McpError::InvalidConfig(format!(
                        "MCP server `{}` has invalid URL: {error}",
                        self.id
                    ))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(McpError::InvalidConfig(format!(
                        "MCP server `{}` URL must use http or https with a host",
                        self.id
                    )));
                }
                if let Some(cred) = credential_id {
                    let trimmed = cred.trim().to_owned();
                    if trimmed.is_empty() {
                        *credential_id = None;
                    } else {
                        *credential_id = Some(trimmed);
                    }
                }
            }
        }
        Ok(self)
    }
}

/// Complete MCP configuration document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct McpConfig {
    /// Configured MCP servers.
    #[serde(default)]
    pub servers: Vec<McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug, Default)]
struct CachedConfig {
    stamp: Option<FileStamp>,
    config: McpConfig,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpConfigDocument {
    version: u32,
    #[serde(default)]
    servers: Vec<McpServerConfig>,
}

/// Thread-safe, hot-reloading store for [`McpConfig`].
pub struct McpConfigStore {
    path: Option<PathBuf>,
    cache: RwLock<CachedConfig>,
}

impl Default for McpConfigStore {
    fn default() -> Self {
        Self::in_memory(McpConfig::default())
    }
}

impl McpConfigStore {
    /// Creates an in-memory MCP config store.
    #[must_use]
    pub fn in_memory(config: McpConfig) -> Self {
        Self {
            path: None,
            cache: RwLock::new(CachedConfig {
                stamp: None,
                config,
            }),
        }
    }

    /// Opens a file-backed store at `path`. Missing file defaults to empty config.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] if an existing file cannot be read or parsed.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, McpError> {
        let store = Self {
            path: Some(path.into()),
            cache: RwLock::new(CachedConfig::default()),
        };
        let _ = store.snapshot()?;
        Ok(store)
    }

    /// Returns the backing file path, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the latest [`McpConfig`], hot-reloading from disk if modified.
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when reading or parsing fails.
    pub fn snapshot(&self) -> Result<McpConfig, McpError> {
        let Some(path) = &self.path else {
            let guard = self
                .cache
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Ok(guard.config.clone());
        };
        let disk_stamp = read_file_stamp(path)?;
        {
            let guard = self
                .cache
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stamp == disk_stamp {
                return Ok(guard.config.clone());
            }
        }
        let loaded = match disk_stamp {
            None => McpConfig::default(),
            Some(_) => load_config_file(path)?,
        };
        let mut guard = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.stamp = disk_stamp;
        guard.config = loaded.clone();
        Ok(loaded)
    }

    /// Validates, deduplicates, and atomically persists a replacement [`McpConfig`].
    ///
    /// # Errors
    ///
    /// Returns [`McpError`] when validation or persistence fails.
    pub fn replace(&self, config: McpConfig) -> Result<McpConfig, McpError> {
        let normalized = normalize_config(config)?;
        let mut guard = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let new_stamp = if let Some(path) = &self.path {
            write_config_file(path, &normalized)?;
            read_file_stamp(path)?
        } else {
            None
        };
        guard.stamp = new_stamp;
        guard.config = normalized.clone();
        Ok(normalized)
    }
}

fn normalize_config(config: McpConfig) -> Result<McpConfig, McpError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut servers = Vec::with_capacity(config.servers.len());
    for server in config.servers {
        let normalized = server.normalize()?;
        if !seen.insert(normalized.id.clone()) {
            return Err(McpError::InvalidConfig(format!(
                "duplicate MCP server id `{}`",
                normalized.id
            )));
        }
        servers.push(normalized);
    }
    Ok(McpConfig { servers })
}

fn read_file_stamp(path: &Path) -> Result<Option<FileStamp>, McpError> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(FileStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(McpError::Store(format!(
            "failed to stat MCP config `{}`: {error}",
            path.display()
        ))),
    }
}

fn load_config_file(path: &Path) -> Result<McpConfig, McpError> {
    let raw = fs::read_to_string(path).map_err(|error| {
        McpError::Store(format!(
            "failed to read MCP config `{}`: {error}",
            path.display()
        ))
    })?;
    let document: McpConfigDocument = toml::from_str(&raw).map_err(|error| {
        McpError::Store(format!(
            "failed to parse MCP config `{}`: {error}",
            path.display()
        ))
    })?;
    if document.version != MCP_CONFIG_VERSION {
        return Err(McpError::Store(format!(
            "unsupported MCP config version {} in `{}`",
            document.version,
            path.display()
        )));
    }
    normalize_config(McpConfig {
        servers: document.servers,
    })
}

fn write_config_file(path: &Path, config: &McpConfig) -> Result<(), McpError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| {
            McpError::Store(format!(
                "failed to create directory `{}` for MCP config: {error}",
                parent.display()
            ))
        })?;
    }
    let document = McpConfigDocument {
        version: MCP_CONFIG_VERSION,
        servers: config.servers.clone(),
    };
    let encoded = toml::to_string_pretty(&document)
        .map_err(|error| McpError::Store(format!("failed to serialize MCP config: {error}")))?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(parent).map_err(|error| {
        McpError::Store(format!(
            "failed to create temporary MCP config in `{}`: {error}",
            parent.display()
        ))
    })?;
    temp.write_all(encoded.as_bytes()).map_err(|error| {
        McpError::Store(format!("failed to write temporary MCP config: {error}"))
    })?;
    temp.as_file().sync_all().map_err(|error| {
        McpError::Store(format!("failed to sync temporary MCP config: {error}"))
    })?;
    temp.persist(path).map_err(|error| {
        McpError::Store(format!(
            "failed to persist MCP config `{}`: {error}",
            path.display()
        ))
    })?;
    Ok(())
}
