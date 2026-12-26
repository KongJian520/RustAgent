//! Per-worker `AfterToolHook` interceptor that breaks repetitive or failing tool loops.

use std::sync::{Arc, Mutex};

use harness_kernel::{InterceptOutcome, Priority, Scope, fn_interceptor};
use harness_protocol::{AfterToolHook, ProtocolError, ToolResultContext, ToolStatus};

const REPEAT_THRESHOLD: u32 = 3;
const CONSECUTIVE_ERROR_THRESHOLD: u32 = 4;

#[derive(Debug, Default)]
struct LoopBreakerState {
    last_signature: Option<String>,
    repeat_count: u32,
    consecutive_errors: u32,
}

impl LoopBreakerState {
    fn observe(
        &mut self,
        tool: &str,
        arguments: &serde_json::Value,
        status: ToolStatus,
    ) -> Option<String> {
        let signature = format!("{tool}:{arguments}");
        if self.last_signature.as_deref() == Some(signature.as_str()) {
            self.repeat_count = self.repeat_count.saturating_add(1);
        } else {
            self.last_signature = Some(signature);
            self.repeat_count = 1;
        }
        if status == ToolStatus::Success {
            self.consecutive_errors = 0;
        } else {
            self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        }

        if self.repeat_count >= REPEAT_THRESHOLD {
            return Some(format!(
                "\n\n[harness loop-breaker] You invoked `{tool}` with identical arguments {} \
                 times in a row. Stop repeating this call: change parameters or strategy, \
                 inspect error output carefully, or return {{\"abandon\": true, \"reason\": \
                 \"...\"}} if this direction is exhausted.",
                self.repeat_count
            ));
        }
        if self.consecutive_errors >= CONSECUTIVE_ERROR_THRESHOLD {
            return Some(format!(
                "\n\n[harness loop-breaker] You have {} consecutive non-success tool calls. \
                 Pause and pivot: verify tool syntax/paths, try a different technique, or \
                 return {{\"abandon\": true, \"reason\": \"...\"}} if this direction is blocked.",
                self.consecutive_errors
            ));
        }
        None
    }
}

/// Attaches a per-worker loop-breaker interceptor on `AfterToolHook` for `scope`.
///
/// # Errors
///
/// Returns [`ProtocolError`] if registering the interceptor on `scope` fails.
pub(crate) fn install(scope: &Scope) -> Result<(), ProtocolError> {
    let state = Arc::new(Mutex::new(LoopBreakerState::default()));
    let interceptor = fn_interceptor::<AfterToolHook, _>(move |mut ctx: ToolResultContext| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            let nudge = state.lock().ok().and_then(|mut guard| {
                guard.observe(
                    &ctx.invocation.tool,
                    &ctx.invocation.arguments,
                    ctx.output.status,
                )
            });
            if let Some(nudge) = nudge {
                tracing::warn!(
                    tool = %ctx.invocation.tool,
                    "loop breaker injected pivot reminder into tool output"
                );
                ctx.output.content.push_str(&nudge);
            }
            Ok(InterceptOutcome::Continue(ctx))
        })
    });
    scope
        .intercept::<AfterToolHook>(Priority::NORMAL, Arc::new(interceptor))
        .map(|_| ())
        .map_err(ProtocolError::from)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn triggers_on_identical_repeats_and_resets_on_change() {
        let mut state = LoopBreakerState::default();
        let args = json!({"program": "curl", "args": ["http://target"]});
        assert!(
            state
                .observe("exec_command", &args, ToolStatus::Success)
                .is_none()
        );
        assert!(
            state
                .observe("exec_command", &args, ToolStatus::Success)
                .is_none()
        );
        let nudge = state
            .observe("exec_command", &args, ToolStatus::Success)
            .expect("third identical call should trigger");
        assert!(nudge.contains("3 times in a row"));

        let other = json!({"program": "nmap", "args": ["target"]});
        assert!(
            state
                .observe("exec_command", &other, ToolStatus::Success)
                .is_none()
        );
    }

    #[test]
    fn triggers_on_consecutive_failures_and_resets_on_success() {
        let mut state = LoopBreakerState::default();
        for idx in 1..=3 {
            let args = json!({"step": idx});
            assert!(
                state
                    .observe("exec_command", &args, ToolStatus::Error)
                    .is_none()
            );
        }
        let nudge = state
            .observe("exec_command", &json!({"step": 4}), ToolStatus::Error)
            .expect("fourth consecutive error should trigger");
        assert!(nudge.contains("4 consecutive non-success"));

        assert!(
            state
                .observe("exec_command", &json!({"step": 5}), ToolStatus::Success)
                .is_none()
        );
        assert_eq!(state.consecutive_errors, 0);
    }
}
