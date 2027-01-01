//! Execution policy deciding when to inject stale reminders or internal
//! auto-continuations for a turn's bound todo list.

use super::model::{TodoConfig, TodoList};
use super::prompt::format_bounded_window;

/// Why the model stopped emitting tool calls at the end of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunExitReason {
    /// The model produced a normal final response without asking for user input.
    Completed,
    /// The model explicitly reported an external blocker.
    Blocked,
    /// The model asked the user a question or requested confirmation.
    AwaitingUser,
    /// The user actively stopped the turn.
    UserStopped,
    /// The turn was cancelled by runtime shutdown or timeout.
    Cancelled,
    /// Execution failed with an error.
    Error,
    /// Execution reached its global step/tool-call budget.
    BudgetExceeded,
}

/// Transient internal control prompt injected into model context without
/// persisting a user message to durable conversation history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalPrompt {
    /// Periodic bounded-window reminder during a long tool loop.
    StaleTodoReminder(String),
    /// Internal continuation nudge when a bound todo still has unfinished work.
    IncompleteTodoContinuation(String),
}

impl InternalPrompt {
    /// Returns the prompt text to include in the transient model request layer.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::StaleTodoReminder(text) | Self::IncompleteTodoContinuation(text) => text,
        }
    }
}

/// Number of consecutive identical tool failures before the loop guard halts
/// automatic continuation.
const MAX_IDENTICAL_FAILURES: usize = 3;

const AWAITING_MARKERS: &[&str] = &[
    "请确认",
    "请提供",
    "请告诉我",
    "是否需要",
    "需要你",
    "please confirm",
    "please provide",
    "let me know",
    "would you like me to",
    "awaiting your",
];

const BLOCKED_MARKERS: &[&str] = &[
    "无法继续",
    "被阻塞",
    "缺少权限",
    "blocked by",
    "cannot proceed",
    "unable to continue",
];

/// Classifies why a model turn stopped emitting tool calls based on runtime
/// signals and explicit awaiting-user / blocker cues in the response text.
#[must_use]
pub fn classify_exit(
    response_text: &str,
    cancelled: bool,
    budget_exhausted: bool,
    had_user_denial: bool,
) -> RunExitReason {
    if cancelled {
        return RunExitReason::UserStopped;
    }
    if budget_exhausted {
        return RunExitReason::BudgetExceeded;
    }
    if had_user_denial {
        return RunExitReason::AwaitingUser;
    }

    let trimmed = response_text.trim();
    if trimmed.ends_with('?') || trimmed.ends_with('？') {
        return RunExitReason::AwaitingUser;
    }

    let lower = trimmed.to_lowercase();
    if AWAITING_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return RunExitReason::AwaitingUser;
    }

    if BLOCKED_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return RunExitReason::Blocked;
    }

    RunExitReason::Completed
}

/// Per-turn runtime counters used by [`TodoExecutionPolicy`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TodoRuntimeState {
    /// Active turn identifier for this run.
    pub turn_id: String,
    /// Revision of the last meaningful todo update observed during this run.
    pub last_meaningful_revision: u64,
    /// Tool calls executed since the last meaningful todo update.
    pub tool_calls_since_update: usize,
    /// `tool_calls_since_update` value at which the last stale reminder was emitted.
    pub last_reminded_at_tool_calls: usize,
    /// Number of internal auto-continuations already triggered in this run.
    pub continuations_used: usize,
    /// Todo revision when the previous auto-continuation was triggered (no-progress guard).
    pub last_continuation_revision: Option<u64>,
    /// Whether any tool call executed since the previous auto-continuation.
    pub made_tool_progress_since_continuation: bool,
    /// Signature (`name + canonical args`) of the most recent failing tool call.
    pub last_failed_signature: Option<String>,
    /// Consecutive failures matching `last_failed_signature`.
    pub consecutive_identical_failures: usize,
}

impl TodoRuntimeState {
    /// Creates fresh per-run tracking state for `turn_id`.
    #[must_use]
    pub fn new(turn_id: impl Into<String>, initial_revision: u64) -> Self {
        Self {
            turn_id: turn_id.into(),
            last_meaningful_revision: initial_revision,
            tool_calls_since_update: 0,
            last_reminded_at_tool_calls: 0,
            continuations_used: 0,
            last_continuation_revision: None,
            made_tool_progress_since_continuation: true,
            last_failed_signature: None,
            consecutive_identical_failures: 0,
        }
    }

    /// Records a tool call execution (other than a meaningful `todo_write`).
    pub fn record_tool_call(&mut self) {
        self.tool_calls_since_update = self.tool_calls_since_update.saturating_add(1);
        self.made_tool_progress_since_continuation = true;
    }

    /// Tracks consecutive identical tool failures to catch spin loops.
    pub fn record_tool_outcome(&mut self, signature: &str, is_error: bool) {
        if is_error {
            if self.last_failed_signature.as_deref() == Some(signature) {
                self.consecutive_identical_failures =
                    self.consecutive_identical_failures.saturating_add(1);
            } else {
                self.last_failed_signature = Some(signature.to_owned());
                self.consecutive_identical_failures = 1;
            }
        } else {
            self.last_failed_signature = None;
            self.consecutive_identical_failures = 0;
        }
    }

    /// Returns `true` when the exact same tool call has failed repeatedly.
    #[must_use]
    pub const fn is_spinning(&self) -> bool {
        self.consecutive_identical_failures >= MAX_IDENTICAL_FAILURES
    }

    /// Records a meaningful todo update, resetting stale-reminder counters.
    pub fn record_meaningful_update(&mut self, new_revision: u64) {
        self.last_meaningful_revision = new_revision;
        self.tool_calls_since_update = 0;
        self.last_reminded_at_tool_calls = 0;
        self.made_tool_progress_since_continuation = true;
    }

    /// Records that a stale reminder was just injected.
    pub fn record_stale_reminder_sent(&mut self) {
        self.last_reminded_at_tool_calls = self.tool_calls_since_update;
    }

    /// Records that an internal auto-continuation was just triggered.
    pub fn record_continuation_sent(&mut self, current_revision: u64) {
        self.continuations_used = self.continuations_used.saturating_add(1);
        self.last_continuation_revision = Some(current_revision);
        self.made_tool_progress_since_continuation = false;
    }
}

/// Stateless decision policy for stale-todo reminders and auto-continuation.
#[derive(Debug, Clone)]
pub struct TodoExecutionPolicy {
    config: TodoConfig,
}

impl TodoExecutionPolicy {
    /// Creates a policy driven by `config`.
    #[must_use]
    pub const fn new(config: TodoConfig) -> Self {
        Self { config }
    }

    /// Returns a bounded-window stale reminder if the current turn's bound todo
    /// has gone too many tool calls without a meaningful update.
    #[must_use]
    pub fn stale_reminder(
        &self,
        state: &TodoRuntimeState,
        todos: &TodoList,
    ) -> Option<InternalPrompt> {
        if !self.config.enabled
            || !self.config.reminder.enabled
            || self.config.reminder.stale_tool_calls == 0
        {
            return None;
        }
        if !todos.is_bound_to(&state.turn_id) || !todos.has_unfinished() {
            return None;
        }
        if state.tool_calls_since_update < self.config.reminder.stale_tool_calls {
            return None;
        }
        // Avoid spamming reminders on every single step once threshold is crossed.
        let calls_since_last_reminder = state
            .tool_calls_since_update
            .saturating_sub(state.last_reminded_at_tool_calls);
        if state.last_reminded_at_tool_calls > 0
            && calls_since_last_reminder < self.config.reminder.stale_tool_calls
        {
            return None;
        }

        let window = format_bounded_window(
            todos,
            self.config.reminder.window_before,
            self.config.reminder.window_after,
        )?;
        Some(InternalPrompt::StaleTodoReminder(format!(
            "[Internal Task Reminder — do not mention this reminder to the user]\n\
             Your task list has not been updated for {} tool calls.\n\
             {window}\n\
             Update `todo_write` if progress changed, and stay focused on the active item.",
            state.tool_calls_since_update
        )))
    }

    /// Returns `true` when the executor should inject an internal continuation
    /// instead of ending the turn.
    #[must_use]
    pub fn should_continue(
        &self,
        exit: RunExitReason,
        state: &TodoRuntimeState,
        todos: &TodoList,
    ) -> bool {
        if !self.config.enabled || !self.config.auto_continue.enabled {
            return false;
        }
        if exit != RunExitReason::Completed {
            return false;
        }
        if !todos.is_bound_to(&state.turn_id) || !todos.has_unfinished() {
            return false;
        }
        if state.continuations_used >= self.config.auto_continue.max_continuations {
            return false;
        }
        if state.is_spinning() {
            return false;
        }
        // No-progress guard: if a previous continuation produced neither a tool
        // call nor a todo revision bump, stop nudging to prevent spin loops.
        if let Some(prev_rev) = state.last_continuation_revision
            && prev_rev == todos.revision
            && !state.made_tool_progress_since_continuation
        {
            return false;
        }
        true
    }

    /// Builds the internal continuation prompt for an unfinished bound todo.
    #[must_use]
    pub fn continuation_prompt(&self, todos: &TodoList) -> Option<InternalPrompt> {
        let window = format_bounded_window(
            todos,
            self.config.reminder.window_before,
            self.config.reminder.window_after,
        )?;
        Some(InternalPrompt::IncompleteTodoContinuation(format!(
            "[Internal Continuation — do not mention this prompt to the user]\n\
             You still have unfinished items in the current task list:\n\
             {window}\n\
             If you can proceed without user input, call the next tool and continue working.\n\
             If you are waiting for user confirmation or are externally blocked, explain the blocker clearly and stop without fabricating progress."
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::todo::{TodoItem, TodoStatus};

    fn bound_todos(turn_id: &str, revision: u64, status: TodoStatus) -> TodoList {
        TodoList {
            revision,
            bound_turn_id: Some(turn_id.to_owned()),
            items: vec![TodoItem {
                id: "t1".to_owned(),
                content: "implement feature".to_owned(),
                status,
            }],
        }
    }

    #[test]
    fn stale_reminder_triggers_at_threshold_and_respects_cooldown() {
        let policy = TodoExecutionPolicy::new(TodoConfig::default());
        let todos = bound_todos("turn-1", 1, TodoStatus::InProgress);
        let mut state = TodoRuntimeState::new("turn-1", 1);

        for _ in 0..4 {
            state.record_tool_call();
            assert!(policy.stale_reminder(&state, &todos).is_none());
        }

        state.record_tool_call();
        assert!(policy.stale_reminder(&state, &todos).is_some());
        state.record_stale_reminder_sent();

        // Next 4 calls stay quiet due to cooldown.
        for _ in 0..4 {
            state.record_tool_call();
            assert!(policy.stale_reminder(&state, &todos).is_none());
        }
        state.record_tool_call();
        assert!(policy.stale_reminder(&state, &todos).is_some());

        // Meaningful update resets counter.
        state.record_meaningful_update(2);
        assert!(policy.stale_reminder(&state, &todos).is_none());
    }

    #[test]
    fn auto_continue_requires_bound_turn_completed_exit_and_progress() {
        let policy = TodoExecutionPolicy::new(TodoConfig::default());
        let todos = bound_todos("turn-1", 1, TodoStatus::Pending);
        let mut state = TodoRuntimeState::new("turn-1", 1);

        // Unbound / different turn never triggers continuation.
        let other_turn_todos = bound_todos("turn-old", 1, TodoStatus::Pending);
        assert!(!policy.should_continue(RunExitReason::Completed, &state, &other_turn_todos));

        // Non-Completed exits never trigger continuation.
        for exit in [
            RunExitReason::Blocked,
            RunExitReason::AwaitingUser,
            RunExitReason::UserStopped,
            RunExitReason::Cancelled,
            RunExitReason::Error,
            RunExitReason::BudgetExceeded,
        ] {
            assert!(!policy.should_continue(exit, &state, &todos));
        }

        // First continuation allowed.
        assert!(policy.should_continue(RunExitReason::Completed, &state, &todos));
        state.record_continuation_sent(1);

        // Without any tool call or revision bump, no-progress guard stops it.
        assert!(!policy.should_continue(RunExitReason::Completed, &state, &todos));

        // Once tool progress happens, second continuation is allowed.
        state.record_tool_call();
        assert!(policy.should_continue(RunExitReason::Completed, &state, &todos));
        state.record_continuation_sent(1);

        // Budget exhausted (max_continuations = 2).
        state.record_tool_call();
        assert!(!policy.should_continue(RunExitReason::Completed, &state, &todos));
    }

    #[test]
    fn auto_continue_stops_when_all_items_completed() {
        let policy = TodoExecutionPolicy::new(TodoConfig::default());
        let todos = bound_todos("turn-1", 2, TodoStatus::Completed);
        let state = TodoRuntimeState::new("turn-1", 2);
        assert!(!policy.should_continue(RunExitReason::Completed, &state, &todos));
    }

    #[test]
    fn classify_exit_and_spin_guard_prevent_unsafe_continuations() {
        assert_eq!(
            classify_exit("Should I delete demo.rs?", false, false, false),
            RunExitReason::AwaitingUser
        );
        assert_eq!(
            classify_exit("请确认是否继续部署", false, false, false),
            RunExitReason::AwaitingUser
        );
        assert_eq!(
            classify_exit("Blocked by missing API key.", false, false, false),
            RunExitReason::Blocked
        );
        assert_eq!(
            classify_exit("Step 1 done.", true, false, false),
            RunExitReason::UserStopped
        );
        assert_eq!(
            classify_exit("Step 1 done.", false, false, true),
            RunExitReason::AwaitingUser
        );
        assert_eq!(
            classify_exit("Step 1 done.", false, false, false),
            RunExitReason::Completed
        );

        let policy = TodoExecutionPolicy::new(TodoConfig::default());
        let todos = bound_todos("turn-1", 1, TodoStatus::InProgress);
        let mut state = TodoRuntimeState::new("turn-1", 1);
        state.record_tool_outcome("edit:{}", true);
        state.record_tool_outcome("edit:{}", true);
        assert!(policy.should_continue(RunExitReason::Completed, &state, &todos));
        state.record_tool_outcome("edit:{}", true);
        assert!(state.is_spinning());
        assert!(!policy.should_continue(RunExitReason::Completed, &state, &todos));
    }
}
