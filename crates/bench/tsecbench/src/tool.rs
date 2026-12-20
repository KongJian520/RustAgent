//! `submit_flag` tool: lets a worker submit a candidate flag to `TSecBench` and see the verdict.

use harness_kernel::BoxFuture;
use harness_protocol::{
    ConcurrencyClass, ProtocolError, Tool, ToolExecContext, ToolInvocation, ToolMutability,
    ToolOutput, ToolSpec, ToolStatus,
};
use serde::Deserialize;
use serde_json::json;

use crate::client::TSecBenchClient;

/// Name of the tool registered for the duration of one challenge.
pub const SUBMIT_FLAG_TOOL: &str = "submit_flag";

/// Tool that submits a flag for the bound challenge.
#[derive(Clone)]
pub struct SubmitFlagTool {
    client: TSecBenchClient,
    unique_code: String,
}

impl SubmitFlagTool {
    /// Creates a submit tool bound to one challenge.
    #[must_use]
    pub fn new(client: TSecBenchClient, unique_code: impl Into<String>) -> Self {
        Self {
            client,
            unique_code: unique_code.into(),
        }
    }
}

#[derive(Deserialize)]
struct SubmitFlagArgs {
    flag: String,
}

impl Tool for SubmitFlagTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SUBMIT_FLAG_TOOL.into(),
            description: "Submit a candidate flag for the current TSecBench challenge. \
                Returns whether it was correct, how many points it awarded, and the progress \
                (correct_flag_count / total_flag_count). Call this as soon as you obtain a \
                likely flag; a wrong submission costs nothing."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "flag": {"type": "string", "description": "The exact flag string, typically of the form flag{...}."}
                },
                "required": ["flag"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::Network,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        _ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: SubmitFlagArgs = match serde_json::from_value(call.arguments.clone()) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let flag = args.flag.trim().to_owned();
            if flag.is_empty() {
                return Ok(ToolOutput::error("flag must not be empty"));
            }
            match self.client.submit_flag(&self.unique_code, &flag).await {
                Ok(result) => Ok(ToolOutput {
                    status: ToolStatus::Success,
                    content: format!(
                        "correct: {}\nawarded: {}\ncumulative_score: {}\ncorrect_flag_count: {}/{}\nmatched_flag_index: {}",
                        result.correct,
                        result.awarded,
                        result.cumulative_score,
                        result.correct_flag_count,
                        result.total_flag_count,
                        result
                            .matched_flag_index
                            .map_or_else(|| "null".to_owned(), |index| index.to_string()),
                    ),
                    artifact_path: None,
                }),
                Err(err) if err.is_duplicate() => Ok(ToolOutput::ok(
                    "correct: true\nduplicate: true\nThis flag was already submitted and credited earlier."
                        .to_owned(),
                )),
                Err(err) => Ok(ToolOutput::error(format!("submit_flag failed: {err}"))),
            }
        })
    }
}
