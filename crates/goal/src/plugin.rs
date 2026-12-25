//! Microkernel plugin mounting [`GoalMonitor`] backed by [`GoalTracker`].

use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{GoalId, GoalMonitor, capability};
use serde::Deserialize;

use crate::{
    AcceptanceCriterion, BoundedContinuationPolicy, ContinuationPolicy, GoalSpec, GoalTracker,
    VerificationLevel,
};

/// Plugin ID for the goal monitor / bounded continuation capability.
pub const CAP_GOAL_PLUGIN_ID: &str = "cap.goal";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalCriterionConfig {
    id: String,
    description: String,
    #[serde(default)]
    verification: VerificationLevel,
}

fn default_goal_statement() -> String {
    "Complete the requested task with verified evidence.".to_owned()
}

const fn default_max_no_tool_continuations() -> u32 {
    2
}

const fn default_stall_threshold() -> u32 {
    3
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalConfig {
    #[serde(default = "default_goal_statement")]
    statement: String,
    #[serde(default)]
    criteria: Vec<GoalCriterionConfig>,
    #[serde(default)]
    continuation: bool,
    #[serde(default = "default_max_no_tool_continuations")]
    max_no_tool_continuations: u32,
    #[serde(default = "default_stall_threshold")]
    stall_threshold: u32,
}

fn parse_table<T: for<'de> Deserialize<'de>>(
    plugin_id: &PluginId,
    config: &toml::Table,
) -> Result<T, KernelError> {
    toml::Value::Table(config.clone())
        .try_into()
        .map_err(|source| KernelError::InvalidPluginConfig {
            plugin_id: plugin_id.clone(),
            source,
        })
}

/// Microkernel plugin mounting [`GoalMonitor`] backed by [`GoalTracker`].
#[derive(Debug, Default)]
pub struct GoalCapabilityPlugin;

impl GoalCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.goal`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_GOAL_PLUGIN_ID)
    }
}

impl Plugin for GoalCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: GoalConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::GOAL_MONITOR)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: GoalConfig = parse_table(&plugin_id, config)?;
            let acceptance = if cfg.criteria.is_empty() {
                vec![AcceptanceCriterion {
                    id: "task_completed".into(),
                    description: "The requested outcome is delivered and verified by tool evidence"
                        .into(),
                    verification: VerificationLevel::Required,
                }]
            } else {
                cfg.criteria
                    .iter()
                    .map(|c| AcceptanceCriterion {
                        id: c.id.clone(),
                        description: c.description.clone(),
                        verification: c.verification,
                    })
                    .collect()
            };
            let policy: Arc<dyn ContinuationPolicy> = if cfg.continuation {
                Arc::new(BoundedContinuationPolicy::enabled(
                    cfg.max_no_tool_continuations,
                    cfg.stall_threshold,
                ))
            } else {
                Arc::new(BoundedContinuationPolicy::default())
            };
            let goal = GoalSpec {
                id: GoalId::new(),
                statement: cfg.statement,
                acceptance,
            };
            let tracker: Arc<dyn GoalMonitor> =
                Arc::new(GoalTracker::with_system_clock(goal, policy, None));
            scope
                .provide::<dyn GoalMonitor>(tracker)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }
}
