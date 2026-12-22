//! `TSecBench` integration for the ai-harness blackboard harness:
//! an async challenge API client, a `submit_flag` tool, and a local-mode driver that runs
//! one blackboard project per challenge and persists snapshots for iteration analysis.

mod client;
mod driver;
mod tool;

pub use client::{
    Challenge, CloseResult, HintResult, StartResult, SubmitResult, TSecBenchClient, TSecError,
};
pub use driver::{
    ChallengeOutcome, DriverError, TsecBenchConfig, TsecBenchDriver, TsecBenchSummary, save_summary,
};
pub use tool::{ChallengeFlagGuard, FlagProgressRegistry, SUBMIT_FLAG_TOOL, SubmitFlagTool};
