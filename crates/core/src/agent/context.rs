//! Shared, long-lived execution resources.

use std::sync::Arc;

use crate::model::{ChatModel, ModelOptions};
use crate::tools::ToolRegistry;

/// Immutable resources and model configuration shared across turns.
#[derive(Clone)]
pub struct AgentContext {
    /// Model backend.
    pub model: Arc<dyn ChatModel>,
    /// Available tools.
    pub tools: Arc<ToolRegistry>,
    /// Optional system instruction.
    pub system_prompt: Option<Arc<str>>,
    /// Model request options.
    pub model_options: ModelOptions,
}
