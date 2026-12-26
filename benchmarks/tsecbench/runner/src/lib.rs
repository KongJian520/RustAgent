//! `TSecBench` integration for the ai-harness blackboard harness:
//! an async challenge API client, a `submit_flag` tool, and a local-mode driver that runs
//! one blackboard project per challenge and persists snapshots for iteration analysis.

mod client;
mod driver;
mod summary;
mod tool;

pub use client::{
    Challenge, CloseResult, HintResult, StartResult, SubmitResult, TSecBenchClient, TSecError,
};
pub use driver::{DriverError, TsecBenchConfig, TsecBenchDriver};
pub use summary::{save_summary, ChallengeOutcome, ChallengeTelemetry, TsecBenchSummary};
pub use tool::{
    ChallengeFlagGuard, FlagProgressRegistry, PlatformHintProvider, SubmitFlagTool,
    HINT_BUDGET_EXTENSION_SECS, SUBMIT_FLAG_TOOL,
};
