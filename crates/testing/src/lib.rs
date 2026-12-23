//! Dev-only testing utilities for `ai-harness-rs` (`publish = false`).
//!
//! Provides deterministic, benchmark-agnostic test doubles:
//! - [`ManualClock`] implementing [`harness_protocol::Clock`]
//! - [`ScriptedProvider`] implementing [`harness_protocol::ModelProvider`]
//! - [`FakeTool`] implementing [`harness_protocol::Tool`]
//! - [`TestTempDir`], [`test_exec_context`], and [`TestKernelHarness`]

mod clock;
mod harness;
mod provider;
mod tool;

pub use clock::ManualClock;
pub use harness::{TestKernelHarness, TestTempDir, test_exec_context};
pub use provider::{ScriptedProvider, ScriptedTurn};
pub use tool::{FakeTool, FakeToolBehavior, RecordedToolCall};
