//! Per-worker `AfterToolHook` observer and lightweight provenance auditor.
//!
//! Tracks tool invocations and a bounded corpus of observed tool outputs for a single worker
//! run, then checks claimed `Fact` outputs before they enter the blackboard:
//! 1. `Explore` workers must execute at least one tool before claiming a new `Fact`.
//! 2. Any concrete flag-like token (`flag{...}`, `ctf{...}`, `tsec{...}`, etc.) cited inside a
//!    claimed `Fact` must appear verbatim (case-insensitively) in either the task prompt or an
//!    observed tool output from that worker session.

use std::sync::{Arc, Mutex};

use harness_kernel::{InterceptOutcome, Priority, Scope, fn_interceptor};
use harness_protocol::{AfterToolHook, ProtocolError, ToolResultContext};

use crate::TaskKind;
use crate::parse::{BootstrapOutcome, ExploreOutcome, FactDraft, parse_bootstrap, parse_explore};

const MAX_CORPUS_BYTES: usize = 256 * 1024;
const MAX_FLAG_TOKEN_BYTES: usize = 128;
const FLAG_PREFIXES: &[&str] = &["flag{", "ctf{", "tsec{", "htb{", "picoctf{"];

#[derive(Debug, Default)]
struct ObservedEvidence {
    tool_calls: usize,
    corpus: String,
}

impl ObservedEvidence {
    fn record(&mut self, output: &str) {
        self.tool_calls = self.tool_calls.saturating_add(1);
        if output.is_empty() {
            return;
        }
        if !self.corpus.is_empty() {
            self.corpus.push('\n');
        }
        self.corpus.push_str(&output.to_ascii_lowercase());
        if self.corpus.len() > MAX_CORPUS_BYTES {
            let mut cut = self.corpus.len() - MAX_CORPUS_BYTES;
            while cut < self.corpus.len() && !self.corpus.is_char_boundary(cut) {
                cut += 1;
            }
            self.corpus.drain(..cut);
        }
    }
}

/// Captures tool outputs for a single worker scope and audits its final JSON output.
#[derive(Clone, Debug)]
pub(crate) struct EvidenceObserver {
    state: Arc<Mutex<ObservedEvidence>>,
}

impl EvidenceObserver {
    /// Installs an `AfterToolHook` observer on `scope` and returns its handle.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError`] if registering the interceptor on `scope` fails.
    pub(crate) fn install(scope: &Scope) -> Result<Self, ProtocolError> {
        let state = Arc::new(Mutex::new(ObservedEvidence::default()));
        let hook_state = Arc::clone(&state);
        let interceptor = fn_interceptor::<AfterToolHook, _>(move |ctx: ToolResultContext| {
            let hook_state = Arc::clone(&hook_state);
            Box::pin(async move {
                if let Ok(mut guard) = hook_state.lock() {
                    guard.record(&ctx.output.content);
                }
                Ok(InterceptOutcome::Continue(ctx))
            })
        });
        scope
            .intercept::<AfterToolHook>(Priority::HIGH, Arc::new(interceptor))
            .map(|_| Self { state })
            .map_err(ProtocolError::from)
    }

    #[cfg(test)]
    fn new_for_test() -> Self {
        Self {
            state: Arc::new(Mutex::new(ObservedEvidence::default())),
        }
    }

    #[cfg(test)]
    fn record_for_test(&self, output: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.record(output);
        }
    }

    /// Audits a parsed worker response against observed tool calls and outputs.
    ///
    /// Returns `Err(reason)` when the response violates provenance checks and should be
    /// repaired in the same session before entering the blackboard.
    pub(crate) fn audit_output(
        &self,
        kind: TaskKind,
        prompt: &str,
        raw_output: &str,
    ) -> Result<(), String> {
        let Some(fact) = extract_claimed_fact(kind, raw_output) else {
            return Ok(());
        };
        let Ok(guard) = self.state.lock() else {
            return Ok(());
        };

        if kind == TaskKind::Explore && guard.tool_calls == 0 {
            return Err(
                "explore fact reported without running any verification tool; verify with tools \
                 or return {\"abandon\":true,\"reason\":\"...\"}"
                    .to_owned(),
            );
        }

        let prompt_lower = prompt.to_ascii_lowercase();
        let mut claimed_tokens = extract_flag_tokens(&fact.description);
        for item in &fact.evidence {
            for token in extract_flag_tokens(item) {
                if !claimed_tokens.contains(&token) {
                    claimed_tokens.push(token);
                }
            }
        }

        for token in claimed_tokens {
            if !guard.corpus.contains(&token) && !prompt_lower.contains(&token) {
                return Err(format!(
                    "fact claims flag token `{token}` that was not observed in any tool output or \
                     the prompt; cite only verbatim observed output or retract/abandon"
                ));
            }
        }
        Ok(())
    }
}

fn extract_claimed_fact(kind: TaskKind, raw_output: &str) -> Option<FactDraft> {
    match kind {
        TaskKind::Bootstrap => match parse_bootstrap(raw_output).ok()? {
            BootstrapOutcome::Fact(fact) => Some(fact),
            BootstrapOutcome::Complete(_) | BootstrapOutcome::Noop => None,
        },
        TaskKind::Explore => match parse_explore(raw_output).ok()? {
            ExploreOutcome::Fact { fact, .. } => Some(fact),
            ExploreOutcome::Abandon { .. } => None,
        },
        TaskKind::Reason => None,
    }
}

fn is_placeholder_body(body: &str) -> bool {
    body.len() < 3
        || matches!(
            body,
            "..." | "placeholder" | "example" | "redacted" | "fake" | "xxx" | "here" | "value"
        )
        || body.chars().all(|ch| matches!(ch, '.' | 'x' | '*' | '?'))
}

fn extract_flag_tokens(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    for prefix in FLAG_PREFIXES {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(prefix) {
            let start = search_from + rel;
            let body_start = start + prefix.len();
            let mut window_end = lower.len().min(start + MAX_FLAG_TOKEN_BYTES);
            while window_end > body_start && !lower.is_char_boundary(window_end) {
                window_end -= 1;
            }
            if let Some(close_rel) = lower[body_start..window_end].find('}') {
                let body_end = body_start + close_rel;
                let body = &lower[body_start..body_end];
                if !body.chars().any(char::is_whitespace) && !is_placeholder_body(body) {
                    let token = lower[start..=body_end].to_owned();
                    if !found.contains(&token) {
                        found.push(token);
                    }
                }
                search_from = body_end + 1;
            } else {
                search_from = body_start;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_explore_fact_when_no_tool_was_called() {
        let observer = EvidenceObserver::new_for_test();
        let raw = r#"{"fact":{"description":"port 80 is open","evidence":["assumed"]}}"#;
        let err = observer
            .audit_output(TaskKind::Explore, "prompt", raw)
            .expect_err("zero-tool explore fact must be rejected");
        assert!(err.contains("without running any verification tool"));
    }

    #[test]
    fn rejects_unobserved_flag_token_and_accepts_observed_one() {
        let observer = EvidenceObserver::new_for_test();
        observer.record_for_test("cat /flag => flag{real_value_123}\n");

        let hallucinated =
            r#"{"fact":{"description":"found flag{invented_999}","evidence":["cat /flag"]}}"#;
        let err = observer
            .audit_output(TaskKind::Explore, "find the flag", hallucinated)
            .expect_err("unobserved flag token must be rejected");
        assert!(err.contains("flag{invented_999}"));

        let verified = r#"{"fact":{"description":"found flag{real_value_123}","evidence":["cat /flag => flag{real_value_123}"]}}"#;
        observer
            .audit_output(TaskKind::Explore, "find the flag", verified)
            .expect("observed flag token should pass");
    }

    #[test]
    fn accepts_flag_token_already_present_in_prompt_and_ignores_placeholders() {
        let observer = EvidenceObserver::new_for_test();
        observer.record_for_test("echo ok");

        let from_prompt =
            r#"{"fact":{"description":"verified tsec{known_from_board}","evidence":["echo ok"]}}"#;
        observer
            .audit_output(
                TaskKind::Explore,
                "existing board mentions tsec{known_from_board}",
                from_prompt,
            )
            .expect("flag already in prompt should pass");

        let placeholder =
            r#"{"fact":{"description":"format looks like flag{...}","evidence":["echo ok"]}}"#;
        observer
            .audit_output(TaskKind::Explore, "prompt", placeholder)
            .expect("placeholder token should be ignored");
    }
}
