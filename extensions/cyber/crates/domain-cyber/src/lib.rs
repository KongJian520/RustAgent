//! Pluggable CTF / security-domain microkernel plugin (`domain.cyber`).
//!
//! Keeps all CTF-specific logic completely outside the generic blackboard orchestrator
//! (`harness-orch-blackboard`) and outside the generic workbench server shell:
//! - [`FlagProvenanceAuditor`]: implements [`FactProvenanceAuditor`] for unobserved flag token detection
//! - [`SecurityPlaybookAdvisor`]: implements [`PromptAdvisor`] for Binary/Web/Lateral tactical hints
//! - [`CyberDomainExtension`]: capability marker resolved from `Scope` by `SolveDriver` to enable
//!   `report_flag` tool registration and candidate-flag extraction
//! - [`extract_candidate_flags`], [`CandidateFlagItem`], [`CandidateFlagStatus`]

use std::fmt::Write as _;
use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_orch_blackboard::{Board, FactProvenanceAuditor, PromptAdvisor};
use serde::{Deserialize, Serialize};

/// Canonical plugin identifier for the CTF / security domain extension.
pub const CYBER_DOMAIN_PLUGIN_ID: &str = "domain.cyber";

const MAX_FLAG_TOKEN_BYTES: usize = 128;
const FLAG_PREFIXES: &[&str] = &["flag{", "ctf{", "tsec{", "htb{", "picoctf{"];

const PLAYBOOK_BINARY_KEYWORDS: &[&str] = &[
    "elf",
    "pwn",
    "rop",
    "gdb",
    "pwntools",
    "shellcode",
    "buffer overflow",
    "format string",
    "heap",
    "reverse",
    "reversing",
    "decompile",
    "disassemble",
    "radare",
    "ghidra",
    "逆向",
    "二进制",
    "溢出",
    "反编译",
];

const PLAYBOOK_WEB_KEYWORDS: &[&str] = &[
    "http://", "https://", "web", "sql", "sqli", "xss", "ssrf", "ssti", "csrf", "jwt", "cookie",
    "php", "flask", "fastapi", "django", "nginx", "apache", "graphql", "/api/", "/login", "端口",
    "网站", "注入",
];

const PLAYBOOK_LATERAL_KEYWORDS: &[&str] = &[
    "ssh",
    "sudo",
    "suid",
    "privesc",
    "privilege",
    "lateral",
    "pivot",
    "subnet",
    "internal",
    "kerberos",
    "active directory",
    "smb",
    "ldap",
    "winrm",
    "内网",
    "横向",
    "提权",
    "跳板",
    "域控",
];

/// Manual verification status for an extracted candidate flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CandidateFlagStatus {
    /// Awaiting user verification.
    Pending,
    /// Confirmed correct by the user.
    Verified,
    /// Rejected by the user and sent back to the AI.
    Rejected,
}

/// Candidate flag extracted from blackboard facts, completion, or tool output.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateFlagItem {
    /// Stable flag identifier within the session.
    pub id: String,
    /// Extracted flag string (e.g. `flag{...}`).
    pub value: String,
    /// Provenance label (e.g. `fact:f3`, `completion`, `tool:call_1`).
    pub source: String,
    /// Current manual verification status.
    pub status: CandidateFlagStatus,
    /// Optional operator feedback note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Detection timestamp in Unix epoch milliseconds.
    pub detected_at_ms: i64,
    /// Optional review timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at_ms: Option<i64>,
}

/// Scope capability marker provided by [`CyberDomainPlugin`] when `domain.cyber` is mounted.
#[derive(Debug, Default)]
pub struct CyberDomainExtension;

/// Provenance auditor flagging concrete CTF flag tokens not observed in tool output or prompts.
#[derive(Debug, Default)]
pub struct FlagProvenanceAuditor;

impl FactProvenanceAuditor for FlagProvenanceAuditor {
    fn audit_fact(
        &self,
        description: &str,
        evidence: &[String],
        prompt: &str,
        observed_corpus_lower: &str,
    ) -> Vec<(&'static str, String)> {
        let prompt_lower = prompt.to_ascii_lowercase();
        let mut claimed_tokens = extract_provenance_flag_tokens(description);
        for item in evidence {
            for token in extract_provenance_flag_tokens(item) {
                if !claimed_tokens.contains(&token) {
                    claimed_tokens.push(token);
                }
            }
        }
        let mut warnings = Vec::new();
        for token in claimed_tokens {
            if !observed_corpus_lower.contains(&token) && !prompt_lower.contains(&token) {
                warnings.push((
                    "unobserved_flag_token",
                    format!(
                        "fact claims flag token `{token}` not observed verbatim in tool output or \
                         prompt"
                    ),
                ));
            }
        }
        warnings
    }
}

/// Tactical prompt advisor injecting Binary/Web/Lateral security playbook hints on demand.
#[derive(Debug, Default)]
pub struct SecurityPlaybookAdvisor;

impl PromptAdvisor for SecurityPlaybookAdvisor {
    fn hints_for(&self, board: &Board) -> Option<String> {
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
            return None;
        }
        let mut out = String::from("## Tactical playbook hints\n");
        for section in sections {
            let _ = writeln!(out, "{section}");
        }
        Some(out)
    }
}

fn matches_any_keyword(haystack: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| haystack.contains(kw))
}

fn is_provenance_placeholder_body(body: &str) -> bool {
    body.len() < 3
        || matches!(
            body,
            "..." | "placeholder" | "example" | "redacted" | "fake" | "xxx" | "here" | "value"
        )
        || body.chars().all(|ch| matches!(ch, '.' | 'x' | '*' | '?'))
}

fn extract_provenance_flag_tokens(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    for prefix in FLAG_PREFIXES {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(prefix) {
            let start = search_from + rel;
            let body_start = start + prefix.len();
            let mut window_end = lower.len().min(start + MAX_FLAG_TOKEN_BYTES);
            while window_end > body_start && !lower.is_char_boundary(window_end) {
                window_end -= 1;
            }
            if let Some(close_rel) = lower[body_start..window_end].find('}') {
                let body_end = body_start + close_rel;
                let body = &lower[body_start..body_end];
                if !body.chars().any(char::is_whitespace) && !is_provenance_placeholder_body(body) {
                    let token = lower[start..=body_end].to_owned();
                    if !found.contains(&token) {
                        found.push(token);
                    }
                }
                search_from = body_end + 1;
            } else {
                search_from = body_start;
            }
        }
    }
    found
}

fn is_known_flag_prefix(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "flag" | "f1ag" | "ctf" | "htb" | "thm" | "syc" | "qwb" | "ciscn" | "iscc" | "minil"
    ) {
        return true;
    }
    lower.ends_with("ctf") && lower.len() <= 20
}

fn is_placeholder_flag_body(body: &str) -> bool {
    let lower = body.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.chars().all(|c| c == '.' || c == 'x' || c == '*')
        || matches!(
            lower.as_str(),
            "..."
                | "example"
                | "placeholder"
                | "redacted"
                | "your_flag_here"
                | "flag_here"
                | "test"
                | "sample"
                | "fake"
        )
}

/// Extracts unique candidate CTF flags (e.g. `flag{...}`, `picoCTF{...}`) from arbitrary text.
#[must_use]
pub fn extract_candidate_flags(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut results: Vec<String> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut start = i;
            while start > 0 {
                let ch = bytes[start - 1];
                if ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'-' {
                    start -= 1;
                } else {
                    break;
                }
            }
            let prefix = &text[start..i];
            if !prefix.is_empty() && is_known_flag_prefix(prefix) {
                let mut end = i + 1;
                let mut valid = true;
                while end < bytes.len() && bytes[end] != b'}' {
                    let ch = bytes[end];
                    if ch.is_ascii_whitespace()
                        || ch == b'{'
                        || ch == b'"'
                        || ch == b'\''
                        || ch == b'<'
                        || ch == b'>'
                        || end - i > 160
                    {
                        valid = false;
                        break;
                    }
                    end += 1;
                }
                if valid && end < bytes.len() && bytes[end] == b'}' {
                    let body = &text[i + 1..end];
                    if body.len() >= 4 && !is_placeholder_flag_body(body) {
                        let candidate = text[start..=end].to_owned();
                        if !results.contains(&candidate) {
                            results.push(candidate);
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    results
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CtfDomainConfig {}

/// Microkernel plugin mounting CTF / security domain advisors, auditors, and flag tooling.
#[derive(Debug, Default)]
pub struct CyberDomainPlugin;

impl CyberDomainPlugin {
    /// Returns the canonical [`PluginId`] (`domain.cyber`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CYBER_DOMAIN_PLUGIN_ID)
    }
}

impl Plugin for CyberDomainPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: CtfDomainConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        Ok(PluginManifest::new(id))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let _: CtfDomainConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id.clone(),
                        source,
                    })?;
            let auditor: Arc<dyn FactProvenanceAuditor> = Arc::new(FlagProvenanceAuditor);
            scope
                .provide::<dyn FactProvenanceAuditor>(auditor)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            let advisor: Arc<dyn PromptAdvisor> = Arc::new(SecurityPlaybookAdvisor);
            scope
                .provide::<dyn PromptAdvisor>(advisor)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            scope
                .provide::<CyberDomainExtension>(Arc::new(CyberDomainExtension))
                .map_err(|err| KernelError::mount_failed(id, err))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_provenance_auditor_detects_unobserved_flags_and_ignores_placeholders() {
        let auditor = FlagProvenanceAuditor;
        let warnings = auditor.audit_fact(
            "found flag{invented_999}",
            &["cat /flag".into()],
            "find the flag",
            "echo ok",
        );
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].0, "unobserved_flag_token");

        let ok = auditor.audit_fact(
            "found flag{real_value_123}",
            &["cat /flag => flag{real_value_123}".into()],
            "find the flag",
            "cat /flag => flag{real_value_123}",
        );
        assert_eq!(ok, Vec::<(&str, String)>::new());

        let placeholder = auditor.audit_fact(
            "format looks like flag{...}",
            &["echo ok".into()],
            "prompt",
            "echo ok",
        );
        assert_eq!(placeholder, Vec::<(&str, String)>::new());
    }

    #[test]
    fn security_playbook_advisor_matches_keywords_and_stays_quiet_otherwise() {
        let advisor = SecurityPlaybookAdvisor;
        let web_board = Board::new(
            "p-web",
            "Target web app at http://10.0.0.5:8080/login",
            "Bypass authentication and retrieve the flag",
        );
        let hints = advisor.hints_for(&web_board).expect("web hints");
        assert!(hints.contains("Web / HTTP"));
        assert!(!hints.contains("Binary / Reverse / Pwn"));

        let generic = Board::new("p-gen", "local workspace", "summarize notes");
        assert!(advisor.hints_for(&generic).is_none());
    }
}
