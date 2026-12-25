//! Projection helpers converting a [`Board`] into web workbench snapshots, plan steps, and jobs.

use std::collections::BTreeMap;

use ai_harness::server::{
    BoardSnapshot, CompletionNodeItem, FactItem, FactStatusView, HintNodeItem, IntentNodeItem,
    IntentStatusView, JobItem, JobItemStatus, LaneItem, LaneStatus, PlanStep, PlanStepStatus,
};
use harness_orch_blackboard::{Board, FactStatus, IntentStatus};

/// Stateless projector mapping blackboard domain models onto web workbench DTOs.
pub(crate) struct BoardProjector;

impl BoardProjector {
    pub(crate) fn board(board: &Board) -> BoardSnapshot {
        let facts = board
            .facts
            .iter()
            .map(|f| FactItem {
                key: f.id.clone(),
                val: f.description.clone(),
                source: f.creator.clone(),
                evidence: f.evidence.clone(),
                from_intent: f.from_intent.clone(),
                from_facts: f.from_facts.clone(),
                status: match f.status {
                    FactStatus::Active => FactStatusView::Active,
                    FactStatus::Retired => FactStatusView::Retired,
                },
                retired_reason: f.retired_reason.clone(),
                superseded_by: f.superseded_by.clone(),
                tags: f.tags.clone(),
                created_at_ms: f.created_at_ms,
            })
            .collect();

        let mut lanes_map: BTreeMap<String, LaneItem> = BTreeMap::new();
        let mut intents = Vec::new();
        let mut intent_nodes = Vec::with_capacity(board.intents.len());
        for intent in &board.intents {
            if intent.status == IntentStatus::Open || intent.status == IntentStatus::Claimed {
                intents.push(intent.description.clone());
            }
            let intent_status = match intent.status {
                IntentStatus::Open => IntentStatusView::Open,
                IntentStatus::Claimed => IntentStatusView::Claimed,
                IntentStatus::Concluded => IntentStatusView::Concluded,
                IntentStatus::Abandoned => IntentStatusView::Abandoned,
            };
            intent_nodes.push(IntentNodeItem {
                id: intent.id.clone(),
                description: intent.description.clone(),
                from: intent.from.clone(),
                after: intent.after.clone(),
                creator: intent.creator.clone(),
                status: intent_status,
                worker: intent.worker.clone(),
                lane: intent.lane.clone(),
                waiting_on: intent.waiting_on.clone(),
                conclusion_fact: intent.conclusion_fact.clone(),
                conclusion_note: intent.conclusion_note.clone(),
                created_at_ms: intent.created_at_ms,
            });

            let lane_name = intent.lane.clone().unwrap_or_else(|| "default".to_owned());
            let status = if intent.waiting_on.is_some() {
                LaneStatus::Waiting
            } else if intent.status == IntentStatus::Claimed {
                LaneStatus::Running
            } else if intent.status == IntentStatus::Concluded {
                LaneStatus::Done
            } else {
                LaneStatus::Ready
            };
            lanes_map.insert(
                lane_name.clone(),
                LaneItem {
                    id: format!("lane-{lane_name}"),
                    name: lane_name,
                    status,
                    waiting_on: intent.waiting_on.clone(),
                },
            );
        }

        let hints = board
            .hints
            .iter()
            .map(|h| HintNodeItem {
                id: h.id.clone(),
                content: h.content.clone(),
                creator: h.creator.clone(),
                created_at_ms: h.created_at_ms,
            })
            .collect();

        let completion = board.completion.as_ref().map(|c| CompletionNodeItem {
            from: c.from.clone(),
            description: c.description.clone(),
            by: c.by.clone(),
            created_at_ms: c.completed_at_ms,
        });

        BoardSnapshot {
            facts,
            lanes: lanes_map.into_values().collect(),
            intents,
            origin: board.origin.clone(),
            goal: board.goal.clone(),
            revision: board.revision,
            intent_nodes,
            hints,
            completion,
        }
    }

    pub(crate) fn plan(board: &Board) -> Vec<PlanStep> {
        board
            .intents
            .iter()
            .map(|i| PlanStep {
                title: i.description.clone(),
                status: match i.status {
                    IntentStatus::Concluded => PlanStepStatus::Done,
                    IntentStatus::Claimed => PlanStepStatus::InProgress,
                    IntentStatus::Open | IntentStatus::Abandoned => PlanStepStatus::Pending,
                },
            })
            .collect()
    }

    pub(crate) fn jobs(board: &Board) -> Vec<JobItem> {
        board
            .intents
            .iter()
            .filter_map(|i| {
                let handle = i.waiting_on.as_ref()?;
                Some(JobItem {
                    id: handle.clone(),
                    name: i.description.clone(),
                    status: match i.status {
                        IntentStatus::Concluded => JobItemStatus::Done,
                        IntentStatus::Abandoned => JobItemStatus::Failed,
                        IntentStatus::Open | IntentStatus::Claimed => JobItemStatus::Running,
                    },
                    elapsed: i
                        .lane
                        .as_deref()
                        .map_or_else(|| "waiting".to_owned(), |l| format!("lane:{l}")),
                })
            })
            .collect()
    }

    pub(crate) fn progress(board: &Board, completed: bool) -> u8 {
        if completed || board.completion.is_some() {
            return 100;
        }
        let total_intents = board.intents.len();
        let concluded = board
            .intents
            .iter()
            .filter(|i| i.status == IntentStatus::Concluded)
            .count();
        (concluded * 100)
            .checked_div(total_intents)
            .map_or(0, |pct| u8::try_from(pct).unwrap_or(95).min(99))
    }
}
