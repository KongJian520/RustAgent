//! TOML application configuration.

use std::env;
use std::fs;
use std::net::IpAddr;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use harness_core::ModelOptions;
use serde::Deserialize;

const CONFIG_PATH_ENV: &str = "HARNESS_CONFIG";
const DEFAULT_CONFIG_PATH: &str = "harness.toml";

/// Validated application configuration loaded from TOML.
#[derive(Debug, Clone)]
pub struct Config {
    /// HTTP listen IP address.
    pub ip: IpAddr,
    /// HTTP listen port.
    pub port: u16,
    /// `tracing` filter directive.
    pub log_filter: String,
    /// Credential store configuration.
    pub credentials: CredentialsConfig,
    /// Directory containing provider configuration fragments.
    pub providers_dir: PathBuf,
    /// Session persistence configuration.
    pub session: SessionConfig,
    /// Agent execution configuration.
    pub agent: AgentConfig,
    /// Conversation compaction configuration.
    pub compaction: CompactionConfig,
}

/// Session persistence configuration.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Path to the SQLite session database file.
    ///
    /// Relative paths are resolved against the process current working directory.
    pub database_path: PathBuf,
}

/// Local credential store configuration.
#[derive(Debug, Clone)]
pub struct CredentialsConfig {
    /// Path to the credentials document.
    pub path: PathBuf,
}

/// Agent execution configuration.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// Optional system prompt.
    pub system_prompt: Option<String>,
    /// Workspace root directory for file tools.
    pub workspace_root: PathBuf,
    /// Maximum model calls in one turn.
    pub max_steps: NonZeroUsize,
    /// Model request options.
    pub model_options: ModelOptions,
}

/// Conversation compaction configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionConfig {
    /// Whether automatic compaction runs before a turn.
    pub enabled: bool,
    /// Estimated context utilization percentage (`1..=100`) that triggers
    /// automatic compaction.
    pub threshold_percent: u8,
    /// Number of recent user turns kept verbatim after compaction.
    pub keep_recent_turns: usize,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_COMPACTION_ENABLED,
            threshold_percent: DEFAULT_COMPACTION_THRESHOLD_PERCENT,
            keep_recent_turns: DEFAULT_COMPACTION_KEEP_RECENT_TURNS,
        }
    }
}

const DEFAULT_COMPACTION_ENABLED: bool = true;
const DEFAULT_COMPACTION_THRESHOLD_PERCENT: u8 = 85;
const DEFAULT_COMPACTION_KEEP_RECENT_TURNS: usize = 2;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    ip: String,
    port: u16,
    log: FileLogConfig,
    credentials: FileCredentialsConfig,
    providers: FileProvidersConfig,
    session: FileSessionConfig,
    agent: FileAgentConfig,
    #[serde(default)]
    compaction: FileCompactionConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSessionConfig {
    database_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileCredentialsConfig {
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileLogConfig {
    filter: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileProvidersConfig {
    dir: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileAgentConfig {
    system_prompt: Option<String>,
    #[serde(default = "default_workspace_root")]
    workspace_root: String,
    max_steps: usize,
    #[serde(default)]
    model_options: FileModelOptions,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileCompactionConfig {
    #[serde(default = "default_compaction_enabled")]
    enabled: bool,
    #[serde(default = "default_compaction_threshold_percent")]
    threshold_percent: u8,
    #[serde(default = "default_compaction_keep_recent_turns")]
    keep_recent_turns: usize,
}

impl Default for FileCompactionConfig {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_COMPACTION_ENABLED,
            threshold_percent: DEFAULT_COMPACTION_THRESHOLD_PERCENT,
            keep_recent_turns: DEFAULT_COMPACTION_KEEP_RECENT_TURNS,
        }
    }
}

const fn default_compaction_enabled() -> bool {
    DEFAULT_COMPACTION_ENABLED
}

const fn default_compaction_threshold_percent() -> u8 {
    DEFAULT_COMPACTION_THRESHOLD_PERCENT
}

const fn default_compaction_keep_recent_turns() -> usize {
    DEFAULT_COMPACTION_KEEP_RECENT_TURNS
}

fn default_workspace_root() -> String {
    ".".to_owned()
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileModelOptions {
    max_tokens: Option<u32>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    stop_sequences: Option<Vec<String>>,
}

impl Config {
    /// Loads configuration from `HARNESS_CONFIG` or `harness.toml`.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration file cannot be read or fails
    /// validation.
    pub fn load() -> Result<Self> {
        let path = env::var_os(CONFIG_PATH_ENV)
            .map_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH), PathBuf::from);
        Self::load_from_path(&path)
    }

    /// Loads configuration from an explicit path.
    ///
    /// # Errors
    ///
    /// Returns an error when the configuration file cannot be read or fails
    /// validation.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config `{}`", path.display()))?;
        Self::from_toml(&raw)
            .with_context(|| format!("failed to parse config `{}`", path.display()))
    }

    /// Parses and validates configuration from a TOML string.
    ///
    /// # Errors
    ///
    /// Returns an error when the TOML is invalid or a configuration value is
    /// outside its valid domain.
    pub fn from_toml(raw: &str) -> Result<Self> {
        let file: FileConfig = toml::from_str(raw).context("invalid TOML configuration")?;
        let ip = file
            .ip
            .trim()
            .parse::<IpAddr>()
            .context("`ip` must be a valid IP address")?;
        if file.port == 0 {
            bail!("`port` must be greater than 0");
        }
        let log_filter = Self::required_string(&file.log.filter, "`log.filter`")?;
        let credentials = CredentialsConfig {
            path: PathBuf::from(Self::required_string(
                &file.credentials.path,
                "`credentials.path`",
            )?),
        };
        let providers_dir = PathBuf::from(Self::required_string(
            &file.providers.dir,
            "`providers.dir`",
        )?);
        let session = SessionConfig {
            database_path: PathBuf::from(Self::required_string(
                &file.session.database_path,
                "`session.database_path`",
            )?),
        };
        let max_steps = NonZeroUsize::new(file.agent.max_steps)
            .context("`agent.max_steps` must be greater than 0")?;
        let system_prompt = file
            .agent
            .system_prompt
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let workspace_root = PathBuf::from(Self::required_string(
            &file.agent.workspace_root,
            "`agent.workspace_root`",
        )?);
        let agent = AgentConfig {
            system_prompt,
            workspace_root,
            max_steps,
            model_options: ModelOptions {
                max_tokens: file.agent.model_options.max_tokens,
                temperature: file.agent.model_options.temperature,
                top_p: file.agent.model_options.top_p,
                stop_sequences: file.agent.model_options.stop_sequences,
            },
        };
        if !(1..=100).contains(&file.compaction.threshold_percent) {
            bail!("`compaction.threshold_percent` must be between 1 and 100");
        }
        if !(1..=100).contains(&file.compaction.keep_recent_turns) {
            bail!("`compaction.keep_recent_turns` must be between 1 and 100");
        }
        let compaction = CompactionConfig {
            enabled: file.compaction.enabled,
            threshold_percent: file.compaction.threshold_percent,
            keep_recent_turns: file.compaction.keep_recent_turns,
        };
        Ok(Self {
            ip,
            port: file.port,
            log_filter,
            credentials,
            providers_dir,
            session,
            agent,
            compaction,
        })
    }

    fn required_string(value: &str, field: &str) -> Result<String> {
        let value = value.trim().to_owned();
        if value.is_empty() {
            bail!("{field} must not be empty");
        }
        Ok(value)
    }
}
