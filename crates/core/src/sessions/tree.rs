//! Turn-level multi-branch conversation tree for non-destructive message
//! editing, regeneration, and timeline switching.

use std::collections::HashSet;

use serde::Serialize;
use ts_rs::TS;

use crate::model::{ContentPart, Message, Role};
use crate::session::TurnId;

/// Lightweight node projection for the conversation branch roadmap UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct ConversationTreeNodeSummary {
    /// Turn identifier (`node.id`).
    pub turn_id: String,
    /// Parent turn identifier (`None` for root-level turns).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_id: Option<String>,
    /// Short preview of the user prompt in this turn.
    pub user_preview: String,
    /// Short preview of the final assistant text in this turn, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub assistant_preview: Option<String>,
    /// Number of tool calls executed in this turn.
    #[ts(type = "number")]
    pub tool_call_count: usize,
    /// Whether this node lies on the currently active root-to-leaf path.
    pub is_active: bool,
}

/// Sibling branch metadata for one turn on the active conversation path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct BranchPoint {
    /// Turn id currently active at this branch point.
    pub active_turn_id: String,
    /// Ordered sibling turn ids sharing the same parent (includes `active_turn_id`).
    pub sibling_turn_ids: Vec<String>,
    /// 0-based index of `active_turn_id` within `sibling_turn_ids`.
    #[ts(type = "number")]
    pub active_index: usize,
}

/// One turn node inside a session's multi-branch conversation tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversationNode {
    /// Turn identifier (`turn_id`) uniquely naming this node inside the session.
    pub id: String,
    /// Parent turn id (`None` for root-level turns).
    pub parent_id: Option<String>,
    /// Ordered messages produced during this turn (user message + assistant/tool messages).
    pub messages: Vec<Message>,
    /// Most recently active direct child turn id, remembered across branch switches.
    pub active_child_id: Option<String>,
}

/// Target parent for the next `TurnStarted` event after `BranchPrepared`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingBranchTarget {
    /// Attach the next turn as a new root-level sibling branch.
    Root,
    /// Attach the next turn as a new child under the given parent turn id.
    Parent(String),
}

/// Multi-branch conversation tree projected alongside `SessionRecord::messages`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConversationTree {
    /// All turn nodes in creation order (insertion order defines sibling order `1 / N`).
    pub nodes: Vec<ConversationNode>,
    /// Active root turn id (`None` when the conversation is empty).
    pub active_root_id: Option<String>,
    /// Pending parent target for the next `TurnStarted` event after `BranchPrepared`.
    pub pending_branch: Option<PendingBranchTarget>,
}

impl ConversationTree {
    /// Builds a single linear branch from legacy flat messages that predate
    /// tree persistence.
    #[must_use]
    pub fn from_linear_messages(messages: &[Message]) -> Self {
        let mut tree = Self::default();
        if messages.is_empty() {
            return tree;
        }
        let mut legacy_counter: usize = 0;
        let mut current_node_index: Option<usize> = None;

        for message in messages {
            let starts_new_turn = message.role == Role::User || current_node_index.is_none();
            if starts_new_turn {
                let node_id = message.turn_id.as_ref().map_or_else(
                    || {
                        legacy_counter += 1;
                        format!("legacy-{legacy_counter}")
                    },
                    |id| id.as_str().to_owned(),
                );
                let parent_id = current_node_index.map(|idx| tree.nodes[idx].id.clone());
                if let Some(prev_idx) = current_node_index {
                    tree.nodes[prev_idx].active_child_id = Some(node_id.clone());
                } else {
                    tree.active_root_id = Some(node_id.clone());
                }
                tree.nodes.push(ConversationNode {
                    id: node_id,
                    parent_id,
                    messages: vec![message.clone()],
                    active_child_id: None,
                });
                current_node_index = Some(tree.nodes.len() - 1);
            } else if let Some(idx) = current_node_index {
                tree.nodes[idx].messages.push(message.clone());
            }
        }
        tree
    }

    /// Ensures the tree is initialized when upgrading a legacy session that had
    /// flat messages persisted before Schema v10.
    pub fn ensure_bootstrapped(&mut self, linear_messages: &[Message]) {
        if self.nodes.is_empty() && !linear_messages.is_empty() {
            *self = Self::from_linear_messages(linear_messages);
        }
    }

    /// Returns the ordered turn ids along the currently active root-to-leaf path.
    #[must_use]
    pub fn active_path_ids(&self) -> Vec<String> {
        let mut path = Vec::new();
        let mut cursor = self.active_root_id.as_deref();
        // Guard against any corrupted cycle.
        let max_steps = self.nodes.len();
        while let Some(id) = cursor {
            if path.len() >= max_steps {
                break;
            }
            let Some(node) = self.find_node(id) else {
                break;
            };
            path.push(node.id.clone());
            cursor = node.active_child_id.as_deref();
        }
        path
    }

    /// Projects the flat message list along the currently active path.
    #[must_use]
    pub fn active_messages(&self) -> Vec<Message> {
        let mut messages = Vec::new();
        for id in self.active_path_ids() {
            if let Some(node) = self.find_node(&id) {
                messages.extend(node.messages.iter().cloned());
            }
        }
        messages
    }

    /// Projects messages from the root through `end_turn_id` inclusive.
    /// Returns an empty list when `end_turn_id` is `None`.
    #[must_use]
    pub fn prefix_messages_through(&self, end_turn_id: Option<&str>) -> Vec<Message> {
        let Some(end_id) = end_turn_id else {
            return Vec::new();
        };
        let mut chain = Vec::new();
        let mut cursor = Some(end_id);
        let max_steps = self.nodes.len();
        while let Some(id) = cursor {
            if chain.len() >= max_steps {
                break;
            }
            let Some(node) = self.find_node(id) else {
                break;
            };
            chain.push(node);
            cursor = node.parent_id.as_deref();
        }
        chain.reverse();
        let mut out = Vec::new();
        for node in chain {
            out.extend(node.messages.iter().cloned());
        }
        out
    }

    /// Looks up the parent turn id of `turn_id`.
    #[must_use]
    pub fn parent_of(&self, turn_id: &str) -> Option<Option<String>> {
        self.find_node(turn_id).map(|node| node.parent_id.clone())
    }

    /// Returns whether `turn_id` exists in this tree.
    #[must_use]
    pub fn contains(&self, turn_id: &str) -> bool {
        self.find_node(turn_id).is_some()
    }

    /// Returns `true` when `turn_id` exists in this tree and has no child turns.
    #[must_use]
    pub fn is_leaf(&self, turn_id: &str) -> bool {
        self.contains(turn_id)
            && !self
                .nodes
                .iter()
                .any(|node| node.parent_id.as_deref() == Some(turn_id))
    }

    /// Records a newly started turn, attaching it to `pending_branch`
    /// when branching or to the current active leaf otherwise.
    pub fn record_turn_started(&mut self, turn_id: &TurnId, user_message: Message) {
        let new_id = turn_id.as_str().to_owned();
        let parent_id = match self.pending_branch.take() {
            Some(PendingBranchTarget::Root) => None,
            Some(PendingBranchTarget::Parent(pid)) => Some(pid),
            None => self.active_path_ids().last().cloned(),
        };

        if let Some(ref pid) = parent_id {
            self.activate_ancestors_to(pid);
            if let Some(parent) = self.find_node_mut(pid) {
                parent.active_child_id = Some(new_id.clone());
            }
        } else {
            self.active_root_id = Some(new_id.clone());
        }

        if let Some(existing) = self.find_node_mut(&new_id) {
            existing.messages.push(user_message);
        } else {
            self.nodes.push(ConversationNode {
                id: new_id,
                parent_id,
                messages: vec![user_message],
                active_child_id: None,
            });
        }
    }

    /// Appends a non-user message produced during `turn_id` (or the active leaf
    /// if `turn_id` is absent). If `turn_id` has no node yet (for example in
    /// synthetic or legacy event streams), attaches a new node at the active leaf.
    pub fn record_message_added(&mut self, turn_id: Option<&TurnId>, message: Message) {
        let target_id = turn_id
            .map(|id| id.as_str().to_owned())
            .or_else(|| self.active_path_ids().last().cloned());
        if let Some(id) = target_id {
            if let Some(node) = self.find_node_mut(&id) {
                node.messages.push(message);
                return;
            }
            let parent_id = self.active_path_ids().last().cloned();
            if let Some(ref pid) = parent_id {
                if let Some(parent) = self.find_node_mut(pid) {
                    parent.active_child_id = Some(id.clone());
                }
            } else {
                self.active_root_id = Some(id.clone());
            }
            self.nodes.push(ConversationNode {
                id,
                parent_id,
                messages: vec![message],
                active_child_id: None,
            });
        }
    }

    /// Prepares the tree so the next `TurnStarted` event forks under `parent_turn_id`
    /// without deleting any existing sibling branches.
    pub fn prepare_branch(&mut self, parent_turn_id: Option<&TurnId>) {
        if let Some(id) = parent_turn_id
            && self.contains(id.as_str())
        {
            self.activate_ancestors_to(id.as_str());
            if let Some(node) = self.find_node_mut(id.as_str()) {
                node.active_child_id = None;
            }
        }
        self.pending_branch = Some(match parent_turn_id {
            Some(id) => PendingBranchTarget::Parent(id.as_str().to_owned()),
            None => PendingBranchTarget::Root,
        });
    }

    /// Removes `target_turn_id` and all of its descendants from the tree.
    ///
    /// Repairs `active_root_id`, parent's `active_child_id`, and `pending_branch`
    /// so the remaining tree always has a valid active path. Returns the number
    /// of removed nodes (`0` if `target_turn_id` was not found).
    pub fn prune_branch(&mut self, target_turn_id: &str) -> usize {
        let Some(parent_id) = self
            .find_node(target_turn_id)
            .map(|node| node.parent_id.clone())
        else {
            return 0;
        };

        let mut removed = HashSet::new();
        removed.insert(target_turn_id.to_owned());
        loop {
            let mut added = false;
            for node in &self.nodes {
                if !removed.contains(&node.id)
                    && node
                        .parent_id
                        .as_deref()
                        .is_some_and(|pid| removed.contains(pid))
                {
                    removed.insert(node.id.clone());
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        self.nodes.retain(|node| !removed.contains(&node.id));

        if self
            .active_root_id
            .as_deref()
            .is_some_and(|root| removed.contains(root))
        {
            self.active_root_id = self
                .nodes
                .iter()
                .rev()
                .find(|node| node.parent_id.is_none())
                .map(|node| node.id.clone());
        }

        if let Some(pid) = parent_id {
            let fallback_child = self
                .nodes
                .iter()
                .rev()
                .find(|node| node.parent_id.as_deref() == Some(pid.as_str()))
                .map(|node| node.id.clone());
            if let Some(parent) = self.find_node_mut(&pid)
                && parent
                    .active_child_id
                    .as_deref()
                    .is_some_and(|cid| removed.contains(cid))
            {
                parent.active_child_id = fallback_child;
            }
        }

        if let Some(PendingBranchTarget::Parent(ref pid)) = self.pending_branch
            && removed.contains(pid)
        {
            self.pending_branch = None;
        }

        removed.len()
    }

    /// Switches the active path so `target_turn_id` is selected, preserving its
    /// remembered `active_child_id` descendants down to a leaf.
    ///
    /// Returns `true` when `target_turn_id` existed and the path was updated.
    pub fn select_branch(&mut self, target_turn_id: &str) -> bool {
        if !self.contains(target_turn_id) {
            return false;
        }
        self.pending_branch = None;
        self.activate_ancestors_to(target_turn_id);
        true
    }

    /// Returns branch point metadata for every node on the active path that has
    /// at least two sibling branches (i.e. `sibling_turn_ids.len() > 1`).
    #[must_use]
    pub fn active_branch_points(&self) -> Vec<BranchPoint> {
        let mut points = Vec::new();
        for active_id in self.active_path_ids() {
            let Some(node) = self.find_node(&active_id) else {
                continue;
            };
            let siblings: Vec<String> = self
                .nodes
                .iter()
                .filter(|candidate| candidate.parent_id == node.parent_id)
                .map(|candidate| candidate.id.clone())
                .collect();
            if siblings.len() > 1 {
                let active_index = siblings.iter().position(|id| id == &active_id).unwrap_or(0);
                points.push(BranchPoint {
                    active_turn_id: active_id,
                    sibling_turn_ids: siblings,
                    active_index,
                });
            }
        }
        points
    }

    /// Returns lightweight summaries for every node in the tree so the UI can
    /// render a complete interactive branch roadmap.
    #[must_use]
    pub fn node_summaries(&self) -> Vec<ConversationTreeNodeSummary> {
        let active_set: HashSet<String> = self.active_path_ids().into_iter().collect();
        self.nodes
            .iter()
            .map(|node| {
                let user_preview = node
                    .messages
                    .iter()
                    .find(|msg| msg.role == Role::User)
                    .map_or_default(|msg| compact_preview(&msg.text(), 100));
                let assistant_preview = node
                    .messages
                    .iter()
                    .rev()
                    .filter(|msg| msg.role == Role::Assistant)
                    .map(|msg| compact_preview(&msg.text(), 100))
                    .find(|text| !text.is_empty());
                let tool_call_count = node
                    .messages
                    .iter()
                    .flat_map(|msg| msg.parts.iter())
                    .filter(|part| matches!(part, ContentPart::ToolCall(_)))
                    .count();
                ConversationTreeNodeSummary {
                    turn_id: node.id.clone(),
                    parent_id: node.parent_id.clone(),
                    user_preview,
                    assistant_preview,
                    tool_call_count,
                    is_active: active_set.contains(&node.id),
                }
            })
            .collect()
    }

    fn activate_ancestors_to(&mut self, target_id: &str) {
        let mut child_id = target_id.to_owned();
        let max_steps = self.nodes.len();
        for _ in 0..=max_steps {
            let parent_id = self
                .find_node(&child_id)
                .and_then(|node| node.parent_id.clone());
            if let Some(pid) = parent_id {
                if let Some(parent) = self.find_node_mut(&pid) {
                    parent.active_child_id = Some(child_id);
                }
                child_id = pid;
            } else {
                self.active_root_id = Some(child_id);
                break;
            }
        }
    }

    fn find_node(&self, id: &str) -> Option<&ConversationNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    fn find_node_mut(&mut self, id: &str) -> Option<&mut ConversationNode> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }
}

fn compact_preview(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        normalized
    } else {
        let truncated: String = normalized.chars().take(max_chars).collect();
        format!("{truncated}…")
    }
}

#[cfg(test)]
mod tests {
    use super::ConversationTree;
    use crate::model::{ContentPart, Message};
    use crate::session::TurnId;

    fn tid(raw: &str) -> TurnId {
        TurnId::new(raw).expect("valid turn id")
    }

    fn user_msg(turn: &str, text: &str) -> Message {
        let mut msg = Message::user(text);
        msg.turn_id = Some(tid(turn));
        msg
    }

    fn assistant_msg(turn: &str, text: &str) -> Message {
        let mut msg = Message::assistant(vec![ContentPart::Text(text.to_owned())]);
        msg.turn_id = Some(tid(turn));
        msg
    }

    #[test]
    fn branching_and_switching_preserves_all_timelines_and_remembers_subbranches() {
        let mut tree = ConversationTree::default();
        // Turn 1 -> Turn 2 (Branch A)
        tree.record_turn_started(&tid("t1"), user_msg("t1", "hello"));
        tree.record_message_added(Some(&tid("t1")), assistant_msg("t1", "hi"));
        tree.record_turn_started(&tid("t2"), user_msg("t2", "go left"));
        tree.record_message_added(Some(&tid("t2")), assistant_msg("t2", "forest"));
        tree.record_turn_started(&tid("t3"), user_msg("t3", "climb tree"));
        tree.record_message_added(Some(&tid("t3")), assistant_msg("t3", "view"));

        // Fork at t2 (parent = t1) -> t2b (Branch B)
        tree.prepare_branch(Some(&tid("t1")));
        tree.record_turn_started(&tid("t2b"), user_msg("t2b", "go right"));
        tree.record_message_added(Some(&tid("t2b")), assistant_msg("t2b", "river"));

        assert_eq!(tree.active_path_ids(), vec!["t1", "t2b"]);
        let points = tree.active_branch_points();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].active_turn_id, "t2b");
        assert_eq!(points[0].sibling_turn_ids, vec!["t2", "t2b"]);
        assert_eq!(points[0].active_index, 1);

        // Switch back to t2 -> automatically restores t3 descendant!
        assert!(tree.select_branch("t2"));
        assert_eq!(tree.active_path_ids(), vec!["t1", "t2", "t3"]);
        assert_eq!(tree.active_messages().len(), 6);
        assert_eq!(tree.active_branch_points()[0].active_index, 0);

        // Fork at root (parent = None) -> t1b
        tree.prepare_branch(None);
        tree.record_turn_started(&tid("t1b"), user_msg("t1b", "alt start"));
        assert_eq!(tree.active_path_ids(), vec!["t1b"]);
        assert_eq!(
            tree.active_branch_points()[0].sibling_turn_ids,
            vec!["t1", "t1b"]
        );

        // Switch back to t1 -> remembers t2 -> t3!
        assert!(tree.select_branch("t1"));
        assert_eq!(tree.active_path_ids(), vec!["t1", "t2", "t3"]);
    }

    #[test]
    fn prepare_branch_stops_active_path_at_fork_parent_and_prune_repairs_active_path() {
        let mut tree = ConversationTree::default();
        tree.record_turn_started(&tid("t1"), user_msg("t1", "start"));
        tree.record_message_added(Some(&tid("t1")), assistant_msg("t1", "ok"));
        tree.record_turn_started(&tid("t2"), user_msg("t2", "branch A"));
        tree.record_message_added(Some(&tid("t2")), assistant_msg("t2", "A reply"));
        tree.record_turn_started(&tid("t3"), user_msg("t3", "branch A child"));

        // Forking from t1 stops active path at t1 while keeping t2 -> t3 intact.
        tree.prepare_branch(Some(&tid("t1")));
        assert_eq!(tree.active_path_ids(), vec!["t1"]);
        tree.record_turn_started(&tid("t2b"), user_msg("t2b", "branch B"));
        assert_eq!(tree.active_path_ids(), vec!["t1", "t2b"]);

        // Pruning branch B switches active path back to surviving sibling t2 -> t3.
        assert_eq!(tree.prune_branch("t2b"), 1);
        assert_eq!(tree.active_path_ids(), vec!["t1", "t2", "t3"]);

        // Pruning t2 removes t2 and descendant t3, leaving active path at t1.
        assert_eq!(tree.prune_branch("t2"), 2);
        assert_eq!(tree.active_path_ids(), vec!["t1"]);
        assert_eq!(tree.prune_branch("missing"), 0);
    }
}
