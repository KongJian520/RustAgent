//! Model-backed conversation summarization used by automatic and manual compaction.

use async_trait::async_trait;
use harness_core::{AgentError, Message, ModelRef};

mod model;

pub use model::ModelCompactor;

/// Summarizes conversation messages into a standalone summary for compaction.
#[async_trait]
pub trait ConversationCompactor: Send + Sync {
    /// Produces a summary of `messages`, merging `previous_summary` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError`] when the summarization model call fails or yields
    /// no usable summary text.
    async fn compact(
        &self,
        model: ModelRef,
        previous_summary: Option<&str>,
        messages: &[Message],
        max_output_tokens: Option<u32>,
    ) -> Result<String, AgentError>;
}
