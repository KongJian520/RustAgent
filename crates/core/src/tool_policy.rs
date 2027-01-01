//! Tool execution permission policy, hot-reloading TOML store, rule evaluator,
//! HITL approval broker, and structured audit log contracts.

mod approval;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tempfile::NamedTempFile;
use thiserror::Error;
use ts_rs::TS;

use crate::SessionStoreError;

pub use approval::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, AuthorizationOutcome, PendingApproval,
    ToolAuthorizer,
};

const POLICY_VERSION: u32 = 1;
const MAX_AUDIT_ARGS_CHARS: usize = 512;

/// Built-in tools that only read state and default to `default_read_only`.
const READ_ONLY_TOOLS: &[&str] = &[
    "read",
    "read_image",
    "glob",
    "grep",
    "current_time",
    "mcp_list_tools",
    "load_skill",
    "todo_write",
    "subagent",
];

/// Multi-word CLI tools where the first two tokens form a natural approval prefix
/// (for example `cargo test` or `git status`).
const TWO_TOKEN_COMMANDS: &[&str] = &[
    "cargo", "git", "pnpm", "npm", "yarn", "docker", "kubectl", "rustup", "go", "python",
    "python3", "uv", "gh", "pip", "pip3",
];

/// Errors returned while loading, validating, persisting, or resolving tool policies.
#[derive(Debug, Error)]
pub enum ToolPolicyError {
    /// One of the supplied policy rules is invalid.
    #[error("{0}")]
    InvalidRule(String),
    /// Reading, parsing, or writing the policy file failed.
    #[error("{0}")]
    Store(String),
    /// Referenced pending approval does not exist or already resolved.
    #[error("approval `{0}` not found")]
    ApprovalNotFound(String),
}

/// Action taken when a tool call matches a permission rule or default policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ToolPermissionAction {
    /// Execute immediately without prompting the user.
    Allow,
    /// Pause execution and ask the user for approval.
    Ask,
    /// Reject execution immediately without prompting the user.
    Deny,
}

/// One tool permission rule persisted in `tool_permissions.toml` or held per session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ToolPermissionRule {
    /// Exact tool name (`read`, `write`, `exec`, `mcp__github__search`) or wildcard
    /// pattern (`*`, `mcp__github__*`, `mcp__*`).
    pub tool: String,
    /// Optional command prefix filter (used for `exec` tool calls).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub command_prefix: Option<String>,
    /// Decision applied when this rule matches.
    pub action: ToolPermissionAction,
}

impl ToolPermissionRule {
    /// Validates and normalizes a rule.
    ///
    /// # Errors
    ///
    /// Returns [`ToolPolicyError::InvalidRule`] when `tool` is empty or
    /// `command_prefix` is empty/whitespace.
    pub fn normalize(self) -> Result<Self, ToolPolicyError> {
        let tool = self.tool.trim().to_owned();
        if tool.is_empty() {
            return Err(ToolPolicyError::InvalidRule(
                "permission rule `tool` must not be empty".to_owned(),
            ));
        }
        let command_prefix = match self.command_prefix {
            Some(prefix) => {
                let trimmed = prefix.trim().to_owned();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }
            None => None,
        };
        Ok(Self {
            tool,
            command_prefix,
            action: self.action,
        })
    }

    /// Formats a human-readable identifier for audit logs.
    #[must_use]
    pub fn describe(&self) -> String {
        match &self.command_prefix {
            Some(prefix) => format!("{}({})", self.tool, prefix),
            None => self.tool.clone(),
        }
    }

    /// Returns `true` when this rule matches the supplied tool name and optional command.
    #[must_use]
    pub fn matches(&self, tool_name: &str, command: Option<&str>) -> bool {
        if !matches_tool_pattern(&self.tool, tool_name) {
            return false;
        }
        match &self.command_prefix {
            None => true,
            Some(prefix) => command.is_some_and(|cmd| matches_command_prefix(prefix, cmd)),
        }
    }
}

/// System-wide tool permission policy shared across every session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ToolPermissionPolicy {
    /// Default action for read-only built-in tools (`read`, `glob`, `grep`, `current_time`).
    pub default_read_only: ToolPermissionAction,
    /// Default action for mutating, execution, and external MCP tools.
    pub default_mutating: ToolPermissionAction,
    /// Explicit permission rules evaluated with precedence `deny > allow > ask`.
    pub rules: Vec<ToolPermissionRule>,
}

impl Default for ToolPermissionPolicy {
    fn default() -> Self {
        Self {
            default_read_only: ToolPermissionAction::Allow,
            default_mutating: ToolPermissionAction::Ask,
            rules: Vec::new(),
        }
    }
}

impl ToolPermissionPolicy {
    /// Evaluates the effective action and matched rule label for a tool call.
    ///
    /// Precedence across global + session rules:
    /// 1. Any matching `Deny` rule
    /// 2. Any matching `Allow` rule
    /// 3. Any matching `Ask` rule
    /// 4. `default_read_only` for read-only built-in tools, otherwise `default_mutating`
    #[must_use]
    pub fn evaluate(
        &self,
        tool_name: &str,
        arguments: &Value,
        session_rules: &[ToolPermissionRule],
    ) -> (ToolPermissionAction, String) {
        let command = extract_command(tool_name, arguments);

        // 1. Deny always wins (global first, then session).
        if let Some(rule) = self.rules.iter().chain(session_rules.iter()).find(|rule| {
            rule.action == ToolPermissionAction::Deny && rule.matches(tool_name, command)
        }) {
            return (
                ToolPermissionAction::Deny,
                format!("deny:{}", rule.describe()),
            );
        }

        // 2. Explicit allow (session or global).
        if let Some(rule) = session_rules.iter().find(|rule| {
            rule.action == ToolPermissionAction::Allow && rule.matches(tool_name, command)
        }) {
            return (
                ToolPermissionAction::Allow,
                format!("session:{}", rule.describe()),
            );
        }
        if let Some(rule) = self.rules.iter().find(|rule| {
            rule.action == ToolPermissionAction::Allow && rule.matches(tool_name, command)
        }) {
            return (
                ToolPermissionAction::Allow,
                format!("global:{}", rule.describe()),
            );
        }

        // 3. Explicit ask.
        if let Some(rule) = self.rules.iter().chain(session_rules.iter()).find(|rule| {
            rule.action == ToolPermissionAction::Ask && rule.matches(tool_name, command)
        }) {
            return (
                ToolPermissionAction::Ask,
                format!("ask:{}", rule.describe()),
            );
        }

        // 4. Risk-class default.
        if is_read_only_tool(tool_name) {
            (self.default_read_only, "default:read_only".to_owned())
        } else {
            (self.default_mutating, "default:mutating".to_owned())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug, Default)]
struct CachedPolicy {
    stamp: Option<FileStamp>,
    policy: ToolPermissionPolicy,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyDocument {
    version: u32,
    #[serde(default = "default_read_only_action")]
    default_read_only: ToolPermissionAction,
    #[serde(default = "default_mutating_action")]
    default_mutating: ToolPermissionAction,
    #[serde(default)]
    rules: Vec<ToolPermissionRule>,
}

const fn default_read_only_action() -> ToolPermissionAction {
    ToolPermissionAction::Allow
}

const fn default_mutating_action() -> ToolPermissionAction {
    ToolPermissionAction::Ask
}

/// Thread-safe, hot-reloading store for [`ToolPermissionPolicy`].
///
/// Mirrors [`crate::WorkspacePolicyStore`]: reads check file metadata and
/// reload automatically when modified on disk; writes validate, deduplicate,
/// and persist atomically.
pub struct ToolPermissionStore {
    path: Option<PathBuf>,
    cache: RwLock<CachedPolicy>,
}

impl Default for ToolPermissionStore {
    fn default() -> Self {
        Self::in_memory(ToolPermissionPolicy::default())
    }
}

impl ToolPermissionStore {
    /// Creates an in-memory policy store without disk persistence.
    #[must_use]
    pub fn in_memory(policy: ToolPermissionPolicy) -> Self {
        Self {
            path: None,
            cache: RwLock::new(CachedPolicy {
                stamp: None,
                policy,
            }),
        }
    }

    /// Opens a file-backed policy store at `path`.
    ///
    /// A missing file uses [`ToolPermissionPolicy::default`].
    ///
    /// # Errors
    ///
    /// Returns [`ToolPolicyError`] when an existing file cannot be read,
    /// parsed, or validated.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ToolPolicyError> {
        let store = Self {
            path: Some(path.into()),
            cache: RwLock::new(CachedPolicy::default()),
        };
        let _ = store.snapshot()?;
        Ok(store)
    }

    /// Returns the backing file path, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the latest [`ToolPermissionPolicy`], hot-reloading from disk if changed.
    ///
    /// # Errors
    ///
    /// Returns [`ToolPolicyError`] when the backing file is unreadable or invalid.
    pub fn snapshot(&self) -> Result<ToolPermissionPolicy, ToolPolicyError> {
        let Some(path) = &self.path else {
            let guard = self
                .cache
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Ok(guard.policy.clone());
        };

        let disk_stamp = read_file_stamp(path)?;
        {
            let guard = self
                .cache
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.stamp == disk_stamp {
                return Ok(guard.policy.clone());
            }
        }

        let loaded = match disk_stamp {
            None => ToolPermissionPolicy::default(),
            Some(_) => load_policy_file(path)?,
        };
        let mut guard = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.stamp = disk_stamp;
        guard.policy = loaded.clone();
        Ok(loaded)
    }

    /// Validates, normalizes, and replaces the stored [`ToolPermissionPolicy`].
    ///
    /// # Errors
    ///
    /// Returns [`ToolPolicyError`] when any rule is invalid or disk persistence fails.
    pub fn replace(
        &self,
        policy: ToolPermissionPolicy,
    ) -> Result<ToolPermissionPolicy, ToolPolicyError> {
        let normalized = normalize_policy(policy)?;
        let mut guard = self
            .cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let new_stamp = if let Some(path) = &self.path {
            write_policy_file(path, &normalized)?;
            read_file_stamp(path)?
        } else {
            None
        };
        guard.stamp = new_stamp;
        guard.policy = normalized.clone();
        Ok(normalized)
    }

    /// Appends or updates a single rule in the stored policy and persists it.
    ///
    /// If a rule with the same `(tool, command_prefix)` already exists, its
    /// action is updated in place.
    ///
    /// # Errors
    ///
    /// Returns [`ToolPolicyError`] when the rule is invalid or persistence fails.
    pub fn upsert_rule(
        &self,
        rule: ToolPermissionRule,
    ) -> Result<ToolPermissionPolicy, ToolPolicyError> {
        let rule = rule.normalize()?;
        let mut policy = self.snapshot()?;
        if let Some(existing) = policy
            .rules
            .iter_mut()
            .find(|item| item.tool == rule.tool && item.command_prefix == rule.command_prefix)
        {
            existing.action = rule.action;
        } else {
            policy.rules.push(rule);
        }
        self.replace(policy)
    }
}

/// Decision recorded in a tool audit log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ToolAuditDecision {
    /// Allowed automatically by default or explicit allow rule.
    AutoAllowed,
    /// Approved by the user for a single invocation.
    AllowOnce,
    /// Approved by the user for the remainder of the session.
    AllowSession,
    /// Approved by the user and persisted globally.
    AllowGlobal,
    /// Denied automatically by an explicit deny rule.
    PolicyDenied,
    /// Denied interactively by the user.
    UserDenied,
    /// Cancelled before execution completed (for example, turn stopped).
    Cancelled,
}

impl ToolAuditDecision {
    /// Canonical snake-case string stored in SQLite.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AutoAllowed => "auto_allowed",
            Self::AllowOnce => "allow_once",
            Self::AllowSession => "allow_session",
            Self::AllowGlobal => "allow_global",
            Self::PolicyDenied => "policy_denied",
            Self::UserDenied => "user_denied",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parses a stored snake-case string.
    #[must_use]
    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "auto_allowed" => Some(Self::AutoAllowed),
            "allow_once" => Some(Self::AllowOnce),
            "allow_session" => Some(Self::AllowSession),
            "allow_global" => Some(Self::AllowGlobal),
            "policy_denied" => Some(Self::PolicyDenied),
            "user_denied" => Some(Self::UserDenied),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// Execution outcome recorded in a tool audit log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ToolAuditOutcome {
    /// Tool executed and returned [`crate::ToolStatus::Success`].
    Success,
    /// Tool executed and returned [`crate::ToolStatus::Error`].
    Error,
    /// Tool was denied before execution.
    Denied,
    /// Tool or approval wait was cancelled.
    Cancelled,
}

impl ToolAuditOutcome {
    /// Canonical snake-case string stored in SQLite.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
        }
    }

    /// Parses a stored snake-case string.
    #[must_use]
    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "success" => Some(Self::Success),
            "error" => Some(Self::Error),
            "denied" => Some(Self::Denied),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// Insert payload for a single tool execution audit entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewToolAuditEntry {
    /// RFC 3339 UTC timestamp.
    pub timestamp: String,
    /// Session identifier.
    pub session_id: String,
    /// Turn identifier.
    pub turn_id: String,
    /// Tool call identifier.
    pub call_id: String,
    /// Model-facing tool name.
    pub tool_name: String,
    /// Origin of the tool (`builtin` or `mcp:<server>`).
    pub tool_source: String,
    /// Redacted, bounded JSON summary of tool arguments.
    pub arguments_summary: String,
    /// Authorization decision taken.
    pub decision: ToolAuditDecision,
    /// Matched rule or default policy label, if any.
    pub matched_rule: Option<String>,
    /// Final execution outcome.
    pub outcome: ToolAuditOutcome,
    /// Wall-clock execution duration in milliseconds (0 if denied/cancelled before running).
    pub duration_ms: u64,
}

/// Persisted tool execution audit entry returned by queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ToolAuditEntry {
    /// Monotonic audit log entry identifier.
    #[ts(type = "number")]
    pub id: i64,
    /// RFC 3339 UTC timestamp.
    pub timestamp: String,
    /// Session identifier.
    pub session_id: String,
    /// Turn identifier.
    pub turn_id: String,
    /// Tool call identifier.
    pub call_id: String,
    /// Model-facing tool name.
    pub tool_name: String,
    /// Origin of the tool (`builtin` or `mcp:<server>`).
    pub tool_source: String,
    /// Redacted, bounded JSON summary of tool arguments.
    pub arguments_summary: String,
    /// Authorization decision taken.
    pub decision: ToolAuditDecision,
    /// Matched rule or default policy label, if any.
    pub matched_rule: Option<String>,
    /// Final execution outcome.
    pub outcome: ToolAuditOutcome,
    /// Wall-clock execution duration in milliseconds.
    #[ts(type = "number")]
    pub duration_ms: u64,
}

/// Query filter for listing tool audit entries (newest first).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolAuditFilter {
    /// Optional exact session filter.
    pub session_id: Option<String>,
    /// Optional exact tool name filter.
    pub tool_name: Option<String>,
    /// Optional decision filter.
    pub decision: Option<ToolAuditDecision>,
    /// Maximum number of entries to return.
    pub limit: usize,
    /// Number of entries to skip.
    pub offset: usize,
}

/// Paginated audit log query result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ToolAuditPage {
    /// Matching audit entries ordered newest first.
    pub entries: Vec<ToolAuditEntry>,
    /// Total matching entries across all pages.
    #[ts(type = "number")]
    pub total: usize,
    /// Whether more entries exist beyond `offset + entries.len()`.
    pub has_more: bool,
}

/// Persistence boundary for tool execution audit logs.
#[async_trait]
pub trait ToolAuditStore: Send + Sync {
    /// Appends one audit entry.
    ///
    /// # Errors
    ///
    /// Returns [`SessionStoreError`] when persistence fails.
    async fn append_audit(&self, entry: NewToolAuditEntry) -> Result<(), SessionStoreError>;

    /// Queries audit entries matching `filter`, ordered newest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionStoreError`] when reading fails.
    async fn query_audit(
        &self,
        filter: &ToolAuditFilter,
    ) -> Result<ToolAuditPage, SessionStoreError>;
}

/// Returns `true` when `tool_name` is a built-in read-only tool.
#[must_use]
pub fn is_read_only_tool(tool_name: &str) -> bool {
    READ_ONLY_TOOLS.contains(&tool_name)
}

/// Classifies the origin of a tool (`builtin` or `mcp:<server>`).
#[must_use]
pub fn classify_tool_source(tool_name: &str) -> String {
    if let Some(rest) = tool_name.strip_prefix("mcp__")
        && let Some((server, _)) = rest.split_once("__")
        && !server.is_empty()
    {
        return format!("mcp:{server}");
    }
    "builtin".to_owned()
}

/// Extracts a suggested approval command prefix from a shell command string.
#[must_use]
pub fn suggest_command_prefix(command: &str) -> Option<String> {
    let mut parts = command.split_whitespace();
    let first = parts.next()?;
    let base = Path::new(first)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(first);
    let base_lower = base
        .strip_suffix(".exe")
        .unwrap_or(base)
        .to_ascii_lowercase();
    if TWO_TOKEN_COMMANDS.contains(&base_lower.as_str())
        && let Some(second) = parts.next()
        && !second.starts_with('-')
    {
        return Some(format!("{first} {second}"));
    }
    Some(first.to_owned())
}

/// Redacts sensitive argument keys and truncates the serialized JSON summary
/// so audit logs never persist credentials or oversized payloads.
#[must_use]
pub fn summarize_arguments(arguments: &Value) -> String {
    let sanitized = redact_value(arguments);
    let raw = serde_json::to_string(&sanitized).unwrap_or_else(|_| "{}".to_owned());
    truncate_chars(&raw, MAX_AUDIT_ARGS_CHARS)
}

fn extract_command<'a>(tool_name: &str, arguments: &'a Value) -> Option<&'a str> {
    if tool_name != "exec" {
        return None;
    }
    arguments.get("command").and_then(Value::as_str)
}

fn matches_tool_pattern(pattern: &str, tool_name: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return tool_name.starts_with(prefix);
    }
    pattern == tool_name
}

fn matches_command_prefix(prefix: &str, command: &str) -> bool {
    let cmd = command.trim_start();
    let Some(rest) = cmd.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty() || rest.starts_with(char::is_whitespace)
}

fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut next = Map::with_capacity(map.len());
            for (key, item) in map {
                if is_sensitive_key(key) {
                    next.insert(key.clone(), Value::String("[REDACTED]".to_owned()));
                } else {
                    next.insert(key.clone(), redact_value(item));
                }
            }
            Value::Object(next)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        other => other.clone(),
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.contains("credential")
        || lower.contains("authorization")
        || lower.contains("cookie")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn normalize_policy(policy: ToolPermissionPolicy) -> Result<ToolPermissionPolicy, ToolPolicyError> {
    let mut rules = Vec::with_capacity(policy.rules.len());
    for rule in policy.rules {
        let normalized = rule.normalize()?;
        if let Some(existing) = rules.iter_mut().find(|item: &&mut ToolPermissionRule| {
            item.tool == normalized.tool && item.command_prefix == normalized.command_prefix
        }) {
            existing.action = normalized.action;
        } else {
            rules.push(normalized);
        }
    }
    Ok(ToolPermissionPolicy {
        default_read_only: policy.default_read_only,
        default_mutating: policy.default_mutating,
        rules,
    })
}

fn read_file_stamp(path: &Path) -> Result<Option<FileStamp>, ToolPolicyError> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(FileStamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ToolPolicyError::Store(format!(
            "failed to stat tool permission policy `{}`: {error}",
            path.display()
        ))),
    }
}

fn load_policy_file(path: &Path) -> Result<ToolPermissionPolicy, ToolPolicyError> {
    let raw = fs::read_to_string(path).map_err(|error| {
        ToolPolicyError::Store(format!(
            "failed to read tool permission policy `{}`: {error}",
            path.display()
        ))
    })?;
    let document: PolicyDocument = toml::from_str(&raw).map_err(|error| {
        ToolPolicyError::Store(format!(
            "failed to parse tool permission policy `{}`: {error}",
            path.display()
        ))
    })?;
    if document.version != POLICY_VERSION {
        return Err(ToolPolicyError::Store(format!(
            "unsupported tool permission policy version {} in `{}`",
            document.version,
            path.display()
        )));
    }
    normalize_policy(ToolPermissionPolicy {
        default_read_only: document.default_read_only,
        default_mutating: document.default_mutating,
        rules: document.rules,
    })
}

fn write_policy_file(path: &Path, policy: &ToolPermissionPolicy) -> Result<(), ToolPolicyError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| {
            ToolPolicyError::Store(format!(
                "failed to create directory `{}` for tool permission policy: {error}",
                parent.display()
            ))
        })?;
    }
    let document = PolicyDocument {
        version: POLICY_VERSION,
        default_read_only: policy.default_read_only,
        default_mutating: policy.default_mutating,
        rules: policy.rules.clone(),
    };
    let encoded = toml::to_string_pretty(&document).map_err(|error| {
        ToolPolicyError::Store(format!(
            "failed to serialize tool permission policy: {error}"
        ))
    })?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = NamedTempFile::new_in(parent).map_err(|error| {
        ToolPolicyError::Store(format!(
            "failed to create temporary policy file in `{}`: {error}",
            parent.display()
        ))
    })?;
    temp.write_all(encoded.as_bytes()).map_err(|error| {
        ToolPolicyError::Store(format!("failed to write temporary policy file: {error}"))
    })?;
    temp.as_file().sync_all().map_err(|error| {
        ToolPolicyError::Store(format!("failed to sync temporary policy file: {error}"))
    })?;
    temp.persist(path).map_err(|error| {
        ToolPolicyError::Store(format!(
            "failed to persist tool permission policy `{}`: {error}",
            path.display()
        ))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ToolPermissionAction, ToolPermissionPolicy, ToolPermissionRule, ToolPermissionStore,
        classify_tool_source, suggest_command_prefix, summarize_arguments,
    };

    #[test]
    fn default_policy_allows_read_only_and_asks_for_mutating_and_mcp() {
        let policy = ToolPermissionPolicy::default();
        assert_eq!(
            policy.evaluate("read", &json!({}), &[]).0,
            ToolPermissionAction::Allow
        );
        assert_eq!(
            policy.evaluate("glob", &json!({}), &[]).0,
            ToolPermissionAction::Allow
        );
        assert_eq!(
            policy.evaluate("write", &json!({}), &[]).0,
            ToolPermissionAction::Ask
        );
        assert_eq!(
            policy
                .evaluate("exec", &json!({"command": "cargo test"}), &[])
                .0,
            ToolPermissionAction::Ask
        );
        assert_eq!(
            policy
                .evaluate("mcp__github__list_issues", &json!({}), &[])
                .0,
            ToolPermissionAction::Ask
        );
    }

    #[test]
    fn rule_precedence_prefers_deny_over_allow_and_matches_command_prefix() {
        let policy = ToolPermissionPolicy {
            default_read_only: ToolPermissionAction::Allow,
            default_mutating: ToolPermissionAction::Ask,
            rules: vec![
                ToolPermissionRule {
                    tool: "exec".to_owned(),
                    command_prefix: Some("cargo test".to_owned()),
                    action: ToolPermissionAction::Allow,
                },
                ToolPermissionRule {
                    tool: "exec".to_owned(),
                    command_prefix: Some("rm -rf".to_owned()),
                    action: ToolPermissionAction::Deny,
                },
                ToolPermissionRule {
                    tool: "mcp__github__*".to_owned(),
                    command_prefix: None,
                    action: ToolPermissionAction::Allow,
                },
            ],
        };

        assert_eq!(
            policy
                .evaluate("exec", &json!({"command": "cargo test --workspace"}), &[])
                .0,
            ToolPermissionAction::Allow
        );
        // Must not match prefix without word boundary (`cargo tester` != `cargo test`).
        assert_eq!(
            policy
                .evaluate("exec", &json!({"command": "cargo tester"}), &[])
                .0,
            ToolPermissionAction::Ask
        );
        assert_eq!(
            policy
                .evaluate("exec", &json!({"command": "rm -rf /"}), &[])
                .0,
            ToolPermissionAction::Deny
        );
        assert_eq!(
            policy.evaluate("mcp__github__search", &json!({}), &[]).0,
            ToolPermissionAction::Allow
        );
    }

    #[test]
    fn store_persists_and_hot_reloads_from_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tool_permissions.toml");
        let store = ToolPermissionStore::open(&path).expect("open missing file");
        assert_eq!(
            store.snapshot().expect("snapshot"),
            ToolPermissionPolicy::default()
        );

        let updated = store
            .upsert_rule(ToolPermissionRule {
                tool: "write".to_owned(),
                command_prefix: None,
                action: ToolPermissionAction::Allow,
            })
            .expect("upsert");
        assert_eq!(updated.rules.len(), 1);

        let reopened = ToolPermissionStore::open(&path).expect("reopen");
        assert_eq!(reopened.snapshot().expect("reopened snapshot"), updated);
    }

    #[test]
    fn helpers_classify_source_suggest_prefix_and_redact_secrets() {
        assert_eq!(classify_tool_source("read"), "builtin");
        assert_eq!(
            classify_tool_source("mcp__github__create_issue"),
            "mcp:github"
        );

        assert_eq!(
            suggest_command_prefix("cargo test --workspace").as_deref(),
            Some("cargo test")
        );
        assert_eq!(suggest_command_prefix("ls -la").as_deref(), Some("ls"));

        let summary = summarize_arguments(&json!({
            "path": "README.md",
            "api_key": "sk-secret-value",
            "nested": { "auth_token": "tok-123" }
        }));
        assert!(!summary.contains("sk-secret-value"));
        assert!(!summary.contains("tok-123"));
        assert!(summary.contains("[REDACTED]"));
        assert!(summary.contains("README.md"));
    }
}
