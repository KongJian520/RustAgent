//! Prompt construction for the three worker task kinds.
//!
//! Templates live as Markdown files so their wording can evolve without touching the
//! dispatcher; every task prompt embeds a full snapshot of the shared board.

use std::fmt::Write as _;

use crate::{Board, Fact, FactStatus, IntentStatus};

const BOOTSTRAP_TEMPLATE: &str = include_str!("../prompts/bootstrap.md");
const REASON_TEMPLATE: &str = include_str!("../prompts/reason.md");
const EXPLORE_TEMPLATE: &str = include_str!("../prompts/explore.md");

const SKEPTIC_REVIEW_ADDENDUM: &str = "\n\n# Skeptic review (stalled progress)\n\
Multiple recent explorations failed to produce new confirmed facts. Before proposing new intents:\n\
1. Audit every active Confirmed fact (except f1) for weak, indirect, or contradictory evidence.\n\
2. Check whether any abandoned intent contradicts an earlier assumption recorded as a fact.\n\
3. If any fact looks unverified, hallucinated, or disproven, include it in `retract` so future workers stop building on a false premise, then open fresh intents from reliable facts.";

/// Optional domain-specific prompt advisor injected via `Scope` or `DispatcherConfig`.
///
/// Domain plugins (e.g. security playbooks, code-review checklists, research guides)
/// implement this trait to append tactical guidance without hardcoding domain logic into
/// the generic blackboard orchestrator.
pub trait PromptAdvisor: std::fmt::Debug + Send + Sync + 'static {
    /// Returns optional domain-specific guidance to append to bootstrap/explore prompts.
    fn hints_for(&self, board: &Board) -> Option<String>;
}

/// Appends domain-specific tactical hints from `advisor` (if present and non-empty) to `prompt`.
pub fn append_prompt_hints(
    prompt: &mut String,
    advisor: Option<&dyn PromptAdvisor>,
    board: &Board,
) {
    if let Some(hints) = advisor.and_then(|a| a.hints_for(board))
        && !hints.trim().is_empty()
    {
        prompt.push_str("\n\n");
        prompt.push_str(hints.trim());
        prompt.push('\n');
    }
}

fn is_hint_tag(tag: &str) -> bool {
    matches!(tag, "hint" | "clue")
}

fn is_cred_tag(tag: &str) -> bool {
    matches!(
        tag,
        "cred" | "credential" | "credentials" | "token" | "access" | "secret"
    )
}

fn is_asset_tag(tag: &str) -> bool {
    matches!(
        tag,
        "asset" | "host" | "service" | "endpoint" | "target" | "port"
    )
}

fn write_pinned_section(out: &mut String, title: &str, facts: &[&Fact]) {
    if facts.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n## {title} ({}):", facts.len());
    for fact in facts {
        let _ = writeln!(out, "- [{}] {}", fact.id, fact.description);
    }
}

fn write_facts_section(out: &mut String, active_facts: &[&Fact], retired_facts: &[&Fact]) {
    let _ = writeln!(out, "\n## Confirmed facts ({}):", active_facts.len());
    for fact in active_facts {
        let _ = write!(out, "- [{}] {}", fact.id, fact.description);
        if !fact.tags.is_empty() {
            let _ = write!(out, " [tags: {}]", fact.tags.join(", "));
        }
        if let Some(intent) = &fact.from_intent {
            let _ = write!(out, " (from intent {intent})");
        }
        let _ = writeln!(out);
        if !fact.evidence.is_empty() {
            let _ = writeln!(out, "  evidence: {}", fact.evidence.join(" | "));
        }
    }

    if !retired_facts.is_empty() {
        let _ = writeln!(
            out,
            "\n## Retired / Disproven facts ({}):",
            retired_facts.len()
        );
        for fact in retired_facts {
            let _ = write!(out, "- [{}] (retired) {}", fact.id, fact.description);
            if let Some(reason) = &fact.retired_reason {
                let _ = write!(out, " — reason: {reason}");
            }
            if let Some(sup) = &fact.superseded_by {
                let _ = write!(out, " (superseded by {sup})");
            }
            let _ = writeln!(out);
        }
    }
}

fn write_intents_and_hints(out: &mut String, board: &Board) {
    let _ = writeln!(out, "\n## Intents ({}):", board.intents.len());
    if board.intents.is_empty() {
        let _ = writeln!(out, "(none yet)");
    }
    for intent in &board.intents {
        let state = match intent.status {
            IntentStatus::Open => "open".to_owned(),
            IntentStatus::Claimed => format!(
                "claimed by {}",
                intent.worker.as_deref().unwrap_or("unknown worker")
            ),
            IntentStatus::Concluded => format!(
                "concluded -> {}",
                intent.conclusion_fact.as_deref().unwrap_or("?")
            ),
            IntentStatus::Abandoned => "abandoned".to_owned(),
        };
        let _ = write!(
            out,
            "- [{}] ({state}) from [{}]: {}",
            intent.id,
            intent.from.join(", "),
            intent.description
        );
        if let Some(note) = &intent.conclusion_note {
            let _ = write!(out, " — note: {note}");
        }
        if let Some(lane) = &intent.lane {
            let _ = write!(out, " [lane: {lane}]");
        }
        if !intent.after.is_empty() {
            let _ = write!(out, " [after: {}]", intent.after.join(", "));
        }
        if let Some(waiting) = &intent.waiting_on {
            let _ = write!(out, " [waiting_on: {waiting}]");
        }
        if let Some(plan_item_id) = &intent.plan_item_id {
            let _ = write!(out, " [plan_item_id: {plan_item_id}]");
        }
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "\n## Hints ({}):", board.hints.len());
    if board.hints.is_empty() {
        let _ = writeln!(out, "(none yet)");
    }
    for hint in &board.hints {
        let _ = writeln!(out, "- [{}] ({}) {}", hint.id, hint.creator, hint.content);
    }
}

/// Renders the board as a compact Markdown snapshot for model consumption.
#[must_use]
pub fn render_graph(board: &Board) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "- project_id: {}", board.project_id);
    let _ = writeln!(out, "- revision: {}", board.revision);
    let _ = writeln!(out, "\n## Origin\n{}", board.origin.trim());
    let _ = writeln!(out, "\n## Goal\n{}", board.goal.trim());

    let active_facts: Vec<&Fact> = board
        .facts
        .iter()
        .filter(|fact| fact.status == FactStatus::Active)
        .collect();
    let retired_facts: Vec<&Fact> = board
        .facts
        .iter()
        .filter(|fact| fact.status == FactStatus::Retired)
        .collect();

    let pinned_hints: Vec<&Fact> = active_facts
        .iter()
        .copied()
        .filter(|fact| fact.tags.iter().any(|tag| is_hint_tag(tag)))
        .collect();
    let pinned_creds: Vec<&Fact> = active_facts
        .iter()
        .copied()
        .filter(|fact| fact.tags.iter().any(|tag| is_cred_tag(tag)))
        .collect();
    let pinned_assets: Vec<&Fact> = active_facts
        .iter()
        .copied()
        .filter(|fact| fact.tags.iter().any(|tag| is_asset_tag(tag)))
        .collect();
    write_pinned_section(&mut out, "Pinned official hints & clues", &pinned_hints);
    write_pinned_section(&mut out, "Pinned credentials & access", &pinned_creds);
    write_pinned_section(&mut out, "Pinned assets & endpoints", &pinned_assets);
    write_facts_section(&mut out, &active_facts, &retired_facts);
    write_intents_and_hints(&mut out, board);
    out
}

/// Renders the initial direct-attempt prompt.
#[must_use]
pub fn bootstrap_prompt(board: &Board) -> String {
    BOOTSTRAP_TEMPLATE.replace("{graph}", &render_graph(board))
}

/// Renders the graph-reasoning prompt.
#[must_use]
pub fn reason_prompt(board: &Board, max_intents: usize) -> String {
    reason_prompt_with_skeptic(board, max_intents, false)
}

/// Renders the graph-reasoning prompt, optionally appending a skeptic-review directive when
/// recent exploration rounds have stalled.
#[must_use]
pub fn reason_prompt_with_skeptic(board: &Board, max_intents: usize, skeptic_mode: bool) -> String {
    let mut rendered = REASON_TEMPLATE
        .replace("{max_intents}", &max_intents.to_string())
        .replace("{graph}", &render_graph(board));
    if skeptic_mode {
        rendered.push_str(SKEPTIC_REVIEW_ADDENDUM);
    }
    rendered
}

/// Renders the single-intent exploration prompt.
#[must_use]
pub fn explore_prompt(
    board: &Board,
    intent_id: &str,
    intent_from: &[String],
    description: &str,
) -> String {
    EXPLORE_TEMPLATE
        .replace("{graph}", &render_graph(board))
        .replace("{intent_id}", intent_id)
        .replace("{intent_from}", &intent_from.join(", "))
        .replace("{intent_description}", description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_graph_pins_hints_credentials_and_assets_above_confirmed_facts() {
        let mut board = Board::new("p1", "origin", "goal");
        let f2 = board
            .add_fact(
                "admin:hunter2 works on /login",
                vec!["curl -i /login".into()],
                vec!["f1".into()],
                "w",
            )
            .expect("f2");
        board.tag_fact(&f2.id, vec!["cred".into()]);
        let f3 = board
            .add_fact(
                "internal host 10.0.1.5:8080",
                vec!["nmap".into()],
                vec!["f1".into()],
                "w",
            )
            .expect("f3");
        board.tag_fact(&f3.id, vec!["asset".into()]);
        let f4 = board
            .add_fact(
                "Official hint: check /admin/common/",
                vec!["get_hint".into()],
                vec!["f1".into()],
                "system",
            )
            .expect("f4");
        board.tag_fact(&f4.id, vec!["hint".into()]);

        let rendered = render_graph(&board);
        assert!(rendered.contains("## Pinned official hints & clues (1):"));
        assert!(rendered.contains("## Pinned credentials & access (1):"));
        assert!(rendered.contains("## Pinned assets & endpoints (1):"));
        assert!(rendered.contains("[tags: hint]"));
        assert!(rendered.contains("[tags: cred]"));
        assert!(rendered.contains("[tags: asset]"));
    }

    #[derive(Debug)]
    struct StaticAdvisor;

    impl PromptAdvisor for StaticAdvisor {
        fn hints_for(&self, board: &Board) -> Option<String> {
            board
                .goal
                .contains("audit")
                .then(|| "## Domain hints\n- Verify assumptions".to_owned())
        }
    }

    #[test]
    fn append_prompt_hints_delegates_to_injected_advisor() {
        let board = Board::new("p1", "origin", "run security audit");
        let mut prompt = bootstrap_prompt(&board);
        append_prompt_hints(&mut prompt, Some(&StaticAdvisor), &board);
        assert!(prompt.contains("## Domain hints"));

        let generic = Board::new("p2", "origin", "summarize notes");
        let mut generic_prompt = bootstrap_prompt(&generic);
        append_prompt_hints(&mut generic_prompt, Some(&StaticAdvisor), &generic);
        assert!(!generic_prompt.contains("## Domain hints"));
    }
}
