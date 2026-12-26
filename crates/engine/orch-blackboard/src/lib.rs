//! Blackboard state-space orchestration inspired by the Cairn architecture.
//!
//! This crate owns the blackboard domain model (Facts, Intents, Hints), prompt rendering,
//! tolerant structured-output parsing, a deterministic dispatcher state machine, an
//! [`AgentRunner`](harness_protocol::AgentRunner)-backed task executor, and a kernel plugin
//! exposing the [`Orchestrator`] capability.

mod board;
mod dispatcher;
mod executor;
mod loop_breaker;
mod orchestration;
mod parse;
mod plugin;
mod pool;
mod prompts;
mod provenance;
mod status;

pub use board::{
    Board, Completion, Fact, FactStatus, Hint, Intent, IntentPlanSpec, IntentStatus, TaskKind,
};
pub use dispatcher::run;
pub use executor::RunnerTaskExecutor;
pub use orchestration::{
    load_board, save_board, BoardObserver, CompletionGuard, CompletionVerdict, DispatcherConfig,
    ExternalFact, HintProvider, OrchestrationError, Orchestrator, RunReport, StopReason,
    TaskExecutor, TaskRecord, TaskRequest,
};
pub use parse::{
    extract_json, parse_bootstrap, parse_explore, parse_reason, BootstrapOutcome, CompletionDraft,
    ExploreOutcome, FactDraft, IntentDraft, ParseError, ReasonOutcome, RetractDraft,
};
pub use plugin::{BlackboardPlugin, PLUGIN_ID};
pub use prompts::{
    bootstrap_prompt, explore_prompt, reason_prompt, reason_prompt_with_skeptic, render_graph,
    PromptAdvisor,
};
pub use provenance::FactProvenanceAuditor;
