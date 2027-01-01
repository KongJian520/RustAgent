//! TOML application configuration.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use axum::http::{HeaderName, HeaderValue};
pub use harness_core::compaction::CompactionConfig;
use harness_core::{
    CacheControl, ModelOptions, ReasoningEffort, SecretString, ServiceTier, ToolChoice, Verbosity,
};
use serde::{Deserialize, Serialize};

const CONFIG_PATH_ENV: &str = "HARNESS_CONFIG";
const APP_DIR_NAME: &str = "ai-harness";
const CONFIG_FILE_NAME: &str = "harness.toml";
const PRESETS_FILE_NAME: &str = "presets.toml";
const WORKSPACE_POLICY_FILE_NAME: &str = "workspace_policy.toml";
const DEFAULT_MAX_STEPS: usize = 32;
const DEFAULT_TURN_TIMEOUT_SECS: u64 = 600;
const DEFAULT_GENERATE_TITLES: bool = true;

/// Validated application configuration loaded from TOML.
#[derive(Debug, Clone)]
pub struct Config {
    /// HTTP listen IP address.
    pub ip: IpAddr,
    /// HTTP listen port.
    pub port: u16,
    /// Optional local password authentication settings.
    pub auth: AuthConfig,
    /// `tracing` filter directive.
    pub log_filter: String,
    /// Credential store configuration.
    pub credentials: CredentialsConfig,
    /// Directory containing provider configuration fragments.
    pub providers_dir: PathBuf,
    /// Path to the custom agent preset store.
    ///
    /// Relative paths are resolved against the config file's directory.
    pub presets_path: PathBuf,
    /// Session persistence configuration.
    pub session: SessionConfig,
    /// Agent execution configuration.
    pub agent: AgentConfig,
    /// Conversation compaction configuration.
    pub compaction: CompactionConfig,
}

/// Local password authentication configuration.
#[derive(Clone, Default)]
pub struct AuthConfig {
    /// Optional password for unlocking the HTTP API and web UI.
    ///
    /// Can also be supplied via the `HARNESS_PASSWORD` environment variable.
    /// When neither is set, a random password is generated on startup.
    pub password: Option<SecretString>,
}

impl std::fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthConfig")
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

/// Session persistence configuration.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Path to the SQLite session database file.
    ///
    /// Relative paths are resolved against the config file's directory.
    pub database_path: PathBuf,
    /// Optional root directory for per-session managed workspaces.
    ///
    /// When omitted, defaults to a `sessions` directory alongside
    /// [`Self::database_path`].
    pub workspaces_dir: Option<PathBuf>,
    /// Path to the hot-reloading system-wide workspace allowlist policy file.
    ///
    /// Relative paths are resolved against the config file's directory.
    pub workspace_policy_path: PathBuf,
}

impl SessionConfig {
    /// Returns the effective base directory for per-session managed workspaces.
    #[must_use]
    pub fn resolved_workspaces_dir(&self) -> PathBuf {
        if let Some(dir) = &self.workspaces_dir {
            return dir.clone();
        }
        self.database_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(
                || PathBuf::from("sessions"),
                |parent| parent.join("sessions"),
            )
    }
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
    /// Whether a short model-generated title is generated after the first turn.
    pub generate_titles: bool,
    /// Model request options.
    pub model_options: ModelOptions,
    /// Session todo validation, stale reminder, and auto-continuation settings.
    pub todo: harness_core::TodoConfig,
}

const DEFAULT_COMPACTION_ENABLED: bool = true;
const DEFAULT_COMPACTION_THRESHOLD_PERCENT: u8 = 85;
const DEFAULT_COMPACTION_KEEP_RECENT_TURNS: usize = 2;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    ip: String,
    port: u16,
    #[serde(default, skip_serializing_if = "FileAuthConfig::is_empty")]
    auth: FileAuthConfig,
    log: FileLogConfig,
    credentials: FileCredentialsConfig,
    providers: FileProvidersConfig,
    #[serde(default)]
    presets: FilePresetsConfig,
    session: FileSessionConfig,
    agent: FileAgentConfig,
    #[serde(default)]
    compaction: FileCompactionConfig,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileAuthConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}

impl std::fmt::Debug for FileAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileAuthConfig")
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl FileAuthConfig {
    const fn is_empty(&self) -> bool {
        self.password.is_none()
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileSessionConfig {
    database_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspaces_dir: Option<String>,
    #[serde(default = "default_workspace_policy_path")]
    workspace_policy_path: String,
}

fn default_workspace_policy_path() -> String {
    WORKSPACE_POLICY_FILE_NAME.to_owned()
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
struct FilePresetsConfig {
    #[serde(default = "default_presets_path")]
    path: String,
}

impl Default for FilePresetsConfig {
    fn default() -> Self {
        Self {
            path: default_presets_path(),
        }
    }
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
    #[serde(default = "default_generate_titles")]
    generate_titles: bool,
    #[serde(default)]
    model_options: FileModelOptions,
    #[serde(default, skip_serializing_if = "FileTodoConfig::is_default")]
    todo: FileTodoConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTodoReminderConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_todo_stale_tool_calls")]
    stale_tool_calls: usize,
    #[serde(default = "default_todo_window_before")]
    window_before: usize,
    #[serde(default = "default_todo_window_after")]
    window_after: usize,
}

impl Default for FileTodoReminderConfig {
    fn default() -> Self {
        let d = harness_core::agent::todo::TodoReminderConfig::default();
        Self {
            enabled: d.enabled,
            stale_tool_calls: d.stale_tool_calls,
            window_before: d.window_before,
            window_after: d.window_after,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTodoAutoContinueConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_todo_max_continuations")]
    max_continuations: usize,
}

impl Default for FileTodoAutoContinueConfig {
    fn default() -> Self {
        let d = harness_core::agent::todo::TodoAutoContinueConfig::default();
        Self {
            enabled: d.enabled,
            max_continuations: d.max_continuations,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileTodoConfig {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    allow_parallel_in_progress: bool,
    #[serde(default = "default_todo_max_items")]
    max_items: usize,
    #[serde(default = "default_todo_max_content_chars")]
    max_content_chars: usize,
    #[serde(default)]
    reminder: FileTodoReminderConfig,
    #[serde(default)]
    auto_continue: FileTodoAutoContinueConfig,
}

impl Default for FileTodoConfig {
    fn default() -> Self {
        let d = harness_core::TodoConfig::default();
        Self {
            enabled: d.enabled,
            allow_parallel_in_progress: d.allow_parallel_in_progress,
            max_items: d.max_items,
            max_content_chars: d.max_content_chars,
            reminder: FileTodoReminderConfig::default(),
            auto_continue: FileTodoAutoContinueConfig::default(),
        }
    }
}

impl FileTodoConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn from_domain(config: &harness_core::TodoConfig) -> Self {
        Self {
            enabled: config.enabled,
            allow_parallel_in_progress: config.allow_parallel_in_progress,
            max_items: config.max_items,
            max_content_chars: config.max_content_chars,
            reminder: FileTodoReminderConfig {
                enabled: config.reminder.enabled,
                stale_tool_calls: config.reminder.stale_tool_calls,
                window_before: config.reminder.window_before,
                window_after: config.reminder.window_after,
            },
            auto_continue: FileTodoAutoContinueConfig {
                enabled: config.auto_continue.enabled,
                max_continuations: config.auto_continue.max_continuations,
            },
        }
    }

    fn into_domain(self) -> Result<harness_core::TodoConfig> {
        if self.max_items == 0 {
            bail!("`agent.todo.max_items` must be at least 1");
        }
        if self.max_content_chars < 16 {
            bail!("`agent.todo.max_content_chars` must be at least 16");
        }
        Ok(harness_core::TodoConfig {
            enabled: self.enabled,
            allow_parallel_in_progress: self.allow_parallel_in_progress,
            max_items: self.max_items,
            max_content_chars: self.max_content_chars,
            reminder: harness_core::agent::todo::TodoReminderConfig {
                enabled: self.reminder.enabled,
                stale_tool_calls: self.reminder.stale_tool_calls,
                window_before: self.reminder.window_before,
                window_after: self.reminder.window_after,
            },
            auto_continue: harness_core::agent::todo::TodoAutoContinueConfig {
                enabled: self.auto_continue.enabled,
                max_continuations: self.auto_continue.max_continuations,
            },
        })
    }
}

const fn default_true() -> bool {
    true
}

fn default_todo_max_items() -> usize {
    harness_core::TodoConfig::default().max_items
}

fn default_todo_max_content_chars() -> usize {
    harness_core::TodoConfig::default().max_content_chars
}

fn default_todo_stale_tool_calls() -> usize {
    harness_core::agent::todo::TodoReminderConfig::default().stale_tool_calls
}

fn default_todo_window_before() -> usize {
    harness_core::agent::todo::TodoReminderConfig::default().window_before
}

fn default_todo_window_after() -> usize {
    harness_core::agent::todo::TodoReminderConfig::default().window_after
}

fn default_todo_max_continuations() -> usize {
    harness_core::agent::todo::TodoAutoContinueConfig::default().max_continuations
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

fn default_presets_path() -> String {
    PRESETS_FILE_NAME.to_owned()
}

const fn default_generate_titles() -> bool {
    DEFAULT_GENERATE_TITLES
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
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verbosity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_usage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    normalize_reasoning_content: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_header_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_read_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extra_headers: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extra_body: Option<toml::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    capture_raw_body: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_raw_frames: Option<bool>,
}

impl FileModelOptions {
    /// Validates file-level option strings and maps them onto the public
    /// provider-neutral domain options. Omitted values stay unset so provider
    /// defaults are never overridden implicitly.
    fn into_model_options(self) -> Result<ModelOptions> {
        let reasoning_effort = self
            .reasoning_effort
            .as_deref()
            .map(parse_reasoning_effort)
            .transpose()?;
        let verbosity = self.verbosity.as_deref().map(parse_verbosity).transpose()?;
        let service_tier = self
            .service_tier
            .as_deref()
            .map(parse_service_tier)
            .transpose()?;
        let tool_choice = self
            .tool_choice
            .as_deref()
            .map(parse_tool_choice)
            .transpose()?;
        let cache_control = self
            .cache_control
            .as_deref()
            .map(parse_cache_control)
            .transpose()?;
        let prompt_cache_key = self
            .prompt_cache_key
            .map(|value| {
                let value = value.trim().to_owned();
                if value.is_empty() {
                    bail!("`agent.model_options.prompt_cache_key` must not be empty");
                }
                Ok(value)
            })
            .transpose()?;
        let extra_headers = validate_extra_headers(self.extra_headers)?;
        let extra_body = self
            .extra_body
            .map(toml_to_json)
            .transpose()
            .context("`agent.model_options.extra_body` is not JSON-compatible")?;
        Ok(ModelOptions {
            max_tokens: self.max_tokens,
            temperature: self.temperature,
            top_p: self.top_p,
            stop_sequences: self.stop_sequences,
            reasoning_effort,
            verbosity,
            include_reasoning: self.include_reasoning,
            include_usage: self.include_usage,
            normalize_reasoning_content: self.normalize_reasoning_content,
            seed: self.seed,
            service_tier,
            tool_choice,
            // `response_format` is reserved for internal utilities such as compaction.
            response_format: None,
            prompt_cache_key,
            cache_control,
            stream_header_timeout_secs: positive_timeout(
                self.stream_header_timeout_secs,
                "`agent.model_options.stream_header_timeout_secs`",
            )?,
            stream_read_timeout_secs: positive_timeout(
                self.stream_read_timeout_secs,
                "`agent.model_options.stream_read_timeout_secs`",
            )?,
            extra_headers,
            extra_body,
            capture_raw_body: self.capture_raw_body,
            log_raw_frames: self.log_raw_frames,
        })
    }

    /// Serializes domain options into their TOML-facing representation.
    ///
    /// `response_format` is intentionally omitted: it is an internal request
    /// utility and has no global configuration surface.
    fn from_model_options(options: &ModelOptions) -> Result<Self> {
        Ok(Self {
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            top_p: options.top_p,
            stop_sequences: options.stop_sequences.clone(),
            reasoning_effort: options.reasoning_effort.map(format_reasoning_effort),
            verbosity: options.verbosity.map(format_verbosity),
            include_reasoning: options.include_reasoning,
            include_usage: options.include_usage,
            normalize_reasoning_content: options.normalize_reasoning_content,
            seed: options.seed,
            service_tier: options.service_tier.map(format_service_tier),
            tool_choice: options.tool_choice.as_ref().map(format_tool_choice),
            prompt_cache_key: options.prompt_cache_key.clone(),
            cache_control: options.cache_control.map(format_cache_control),
            stream_header_timeout_secs: options.stream_header_timeout_secs,
            stream_read_timeout_secs: options.stream_read_timeout_secs,
            extra_headers: (!options.extra_headers.is_empty())
                .then(|| options.extra_headers.clone()),
            extra_body: options
                .extra_body
                .as_ref()
                .map(json_to_toml)
                .transpose()
                .context("`agent.model_options.extra_body` cannot be represented in TOML")?,
            capture_raw_body: options.capture_raw_body,
            log_raw_frames: options.log_raw_frames,
        })
    }
}

fn parse_reasoning_effort(raw: &str) -> Result<ReasoningEffort> {
    let value = raw.trim();
    let normalized = value.to_ascii_lowercase();
    if let Some(budget) = normalized.strip_prefix("budget:") {
        let budget = budget.trim().parse::<u32>().map_err(|_| {
            anyhow!(
                "`agent.model_options.reasoning_effort` budget must be a non-negative integer; \
                 got `{value}`"
            )
        })?;
        return Ok(ReasoningEffort::Budget(budget));
    }
    match normalized.as_str() {
        "zero" | "none" => Ok(ReasoningEffort::Zero),
        "minimal" => Ok(ReasoningEffort::Minimal),
        "low" => Ok(ReasoningEffort::Low),
        "medium" => Ok(ReasoningEffort::Medium),
        "high" => Ok(ReasoningEffort::High),
        "xhigh" => Ok(ReasoningEffort::XHigh),
        "max" => Ok(ReasoningEffort::Max),
        _ => bail!(
            "`agent.model_options.reasoning_effort` must be one of zero, none, minimal, low, \
             medium, high, xhigh, max, or `budget:<tokens>`; got `{value}`"
        ),
    }
}

fn format_reasoning_effort(effort: ReasoningEffort) -> String {
    match effort {
        ReasoningEffort::Zero => "zero".to_owned(),
        ReasoningEffort::Minimal => "minimal".to_owned(),
        ReasoningEffort::Low => "low".to_owned(),
        ReasoningEffort::Medium => "medium".to_owned(),
        ReasoningEffort::High => "high".to_owned(),
        ReasoningEffort::XHigh => "xhigh".to_owned(),
        ReasoningEffort::Max => "max".to_owned(),
        ReasoningEffort::Budget(tokens) => format!("budget:{tokens}"),
    }
}

fn parse_verbosity(raw: &str) -> Result<Verbosity> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => Ok(Verbosity::Low),
        "medium" => Ok(Verbosity::Medium),
        "high" => Ok(Verbosity::High),
        _ => bail!(
            "`agent.model_options.verbosity` must be one of low, medium, high; got `{}`",
            raw.trim()
        ),
    }
}

fn format_verbosity(verbosity: Verbosity) -> String {
    match verbosity {
        Verbosity::Low => "low",
        Verbosity::Medium => "medium",
        Verbosity::High => "high",
    }
    .to_owned()
}

fn parse_service_tier(raw: &str) -> Result<ServiceTier> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "flex" => Ok(ServiceTier::Flex),
        "auto" => Ok(ServiceTier::Auto),
        "default" => Ok(ServiceTier::Default),
        _ => bail!(
            "`agent.model_options.service_tier` must be one of flex, auto, default; got `{}`",
            raw.trim()
        ),
    }
}

fn format_service_tier(tier: ServiceTier) -> String {
    match tier {
        ServiceTier::Flex => "flex",
        ServiceTier::Auto => "auto",
        ServiceTier::Default => "default",
    }
    .to_owned()
}

fn parse_tool_choice(raw: &str) -> Result<ToolChoice> {
    let value = raw.trim();
    if let Some(name) = value.strip_prefix("tool:") {
        let name = name.trim();
        if name.is_empty() {
            bail!("`agent.model_options.tool_choice` requires a non-empty tool name after `tool:`");
        }
        return Ok(ToolChoice::Tool(name.to_owned()));
    }
    match value.to_ascii_lowercase().as_str() {
        "auto" => Ok(ToolChoice::Auto),
        "none" => Ok(ToolChoice::None),
        "required" => Ok(ToolChoice::Required),
        _ => bail!(
            "`agent.model_options.tool_choice` must be auto, none, required, or `tool:<name>`; \
             got `{value}`"
        ),
    }
}

fn format_tool_choice(choice: &ToolChoice) -> String {
    match choice {
        ToolChoice::Auto => "auto".to_owned(),
        ToolChoice::None => "none".to_owned(),
        ToolChoice::Required => "required".to_owned(),
        ToolChoice::Tool(name) => format!("tool:{name}"),
    }
}

fn parse_cache_control(raw: &str) -> Result<CacheControl> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ephemeral" => Ok(CacheControl::Ephemeral),
        "memory" => Ok(CacheControl::Memory),
        "ephemeral5m" => Ok(CacheControl::Ephemeral5m),
        "ephemeral1h" => Ok(CacheControl::Ephemeral1h),
        "ephemeral24h" => Ok(CacheControl::Ephemeral24h),
        _ => bail!(
            "`agent.model_options.cache_control` must be one of ephemeral, memory, ephemeral5m, \
             ephemeral1h, ephemeral24h; got `{}`",
            raw.trim()
        ),
    }
}

fn format_cache_control(cache_control: CacheControl) -> String {
    match cache_control {
        CacheControl::Ephemeral => "ephemeral",
        CacheControl::Memory => "memory",
        CacheControl::Ephemeral5m => "ephemeral5m",
        CacheControl::Ephemeral1h => "ephemeral1h",
        CacheControl::Ephemeral24h => "ephemeral24h",
    }
    .to_owned()
}

fn positive_timeout(value: Option<u64>, field: &str) -> Result<Option<u64>> {
    if value == Some(0) {
        bail!("{field} must be greater than 0");
    }
    Ok(value)
}

fn validate_extra_headers(
    headers: Option<BTreeMap<String, String>>,
) -> Result<BTreeMap<String, String>> {
    let Some(headers) = headers else {
        return Ok(BTreeMap::new());
    };
    for (name, value) in &headers {
        if HeaderName::from_bytes(name.as_bytes()).is_err() {
            bail!(
                "`agent.model_options.extra_headers` contains an invalid HTTP header name `{name}`"
            );
        }
        if HeaderValue::from_str(value).is_err() {
            // Never echo the value: extra headers commonly carry credentials.
            bail!(
                "`agent.model_options.extra_headers` contains an invalid HTTP header value for `{name}`"
            );
        }
    }
    Ok(headers)
}

fn toml_to_json(value: toml::Value) -> Result<serde_json::Value> {
    serde_json::to_value(value).context("unsupported TOML value")
}

fn json_to_toml(value: &serde_json::Value) -> Result<toml::Value> {
    match value {
        serde_json::Value::Null => {
            bail!("TOML cannot represent null; remove null values from `extra_body`")
        }
        serde_json::Value::Bool(flag) => Ok(toml::Value::Boolean(*flag)),
        serde_json::Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Ok(toml::Value::Integer(integer))
            } else if let Some(unsigned) = number.as_u64() {
                let integer = i64::try_from(unsigned).map_err(|_| {
                    anyhow!("integer {unsigned} does not fit in a signed 64-bit TOML integer")
                })?;
                Ok(toml::Value::Integer(integer))
            } else if let Some(float) = number.as_f64() {
                Ok(toml::Value::Float(float))
            } else {
                bail!("number cannot be represented in TOML")
            }
        }
        serde_json::Value::String(text) => Ok(toml::Value::String(text.clone())),
        serde_json::Value::Array(items) => items
            .iter()
            .map(json_to_toml)
            .collect::<Result<Vec<_>>>()
            .map(toml::Value::Array),
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(key, item)| Ok((key.clone(), json_to_toml(item)?)))
            .collect::<Result<toml::Table>>()
            .map(toml::Value::Table),
    }
}

impl Default for Config {
    fn default() -> Self {
        let config_dir = default_config_dir();
        let data_dir = default_data_dir();
        Self {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 8080,
            auth: AuthConfig::default(),
            log_filter: "info".to_owned(),
            credentials: CredentialsConfig {
                path: config_dir.join("credentials.toml"),
            },
            providers_dir: config_dir.join("providers.d"),
            presets_path: config_dir.join(PRESETS_FILE_NAME),
            session: SessionConfig {
                database_path: data_dir.join("sessions.sqlite3"),
                workspaces_dir: None,
                workspace_policy_path: config_dir.join(WORKSPACE_POLICY_FILE_NAME),
            },
            agent: AgentConfig {
                system_prompt: Some(
                    "You are a helpful assistant. Use tools when needed.".to_owned(),
                ),
                workspace_root: PathBuf::from("."),
                max_steps: NonZeroUsize::new(DEFAULT_MAX_STEPS).unwrap_or(NonZeroUsize::MIN),
                turn_timeout: Some(Duration::from_secs(DEFAULT_TURN_TIMEOUT_SECS)),
                generate_titles: DEFAULT_GENERATE_TITLES,
                model_options: ModelOptions::default(),
                todo: harness_core::TodoConfig::default(),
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
        let presets_path =
            PathBuf::from(Self::required_string(&file.presets.path, "`presets.path`")?);
        let workspaces_dir = file
            .session
            .workspaces_dir
            .map(|value| {
                Self::required_string(&value, "`session.workspaces_dir`").map(PathBuf::from)
            })
            .transpose()?;
        let workspace_policy_path = PathBuf::from(Self::required_string(
            &file.session.workspace_policy_path,
            "`session.workspace_policy_path`",
        )?);
        let session = SessionConfig {
            database_path: PathBuf::from(Self::required_string(
                &file.session.database_path,
                "`session.database_path`",
            )?),
            workspaces_dir,
            workspace_policy_path,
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
        let model_options = file.agent.model_options.into_model_options()?;
        let todo = file.agent.todo.into_domain()?;
        let agent = AgentConfig {
            system_prompt,
            workspace_root,
            max_steps,
            turn_timeout,
            generate_titles: file.agent.generate_titles,
            model_options,
            todo,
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
        let auth = AuthConfig {
            password: file
                .auth
                .password
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .map(SecretString::from),
        };
        Ok(Self {
            ip,
            port: file.port,
            auth,
            log_filter,
            credentials,
            providers_dir,
            presets_path,
            session,
            agent,
            compaction,
        })
    }

    fn write_to_path(&self, path: &Path) -> Result<()> {
        let file = FileConfig {
            ip: self.ip.to_string(),
            port: self.port,
            auth: FileAuthConfig::default(),
            log: FileLogConfig {
                filter: self.log_filter.clone(),
            },
            credentials: FileCredentialsConfig {
                path: self.credentials.path.to_string_lossy().into_owned(),
            },
            providers: FileProvidersConfig {
                dir: self.providers_dir.to_string_lossy().into_owned(),
            },
            presets: FilePresetsConfig {
                path: self.presets_path.to_string_lossy().into_owned(),
            },
            session: FileSessionConfig {
                database_path: self.session.database_path.to_string_lossy().into_owned(),
                workspaces_dir: self
                    .session
                    .workspaces_dir
                    .as_ref()
                    .map(|dir| dir.to_string_lossy().into_owned()),
                workspace_policy_path: self
                    .session
                    .workspace_policy_path
                    .to_string_lossy()
                    .into_owned(),
            },
            agent: FileAgentConfig {
                system_prompt: self.agent.system_prompt.clone(),
                workspace_root: self.agent.workspace_root.to_string_lossy().into_owned(),
                max_steps: self.agent.max_steps.get(),
                turn_timeout_secs: self.agent.turn_timeout.map(|timeout| timeout.as_secs()),
                generate_titles: self.agent.generate_titles,
                model_options: FileModelOptions::from_model_options(&self.agent.model_options)?,
                todo: FileTodoConfig::from_domain(&self.agent.todo),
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
        self.presets_path = resolve_from(base, std::mem::take(&mut self.presets_path));
        self.session.database_path =
            resolve_from(base, std::mem::take(&mut self.session.database_path));
        self.session.workspaces_dir = self
            .session
            .workspaces_dir
            .take()
            .map(|dir| resolve_from(base, dir));
        self.session.workspace_policy_path = resolve_from(
            base,
            std::mem::take(&mut self.session.workspace_policy_path),
        );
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

#[cfg(test)]
mod tests {
    use harness_core::ResponseFormat;

    use super::*;

    fn full_model_options() -> ModelOptions {
        let mut extra_headers = BTreeMap::new();
        extra_headers.insert("X-Trace".to_owned(), "trace-value".to_owned());
        ModelOptions {
            max_tokens: Some(2_048),
            temperature: Some(0.25),
            top_p: Some(0.9),
            stop_sequences: Some(vec!["STOP".to_owned()]),
            reasoning_effort: Some(ReasoningEffort::Budget(4_096)),
            verbosity: Some(Verbosity::High),
            include_reasoning: Some(true),
            include_usage: Some(true),
            normalize_reasoning_content: Some(false),
            seed: Some(42),
            service_tier: Some(ServiceTier::Flex),
            tool_choice: Some(ToolChoice::Tool("lookup".to_owned())),
            response_format: None,
            prompt_cache_key: Some("cache-key".to_owned()),
            cache_control: Some(CacheControl::Ephemeral1h),
            stream_header_timeout_secs: Some(10),
            stream_read_timeout_secs: Some(30),
            extra_headers,
            extra_body: Some(serde_json::json!({
                "custom": {"flag": true},
                "items": [1, 2]
            })),
            capture_raw_body: Some(false),
            log_raw_frames: Some(true),
        }
    }

    #[test]
    fn writes_and_reloads_every_configurable_model_option() {
        let mut config = Config::default();
        config.agent.model_options = full_model_options();
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("nested/harness.toml");

        config.write_to_path(&path).expect("write config");
        let raw = fs::read_to_string(&path).expect("read config");
        let parsed = Config::from_toml(&raw).expect("parse written config");

        // ModelOptions does not implement PartialEq; its Debug form covers every field.
        assert_eq!(
            format!("{:?}", parsed.agent.model_options),
            format!("{:?}", config.agent.model_options)
        );
        assert_eq!(
            parsed.agent.model_options.reasoning_effort,
            Some(ReasoningEffort::Budget(4_096))
        );
        assert_eq!(
            parsed.agent.model_options.tool_choice,
            Some(ToolChoice::Tool("lookup".to_owned()))
        );
        assert_eq!(
            parsed.agent.model_options.extra_body,
            Some(serde_json::json!({
                "custom": {"flag": true},
                "items": [1, 2]
            }))
        );
    }

    #[test]
    fn written_defaults_leave_optional_model_options_unset() {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("harness.toml");
        Config::default()
            .write_to_path(&path)
            .expect("write default config");
        let raw = fs::read_to_string(&path).expect("read config");
        let parsed = Config::from_toml(&raw).expect("parse default config");
        let options = parsed.agent.model_options;

        assert_eq!(options.reasoning_effort, None);
        assert_eq!(options.verbosity, None);
        assert_eq!(options.include_reasoning, None);
        assert_eq!(options.include_usage, None);
        assert_eq!(options.normalize_reasoning_content, None);
        assert_eq!(options.seed, None);
        assert_eq!(options.service_tier, None);
        assert_eq!(options.tool_choice, None);
        assert_eq!(options.prompt_cache_key, None);
        assert_eq!(options.cache_control, None);
        assert_eq!(options.stream_header_timeout_secs, None);
        assert_eq!(options.stream_read_timeout_secs, None);
        assert!(options.extra_headers.is_empty());
        assert_eq!(options.extra_body, None);
        assert_eq!(options.capture_raw_body, None);
        assert_eq!(options.log_raw_frames, None);
        assert_eq!(options.response_format, None);
        assert!(!raw.contains("reasoning_effort"));
        assert!(!raw.contains("response_format"));
    }

    #[test]
    fn serialization_omits_internal_response_format() {
        let mut config = Config::default();
        config.agent.model_options.response_format = Some(ResponseFormat::JsonMode);
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("harness.toml");

        config.write_to_path(&path).expect("write config");
        let raw = fs::read_to_string(&path).expect("read config");
        assert!(
            !raw.contains("response_format"),
            "internal response format must not be written: {raw}"
        );
        let parsed = Config::from_toml(&raw).expect("parse written config");
        assert_eq!(parsed.agent.model_options.response_format, None);
    }

    #[test]
    fn extra_body_rejects_values_toml_cannot_represent() {
        let error = json_to_toml(&serde_json::json!({"nullable": null}))
            .expect_err("null must not be representable");
        assert!(
            format!("{error:#}").contains("TOML cannot represent null"),
            "unexpected error: {error:#}"
        );

        let error = json_to_toml(&serde_json::json!(u64::MAX)).expect_err("u64 overflow");
        assert!(
            format!("{error:#}").contains("signed 64-bit TOML integer"),
            "unexpected error: {error:#}"
        );
    }

    #[test]
    fn todo_config_parses_validates_and_round_trips() {
        let mut config = Config::default();
        config.agent.todo.allow_parallel_in_progress = true;
        config.agent.todo.max_items = 25;
        config.agent.todo.max_content_chars = 160;
        config.agent.todo.reminder.stale_tool_calls = 3;
        config.agent.todo.reminder.window_before = 2;
        config.agent.todo.reminder.window_after = 4;
        config.agent.todo.auto_continue.enabled = false;
        config.agent.todo.auto_continue.max_continuations = 1;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("harness.toml");
        config.write_to_path(&path).expect("write config");
        let raw = fs::read_to_string(&path).expect("read config");
        assert!(raw.contains("[agent.todo]"));
        let parsed = Config::from_toml(&raw).expect("parse config");
        assert_eq!(parsed.agent.todo, config.agent.todo);

        let bad_items = raw.replace("max_items = 25", "max_items = 0");
        assert!(Config::from_toml(&bad_items).is_err());

        let bad_chars = raw.replace("max_content_chars = 160", "max_content_chars = 8");
        assert!(Config::from_toml(&bad_chars).is_err());
    }
}
