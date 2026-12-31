//! Configurable built-in web tools (`web_fetch` and `web_search`) with
//! pluggable backends and defense-in-depth against indirect prompt injection.

mod network;
mod sanitize;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use ts_rs::TS;

use crate::credential::{CredentialId, CredentialStore, ExposeSecret as _};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

use self::network::{fetch_direct, fetch_via_deepseek, search_via_deepseek};
use self::sanitize::{sanitize_untrusted_text, wrap_untrusted_web_content};

/// Built-in web fetch tool name.
pub const WEB_FETCH_TOOL_NAME: &str = "web_fetch";
/// Built-in web search tool name (`search_web` avoids colliding with `OpenAI`
/// Responses API's reserved server-side `web_search` tool type).
pub const WEB_SEARCH_TOOL_NAME: &str = "search_web";

/// Default DeepSeek-compatible API base URL (configurable in `web_tools.toml`).
pub const DEFAULT_DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";
const DEFAULT_TIMEOUT_MS: u64 = 20_000;
const DEFAULT_MAX_CHARS: usize = 16_000;
const MAX_ALLOWED_CHARS: usize = 48_000;

/// Errors returned while loading or saving `web_tools.toml`.
#[derive(Debug, Error)]
pub enum WebToolsError {
    /// Reading, parsing, or persisting `web_tools.toml` failed.
    #[error("{0}")]
    Store(String),
}

/// Pluggable backend for `web_fetch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WebFetchBackend {
    /// Disabled (`web_fetch` is not exposed to models).
    Disabled,
    /// Built-in SSRF-hardened direct HTTP fetcher with HTML/Unicode sanitization.
    #[default]
    Direct,
    /// DeepSeek-compatible `POST {base_url}/v1/tools/fetch` API.
    DeepseekApi {
        /// Base URL (for example `https://api.deepseek.com` or a custom gateway).
        base_url: String,
        /// Credential ID resolved via `CredentialStore` as `Authorization: Bearer`.
        credential_id: String,
    },
}

/// Pluggable backend for `web_search`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WebSearchBackend {
    /// Disabled (`web_search` is not exposed to models).
    #[default]
    Disabled,
    /// DeepSeek-compatible `POST {base_url}/v1/tools/search` API.
    DeepseekApi {
        /// Base URL (for example `https://api.deepseek.com` or a custom gateway).
        base_url: String,
        /// Credential ID resolved via `CredentialStore` as `Authorization: Bearer`.
        credential_id: String,
    },
}

/// Persisted configuration for built-in web tools (`web_tools.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebToolsConfig {
    /// Backend used by `web_fetch` (`direct` by default).
    #[serde(default)]
    pub fetch: WebFetchBackend,
    /// Backend used by `web_search` (`disabled` by default).
    #[serde(default)]
    pub search: WebSearchBackend,
    /// Per-request network timeout in milliseconds.
    #[serde(default = "default_timeout_ms")]
    #[ts(type = "number")]
    pub timeout_ms: u64,
    /// Maximum extracted characters returned by `web_fetch`.
    #[serde(default = "default_max_chars")]
    #[ts(type = "number")]
    pub max_chars: usize,
}

const fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

const fn default_max_chars() -> usize {
    DEFAULT_MAX_CHARS
}

impl Default for WebToolsConfig {
    fn default() -> Self {
        Self {
            fetch: WebFetchBackend::Direct,
            search: WebSearchBackend::Disabled,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_chars: DEFAULT_MAX_CHARS,
        }
    }
}

/// Hot-reloading store for `web_tools.toml`.
#[derive(Debug)]
pub struct WebToolsStore {
    path: Option<PathBuf>,
    config: RwLock<WebToolsConfig>,
}

impl Default for WebToolsStore {
    fn default() -> Self {
        Self {
            path: None,
            config: RwLock::new(WebToolsConfig::default()),
        }
    }
}

impl WebToolsStore {
    /// Loads `web_tools.toml` from `path` (defaulting cleanly if missing).
    ///
    /// # Errors
    ///
    /// Returns [`WebToolsError::Store`] if `path` exists and cannot be read or parsed.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, WebToolsError> {
        let path = path.into();
        let config = read_config(&path)?;
        Ok(Self {
            path: Some(path),
            config: RwLock::new(config),
        })
    }

    /// Returns a snapshot of the current configuration.
    #[must_use]
    pub fn current(&self) -> WebToolsConfig {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Validates, persists atomically, and activates `next`.
    ///
    /// # Errors
    ///
    /// Returns [`WebToolsError::Store`] if validation or atomic persistence fails.
    pub fn replace(&self, mut next: WebToolsConfig) -> Result<WebToolsConfig, WebToolsError> {
        next.timeout_ms = next.timeout_ms.clamp(2_000, 120_000);
        next.max_chars = next.max_chars.clamp(1_000, MAX_ALLOWED_CHARS);
        normalize_fetch_backend(&mut next.fetch)?;
        normalize_search_backend(&mut next.search)?;

        if let Some(path) = &self.path {
            write_config(path, &next)?;
        }
        *self.config.write().unwrap_or_else(PoisonError::into_inner) = next.clone();
        Ok(next)
    }
}

fn normalize_fetch_backend(backend: &mut WebFetchBackend) -> Result<(), WebToolsError> {
    if let WebFetchBackend::DeepseekApi {
        base_url,
        credential_id,
    } = backend
    {
        *base_url = base_url.trim().to_owned();
        if base_url.is_empty() {
            DEFAULT_DEEPSEEK_BASE_URL.clone_into(base_url);
        }
        *credential_id = credential_id.trim().to_owned();
        if credential_id.is_empty() {
            return Err(WebToolsError::Store(
                "fetch backend `credential_id` must not be empty".to_owned(),
            ));
        }
    }
    Ok(())
}

fn normalize_search_backend(backend: &mut WebSearchBackend) -> Result<(), WebToolsError> {
    if let WebSearchBackend::DeepseekApi {
        base_url,
        credential_id,
    } = backend
    {
        *base_url = base_url.trim().to_owned();
        if base_url.is_empty() {
            DEFAULT_DEEPSEEK_BASE_URL.clone_into(base_url);
        }
        *credential_id = credential_id.trim().to_owned();
        if credential_id.is_empty() {
            return Err(WebToolsError::Store(
                "search backend `credential_id` must not be empty".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Built-in `web_fetch` tool with prompt-injection boundary framing.
pub struct WebFetchTool {
    store: Arc<WebToolsStore>,
    credentials: Arc<dyn CredentialStore>,
}

impl std::fmt::Debug for WebFetchTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebFetchTool").finish_non_exhaustive()
    }
}

impl WebFetchTool {
    /// Creates a new `web_fetch` tool backed by `store` and `credentials`.
    #[must_use]
    pub fn new(store: Arc<WebToolsStore>, credentials: Arc<dyn CredentialStore>) -> Self {
        Self { store, credentials }
    }
}

#[async_trait]
impl Tool for WebFetchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WEB_FETCH_TOOL_NAME.to_owned(),
            description: "Fetch an HTTP/HTTPS web page and return sanitized readable text/Markdown wrapped in an untrusted-data boundary.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Target HTTP or HTTPS URL to fetch."
                    },
                    "max_chars": {
                        "type": "integer",
                        "minimum": 500,
                        "maximum": 48000,
                        "description": "Optional character cap for the returned content."
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, _context: &ToolContext, arguments: Value) -> ToolOutput {
        let Some(url) = arguments
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolOutput::error("missing required string parameter `url`");
        };

        let cfg = self.store.current();
        let requested_max = arguments
            .get("max_chars")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .map_or(cfg.max_chars, |v| v.clamp(500, cfg.max_chars));
        let timeout = Duration::from_millis(cfg.timeout_ms);

        let fetched = match cfg.fetch {
            WebFetchBackend::Disabled => {
                return ToolOutput::error("web_fetch is disabled in settings");
            }
            WebFetchBackend::Direct => fetch_direct(url, timeout).await,
            WebFetchBackend::DeepseekApi {
                base_url,
                credential_id,
            } => {
                let token = match resolve_bearer(&self.credentials, &credential_id).await {
                    Ok(secret) => secret,
                    Err(error) => return ToolOutput::error(error),
                };
                fetch_via_deepseek(&base_url, &token, url, timeout).await
            }
        };

        match fetched {
            Ok(page) => {
                let mut body = String::new();
                if let Some(title) = page.title {
                    let _ = writeln!(body, "Title: {title}\n");
                }
                let sanitized = sanitize_untrusted_text(&page.content, requested_max);
                body.push_str(&sanitized);
                ToolOutput::success(wrap_untrusted_web_content(
                    "web_fetch",
                    &page.final_url,
                    &body,
                ))
            }
            Err(error) => ToolOutput::error(error),
        }
    }
}

/// Built-in `web_search` tool with prompt-injection boundary framing.
pub struct WebSearchTool {
    store: Arc<WebToolsStore>,
    credentials: Arc<dyn CredentialStore>,
}

impl std::fmt::Debug for WebSearchTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSearchTool").finish_non_exhaustive()
    }
}

impl WebSearchTool {
    /// Creates a new `web_search` tool backed by `store` and `credentials`.
    #[must_use]
    pub fn new(store: Arc<WebToolsStore>, credentials: Arc<dyn CredentialStore>) -> Self {
        Self { store, credentials }
    }
}

#[async_trait]
impl Tool for WebSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WEB_SEARCH_TOOL_NAME.to_owned(),
            description: "Search the web using the configured search backend and return sanitized titles, URLs, and snippets wrapped in an untrusted-data boundary.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query string (max 128 characters)."
                    },
                    "count": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 20,
                        "description": "Number of results to return (default 8)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, _context: &ToolContext, arguments: Value) -> ToolOutput {
        let Some(query) = arguments
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolOutput::error("missing required string parameter `query`");
        };
        let count = arguments
            .get("count")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(8)
            .clamp(1, 20);

        let cfg = self.store.current();
        let timeout = Duration::from_millis(cfg.timeout_ms);

        let results = match cfg.search {
            WebSearchBackend::Disabled => {
                return ToolOutput::error("web_search is disabled in settings");
            }
            WebSearchBackend::DeepseekApi {
                base_url,
                credential_id,
            } => {
                let token = match resolve_bearer(&self.credentials, &credential_id).await {
                    Ok(secret) => secret,
                    Err(error) => return ToolOutput::error(error),
                };
                search_via_deepseek(&base_url, &token, query, count, false, timeout).await
            }
        };

        match results {
            Ok(items) => {
                let mut body = String::new();
                if items.is_empty() {
                    body.push_str("No search results found.");
                } else {
                    for (idx, item) in items.iter().enumerate() {
                        let title = sanitize_untrusted_text(&item.title, 240);
                        let snippet = sanitize_untrusted_text(&item.snippet, 600);
                        let _ = writeln!(body, "{}. {title}\n   URL: {}", idx + 1, item.url);
                        if let Some(site) = &item.site_name {
                            let safe_site = sanitize_untrusted_text(site, 80);
                            let _ = write!(body, "   Site: {safe_site}");
                            if let Some(date) = &item.date {
                                let safe_date = sanitize_untrusted_text(date, 40);
                                let _ = write!(body, " ({safe_date})");
                            }
                            body.push('\n');
                        }
                        if !snippet.is_empty() {
                            let _ = writeln!(body, "   Summary: {snippet}");
                        }
                    }
                }
                ToolOutput::success(wrap_untrusted_web_content("search_web", query, &body))
            }
            Err(error) => ToolOutput::error(error),
        }
    }
}

async fn resolve_bearer(
    credentials: &Arc<dyn CredentialStore>,
    credential_id: &str,
) -> Result<String, String> {
    let id = CredentialId::new(credential_id.to_owned())
        .map_err(|error| format!("invalid credential_id `{credential_id}`: {error}"))?;
    let secret = credentials
        .resolve(&id)
        .await
        .map_err(|error| format!("failed to read credential `{credential_id}`: {error}"))?
        .ok_or_else(|| format!("credential `{credential_id}` not found in credential store"))?;
    Ok(secret.expose_secret().to_owned())
}

fn read_config(path: &Path) -> Result<WebToolsConfig, WebToolsError> {
    match fs::read_to_string(path) {
        Ok(raw) => toml::from_str(&raw).map_err(|error| {
            WebToolsError::Store(format!(
                "failed to parse web tools config `{}`: {error}",
                path.display()
            ))
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(WebToolsConfig::default()),
        Err(error) => Err(WebToolsError::Store(format!(
            "failed to read web tools config `{}`: {error}",
            path.display()
        ))),
    }
}

fn write_config(path: &Path, config: &WebToolsConfig) -> Result<(), WebToolsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            WebToolsError::Store(format!(
                "failed to create web tools config dir `{}`: {error}",
                parent.display()
            ))
        })?;
    }
    let serialized = toml::to_string_pretty(config).map_err(|error| {
        WebToolsError::Store(format!("failed to serialize web tools config: {error}"))
    })?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, serialized).map_err(|error| {
        WebToolsError::Store(format!(
            "failed to write temp web tools config `{}`: {error}",
            tmp.display()
        ))
    })?;
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        WebToolsError::Store(format!(
            "failed to replace web tools config `{}`: {error}",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_persists_and_reloads_web_tools_config() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("web_tools.toml");
        let store = WebToolsStore::open(&path).expect("open default");
        assert_eq!(store.current().fetch, WebFetchBackend::Direct);
        assert_eq!(store.current().search, WebSearchBackend::Disabled);

        let updated = store
            .replace(WebToolsConfig {
                fetch: WebFetchBackend::DeepseekApi {
                    base_url: "https://api.deepseek.com".to_owned(),
                    credential_id: "ds-key".to_owned(),
                },
                search: WebSearchBackend::DeepseekApi {
                    base_url: "https://api.deepseek.com".to_owned(),
                    credential_id: "ds-key".to_owned(),
                },
                timeout_ms: 15_000,
                max_chars: 12_000,
            })
            .expect("replace");
        assert_eq!(updated.timeout_ms, 15_000);

        let reloaded = WebToolsStore::open(&path).expect("reload");
        assert_eq!(reloaded.current(), updated);
    }
}
