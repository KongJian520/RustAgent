//! Post-turn session title generation.

use std::sync::Arc;

use crate::title::title_is_auto_generated;
use crate::{Role, SessionEvent};

use super::ActorState;

impl ActorState {
    /// Starts title generation for an eligible first turn without blocking the
    /// turn result or actor loop.
    ///
    /// Eligibility is checked before and after the model call so a manual
    /// rename, a deletion, or an earlier generated title always wins.
    pub(super) async fn maybe_generate_title(&self, assistant_reply: &str) {
        let Some(generator) = self.title_generator.clone() else {
            return;
        };
        let record = match self.store.load_session(&self.session_id).await {
            Ok(Some(record)) => record,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id,
                    error = %error,
                    "failed to load session for title generation"
                );
                return;
            }
        };
        if record
            .messages
            .iter()
            .filter(|message| message.role == Role::User)
            .count()
            != 1
        {
            return;
        }
        let Some(user_message) = record
            .messages
            .iter()
            .find(|message| message.role == Role::User)
        else {
            return;
        };
        let user_message = user_message.text();
        if !title_is_auto_generated(record.summary.title.as_deref(), &user_message) {
            return;
        }

        let store = Arc::clone(&self.store);
        let hub = self.hub.clone();
        let session_id = self.session_id.clone();
        let model = record.summary.model.clone();
        let assistant_reply = assistant_reply.to_owned();
        tokio::spawn(async move {
            let title = match generator
                .generate(model, &user_message, &assistant_reply)
                .await
            {
                Ok(title) => title,
                Err(error) => {
                    tracing::warn!(
                        session_id = %session_id,
                        error = %error,
                        "session title generation failed; keeping the existing title"
                    );
                    return;
                }
            };
            let record = match store.load_session(&session_id).await {
                Ok(Some(record)) => record,
                Ok(None) => return,
                Err(error) => {
                    tracing::warn!(
                        session_id = %session_id,
                        error = %error,
                        "failed to reload session after title generation"
                    );
                    return;
                }
            };
            if !title_is_auto_generated(record.summary.title.as_deref(), &user_message)
                || record.summary.title.as_deref() == Some(title.as_str())
            {
                return;
            }
            let event = SessionEvent::SessionUpdated {
                title: Some(title),
                status: record.summary.status,
                model: record.summary.model.clone(),
                preset_id: record.summary.preset_id.clone(),
                workspace_root: record.summary.workspace_root.clone(),
                extra_roots: record.summary.extra_roots.clone(),
                system_prompt_override: record.summary.system_prompt_override.clone(),
            };
            match store.append_event(&session_id, event).await {
                Ok(envelope) => hub.publish_durable(envelope),
                Err(error) => {
                    tracing::warn!(
                        session_id = %session_id,
                        error = %error,
                        "failed to persist generated session title"
                    );
                }
            }
        });
    }
}
