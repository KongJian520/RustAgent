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

const PLAYBOOK_BINARY_KEYWORDS: &[&str] = &[
    "elf",
    "binary",
    "pwn",
    "rop",
    "gdb",
    "radare",
    "objdump",
    "reverse",
    "decompile",
    "shellcode",
    "libc",
    "overflow",
    "netcat",
    "二进制",
    "逆向",
    "反编译",
    "溢出",
    "授权引擎",
    "嵌入式",
];

const PLAYBOOK_WEB_KEYWORDS: &[&str] = &[
    "http://",
    "https://",
    "web",
    "api",
    "login",
    "cookie",
    "jwt",
    "sqli",
    "xss",
    "ssrf",
    "ssti",
    "endpoint",
    "nginx",
    "apache",
    "flask",
    "php",
    "网页",
    "门户",
    "管理后台",
    "审批系统",
    "文档",
    "报表",
    "接口",
    "登录",
    "上传",
];

const PLAYBOOK_LATERAL_KEYWORDS: &[&str] = &[
    "ssh",
    "sudo",
    "suid",
    "cron",
    "docker",
    "kubernetes",
    "k8s",
    "pivot",
    "lateral",
    "internal",
    "subnet",
    "kerberos",
    "smb",
    "ldap",
    "privesc",
    "privilege",
    "内网",
    "横向",
    "跳板",
    "渗透",
    "提权",
    "权限",
    "多层防线",
    "防火墙",
    "资产探测",
    "vpn",
];

fn matches_any_keyword(haystack: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| haystack.contains(kw))
}

fn detect_playbook_hints(board: &Board) -> String {
    let context = format!("{} {}", board.origin, board.goal).to_ascii_lowercase();
    let mut sections: Vec<&str> = Vec::new();
    if matches_any_keyword(&context, PLAYBOOK_BINARY_KEYWORDS) {
        sections.push(
            "- **Binary / Reverse / Pwn**: Run `file`, `checksec`, `strings`, and `nm`/`objdump` \
             first to map protections and symbols; keep interactive `gdb` or remote TCP sessions \
             stateful when the available tools support it; verify offsets and addresses \
             empirically before claiming exploitation.",
        );
    }
    if matches_any_keyword(&context, PLAYBOOK_WEB_KEYWORDS) {
        sections.push(
            "- **Web / HTTP**: Inspect status codes, response headers, cookies, redirects, and \
             client source first; test auth/session boundaries and injection points systematically; \
             cite exact reproducible request/response snippets as evidence.",
        );
    }
    if matches_any_keyword(&context, PLAYBOOK_LATERAL_KEYWORDS) {
        sections.push(
            "- **Privilege Escalation / Lateral Movement**: Enumerate current user/groups, \
             `sudo -l`, SUID/capabilities, cron jobs, env vars, and internal interfaces; tag \
             confirmed credentials with `\"cred\"` and newly discovered hosts/ports with `\"asset\"`; \
             keep stateful shells or SSH hops alive when suitable tools are available.",
        );
    }
    if sections.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n\n## Tactical playbook hints\n");
    for section in sections {
        let _ = writeln!(out, "{section}");
    }
    out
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
    let mut rendered = BOOTSTRAP_TEMPLATE.replace("{graph}", &render_graph(board));
    rendered.push_str(&detect_playbook_hints(board));
    rendered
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
    let mut rendered = EXPLORE_TEMPLATE
        .replace("{graph}", &render_graph(board))
        .replace("{intent_id}", intent_id)
        .replace("{intent_from}", &intent_from.join(", "))
        .replace("{intent_description}", description);
    rendered.push_str(&detect_playbook_hints(board));
    rendered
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

    #[test]
    fn detect_playbook_hints_matches_domain_keywords_and_stays_quiet_otherwise() {
        let web_board = Board::new(
            "p-web",
            "Target web app at http://10.0.0.5:8080/login",
            "Bypass authentication and retrieve the flag",
        );
        let web_prompt = bootstrap_prompt(&web_board);
        assert!(web_prompt.contains("## Tactical playbook hints"));
        assert!(web_prompt.contains("Web / HTTP"));
        assert!(!web_prompt.contains("Binary / Reverse / Pwn"));

        let multi_board = Board::new(
            "p-multi",
            "SSH shell on jump host with an ELF binary",
            "Escalate privilege via sudo and pivot to internal subnet",
        );
        let multi_hints = detect_playbook_hints(&multi_board);
        assert!(multi_hints.contains("Binary / Reverse / Pwn"));
        assert!(multi_hints.contains("Privilege Escalation / Lateral Movement"));

        let zh_board = Board::new(
            "p-zh",
            "某企业内网渗透，存在跳板机与逆向授权引擎",
            "获取全部 flag",
        );
        let zh_hints = detect_playbook_hints(&zh_board);
        assert!(zh_hints.contains("Binary / Reverse / Pwn"));
        assert!(zh_hints.contains("Privilege Escalation / Lateral Movement"));

        let generic = Board::new("p-gen", "local workspace", "summarize notes");
        assert_eq!(detect_playbook_hints(&generic), "");
    }
}
