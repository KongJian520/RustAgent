//! Automatic `DynamicState` injection for the current plan summary.

use std::sync::Arc;

use harness_kernel::{BoxFuture, InterceptOutcome, InterceptResult, Interceptor};
use harness_protocol::{
    BeforeAssembleHook, Clock, ContextAssembleRequest, ContextSection, ContextSectionKind,
};

use crate::store::PlanStore;

/// Label used for the auto-injected plan summary section.
pub const PLAN_SUMMARY_LABEL: &str = "plan.summary";

/// Adds a compact ready/waiting plan summary to `ContextSectionKind::DynamicState`.
pub struct PlanContextInterceptor {
    store: Arc<dyn PlanStore>,
    clock: Arc<dyn Clock>,
}

impl PlanContextInterceptor {
    /// Creates an interceptor backed by `store` and `clock`.
    #[must_use]
    pub fn new(store: Arc<dyn PlanStore>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }
}

impl Interceptor<BeforeAssembleHook> for PlanContextInterceptor {
    fn intercept(
        &self,
        mut request: ContextAssembleRequest,
    ) -> BoxFuture<'_, InterceptResult<BeforeAssembleHook>> {
        Box::pin(async move {
            if request
                .sections
                .iter()
                .any(|section| section.label == PLAN_SUMMARY_LABEL)
            {
                return Ok(InterceptOutcome::Continue(request));
            }
            let Ok(state) = self.store.load_for_session(request.session_id) else {
                return Ok(InterceptOutcome::Continue(request));
            };
            if state.items.is_empty() && state.cancelled.is_empty() {
                return Ok(InterceptOutcome::Continue(request));
            }
            request.sections.push(ContextSection {
                kind: ContextSectionKind::DynamicState,
                label: PLAN_SUMMARY_LABEL.into(),
                content: state.render_compact_summary(self.clock.now_unix_ms()),
            });
            Ok(InterceptOutcome::Continue(request))
        })
    }
}
