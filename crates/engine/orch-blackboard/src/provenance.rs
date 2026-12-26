//! Per-worker `AfterToolHook` observer and pluggable provenance auditor.
//!
//! Tracks tool invocations and a bounded corpus of observed tool outputs for a single worker
//! run, then inspects claimed `Fact` outputs before they enter the blackboard:
//! 1. `Explore` workers reporting a `Fact` without executing any tool (`zero_tool_explore_fact`).
//! 2. Optional domain-specific checks delegated to a [`FactProvenanceAuditor`] resolved from
//!    the worker's [`Scope`].

use std::sync::{Arc, Mutex};

use harness_kernel::{InterceptOutcome, Priority, Scope, fn_interceptor};
use harness_protocol::{AfterToolHook, ProtocolError, ToolResultContext};

use crate::TaskKind;
use crate::parse::{BootstrapOutcome, ExploreOutcome, FactDraft, parse_bootstrap, parse_explore};

const MAX_CORPUS_BYTES: usize = 256 * 1024;

/// Pluggable domain-specific fact provenance auditor resolved from `Scope`.
///
/// Domain plugins (e.g. security/CTF flag verification, citation checkers, or financial
/// audit validators) register an `Arc<dyn FactProvenanceAuditor>` on `Scope` without
/// coupling the generic blackboard orchestrator to any vertical domain.
pub trait FactProvenanceAuditor: std::fmt::Debug + Send + Sync + 'static {
    /// Inspects a claimed fact's description and evidence against the prompt and the
    /// lowercased observed tool-output corpus, returning `(kind, detail)` warnings.
    fn audit_fact(
        &self,
        description: &str,
        evidence: &[String],
        prompt: &str,
        observed_corpus_lower: &str,
    ) -> Vec<(&'static str, String)>;
}

/// One structured provenance finding emitted by [`EvidenceObserver::inspect_output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProvenanceWarning {
    /// Machine-readable warning category (e.g. `zero_tool_explore_fact`).
    pub(crate) kind: &'static str,
    /// Human-readable explanation of the finding.
    pub(crate) detail: String,
}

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

/// Captures tool outputs for a single worker scope and inspects its final JSON output.
#[derive(Clone, Debug)]
pub(crate) struct EvidenceObserver {
    state: Arc<Mutex<ObservedEvidence>>,
    auditor: Option<Arc<dyn FactProvenanceAuditor>>,
}

impl EvidenceObserver {
    /// Installs an `AfterToolHook` observer on `scope` and returns its handle.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError`] if registering the interceptor on `scope` fails.
    pub(crate) fn install(scope: &Scope) -> Result<Self, ProtocolError> {
        let state = Arc::new(Mutex::new(ObservedEvidence::default()));
        let auditor = scope.resolve::<dyn FactProvenanceAuditor>();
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
            .map(|_| Self { state, auditor })
            .map_err(ProtocolError::from)
    }

    #[cfg(test)]
    fn new_for_test(auditor: Option<Arc<dyn FactProvenanceAuditor>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ObservedEvidence::default())),
            auditor,
        }
    }

    #[cfg(test)]
    fn record_for_test(&self, output: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.record(output);
        }
    }

    /// Returns all provenance warnings for a parsed worker response without mutating or
    /// rejecting it (suitable for shadow-audit telemetry).
    pub(crate) fn inspect_output(
        &self,
        kind: TaskKind,
        prompt: &str,
        raw_output: &str,
    ) -> Vec<ProvenanceWarning> {
        let Some(fact) = extract_claimed_fact(kind, raw_output) else {
            return Vec::new();
        };
        let Ok(guard) = self.state.lock() else {
            return Vec::new();
        };

        let mut warnings = Vec::new();
        if kind == TaskKind::Explore && guard.tool_calls == 0 {
            warnings.push(ProvenanceWarning {
                kind: "zero_tool_explore_fact",
                detail: "explore fact reported without running any verification tool".to_owned(),
            });
        }

        if let Some(ref auditor) = self.auditor {
            for (warn_kind, detail) in
                auditor.audit_fact(&fact.description, &fact.evidence, prompt, &guard.corpus)
            {
                warnings.push(ProvenanceWarning {
                    kind: warn_kind,
                    detail,
                });
            }
        }
        warnings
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct MockTokenAuditor;

    impl FactProvenanceAuditor for MockTokenAuditor {
        fn audit_fact(
            &self,
            description: &str,
            _evidence: &[String],
            _prompt: &str,
            observed_corpus_lower: &str,
        ) -> Vec<(&'static str, String)> {
            if description.contains("SECRET-999") && !observed_corpus_lower.contains("secret-999") {
                vec![(
                    "unobserved_secret",
                    "claimed SECRET-999 not observed".into(),
                )]
            } else {
                Vec::new()
            }
        }
    }

    #[test]
    fn flags_explore_fact_when_no_tool_was_called() {
        let observer = EvidenceObserver::new_for_test(None);
        let raw = r#"{"fact":{"description":"port 80 is open","evidence":["assumed"]}}"#;
        let warnings = observer.inspect_output(TaskKind::Explore, "prompt", raw);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].kind, "zero_tool_explore_fact");
    }

    #[test]
    fn delegates_domain_checks_to_injected_auditor() {
        let observer = EvidenceObserver::new_for_test(Some(Arc::new(MockTokenAuditor)));
        observer.record_for_test("echo ok");
        let raw = r#"{"fact":{"description":"found SECRET-999","evidence":["echo ok"]}}"#;
        let warnings = observer.inspect_output(TaskKind::Explore, "prompt", raw);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].kind, "unobserved_secret");
    }
}
