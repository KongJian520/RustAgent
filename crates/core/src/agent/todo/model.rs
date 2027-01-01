//! Domain types, validation, and optimistic concurrency control for session todos.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

/// Lifecycle state of a single todo item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    /// Waiting to be started.
    Pending,
    /// Currently being worked on.
    InProgress,
    /// Finished successfully.
    Completed,
    /// Dropped / no longer needed (excluded from progress denominator).
    Cancelled,
}

impl TodoStatus {
    /// Returns `true` for items that still require work.
    #[must_use]
    pub const fn is_unfinished(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }
}

/// One structured item inside a session's todo list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoItem {
    /// Stable item identifier chosen by the model (unique within the list).
    pub id: String,
    /// Short imperative description of the step.
    pub content: String,
    /// Current status of this step.
    pub status: TodoStatus,
}

/// Snapshot of a session's todo list persisted alongside the session record.
///
/// The list lives at session scope so it survives restarts and can be displayed
/// in `/todos`, while [`Self::bound_turn_id`] scopes automatic continuation to
/// the specific turn that owns the list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TodoList {
    /// Monotonically increasing revision for optimistic concurrency and SSE ordering.
    #[serde(default)]
    #[ts(type = "number")]
    pub revision: u64,
    /// Turn that currently owns this list for auto-continuation purposes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bound_turn_id: Option<String>,
    /// Ordered list of task items.
    #[serde(default)]
    pub items: Vec<TodoItem>,
}

/// Aggregated item counts for progress display and policy decisions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TodoCounts {
    /// Items in [`TodoStatus::Pending`].
    pub pending: usize,
    /// Items in [`TodoStatus::InProgress`].
    pub in_progress: usize,
    /// Items in [`TodoStatus::Completed`].
    pub completed: usize,
    /// Items in [`TodoStatus::Cancelled`].
    pub cancelled: usize,
}

impl TodoCounts {
    /// Denominator for user-facing progress (`pending + in_progress + completed`).
    ///
    /// Cancelled items are intentionally excluded from the denominator.
    #[must_use]
    pub const fn active_total(self) -> usize {
        self.pending + self.in_progress + self.completed
    }

    /// Number of unfinished items (`pending + in_progress`).
    #[must_use]
    pub const fn unfinished(self) -> usize {
        self.pending + self.in_progress
    }
}

/// Stale-list reminder configuration nested under [`TodoConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoReminderConfig {
    /// Whether stale-list reminders are injected during long tool loops.
    pub enabled: bool,
    /// Number of tool calls without a meaningful todo update before reminding.
    pub stale_tool_calls: usize,
    /// Number of items shown before the anchor item in bounded reminders.
    pub window_before: usize,
    /// Number of items shown after the anchor item in bounded reminders.
    pub window_after: usize,
}

impl Default for TodoReminderConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            stale_tool_calls: 5,
            window_before: 1,
            window_after: 2,
        }
    }
}

/// Auto-continuation configuration nested under [`TodoConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoAutoContinueConfig {
    /// Whether incomplete bound todos may trigger internal auto-continuation.
    pub enabled: bool,
    /// Maximum internal auto-continuations allowed per turn.
    pub max_continuations: usize,
}

impl Default for TodoAutoContinueConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_continuations: 2,
        }
    }
}

/// Configuration knobs for todo validation, stale reminders, and auto-continuation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoConfig {
    /// Whether the `todo_write` tool and policy are enabled.
    pub enabled: bool,
    /// Whether multiple `in_progress` items are allowed simultaneously.
    pub allow_parallel_in_progress: bool,
    /// Maximum number of items allowed in a single list.
    pub max_items: usize,
    /// Maximum UTF-8 character count per item content.
    pub max_content_chars: usize,
    /// Stale-list reminder settings.
    pub reminder: TodoReminderConfig,
    /// Incomplete-todo auto-continuation settings.
    pub auto_continue: TodoAutoContinueConfig,
}

impl Default for TodoConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_parallel_in_progress: false,
            max_items: 50,
            max_content_chars: 240,
            reminder: TodoReminderConfig::default(),
            auto_continue: TodoAutoContinueConfig::default(),
        }
    }
}

/// Validation or concurrency failure returned when updating a [`TodoList`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TodoValidationError {
    /// Too many items in the submitted list.
    #[error("todo list has {actual} items, exceeding limit of {max}")]
    TooManyItems {
        /// Submitted item count.
        actual: usize,
        /// Configured upper bound.
        max: usize,
    },
    /// An item had an empty or whitespace-only ID.
    #[error("todo item at index {index} has an empty id")]
    EmptyId {
        /// Zero-based index of the offending item.
        index: usize,
    },
    /// Two items shared the same ID.
    #[error("duplicate todo item id `{id}`")]
    DuplicateId {
        /// The duplicated identifier.
        id: String,
    },
    /// An item had empty or whitespace-only content.
    #[error("todo item `{id}` has empty content")]
    EmptyContent {
        /// Identifier of the offending item.
        id: String,
    },
    /// An item's content exceeded the configured character limit.
    #[error("todo item `{id}` content length ({actual} chars) exceeds limit of {max}")]
    ContentTooLong {
        /// Identifier of the offending item.
        id: String,
        /// Actual character count.
        actual: usize,
        /// Configured limit.
        max: usize,
    },
    /// Multiple items were marked `in_progress` while parallel execution is disabled.
    #[error("only one todo item may be `in_progress` at a time (found {count})")]
    MultipleInProgress {
        /// Number of `in_progress` items submitted.
        count: usize,
    },
    /// Optimistic concurrency check failed because another writer updated the list first.
    #[error("todo revision conflict: expected {expected}, current is {actual}")]
    RevisionConflict {
        /// Revision supplied by the caller.
        expected: u64,
        /// Current authoritative revision.
        actual: u64,
    },
}

/// Result of applying a validated todo list update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoApplyOutcome {
    /// The resulting authoritative todo list.
    pub list: TodoList,
    /// Whether items (content, order, or status) actually changed.
    ///
    /// Re-submitting an identical list returns `false` so no-op writes cannot
    /// reset stale-reminder counters.
    pub meaningful: bool,
}

impl TodoList {
    /// Computes status counts for this list.
    #[must_use]
    pub fn counts(&self) -> TodoCounts {
        let mut counts = TodoCounts::default();
        for item in &self.items {
            match item.status {
                TodoStatus::Pending => counts.pending += 1,
                TodoStatus::InProgress => counts.in_progress += 1,
                TodoStatus::Completed => counts.completed += 1,
                TodoStatus::Cancelled => counts.cancelled += 1,
            }
        }
        counts
    }

    /// Returns `true` when at least one item is `pending` or `in_progress`.
    #[must_use]
    pub fn has_unfinished(&self) -> bool {
        self.items.iter().any(|item| item.status.is_unfinished())
    }

    /// Returns `true` when this list is explicitly bound to `turn_id`.
    #[must_use]
    pub fn is_bound_to(&self, turn_id: &str) -> bool {
        self.bound_turn_id.as_deref() == Some(turn_id)
    }

    /// Validates `new_items` against `config` and `expected_revision`, returning
    /// the next authoritative [`TodoList`] and whether the update was meaningful.
    ///
    /// # Errors
    ///
    /// Returns [`TodoValidationError`] if validation or optimistic concurrency fails.
    pub fn validate_and_apply(
        &self,
        new_items: Vec<TodoItem>,
        bound_turn_id: Option<String>,
        expected_revision: Option<u64>,
        config: &TodoConfig,
    ) -> Result<TodoApplyOutcome, TodoValidationError> {
        if let Some(expected) = expected_revision
            && expected != self.revision
        {
            return Err(TodoValidationError::RevisionConflict {
                expected,
                actual: self.revision,
            });
        }

        if new_items.len() > config.max_items {
            return Err(TodoValidationError::TooManyItems {
                actual: new_items.len(),
                max: config.max_items,
            });
        }

        let mut seen_ids = HashSet::with_capacity(new_items.len());
        let mut in_progress_count = 0usize;
        let mut normalized = Vec::with_capacity(new_items.len());

        for (index, item) in new_items.into_iter().enumerate() {
            let id = item.id.trim().to_owned();
            if id.is_empty() {
                return Err(TodoValidationError::EmptyId { index });
            }
            if !seen_ids.insert(id.clone()) {
                return Err(TodoValidationError::DuplicateId { id });
            }

            let content = item.content.trim().to_owned();
            if content.is_empty() {
                return Err(TodoValidationError::EmptyContent { id });
            }
            let char_count = content.chars().count();
            if char_count > config.max_content_chars {
                return Err(TodoValidationError::ContentTooLong {
                    id,
                    actual: char_count,
                    max: config.max_content_chars,
                });
            }

            if item.status == TodoStatus::InProgress {
                in_progress_count += 1;
            }
            normalized.push(TodoItem {
                id,
                content,
                status: item.status,
            });
        }

        if !config.allow_parallel_in_progress && in_progress_count > 1 {
            return Err(TodoValidationError::MultipleInProgress {
                count: in_progress_count,
            });
        }

        let meaningful = normalized != self.items;
        let effective_bound = if normalized.is_empty() {
            None
        } else {
            bound_turn_id
        };
        let binding_changed = effective_bound != self.bound_turn_id;
        let next_revision = if meaningful || binding_changed {
            self.revision.saturating_add(1)
        } else {
            self.revision
        };

        Ok(TodoApplyOutcome {
            list: Self {
                revision: next_revision,
                bound_turn_id: effective_bound,
                items: normalized,
            },
            meaningful,
        })
    }

    /// Produces a cleared list with an incremented revision and no bound turn.
    #[must_use]
    pub fn cleared(&self) -> Self {
        Self {
            revision: self.revision.saturating_add(1),
            bound_turn_id: None,
            items: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            id: id.to_owned(),
            content: content.to_owned(),
            status,
        }
    }

    #[test]
    fn rejects_duplicate_ids_and_multiple_in_progress_by_default() {
        let list = TodoList::default();
        let cfg = TodoConfig::default();

        let dup = list.validate_and_apply(
            vec![
                item("t1", "first", TodoStatus::Pending),
                item("t1", "second", TodoStatus::Pending),
            ],
            Some("turn-1".to_owned()),
            None,
            &cfg,
        );
        assert!(matches!(dup, Err(TodoValidationError::DuplicateId { .. })));

        let multi = list.validate_and_apply(
            vec![
                item("t1", "first", TodoStatus::InProgress),
                item("t2", "second", TodoStatus::InProgress),
            ],
            Some("turn-1".to_owned()),
            None,
            &cfg,
        );
        assert!(matches!(
            multi,
            Err(TodoValidationError::MultipleInProgress { count: 2 })
        ));

        let parallel_cfg = TodoConfig {
            allow_parallel_in_progress: true,
            ..cfg
        };
        let allowed = list
            .validate_and_apply(
                vec![
                    item("t1", "first", TodoStatus::InProgress),
                    item("t2", "second", TodoStatus::InProgress),
                ],
                Some("turn-1".to_owned()),
                None,
                &parallel_cfg,
            )
            .expect("parallel in_progress allowed when configured");
        assert_eq!(allowed.list.revision, 1);
        assert!(allowed.meaningful);
    }

    #[test]
    fn enforces_expected_revision_and_detects_noop_rewrites() {
        let cfg = TodoConfig::default();
        let initial = TodoList::default()
            .validate_and_apply(
                vec![item("t1", "build store", TodoStatus::InProgress)],
                Some("turn-1".to_owned()),
                Some(0),
                &cfg,
            )
            .expect("initial apply");
        assert_eq!(initial.list.revision, 1);
        assert!(initial.meaningful);

        // Stale revision is rejected.
        let conflict = initial.list.validate_and_apply(
            vec![item("t1", "build store", TodoStatus::Completed)],
            Some("turn-1".to_owned()),
            Some(0),
            &cfg,
        );
        assert_eq!(
            conflict,
            Err(TodoValidationError::RevisionConflict {
                expected: 0,
                actual: 1
            })
        );

        // Identical rewrite is accepted but marked non-meaningful and keeps revision.
        let noop = initial
            .list
            .validate_and_apply(
                vec![item("t1", "build store", TodoStatus::InProgress)],
                Some("turn-1".to_owned()),
                Some(1),
                &cfg,
            )
            .expect("noop rewrite");
        assert!(!noop.meaningful);
        assert_eq!(noop.list.revision, 1);
    }

    #[test]
    fn counts_exclude_cancelled_from_active_total() {
        let list = TodoList {
            revision: 3,
            bound_turn_id: Some("turn-1".to_owned()),
            items: vec![
                item("1", "a", TodoStatus::Completed),
                item("2", "b", TodoStatus::InProgress),
                item("3", "c", TodoStatus::Pending),
                item("4", "d", TodoStatus::Cancelled),
            ],
        };
        let counts = list.counts();
        assert_eq!(counts.completed, 1);
        assert_eq!(counts.active_total(), 3);
        assert_eq!(counts.unfinished(), 2);
        assert_eq!(counts.cancelled, 1);
    }
}
