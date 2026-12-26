//! Single-agent model-facing tools (`plan_read` and `plan_update`) enforcing scheduler rules.

use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    Clock, ConcurrencyClass, EffectClass, PlanItemId, ProtocolError, SystemClock, Tool,
    ToolExecContext, ToolInvocation, ToolMutability, ToolOutput, ToolSpec, event_kind,
    record_audit,
};
use serde::Deserialize;
use serde_json::json;

use crate::model::{PlanItem, PlanItemStatus};
use crate::store::{InMemoryPlanStore, PlanStore};

/// Canonical tool name for reading a compact plan summary.
pub const PLAN_READ: &str = "plan_read";
/// Canonical tool name for adding, claiming, completing, or cancelling plan items.
pub const PLAN_UPDATE: &str = "plan_update";

/// Read-only tool returning a compact ready/in-progress/waiting plan summary.
pub struct PlanReadTool<S = InMemoryPlanStore> {
    store: Arc<S>,
    clock: Arc<dyn Clock>,
}

impl<S: PlanStore> PlanReadTool<S> {
    /// Creates a `plan_read` tool backed by `store` and `clock`.
    #[must_use]
    pub fn new(store: Arc<S>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    /// Creates a `plan_read` tool using [`SystemClock`].
    #[must_use]
    pub fn with_system_clock(store: Arc<S>) -> Self {
        Self::new(store, Arc::new(SystemClock))
    }
}

impl<S: PlanStore> Tool for PlanReadTool<S> {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PLAN_READ.into(),
            description: "Read a compact summary of ready, in-progress, and waiting plan items."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        _call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let store = Arc::clone(&self.store);
            let clock = Arc::clone(&self.clock);
            let session_id = ctx.session_id;
            tokio::task::spawn_blocking(move || {
                let state = store.load_for_session(session_id)?;
                Ok(ToolOutput::ok(
                    state.render_compact_summary(clock.now_unix_ms()),
                ))
            })
            .await
            .map_err(|err| ProtocolError::Storage {
                message: format!("plan_read task failed: {err}"),
            })?
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum PlanUpdateArgs {
    Add {
        key: String,
        title: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        phase: String,
        #[serde(default = "default_lane")]
        lane: String,
        #[serde(default)]
        priority: i32,
        #[serde(default)]
        after: Vec<PlanItemId>,
    },
    ClaimNext,
    Complete {
        id: PlanItemId,
    },
    Cancel {
        id: PlanItemId,
        reason: String,
    },
}

fn default_lane() -> String {
    "default".into()
}

/// Mutating tool allowing a single agent to update the plan without bypassing WIP or dependencies.
pub struct PlanUpdateTool<S = InMemoryPlanStore> {
    store: Arc<S>,
    clock: Arc<dyn Clock>,
}

impl<S: PlanStore> PlanUpdateTool<S> {
    /// Creates a `plan_update` tool backed by `store` and `clock`.
    #[must_use]
    pub fn new(store: Arc<S>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    /// Creates a `plan_update` tool using [`SystemClock`].
    #[must_use]
    pub fn with_system_clock(store: Arc<S>) -> Self {
        Self::new(store, Arc::new(SystemClock))
    }
}

impl<S: PlanStore> Tool for PlanUpdateTool<S> {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PLAN_UPDATE.into(),
            description: "Add, claim, complete, or cancel plan items while enforcing dependency and WIP rules."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["add", "claim_next", "complete", "cancel"] },
                    "key": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "phase": { "type": "string" },
                    "lane": { "type": "string" },
                    "priority": { "type": "integer" },
                    "after": { "type": "array", "items": { "type": "string" } },
                    "id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["action"]
            }),
            mutability: ToolMutability::MutatesWorkspace,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::Idempotent
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: PlanUpdateArgs = match serde_json::from_value(call.arguments) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return Ok(ToolOutput::error(format!(
                        "invalid plan_update args: {err}"
                    )));
                }
            };
            let store = Arc::clone(&self.store);
            let clock = Arc::clone(&self.clock);
            let session_id = ctx.session_id;
            let agent_id = ctx.agent_id;
            tokio::task::spawn_blocking(move || {
                dispatch_update(store.as_ref(), clock.as_ref(), args, session_id, agent_id)
            })
            .await
            .map_err(|err| ProtocolError::Storage {
                message: format!("plan_update task failed: {err}"),
            })?
        })
    }
}

fn dispatch_update<S: PlanStore>(
    store: &S,
    clock: &dyn Clock,
    args: PlanUpdateArgs,
    session_id: harness_protocol::SessionId,
    agent_id: harness_protocol::AgentId,
) -> Result<ToolOutput, ProtocolError> {
    let now = clock.now_unix_ms();
    match args {
        PlanUpdateArgs::Add {
            key,
            title,
            description,
            phase,
            lane,
            priority,
            after,
        } => Ok(handle_add(
            store,
            session_id,
            agent_id,
            PlanItem {
                id: PlanItemId::new(),
                key,
                title,
                description,
                phase,
                lane,
                status: PlanItemStatus::Pending,
                priority,
                after,
                waiting_on: None,
                owner: None,
                lease_expires_at_ms: None,
            },
        )),
        PlanUpdateArgs::ClaimNext => match store.claim_next(session_id, agent_id, now)? {
            Some(item) => Ok(ToolOutput::ok(format!(
                "Claimed `{}` ({}) in lane `{}`.",
                item.key, item.id, item.lane
            ))),
            None => Ok(ToolOutput::ok("No ready plan items available to claim.")),
        },
        PlanUpdateArgs::Complete { id } => Ok(handle_complete(store, session_id, agent_id, id)),
        PlanUpdateArgs::Cancel { id, reason } => {
            match store.cancel_item(session_id, id, &reason, &agent_id.to_string(), now) {
                Ok(rec) => Ok(ToolOutput::ok(format!(
                    "Cancelled plan item `{}` ({}): {}",
                    rec.item.key, rec.item.id, rec.reason
                ))),
                Err(err) => Ok(ToolOutput::error(err.to_string())),
            }
        }
    }
}

fn handle_add<S: PlanStore>(
    store: &S,
    session_id: harness_protocol::SessionId,
    agent_id: harness_protocol::AgentId,
    item: PlanItem,
) -> ToolOutput {
    let id = item.id;
    let key_copy = item.key.clone();
    match store.mutate_for_session(session_id, |state| state.add_item(item)) {
        Ok(()) => {
            record_audit(
                event_kind::PLAN_CHANGED,
                Some(session_id),
                Some(agent_id),
                None,
                json!({ "action": "add", "plan_item_id": id, "key": key_copy }),
            );
            ToolOutput::ok(format!("Added plan item `{key_copy}` ({id})."))
        }
        Err(err) => ToolOutput::error(err.to_string()),
    }
}

fn handle_complete<S: PlanStore>(
    store: &S,
    session_id: harness_protocol::SessionId,
    agent_id: harness_protocol::AgentId,
    id: PlanItemId,
) -> ToolOutput {
    match store.mutate_for_session(session_id, |state| state.complete_item(id, agent_id)) {
        Ok(item) => {
            record_audit(
                event_kind::PLAN_CHANGED,
                Some(session_id),
                Some(agent_id),
                None,
                json!({ "action": "complete", "plan_item_id": item.id }),
            );
            ToolOutput::ok(format!("Completed plan item `{}` ({}).", item.key, item.id))
        }
        Err(err) => ToolOutput::error(err.to_string()),
    }
}
