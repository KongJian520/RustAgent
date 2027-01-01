//! Session-scoped task list (`todo_write`) state, validation, bounded-window
//! reminders, and auto-continuation policy.

mod model;
mod policy;
mod prompt;

pub use model::{
    TodoApplyOutcome, TodoAutoContinueConfig, TodoConfig, TodoCounts, TodoItem, TodoList,
    TodoReminderConfig, TodoStatus, TodoValidationError,
};
pub use policy::{
    InternalPrompt, RunExitReason, TodoExecutionPolicy, TodoRuntimeState, classify_exit,
};
pub use prompt::{TODO_SYSTEM_PROMPT_GUIDANCE, format_bounded_window};
