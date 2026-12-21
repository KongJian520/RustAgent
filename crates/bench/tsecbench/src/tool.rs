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

/// Tool that submits a flag for a `TSecBench` challenge.
///
/// A tool created with [`new`](Self::new) is bound to one challenge and takes only `flag`.
/// [`for_any_challenge`](Self::for_any_challenge) is shared by concurrent challenges: it
/// requires the caller to pass `unique_code` together with the flag (the driver registers
/// one shared instance so parallel challenge projects cannot overwrite each other's tool).
#[derive(Clone)]
pub struct SubmitFlagTool {
    client: TSecBenchClient,
    unique_code: Option<String>,
}

impl SubmitFlagTool {
    /// Creates a submit tool bound to one challenge.
    #[must_use]
    pub fn new(client: TSecBenchClient, unique_code: impl Into<String>) -> Self {
        Self {
            client,
            unique_code: Some(unique_code.into()),
        }
    }

    /// Creates a submit tool that accepts the challenge `unique_code` with each call.
    #[must_use]
    pub fn for_any_challenge(client: TSecBenchClient) -> Self {
        Self {
            client,
            unique_code: None,
        }
    }
}

#[derive(Deserialize)]
struct SubmitFlagArgs {
    flag: String,
    #[serde(default)]
    unique_code: Option<String>,
}

impl Tool for SubmitFlagTool {
    fn spec(&self) -> ToolSpec {
        let (description, input_schema) = if self.unique_code.is_some() {
            (
                "Submit a candidate flag for the current TSecBench challenge. Returns whether \
                 it was correct, how many points it awarded, and the progress \
                 (correct_flag_count / total_flag_count). Call this as soon as you obtain a \
                 likely flag; a wrong submission costs nothing."
                    .to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "flag": {"type": "string", "description": "The exact flag string, typically of the form flag{...}."}
                    },
                    "required": ["flag"],
                    "additionalProperties": false
                }),
            )
        } else {
            (
                "Submit a candidate flag for a TSecBench challenge. Pass the challenge's \
                 `unique_code` (shown in your task prompt) together with the exact flag \
                 string, e.g. {\"unique_code\":\"e1-01\",\"flag\":\"flag{...}\"}. Returns whether \
                 it was correct, how many points it awarded, and the progress \
                 (correct_flag_count / total_flag_count). A wrong submission costs nothing."
                    .to_owned(),
                json!({
                    "type": "object",
                    "properties": {
                        "unique_code": {"type": "string", "description": "Challenge identifier from your task prompt, e.g. e1-01."},
                        "flag": {"type": "string", "description": "The exact flag string, typically of the form flag{...}."}
                    },
                    "required": ["unique_code", "flag"],
                    "additionalProperties": false
                }),
            )
        };
        ToolSpec {
            name: SUBMIT_FLAG_TOOL.into(),
            description,
            input_schema,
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
            let unique_code = match &self.unique_code {
                Some(code) => code.clone(),
                None => match args
                    .unique_code
                    .as_deref()
                    .map(str::trim)
                    .filter(|code| !code.is_empty())
                {
                    Some(code) => code.to_owned(),
                    None => {
                        return Ok(ToolOutput::error(
                            "`unique_code` is required: pass the challenge id from your task prompt",
                        ));
                    }
                },
            };
            match self.client.submit_flag(&unique_code, &flag).await {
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
