//! Automatic and manual conversation compaction coordination for one session.

use std::sync::Arc;

use harness_core::agent::compute_usable_input_budget;
use harness_core::compaction::{
    ConversationCompactor, build_effective_messages, choose_compaction_cutoff,
    estimate_messages_tokens,
};
use harness_core::provider::ProviderConfigStore;
use harness_core::{AgentError, ModelOptions, ModelRef, PresetId, SessionEvent, SessionRecord};

use super::super::runtime::{CompactionOutcome, SessionRuntimeError};
use super::ActorState;
use super::handle::QueuedTurn;
use crate::state::AppState;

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
    ) -> Option<CompactionPlan> {
        if !self.compaction.enabled {
            return None;
        }
        let compactor = self.compactor.clone()?;
        let budget = self
            .providers
            .as_deref()
            .and_then(|providers| AppState::resolve_context_budget(providers, &queued.model))?;
        let existing_cutoff = record
            .compaction
            .as_ref()
            .map_or(0, |c| c.compacted_messages);
        choose_compaction_cutoff(
            &record.messages,
            existing_cutoff,
            self.compaction.keep_recent_turns,
        )?;
        let existing_summary = record.compaction.as_ref().map(|c| c.summary.as_str());
        let mut effective =
            build_effective_messages(&record.messages, existing_summary, existing_cutoff);
        effective.push(queued.user_message.clone());
        let fixed_tokens = self.presets.fixed_context_tokens(preset_id).unwrap_or(0);
        let estimated_tokens = estimate_messages_tokens(&effective).saturating_add(fixed_tokens);
        let usable_input_budget = compute_usable_input_budget(&budget, &ModelOptions::default());
        if u128::from(estimated_tokens).saturating_mul(100)
            <= u128::from(usable_input_budget)
                .saturating_mul(u128::from(self.compaction.threshold_percent))
        {
            return None;
        }
        let max_output_tokens = budget
            .max_output_tokens
            .and_then(|tokens| u32::try_from(tokens).ok());
        let plan = match Self::perform_compaction(
            &compactor,
            record,
            &queued.model,
            self.compaction.keep_recent_turns,
            max_output_tokens,
        )
        .await
        {
            Ok(plan) => plan,
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id,
                    error = %error,
                    "automatic compaction failed; continuing without compaction"
                );
                return None;
            }
        };
        if let Err(error) = self.publish_compaction(&plan).await {
            tracing::warn!(
                session_id = %self.session_id,
                error = %error,
                "failed to persist automatic compaction; continuing without compaction"
            );
            return None;
        }
        Some(plan)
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
        let max_output_tokens =
            Self::compaction_max_output_tokens(self.providers.as_deref(), &model);
        let plan = Self::perform_compaction(
            &compactor,
            &record,
            &model,
            self.compaction.keep_recent_turns,
            max_output_tokens,
        )
        .await?;
        self.publish_compaction(&plan).await?;
        Ok(CompactionOutcome {
            session_id: self.session_id.clone(),
            summary: plan.summary,
            compacted_messages: plan.cutoff,
            tokens_before: plan.tokens_before,
            tokens_after: plan.tokens_after,
        })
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
        let summary = compactor
            .compact(
                model.clone(),
                existing_summary,
                &record.messages[existing_cutoff..cutoff],
                max_output_tokens,
            )
            .await?;
        let summary = summary.trim().to_owned();
        if summary.is_empty() {
            return Err(SessionRuntimeError::Compaction(AgentError::InvalidStream(
                "compaction produced an empty summary".to_owned(),
            )));
        }
        let effective_after = build_effective_messages(&record.messages, Some(&summary), cutoff);
        let tokens_after = estimate_messages_tokens(&effective_after);
        Ok(CompactionPlan {
            cutoff,
            summary,
            tokens_before,
            tokens_after,
        })
    }

    fn compaction_max_output_tokens(
        providers: Option<&ProviderConfigStore>,
        model: &ModelRef,
    ) -> Option<u32> {
        let budget = AppState::resolve_context_budget(providers?, model)?;
        budget
            .max_output_tokens
            .and_then(|tokens| u32::try_from(tokens).ok())
    }
}
