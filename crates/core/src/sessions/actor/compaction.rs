//! Automatic and manual conversation compaction coordination for one session.

use std::sync::Arc;

use crate::agent::compute_usable_input_budget;
use crate::agent::trim_messages_for_budget;
use crate::compaction::{
    ConversationCompactor, build_compaction_request, build_effective_messages,
    choose_compaction_cutoff, estimate_messages_tokens,
};
use crate::provider::ProviderConfigStore;
use crate::{
    AgentError, ContextBudget, Message, ModelOptions, ModelRef, PresetId, SessionEvent,
    SessionRecord,
};

use super::super::runtime::{CompactionOutcome, SessionRuntimeError};
use super::ActorState;
use super::handle::QueuedTurn;

pub(super) struct CompactionPlan {
    pub(super) cutoff: usize,
    pub(super) summary: String,
    tokens_before: u64,
    tokens_after: u64,
}

impl ActorState {
    /// Runs automatic compaction before a turn when the effective estimate
    /// exceeds the configured threshold. Failures are logged and swallowed so
    /// they never fail the turn.
    pub(super) async fn maybe_compact_for_turn(
        &self,
        record: &SessionRecord,
        queued: &QueuedTurn,
        preset_id: &PresetId,
    ) -> Result<Option<CompactionPlan>, SessionRuntimeError> {
        if !self.compaction.enabled {
            return Ok(None);
        }
        let Some(compactor) = self.compactor.clone() else {
            return Ok(None);
        };
        let Some(budget) = self
            .providers
            .as_deref()
            .and_then(|providers| providers.resolve_context_budget(&queued.model))
        else {
            return Ok(None);
        };
        let model_options = self
            .presets
            .model_options_for(preset_id)
            .cloned()
            .unwrap_or_default();
        let existing_cutoff = record
            .compaction
            .as_ref()
            .map_or(0, |c| c.compacted_messages);
        if choose_compaction_cutoff(
            &record.messages,
            existing_cutoff,
            self.compaction.keep_recent_turns,
        )
        .is_none()
        {
            return Ok(None);
        }
        let existing_summary = record.compaction.as_ref().map(|c| c.summary.as_str());
        let mut effective =
            build_effective_messages(&record.messages, existing_summary, existing_cutoff);
        effective.push(queued.user_message.clone());
        let fixed_tokens = self
            .presets
            .fixed_context_tokens_with_prompt(
                preset_id,
                record.summary.system_prompt_override.as_deref(),
            )
            .unwrap_or(0);
        let estimated_tokens = estimate_messages_tokens(&effective).saturating_add(fixed_tokens);
        let usable_input_budget = compute_usable_input_budget(&budget, &model_options);
        if u128::from(estimated_tokens).saturating_mul(100)
            <= u128::from(usable_input_budget)
                .saturating_mul(u128::from(self.compaction.threshold_percent))
        {
            return Ok(None);
        }
        let max_output_tokens = budget
            .max_output_tokens
            .and_then(|tokens| u32::try_from(tokens).ok());
        let compaction = Self::perform_compaction(
            &compactor,
            record,
            &queued.model,
            self.compaction.keep_recent_turns,
            max_output_tokens,
            Some(&budget),
            &model_options,
        );
        let plan = match self.run_compaction(compaction).await {
            Ok(plan) => plan,
            Err(SessionRuntimeError::Compaction(AgentError::Cancelled)) => {
                return Err(SessionRuntimeError::Compaction(AgentError::Cancelled));
            }
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id,
                    error = %error,
                    "automatic compaction failed; continuing without compaction"
                );
                return Ok(None);
            }
        };
        if let Err(error) = self.publish_compaction(&plan).await {
            tracing::warn!(
                session_id = %self.session_id,
                error = %error,
                "failed to persist automatic compaction; continuing without compaction"
            );
            return Ok(None);
        }
        Ok(Some(plan))
    }

    pub(super) async fn compact_manual(&self) -> Result<CompactionOutcome, SessionRuntimeError> {
        let Some(compactor) = self.compactor.clone() else {
            return Err(SessionRuntimeError::CompactionUnavailable);
        };
        let record = self
            .store
            .load_session(&self.session_id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(self.session_id.clone()))?;
        let model = record.summary.model.clone();
        let model_options = self
            .presets
            .model_options_for(&record.summary.preset_id)
            .cloned()
            .unwrap_or_default();
        let budget = self
            .providers
            .as_deref()
            .and_then(|providers| providers.resolve_context_budget(&model));
        let max_output_tokens =
            Self::compaction_max_output_tokens(self.providers.as_deref(), &model);
        let compaction = Self::perform_compaction(
            &compactor,
            &record,
            &model,
            self.compaction.keep_recent_turns,
            max_output_tokens,
            budget.as_ref(),
            &model_options,
        );
        let plan = self.run_compaction(compaction).await?;
        self.publish_compaction(&plan).await?;
        Ok(CompactionOutcome {
            session_id: self.session_id.clone(),
            summary: plan.summary,
            compacted_messages: plan.cutoff,
            tokens_before: plan.tokens_before,
            tokens_after: plan.tokens_after,
        })
    }

    /// Runs a compaction future while exposing a cancellation token that
    /// `stop` / `delete` / `shutdown` can trigger from the runtime side.
    async fn run_compaction(
        &self,
        compaction: impl std::future::Future<Output = Result<CompactionPlan, SessionRuntimeError>>,
    ) -> Result<CompactionPlan, SessionRuntimeError> {
        let token = tokio_util::sync::CancellationToken::new();
        {
            let mut slot = self
                .compaction_cancel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = Some(token.clone());
        }
        let result = tokio::select! {
            biased;
            () = token.cancelled() => Err(SessionRuntimeError::Compaction(AgentError::Cancelled)),
            result = compaction => result,
        };
        {
            let mut slot = self
                .compaction_cancel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = None;
        }
        result
    }

    async fn publish_compaction(&self, plan: &CompactionPlan) -> Result<(), SessionRuntimeError> {
        let envelope = self
            .store
            .append_event(
                &self.session_id,
                SessionEvent::ContextCompacted {
                    summary: plan.summary.clone(),
                    compacted_messages: plan.cutoff,
                    tokens_before: plan.tokens_before,
                    tokens_after: plan.tokens_after,
                },
            )
            .await?;
        self.hub.publish_durable(envelope);
        Ok(())
    }

    async fn perform_compaction(
        compactor: &Arc<dyn ConversationCompactor>,
        record: &SessionRecord,
        model: &ModelRef,
        keep_recent_turns: usize,
        max_output_tokens: Option<u32>,
        budget: Option<&ContextBudget>,
        model_options: &ModelOptions,
    ) -> Result<CompactionPlan, SessionRuntimeError> {
        let existing_summary = record.compaction.as_ref().map(|c| c.summary.as_str());
        let existing_cutoff = record
            .compaction
            .as_ref()
            .map_or(0, |c| c.compacted_messages);
        let cutoff = choose_compaction_cutoff(&record.messages, existing_cutoff, keep_recent_turns)
            .ok_or_else(|| SessionRuntimeError::NothingToCompact(record.summary.id.clone()))?;
        let effective_before =
            build_effective_messages(&record.messages, existing_summary, existing_cutoff);
        let tokens_before = estimate_messages_tokens(&effective_before);
        let messages_to_summarize = &record.messages[existing_cutoff..cutoff];
        let mut summary = existing_summary.map(str::to_owned);
        let mut offset = 0;
        while offset < messages_to_summarize.len() {
            let end = Self::next_compaction_chunk_end(
                model,
                &messages_to_summarize[offset..],
                summary.as_deref(),
                budget,
                model_options,
            );
            let chunk = &messages_to_summarize[offset..offset + end];
            let next = compactor
                .compact(model.clone(), summary.as_deref(), chunk, max_output_tokens)
                .await?;
            let next = next.trim().to_owned();
            if next.is_empty() {
                return Err(SessionRuntimeError::Compaction(AgentError::InvalidStream(
                    "compaction produced an empty summary".to_owned(),
                )));
            }
            summary = Some(next);
            offset += end;
        }
        let summary = summary.ok_or_else(|| {
            SessionRuntimeError::Compaction(AgentError::InvalidStream(
                "compaction produced an empty summary".to_owned(),
            ))
        })?;
        let effective_after = build_effective_messages(&record.messages, Some(&summary), cutoff);
        let tokens_after = estimate_messages_tokens(&effective_after);
        Ok(CompactionPlan {
            cutoff,
            summary,
            tokens_before,
            tokens_after,
        })
    }

    /// Returns how many leading messages of `remaining` fit in one summary
    /// request; at least one message is always taken to guarantee progress.
    fn next_compaction_chunk_end(
        model: &ModelRef,
        remaining: &[Message],
        summary: Option<&str>,
        budget: Option<&ContextBudget>,
        model_options: &ModelOptions,
    ) -> usize {
        let Some(budget) = budget else {
            return remaining.len();
        };
        let usable = compute_usable_input_budget(budget, model_options);
        if usable == 0 {
            return 1;
        }
        if Self::compaction_request_fits(model, remaining, summary, usable) {
            return remaining.len();
        }
        let mut best = 1;
        for end in 1..=remaining.len() {
            if Self::compaction_request_fits(model, &remaining[..end], summary, usable) {
                best = end;
            } else {
                break;
            }
        }
        best
    }

    fn compaction_request_fits(
        model: &ModelRef,
        chunk: &[Message],
        summary: Option<&str>,
        usable: u64,
    ) -> bool {
        let request = build_compaction_request(model.clone(), summary, chunk, None);
        trim_messages_for_budget(
            &request.messages,
            request.system.as_deref(),
            &request.tools,
            &request.options,
            None,
            1.0,
        )
        .is_ok_and(|(_, outcome)| outcome.raw_estimated_input_tokens <= usable)
    }

    fn compaction_max_output_tokens(
        providers: Option<&ProviderConfigStore>,
        model: &ModelRef,
    ) -> Option<u32> {
        let budget = providers?.resolve_context_budget(model)?;
        budget
            .max_output_tokens
            .and_then(|tokens| u32::try_from(tokens).ok())
    }
}
