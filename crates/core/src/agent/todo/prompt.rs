//! Bounded-window formatting and system prompt guidance for `todo_write`.

use std::fmt::Write as _;

use super::model::{TodoList, TodoStatus};

/// Soft system-prompt guidance appended when `todo_write` is available.
pub const TODO_SYSTEM_PROMPT_GUIDANCE: &str = "\
## Task List (`todo_write`)
- For multi-step or complex tasks (typically 3+ steps), use `todo_write` to outline the plan and keep progress up to date.
- Skip `todo_write` for simple questions, single-step lookups, or casual chat.
- Keep item IDs stable across updates and keep at most one item `in_progress` at a time.
- Mark items `completed` only after verifying the work; never fabricate progress.";

/// Renders a bounded excerpt of `todos` centered on the highest-priority anchor:
/// 1. The first `in_progress` item;
/// 2. Otherwise the first `pending` item;
/// 3. Otherwise `None` (no unfinished items).
#[must_use]
pub fn format_bounded_window(todos: &TodoList, before: usize, after: usize) -> Option<String> {
    let anchor = todos
        .items
        .iter()
        .position(|item| item.status == TodoStatus::InProgress)
        .or_else(|| {
            todos
                .items
                .iter()
                .position(|item| item.status == TodoStatus::Pending)
        })?;

    let start = anchor.saturating_sub(before);
    let end = (anchor + after + 1).min(todos.items.len());
    let counts = todos.counts();

    let mut out = String::new();
    let _ = writeln!(
        out,
        "Task progress: {}/{} completed (revision {})",
        counts.completed,
        counts.active_total(),
        todos.revision
    );

    if start > 0 {
        let _ = writeln!(out, "... ({start} earlier item(s) omitted)");
    }

    for item in &todos.items[start..end] {
        let tag = match item.status {
            TodoStatus::Pending => "pending",
            TodoStatus::InProgress => "in_progress",
            TodoStatus::Completed => "completed",
            TodoStatus::Cancelled => "cancelled",
        };
        let _ = writeln!(out, "- [{tag}] ({}) {}", item.id, item.content);
    }

    let trailing_unfinished = todos.items[end..]
        .iter()
        .filter(|item| item.status.is_unfinished())
        .count();
    let leading_unfinished = todos.items[..start]
        .iter()
        .filter(|item| item.status.is_unfinished())
        .count();
    let other_unfinished = leading_unfinished + trailing_unfinished;
    if other_unfinished > 0 {
        let _ = writeln!(
            out,
            "Other unfinished items outside this window: {other_unfinished}"
        );
    }

    Some(out.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::todo::TodoItem;

    fn item(id: &str, content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            id: id.to_owned(),
            content: content.to_owned(),
            status,
        }
    }

    #[test]
    fn anchors_on_in_progress_over_earlier_pending_item() {
        let list = TodoList {
            revision: 4,
            bound_turn_id: Some("turn-1".to_owned()),
            items: vec![
                item("1", "write docs", TodoStatus::Pending),
                item("2", "build model", TodoStatus::Completed),
                item("3", "wire auto-continue", TodoStatus::InProgress),
                item("4", "add tests", TodoStatus::Pending),
                item("5", "polish UI", TodoStatus::Pending),
            ],
        };

        let excerpt = format_bounded_window(&list, 1, 1).expect("has unfinished");
        assert!(excerpt.contains("Task progress: 1/5 completed (revision 4)"));
        assert!(excerpt.contains("- [completed] (2) build model"));
        assert!(excerpt.contains("- [in_progress] (3) wire auto-continue"));
        assert!(excerpt.contains("- [pending] (4) add tests"));
        assert!(!excerpt.contains("write docs"));
        assert!(!excerpt.contains("polish UI"));
        assert!(excerpt.contains("Other unfinished items outside this window: 2"));
    }

    #[test]
    fn returns_none_when_no_unfinished_items_exist() {
        let list = TodoList {
            revision: 2,
            bound_turn_id: None,
            items: vec![
                item("1", "done", TodoStatus::Completed),
                item("2", "dropped", TodoStatus::Cancelled),
            ],
        };
        assert!(format_bounded_window(&list, 1, 2).is_none());
    }
}
