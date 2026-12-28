//! TOML application configuration.

use std::env;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use harness_core::ModelOptions;
pub use harness_core::compaction::CompactionConfig;
use serde::{Deserialize, Serialize};

const CONFIG_PATH_ENV: &str = "HARNESS_CONFIG";
const APP_DIR_NAME: &str = "ai-harness";
const CONFIG_FILE_NAME: &str = "harness.toml";
const DEFAULT_MAX_STEPS: usize = 32;
const DEFAULT_TURN_TIMEOUT_SECS: u64 = 600;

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
    /// Optional per-turn execution timeout.
    pub turn_timeout: Option<Duration>,
    /// Model request options.
    pub model_options: ModelOptions,
}

const DEFAULT_COMPACTION_ENABLED: bool = true;
const DEFAULT_COMPACTION_THRESHOLD_PERCENT: u8 = 85;
const DEFAULT_COMPACTION_KEEP_RECENT_TURNS: usize = 2;

#[derive(Debug, Deserialize, Serialize)]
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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileSessionConfig {
    database_path: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileCredentialsConfig {
    path: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileLogConfig {
    filter: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileProvidersConfig {
    dir: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileAgentConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    system_prompt: Option<String>,
    #[serde(default = "default_workspace_root")]
    workspace_root: String,
    max_steps: usize,
    #[serde(default)]
    turn_timeout_secs: Option<u64>,
    #[serde(default)]
    model_options: FileModelOptions,
}

#[derive(Debug, Deserialize, Serialize)]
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

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileModelOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<Vec<String>>,
}

impl Default for Config {
    fn default() -> Self {
        let config_dir = default_config_dir();
        let data_dir = default_data_dir();
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 8080,
            log_filter: "info".to_owned(),
            credentials: CredentialsConfig {
                path: config_dir.join("credentials.toml"),
            },
            providers_dir: config_dir.join("providers.d"),
            session: SessionConfig {
                database_path: data_dir.join("sessions.sqlite3"),
            },
            agent: AgentConfig {
                system_prompt: Some(
                    "You are a helpful assistant. Use tools when needed.".to_owned(),
                ),
                workspace_root: PathBuf::from("."),
                max_steps: NonZeroUsize::new(DEFAULT_MAX_STEPS).unwrap_or(NonZeroUsize::MIN),
                turn_timeout: Some(Duration::from_secs(DEFAULT_TURN_TIMEOUT_SECS)),
                model_options: ModelOptions::default(),
            },
            compaction: CompactionConfig::default(),
        }
    }
}

impl Config {
    /// Loads configuration from `HARNESS_CONFIG` or the user config directory.
    ///
    /// The default path is the platform-specific config directory for
    /// `ai-harness`. When the file does not exist, a default configuration is
    /// written there and returned.
    ///
    /// # Errors
    ///
    /// Returns an error when the default config cannot be written, the
    /// configuration file cannot be read, or validation fails.
    pub fn load() -> Result<Self> {
        let path = env::var_os(CONFIG_PATH_ENV).map_or_else(default_config_path, PathBuf::from);
        Self::load_or_create_from_path(&path)
    }

    /// Loads configuration from `path`, creating a default file if it is missing.
    ///
    /// # Errors
    ///
    /// Returns an error when the default file cannot be written, the existing
    /// configuration file cannot be read, or validation fails.
    pub fn load_or_create_from_path(path: &Path) -> Result<Self> {
        if path.exists() {
            return Self::load_from_path(path);
        }
        let config = Self::default();
        config.write_to_path(path)?;
        Ok(config)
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
        let mut config = Self::from_toml(&raw)
            .with_context(|| format!("failed to parse config `{}`", path.display()))?;
        let base = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(base) = base {
            config.resolve_relative_paths(base);
        }
        Ok(config)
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
        if file.agent.turn_timeout_secs == Some(0) {
            bail!("`agent.turn_timeout_secs` must be greater than 0");
        }
        let turn_timeout = file.agent.turn_timeout_secs.map(Duration::from_secs);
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
            turn_timeout,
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

    fn write_to_path(&self, path: &Path) -> Result<()> {
        let file = FileConfig {
            ip: self.ip.to_string(),
            port: self.port,
            log: FileLogConfig {
                filter: self.log_filter.clone(),
            },
            credentials: FileCredentialsConfig {
                path: self.credentials.path.to_string_lossy().into_owned(),
            },
            providers: FileProvidersConfig {
                dir: self.providers_dir.to_string_lossy().into_owned(),
            },
            session: FileSessionConfig {
                database_path: self.session.database_path.to_string_lossy().into_owned(),
            },
            agent: FileAgentConfig {
                system_prompt: self.agent.system_prompt.clone(),
                workspace_root: self.agent.workspace_root.to_string_lossy().into_owned(),
                max_steps: self.agent.max_steps.get(),
                turn_timeout_secs: self.agent.turn_timeout.map(|timeout| timeout.as_secs()),
                model_options: FileModelOptions {
                    max_tokens: self.agent.model_options.max_tokens,
                    temperature: self.agent.model_options.temperature,
                    top_p: self.agent.model_options.top_p,
                    stop_sequences: self.agent.model_options.stop_sequences.clone(),
                },
            },
            compaction: FileCompactionConfig {
                enabled: self.compaction.enabled,
                threshold_percent: self.compaction.threshold_percent,
                keep_recent_turns: self.compaction.keep_recent_turns,
            },
        };
        let raw = toml::to_string_pretty(&file).context("failed to serialize default config")?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| {
                anyhow::anyhow!(
                    "failed to create config directory `{}`: {error}",
                    parent.display()
                )
            })?;
        }
        fs::write(path, raw)
            .with_context(|| format!("failed to write default config `{}`", path.display()))
    }

    fn resolve_relative_paths(&mut self, base: &Path) {
        self.credentials.path = resolve_from(base, std::mem::take(&mut self.credentials.path));
        self.providers_dir = resolve_from(base, std::mem::take(&mut self.providers_dir));
        self.session.database_path =
            resolve_from(base, std::mem::take(&mut self.session.database_path));
    }

    fn required_string(value: &str, field: &str) -> Result<String> {
        let value = value.trim().to_owned();
        if value.is_empty() {
            bail!("{field} must not be empty");
        }
        Ok(value)
    }
}

fn default_config_dir() -> PathBuf {
    dirs::config_dir().map_or_else(|| fallback_app_dir("config"), |dir| dir.join(APP_DIR_NAME))
}

fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .map_or_else(|| fallback_app_dir("data"), |dir| dir.join(APP_DIR_NAME))
}

fn fallback_app_dir(kind: &str) -> PathBuf {
    // Never fall back to the process working directory, which is often the repo.
    std::env::temp_dir().join(APP_DIR_NAME).join(kind)
}

fn default_config_path() -> PathBuf {
    default_config_dir().join(CONFIG_FILE_NAME)
}

fn resolve_from(base: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}
