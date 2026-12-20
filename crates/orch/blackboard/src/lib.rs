//! Blackboard state-space orchestration inspired by the Cairn architecture.
//!
//! The domain model (Facts, Intents, Hints) lives in `harness-protocol`. This crate adds
//! prompt rendering, tolerant structured-output parsing, a deterministic dispatcher state
//! machine, an [`AgentRunner`](harness_protocol::AgentRunner)-backed task executor, and
//! JSON snapshot persistence.

mod dispatcher;
mod executor;
mod parse;
mod prompts;
mod store;

pub use dispatcher::{
    DispatcherConfig, OrchestrationError, RunReport, StopReason, TaskExecutor, TaskRecord,
    TaskRequest, run,
};
pub use executor::RunnerTaskExecutor;
pub use parse::{
    BootstrapOutcome, CompletionDraft, ExploreOutcome, FactDraft, IntentDraft, ReasonOutcome,
    extract_json, parse_bootstrap, parse_explore, parse_reason,
};
pub use prompts::{bootstrap_prompt, explore_prompt, reason_prompt, render_graph};
pub use store::{load_board, save_board};
