//! Declarative before-tool policy gate.
//!
//! Reads a TOML rule file (see `policy.toml`), compiles regex matchers once, and installs a
//! high-priority [`BeforeToolHook`] interceptor. Rules are evaluated in file order and the
//! first matching rule wins; `Ask` verdicts fall back to a configurable unattended action
//! because this build has no interactive approval channel yet.

use std::fmt;
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, InterceptOutcome, Interceptor, KernelError, Plugin, PluginId, PluginManifest,
    Priority, Scope, SettingValueKind, SettingValueType, SettingsScope, SettingsSection,
    SettingsSectionSchema, define_settings,
};
use harness_protocol::{BeforeToolHook, ProtocolError, ToolInvocation, ToolMutability, ToolOutput};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// Canonical plugin identifier for the default policy plugin.
pub const PLUGIN_ID: &str = "policy.default";

/// Verdict of a policy rule or the document default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Permit the tool call.
    Allow,
    /// Block the tool call and return the reason to the model.
    Deny,
    /// Require human approval; in unattended runs this maps to the configured fallback.
    Ask,
}

impl SettingValueType for Action {
    const KIND: SettingValueKind = SettingValueKind::String;
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Ask => "ask",
        })
    }
}

const fn default_action() -> Action {
    Action::Ask
}

/// One rule from the policy file. All specified matchers must match (logical AND).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRule {
    /// Optional identifier used in logs and denial messages.
    #[serde(default)]
    pub id: Option<String>,
    /// Exact tool name to match.
    #[serde(default)]
    pub tool: Option<String>,
    /// Restrict to calls whose mutability classification is in this list.
    #[serde(default)]
    pub mutability: Vec<ToolMutability>,
    /// Shell commands must start with one of these prefixes (after leading whitespace).
    #[serde(default)]
    pub command_prefix: Vec<String>,
    /// Regular expression that must match the `command` argument.
    #[serde(default)]
    pub command_regex: Option<String>,
    /// Verdict produced when the rule matches.
    pub action: Action,
    /// Optional explanation surfaced to the model.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Parsed policy document (`policy.toml`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDocument {
    /// Verdict when no rule matches.
    #[serde(default = "default_action")]
    pub default_action: Action,
    /// Ordered first-match-wins rules.
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
}

impl Default for PolicyDocument {
    fn default() -> Self {
        Self {
            default_action: default_action(),
            rules: Vec::new(),
        }
    }
}

/// Result of evaluating a [`ToolInvocation`] against the [`PolicyEngine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The call may proceed.
    Allow {
        /// Identifier of the allowing rule, if any.
        rule: Option<String>,
    },
    /// The call is denied with a human-readable reason.
    Deny {
        /// Identifier of the denying rule, if any.
        rule: String,
        /// Explanation.
        reason: String,
    },
    /// The call requires approval that this run cannot provide interactively.
    Ask {
        /// Identifier of the asking rule, if any.
        rule: String,
        /// Approval hint.
        hint: String,
    },
}

#[derive(Debug)]
struct CompiledRule {
    rule: PolicyRule,
    regex: Option<Regex>,
    index: usize,
}

impl CompiledRule {
    fn id(&self) -> String {
        self.rule
            .id
            .clone()
            .unwrap_or_else(|| format!("rule#{}", self.index + 1))
    }

    fn has_conditions(&self) -> bool {
        self.rule.tool.is_some()
            || !self.rule.mutability.is_empty()
            || !self.rule.command_prefix.is_empty()
            || self.rule.command_regex.is_some()
    }

    fn matches(&self, invocation: &ToolInvocation) -> bool {
        if !self.has_conditions() {
            return false;
        }
        if let Some(tool) = &self.rule.tool {
            if tool != &invocation.tool {
                return false;
            }
        }
        if !self.rule.mutability.is_empty()
            && !self.rule.mutability.contains(&invocation.mutability)
        {
            return false;
        }
        let command = command_text(&invocation.arguments);
        if !self.rule.command_prefix.is_empty() {
            let Some(command) = command.as_deref() else {
                return false;
            };
            let trimmed = command.trim_start();
            if !self
                .rule
                .command_prefix
                .iter()
                .any(|prefix| !prefix.is_empty() && trimmed.starts_with(prefix))
            {
                return false;
            }
        }
        if let Some(regex) = &self.regex {
            let Some(command) = command.as_deref() else {
                return false;
            };
            if !regex.is_match(command) {
                return false;
            }
        }
        true
    }
}

/// Extracts the command text a rule matches against.
///
/// Shell-style tools carry a single `command` string. Structured argv tools carry
/// `program` + `args`, rendered space-separated so existing prefix/regex rules work.
fn command_text(arguments: &serde_json::Value) -> Option<String> {
    if let Some(command) = arguments.get("command").and_then(serde_json::Value::as_str) {
        return Some(command.to_owned());
    }
    let program = arguments.get("program")?.as_str()?;
    let mut text = program.to_owned();
    if let Some(args) = arguments.get("args").and_then(serde_json::Value::as_array) {
        for arg in args {
            text.push(' ');
            text.push_str(arg.as_str()?);
        }
    }
    Some(text)
}

/// Errors produced when parsing or compiling a policy document.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    /// Failed to parse policy rules from TOML.
    #[error("failed to parse policy: {0}")]
    Toml(#[from] toml::de::Error),
    /// A rule's `command_regex` pattern failed to compile.
    #[error("invalid command_regex in rule `{rule_id}`: {source}")]
    InvalidRegex {
        /// Rule identifier, or `<unnamed>` when omitted.
        rule_id: String,
        /// Underlying regex compilation error.
        #[source]
        source: regex::Error,
    },
}

/// Compiled policy evaluator.
#[derive(Debug)]
pub struct PolicyEngine {
    document: PolicyDocument,
    rules: Vec<CompiledRule>,
}

impl PolicyEngine {
    /// Compiles a [`PolicyDocument`], failing on invalid regular expressions.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::InvalidRegex`] when a rule contains an invalid regex pattern.
    pub fn compile(document: PolicyDocument) -> Result<Self, PolicyError> {
        let mut rules = Vec::with_capacity(document.rules.len());
        for (index, rule) in document.rules.iter().enumerate() {
            let regex = rule
                .command_regex
                .as_ref()
                .map(|pattern| {
                    Regex::new(pattern).map_err(|source| PolicyError::InvalidRegex {
                        rule_id: rule.id.as_deref().unwrap_or("<unnamed>").to_owned(),
                        source,
                    })
                })
                .transpose()?;
            rules.push(CompiledRule {
                rule: rule.clone(),
                regex,
                index,
            });
        }
        Ok(Self { document, rules })
    }

    /// Parses TOML text and compiles it.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError`] when TOML parsing or regex compilation fails.
    pub fn from_toml_str(text: &str) -> Result<Self, PolicyError> {
        let document: PolicyDocument = toml::from_str(text)?;
        Self::compile(document)
    }

    /// Evaluates one tool invocation. First matching rule wins.
    #[must_use]
    pub fn evaluate(&self, invocation: &ToolInvocation) -> Verdict {
        for rule in &self.rules {
            if rule.matches(invocation) {
                let id = rule.id();
                return match rule.rule.action {
                    Action::Allow => Verdict::Allow { rule: Some(id) },
                    Action::Deny => Verdict::Deny {
                        rule: id,
                        reason: rule
                            .rule
                            .reason
                            .clone()
                            .unwrap_or_else(|| "blocked by policy rule".into()),
                    },
                    Action::Ask => Verdict::Ask {
                        rule: id,
                        hint: rule
                            .rule
                            .reason
                            .clone()
                            .unwrap_or_else(|| "approval required by policy rule".into()),
                    },
                };
            }
        }
        match self.document.default_action {
            Action::Allow => Verdict::Allow { rule: None },
            Action::Deny => Verdict::Deny {
                rule: "default_action".into(),
                reason: "default_action is deny".into(),
            },
            Action::Ask => Verdict::Ask {
                rule: "default_action".into(),
                hint: "default_action is ask".into(),
            },
        }
    }
}

define_settings! {
    /// Configuration table deserialized for `policy.default`.
    pub struct PolicyConfig {
        plugin = PLUGIN_ID,
        scope = SettingsScope::Workspace,
        fields {
            /// Path to the declarative policy TOML rules file.
            pub rules_file: String = "profiles/policy.toml".into(),
            /// Fallback verdict (`allow` or `deny`) applied to `ask` rules in unattended runs.
            pub unattended_ask_action: Action = Action::Deny,
        }
    }
}

impl PolicyConfig {
    fn parse(config: &toml::Table) -> Result<Self, KernelError> {
        toml::Value::Table(config.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: PolicyPlugin::plugin_id(),
                source,
            })
    }
}

struct PolicyInterceptor {
    engine: Arc<PolicyEngine>,
    unattended: Action,
}

impl Interceptor<BeforeToolHook> for PolicyInterceptor {
    fn intercept(
        &self,
        payload: ToolInvocation,
    ) -> BoxFuture<'_, Result<InterceptOutcome<ToolInvocation, ToolOutput>, ProtocolError>> {
        Box::pin(async move {
            let verdict = self.engine.evaluate(&payload);
            match verdict {
                Verdict::Allow { .. } => Ok(InterceptOutcome::Continue(payload)),
                Verdict::Deny { rule, reason } => {
                    tracing::info!(tool = %payload.tool, %rule, "policy denied tool call");
                    Ok(InterceptOutcome::ShortCircuit(ToolOutput::denied(format!(
                        "denied by policy rule `{rule}`: {reason}"
                    ))))
                }
                Verdict::Ask { rule, hint } => {
                    if self.unattended == Action::Allow {
                        tracing::info!(
                            tool = %payload.tool,
                            %rule,
                            "policy ask auto-approved in unattended mode"
                        );
                        Ok(InterceptOutcome::Continue(payload))
                    } else {
                        tracing::info!(
                            tool = %payload.tool,
                            %rule,
                            "policy ask denied: unattended run has no approver"
                        );
                        Ok(InterceptOutcome::ShortCircuit(ToolOutput::denied(format!(
                            "approval required by policy rule `{rule}` ({hint}), but this is \
                             an unattended run with no human approver"
                        ))))
                    }
                }
            }
        })
    }
}

/// Kernel plugin installing the declarative policy gate.
#[derive(Debug, Default)]
pub struct PolicyPlugin;

impl PolicyPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for PolicyPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let _ = PolicyConfig::parse(config)?;
        Ok(PluginManifest::new(Self::plugin_id()))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg = PolicyConfig::parse(config)?;
            match cfg.unattended_ask_action {
                Action::Allow | Action::Deny => {}
                Action::Ask => {
                    return Err(KernelError::mount_failed(
                        id,
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "unattended_ask_action must be `allow` or `deny`",
                        ),
                    ));
                }
            }
            let text = tokio::fs::read_to_string(&cfg.rules_file)
                .await
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            let engine = PolicyEngine::from_toml_str(&text)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            let rule_count = engine.rules.len();
            let interceptor = Arc::new(PolicyInterceptor {
                engine: Arc::new(engine),
                unattended: cfg.unattended_ask_action,
            });
            scope.intercept_global::<BeforeToolHook>(Priority::HIGH, interceptor)?;
            tracing::info!(
                rules_file = %cfg.rules_file,
                rules = rule_count,
                unattended_ask = %cfg.unattended_ask_action,
                "mounted policy.default"
            );
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(PolicyConfig::schema())
    }
}

#[cfg(test)]
mod tests {
    use harness_kernel::{InterceptOutcome, Interceptor};
    use harness_protocol::{
        AgentId, SessionId, ToolCallId, ToolInvocation, ToolMutability, ToolStatus,
    };

    use super::*;

    const SAMPLE: &str = r#"
default_action = "ask"

[[rules]]
id = "allow-readonly-tools"
mutability = ["read_only"]
action = "allow"

[[rules]]
id = "deny-destructive-shell"
tool = "shell_exec"
command_regex = "(rm\\s+-rf\\s+/|git\\s+push\\s+--force|sudo\\s+)"
action = "deny"
reason = "destructive shell command blocked by policy"

[[rules]]
id = "allow-safe-dev-commands"
tool = "shell_exec"
command_prefix = ["cargo check", "cargo test", "cargo fmt", "cargo clippy", "git status", "git diff"]
action = "allow"
"#;

    fn inv(tool: &str, arguments: serde_json::Value, mutability: ToolMutability) -> ToolInvocation {
        ToolInvocation {
            call_id: ToolCallId::new("call-test"),
            tool: tool.into(),
            arguments,
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            mutability,
        }
    }

    #[test]
    fn first_matching_rule_wins() {
        let engine = PolicyEngine::from_toml_str(SAMPLE).expect("compile");
        assert_eq!(
            engine.evaluate(&inv(
                "fs_read",
                serde_json::json!({"path": "x"}),
                ToolMutability::ReadOnly
            )),
            Verdict::Allow {
                rule: Some("allow-readonly-tools".into())
            }
        );
        assert_eq!(
            engine.evaluate(&inv(
                "shell_exec",
                serde_json::json!({"command": "cargo test --workspace"}),
                ToolMutability::ExecutesProcess
            )),
            Verdict::Allow {
                rule: Some("allow-safe-dev-commands".into())
            }
        );
        let denied = engine.evaluate(&inv(
            "shell_exec",
            serde_json::json!({"command": "rm -rf / --no-preserve-root"}),
            ToolMutability::ExecutesProcess,
        ));
        assert!(matches!(denied, Verdict::Deny { .. }));
        let ask = engine.evaluate(&inv(
            "shell_exec",
            serde_json::json!({"command": "curl http://example.test"}),
            ToolMutability::ExecutesProcess,
        ));
        assert!(matches!(ask, Verdict::Ask { .. }));
    }

    #[tokio::test]
    async fn interceptor_blocks_denied_calls_and_denies_ask_unattended() {
        let engine = Arc::new(PolicyEngine::from_toml_str(SAMPLE).expect("compile"));
        let interceptor = PolicyInterceptor {
            engine,
            unattended: Action::Deny,
        };
        let denied = interceptor
            .intercept(inv(
                "shell_exec",
                serde_json::json!({"command": "rm -rf /"}),
                ToolMutability::ExecutesProcess,
            ))
            .await
            .expect("intercept");
        match denied {
            InterceptOutcome::ShortCircuit(output) => {
                assert_eq!(output.status, ToolStatus::Denied);
                assert!(output.content.contains("deny-destructive-shell"));
            }
            InterceptOutcome::Continue(_) => panic!("expected short circuit"),
        }

        let ask = interceptor
            .intercept(inv(
                "shell_exec",
                serde_json::json!({"command": "ls"}),
                ToolMutability::ExecutesProcess,
            ))
            .await
            .expect("intercept");
        match ask {
            InterceptOutcome::ShortCircuit(output) => {
                assert_eq!(output.status, ToolStatus::Denied);
                assert!(output.content.contains("approval"));
            }
            InterceptOutcome::Continue(_) => panic!("expected ask to be denied unattended"),
        }
    }
}
