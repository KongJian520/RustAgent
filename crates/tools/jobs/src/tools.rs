//! Tool adapters exposing [`JobManager`] operations (`job_start`, `job_status`, `job_list`,
//! `job_wait`, `job_cancel`) to agent runners.

use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, EffectClass, JobId, ProtocolError, Tool, ToolExecContext, ToolInvocation,
    ToolMutability, ToolOutput, ToolSpec,
};
use serde::Serialize;

use crate::JobManager;

/// Returns the full set of explicit background job tools wired to `manager`.
#[must_use]
pub fn job_tools(manager: Arc<JobManager>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(JobStartTool::new(Arc::clone(&manager))),
        Arc::new(JobStatusTool::new(Arc::clone(&manager))),
        Arc::new(JobListTool::new(Arc::clone(&manager))),
        Arc::new(JobWaitTool::new(Arc::clone(&manager))),
        Arc::new(JobCancelTool::new(manager)),
    ]
}

struct JobToolCodec;

impl JobToolCodec {
    fn parse_job_id(args: &serde_json::Value) -> Result<JobId, ToolOutput> {
        let raw = args
            .get("job_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ToolOutput::error("missing required string field `job_id`"))?;
        raw.parse::<JobId>()
            .map_err(|err| ToolOutput::error(format!("invalid job_id `{raw}`: {err}")))
    }

    fn ok_json<T: Serialize>(value: &T) -> ToolOutput {
        match serde_json::to_string_pretty(value) {
            Ok(s) => ToolOutput::ok(s),
            Err(err) => ToolOutput::error(format!("failed to serialize job output: {err}")),
        }
    }
}

/// Tool starting a bounded background job (`job_start`).
pub struct JobStartTool {
    manager: Arc<JobManager>,
}

impl JobStartTool {
    /// Creates a new `job_start` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobStartTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_start".into(),
            description:
                "Start a bounded non-interactive background job with direct argv execution.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Executable name or path." },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "cwd": { "type": "string", "description": "Optional relative working directory." },
                    "timeout_ms": { "type": "integer", "minimum": 100 }
                },
                "required": ["command"]
            }),
            mutability: ToolMutability::ExecutesProcess,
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
            let Some(command) = call
                .arguments
                .get("command")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
            else {
                return Ok(ToolOutput::error("missing required string field `command`"));
            };
            let args = call
                .arguments
                .get("args")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let cwd = match call
                .arguments
                .get("cwd")
                .and_then(serde_json::Value::as_str)
            {
                Some(rel) => match ctx.workspace.resolve_path(std::path::Path::new(rel)) {
                    Ok(p) => p,
                    Err(err) => return Ok(ToolOutput::error(err.to_string())),
                },
                None => ctx.workspace.root().to_path_buf(),
            };
            let timeout_ms = call
                .arguments
                .get("timeout_ms")
                .and_then(serde_json::Value::as_u64);
            match self
                .manager
                .start(call.session_id, command, args, cwd, timeout_ms, &ctx.cancel)
            {
                Ok(rec) => Ok(JobToolCodec::ok_json(&rec)),
                Err(err) => Ok(ToolOutput::error(err.to_string())),
            }
        })
    }
}

/// Tool querying a background job's current status (`job_status`).
pub struct JobStatusTool {
    manager: Arc<JobManager>,
}

impl JobStatusTool {
    /// Creates a new `job_status` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobStatusTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_status".into(),
            description: "Inspect the status and bounded output of a background job.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "job_id": { "type": "string" } },
                "required": ["job_id"]
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let id = match JobToolCodec::parse_job_id(&call.arguments) {
                Ok(id) => id,
                Err(output) => return Ok(output),
            };
            match self.manager.status(&id) {
                Some(rec) => {
                    let mut out = JobToolCodec::ok_json(&rec);
                    out.artifact_path = rec.artifact_path;
                    Ok(out)
                }
                None => Ok(ToolOutput::error(format!("job `{id}` not found"))),
            }
        })
    }
}

/// Tool listing background jobs in the current session (`job_list`).
pub struct JobListTool {
    manager: Arc<JobManager>,
}

impl JobListTool {
    /// Creates a new `job_list` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_list".into(),
            description: "List background jobs for the current session.".into(),
            input_schema: serde_json::json!({ "type": "object", "properties": {} }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let records = self.manager.list(Some(call.session_id));
            Ok(JobToolCodec::ok_json(&records))
        })
    }
}

/// Tool waiting up to `timeout_ms` for a background job to finish (`job_wait`).
pub struct JobWaitTool {
    manager: Arc<JobManager>,
}

impl JobWaitTool {
    /// Creates a new `job_wait` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobWaitTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_wait".into(),
            description: "Wait up to timeout_ms for a background job to reach a terminal state."
                .into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" },
                    "timeout_ms": { "type": "integer", "minimum": 50 }
                },
                "required": ["job_id"]
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let id = match JobToolCodec::parse_job_id(&call.arguments) {
                Ok(id) => id,
                Err(output) => return Ok(output),
            };
            let timeout_ms = call
                .arguments
                .get("timeout_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(5_000);
            match self.manager.wait(&id, timeout_ms).await {
                Some(rec) => {
                    let mut out = JobToolCodec::ok_json(&rec);
                    out.artifact_path = rec.artifact_path;
                    Ok(out)
                }
                None => Ok(ToolOutput::error(format!("job `{id}` not found"))),
            }
        })
    }
}

/// Tool cancelling a running background job (`job_cancel`).
pub struct JobCancelTool {
    manager: Arc<JobManager>,
}

impl JobCancelTool {
    /// Creates a new `job_cancel` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self { manager }
    }
}

impl Tool for JobCancelTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "job_cancel".into(),
            description: "Cancel a running background job and clean up its process group.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "job_id": { "type": "string" } },
                "required": ["job_id"]
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::Idempotent
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let id = match JobToolCodec::parse_job_id(&call.arguments) {
                Ok(id) => id,
                Err(output) => return Ok(output),
            };
            match self.manager.cancel(&id) {
                Some(rec) => Ok(JobToolCodec::ok_json(&rec)),
                None => Ok(ToolOutput::error(format!("job `{id}` not found"))),
            }
        })
    }
}
