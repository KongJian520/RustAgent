//! Blackboard state-space orchestration inspired by the Cairn architecture.
//!
//! The domain model (Facts, Intents, Hints) lives in `harness-protocol`. This crate adds
//! prompt rendering, tolerant structured-output parsing, a deterministic dispatcher state
//! machine, an [`AgentRunner`](harness_protocol::AgentRunner)-backed task executor, and a
//! kernel plugin exposing the [`Orchestrator`](harness_protocol::Orchestrator) capability.

mod dispatcher;
mod executor;
mod parse;
mod plugin;
mod prompts;

pub use dispatcher::run;
pub use executor::RunnerTaskExecutor;
pub use harness_protocol::{
    DispatcherConfig, OrchestrationError, RunReport, StopReason, TaskExecutor, TaskRecord,
    TaskRequest, load_board, save_board,
};
pub use parse::{
    BootstrapOutcome, CompletionDraft, ExploreOutcome, FactDraft, IntentDraft, ReasonOutcome,
    extract_json, parse_bootstrap, parse_explore, parse_reason,
};
pub use plugin::{BlackboardPlugin, PLUGIN_ID};
pub use prompts::{bootstrap_prompt, explore_prompt, reason_prompt, render_graph};
