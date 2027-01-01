//! Skill discovery (`SKILL.md`), workspace rule injection (`AGENTS.md`),
//! and the built-in `load_skill` read-only tool.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use ts_rs::TS;

use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

/// Built-in tool name exposed to models for on-demand skill loading.
pub const LOAD_SKILL_TOOL_NAME: &str = "load_skill";

/// Maximum bytes read from a workspace `AGENTS.md` file (32 KiB).
const MAX_AGENTS_MD_BYTES: usize = 32 * 1024;
/// Maximum bytes read from a `SKILL.md` or skill supporting file (128 KiB).
const MAX_SKILL_FILE_BYTES: usize = 128 * 1024;
/// Maximum number of skill directories scanned per root to guard against pathological trees.
const MAX_SKILLS_PER_DIR: usize = 256;

/// Errors returned when loading or persisting skills configuration.
#[derive(Debug, Error)]
pub enum SkillError {
    /// Reading, parsing, or writing `skills_config.toml` failed.
    #[error("{0}")]
    Store(String),
}

/// Discovery source of a skill, ordered from lowest to highest precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    /// User-level shared skills directory (`~/.agents/skills`).
    UserAgents,
    /// Harness global skills directory (`<data_dir>/skills`).
    Global,
    /// Session workspace skills directory (`<workspace>/.agents/skills` or `.harness/skills`).
    Workspace,
}

/// Lightweight skill metadata returned in listings and prompt indexes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SkillInfo {
    /// Skill identifier from frontmatter `name` (or folder name fallback).
    pub name: String,
    /// Short description shown to models in the `<available_skills>` index.
    pub description: String,
    /// Discovery source (`user_agents`, `global`, or `workspace`).
    pub source: SkillSource,
    /// Full path to the skill's `SKILL.md`.
    pub path: String,
    /// Whether the skill is currently enabled.
    pub enabled: bool,
    /// Markdown instruction body (after frontmatter) for settings preview.
    pub body: String,
}

/// Persisted user configuration controlling which discovered skills are disabled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SkillsConfig {
    /// Skill names explicitly disabled by the user.
    #[serde(default)]
    pub disabled: Vec<String>,
}

#[derive(Debug, Clone)]
struct DiscoveredSkill {
    info: SkillInfo,
    dir: PathBuf,
    skill_md_path: PathBuf,
}

/// Hot-discovering registry for `SKILL.md` skills and workspace `AGENTS.md` rules.
#[derive(Debug)]
pub struct SkillRegistry {
    config_path: PathBuf,
    global_dirs: Vec<(SkillSource, PathBuf)>,
    isolated_roots: Vec<PathBuf>,
    config: RwLock<SkillsConfig>,
}

impl SkillRegistry {
    /// Creates an in-memory ephemeral registry with no global directories (for tests).
    #[must_use]
    pub fn ephemeral() -> Self {
        Self {
            config_path: std::env::temp_dir().join("harness_ephemeral_skills.toml"),
            global_dirs: Vec::new(),
            isolated_roots: Vec::new(),
            config: RwLock::new(SkillsConfig::default()),
        }
    }

    /// Creates a registry backed by `config_path` (`skills_config.toml`) and
    /// `global_dirs` (scanned in order; later directories override earlier ones).
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::Store`] if `config_path` exists and cannot be parsed.
    pub fn load_or_default(
        config_path: PathBuf,
        global_dirs: Vec<(SkillSource, PathBuf)>,
    ) -> Result<Self, SkillError> {
        let config = read_skills_config(&config_path)?;
        Ok(Self {
            config_path,
            global_dirs,
            isolated_roots: Vec::new(),
            config: RwLock::new(config),
        })
    }

    /// Marks `root` as an isolated container (e.g. managed per-session workspaces)
    /// so workspaces inside it never walk up to inherit a host repository's
    /// `AGENTS.md` or `.agents/skills`.
    #[must_use]
    pub fn with_isolated_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.isolated_roots.push(root.into());
        self
    }

    fn is_isolated(&self, workspace_root: &Path) -> bool {
        if self.isolated_roots.is_empty() {
            return false;
        }
        let target =
            fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        self.isolated_roots.iter().any(|root| {
            let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            target.starts_with(&canonical_root)
        })
    }

    /// Returns the default global discovery directories for a harness data dir:
    /// `~/.agents/skills` (lowest precedence) followed by `<data_dir>/skills`.
    #[must_use]
    pub fn default_global_dirs(data_dir: &Path) -> Vec<(SkillSource, PathBuf)> {
        let mut dirs = Vec::new();
        if let Some(home) = home_dir() {
            dirs.push((SkillSource::UserAgents, home.join(".agents").join("skills")));
        }
        dirs.push((SkillSource::Global, data_dir.join("skills")));
        dirs
    }

    /// Returns the current persisted skills configuration.
    #[must_use]
    pub fn config(&self) -> SkillsConfig {
        self.config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replaces the disabled skill list, persisting atomically to `skills_config.toml`.
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::Store`] if writing the config file fails.
    pub fn update_config(&self, mut next: SkillsConfig) -> Result<SkillsConfig, SkillError> {
        let unique: BTreeSet<String> = next
            .disabled
            .into_iter()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .collect();
        next.disabled = unique.into_iter().collect();

        write_skills_config(&self.config_path, &next)?;
        *self.config.write().unwrap_or_else(PoisonError::into_inner) = next.clone();
        Ok(next)
    }

    /// Lists all discovered skills (global + optional workspace), sorted by name.
    #[must_use]
    pub fn list_skills(&self, workspace_root: Option<&Path>) -> Vec<SkillInfo> {
        self.discover(workspace_root)
            .into_iter()
            .map(|skill| skill.info)
            .collect()
    }

    /// Builds the optional system prompt appendix for a session turn containing:
    /// 1. `<project_rules>` from `AGENTS.md` files (walking up to the Git root),
    /// 2. `<available_skills>` index of all enabled skills (name + description), and
    /// 3. `<activated_skills>` with full instructions for any enabled skills
    ///    explicitly referenced in `user_text` via `/<name>` or `$<name>`.
    ///
    /// Also returns whether at least one enabled skill is available (so callers
    /// only attach `load_skill` when needed).
    #[must_use]
    pub fn build_turn_appendix(
        &self,
        workspace_root: &Path,
        user_text: Option<&str>,
    ) -> (Option<String>, bool) {
        let mut sections = Vec::new();

        if let Some(agents_md) =
            read_workspace_agents_md(workspace_root, !self.is_isolated(workspace_root))
        {
            sections.push(format!(
                "<project_rules source=\"AGENTS.md\">\n{agents_md}\n</project_rules>"
            ));
        }

        let enabled_skills: Vec<DiscoveredSkill> = self
            .discover(Some(workspace_root))
            .into_iter()
            .filter(|skill| skill.info.enabled)
            .collect();
        let has_skills = !enabled_skills.is_empty();

        if has_skills {
            let mut block = String::from(
                "<available_skills>\n\
                 The following skills are available on demand. When a skill is relevant to the user's request, call `load_skill` with its exact `name` before proceeding.\n",
            );
            for skill in &enabled_skills {
                let _ = writeln!(block, "- {}: {}", skill.info.name, skill.info.description);
            }
            block.push_str("</available_skills>");
            sections.push(block);

            if let Some(text) = user_text {
                let mentioned = extract_explicit_skill_mentions(text);
                if !mentioned.is_empty() {
                    let mut activated = String::new();
                    for skill in &enabled_skills {
                        if !mentioned.contains(skill.info.name.as_str()) {
                            continue;
                        }
                        if let Ok(content) = format_skill_document(&skill.dir, &skill.skill_md_path)
                        {
                            let _ = writeln!(
                                activated,
                                "<skill name=\"{}\">\n{content}\n</skill>",
                                skill.info.name
                            );
                        }
                    }
                    if !activated.is_empty() {
                        sections.push(format!(
                            "<activated_skills>\n{}</activated_skills>",
                            activated.trim_end()
                        ));
                    }
                }
            }
        }

        if sections.is_empty() {
            (None, false)
        } else {
            (Some(sections.join("\n\n")), has_skills)
        }
    }

    /// Loads the full `SKILL.md` (with its supporting files inventory) or an
    /// optional relative supporting file inside that skill's directory.
    ///
    /// # Errors
    ///
    /// Returns a human-readable error string if the skill is missing, disabled,
    /// or `relative_file` attempts to escape the skill directory.
    pub fn load_skill_content(
        &self,
        workspace_root: Option<&Path>,
        name: &str,
        relative_file: Option<&str>,
    ) -> Result<String, String> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err("`name` must not be empty".to_owned());
        }

        let discovered = self.discover(workspace_root);
        let Some(skill) = discovered
            .into_iter()
            .find(|item| item.info.name == trimmed_name)
        else {
            return Err(format!("skill `{trimmed_name}` not found"));
        };
        if !skill.info.enabled {
            return Err(format!("skill `{trimmed_name}` is disabled"));
        }

        match relative_file.map(str::trim).filter(|s| !s.is_empty()) {
            None => format_skill_document(&skill.dir, &skill.skill_md_path),
            Some(rel) => {
                let target_path = resolve_skill_subpath(&skill.dir, rel)?;
                read_utf8_capped(&target_path, MAX_SKILL_FILE_BYTES)
                    .map_err(|error| format!("failed to read `{}`: {error}", target_path.display()))
            }
        }
    }

    fn discover(&self, workspace_root: Option<&Path>) -> Vec<DiscoveredSkill> {
        let disabled: BTreeSet<String> = self
            .config
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .disabled
            .iter()
            .cloned()
            .collect();

        let mut scan_roots: Vec<(SkillSource, PathBuf)> = self.global_dirs.clone();
        if let Some(root) = workspace_root {
            for ancestor in workspace_ancestors_to_git_root(root, !self.is_isolated(root)) {
                scan_roots.push((
                    SkillSource::Workspace,
                    ancestor.join(".agents").join("skills"),
                ));
            }
        }

        let mut by_name: BTreeMap<String, DiscoveredSkill> = BTreeMap::new();
        for (source, root_dir) in scan_roots {
            scan_skills_dir(&root_dir, source, &disabled, &mut by_name);
        }

        by_name.into_values().collect()
    }
}

/// Built-in read-only tool allowing models to load `SKILL.md` instructions on demand.
#[derive(Debug)]
pub struct LoadSkillTool {
    registry: Arc<SkillRegistry>,
    workspace_root: PathBuf,
}

impl LoadSkillTool {
    /// Creates a `load_skill` tool scoped to `registry` and `workspace_root`.
    #[must_use]
    pub const fn new(registry: Arc<SkillRegistry>, workspace_root: PathBuf) -> Self {
        Self {
            registry,
            workspace_root,
        }
    }
}

#[async_trait]
impl Tool for LoadSkillTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: LOAD_SKILL_TOOL_NAME.to_owned(),
            description: "Load the full instructions (SKILL.md) or a supporting file from an available skill by name.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact skill name from <available_skills>."
                    },
                    "file": {
                        "type": "string",
                        "description": "Optional relative file path inside the skill directory (for example `references/guide.md`). Omit to read SKILL.md."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, _context: &ToolContext, arguments: Value) -> ToolOutput {
        let Some(name) = arguments
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
        else {
            return ToolOutput::error("missing required string parameter `name`");
        };
        let file = arguments
            .get("file")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);

        let registry = Arc::clone(&self.registry);
        let workspace_root = self.workspace_root.clone();
        match tokio::task::spawn_blocking(move || {
            registry.load_skill_content(Some(&workspace_root), &name, file.as_deref())
        })
        .await
        {
            Ok(Ok(content)) => ToolOutput::success(content),
            Ok(Err(error)) => ToolOutput::error(error),
            Err(error) => ToolOutput::error(format!("load_skill task failed: {error}")),
        }
    }
}

fn scan_skills_dir(
    root_dir: &Path,
    source: SkillSource,
    disabled: &BTreeSet<String>,
    by_name: &mut BTreeMap<String, DiscoveredSkill>,
) {
    let Ok(entries) = fs::read_dir(root_dir) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs.into_iter().take(MAX_SKILLS_PER_DIR) {
        let skill_md = dir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let Ok(raw) = read_utf8_capped(&skill_md, MAX_SKILL_FILE_BYTES) else {
            continue;
        };
        let fallback_name = dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("unnamed-skill");
        let parsed = parse_skill_markdown(&raw, fallback_name);
        let enabled = !disabled.contains(&parsed.name);
        let info = SkillInfo {
            name: parsed.name.clone(),
            description: parsed.description,
            source,
            path: skill_md.to_string_lossy().into_owned(),
            enabled,
            body: parsed.body,
        };
        by_name.insert(
            parsed.name,
            DiscoveredSkill {
                info,
                dir,
                skill_md_path: skill_md,
            },
        );
    }
}

struct ParsedSkill {
    name: String,
    description: String,
    body: String,
}

/// Parses optional leading YAML frontmatter (`--- ... ---`) from a `SKILL.md` file.
fn parse_skill_markdown(raw: &str, fallback_name: &str) -> ParsedSkill {
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut body = trimmed;

    if let Some(rest) = trimmed
        .strip_prefix("---\r\n")
        .or_else(|| trimmed.strip_prefix("---\n"))
        && let Some((frontmatter, after)) = split_frontmatter(rest)
    {
        body = after.trim_start_matches(['\r', '\n']);
        parse_frontmatter_fields(frontmatter, &mut name, &mut description);
    }

    let final_name = name
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback_name.to_owned());

    let final_description = description
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            body.lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with('#'))
                .unwrap_or("Custom skill instructions")
                .chars()
                .take(180)
                .collect()
        });

    ParsedSkill {
        name: final_name,
        description: final_description,
        body: body.to_owned(),
    }
}

fn split_frontmatter(rest: &str) -> Option<(&str, &str)> {
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped == "---" {
            let frontmatter = &rest[..offset];
            let after = &rest[offset + line.len()..];
            return Some((frontmatter, after));
        }
        offset += line.len();
    }
    None
}

fn parse_frontmatter_fields(
    frontmatter: &str,
    name: &mut Option<String>,
    description: &mut Option<String>,
) {
    let lines: Vec<&str> = frontmatter.lines().collect();
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        if let Some((raw_key, raw_value)) = line.split_once(':') {
            let key = raw_key.trim();
            let value = raw_value.trim();
            if key == "name" || key == "description" {
                let collected = if value == "|" || value == ">" || value == "|-" || value == ">-" {
                    let mut folded = Vec::new();
                    idx += 1;
                    while idx < lines.len()
                        && (lines[idx].starts_with(' ') || lines[idx].starts_with('\t'))
                    {
                        folded.push(lines[idx].trim());
                        idx += 1;
                    }
                    folded.join(" ")
                } else {
                    idx += 1;
                    unquote_yaml_scalar(value)
                };
                if key == "name" {
                    *name = Some(collected);
                } else {
                    *description = Some(collected);
                }
                continue;
            }
        }
        idx += 1;
    }
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].to_owned();
    }
    trimmed.to_owned()
}

fn resolve_skill_subpath(skill_dir: &Path, relative_file: &str) -> Result<PathBuf, String> {
    let rel = Path::new(relative_file);
    if rel.is_absolute() {
        return Err("skill file path must be relative".to_owned());
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "skill file path `{relative_file}` escapes skill directory"
                ));
            }
        }
    }
    let canonical_root = fs::canonicalize(skill_dir)
        .map_err(|error| format!("failed to resolve skill directory: {error}"))?;
    let candidate = skill_dir.join(rel);
    let canonical_target = fs::canonicalize(&candidate)
        .map_err(|error| format!("skill file `{relative_file}` not found: {error}"))?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(format!(
            "skill file `{relative_file}` escapes skill directory"
        ));
    }
    if !canonical_target.is_file() {
        return Err(format!("skill path `{relative_file}` is not a file"));
    }
    Ok(canonical_target)
}

fn workspace_ancestors_to_git_root(workspace_root: &Path, walk_ancestors: bool) -> Vec<PathBuf> {
    if !walk_ancestors {
        return vec![workspace_root.to_path_buf()];
    }
    let mut chain = Vec::new();
    let mut found_git = false;
    for ancestor in workspace_root.ancestors() {
        chain.push(ancestor.to_path_buf());
        if ancestor.join(".git").exists() {
            found_git = true;
            break;
        }
    }
    if !found_git {
        return vec![workspace_root.to_path_buf()];
    }
    chain.reverse();
    chain
}

fn read_workspace_agents_md(workspace_root: &Path, walk_ancestors: bool) -> Option<String> {
    let mut combined = String::new();
    let mut remaining = MAX_AGENTS_MD_BYTES;
    for dir in workspace_ancestors_to_git_root(workspace_root, walk_ancestors) {
        if remaining == 0 {
            break;
        }
        let candidate = dir.join("AGENTS.md");
        if !candidate.is_file() {
            continue;
        }
        let Ok(content) = read_utf8_capped(&candidate, remaining) else {
            continue;
        };
        let trimmed = content.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(trimmed);
        remaining = remaining.saturating_sub(trimmed.len());
    }
    if combined.is_empty() {
        None
    } else {
        Some(combined)
    }
}

const MAX_SUPPORTING_FILES: usize = 64;

fn format_skill_document(skill_dir: &Path, skill_md_path: &Path) -> Result<String, String> {
    let mut content = read_utf8_capped(skill_md_path, MAX_SKILL_FILE_BYTES)
        .map_err(|error| format!("failed to read `{}`: {error}", skill_md_path.display()))?;
    let files = list_supporting_files(skill_dir);
    if !files.is_empty() {
        content.push_str("\n\n<skill_files>\n");
        for file in files {
            let _ = writeln!(content, "- {file}");
        }
        content.push_str("</skill_files>");
    }
    Ok(content)
}

fn list_supporting_files(skill_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect_supporting_files(skill_dir, skill_dir, &mut out);
    out.sort();
    out
}

fn collect_supporting_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_SUPPORTING_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort();

    for path in paths {
        if out.len() >= MAX_SUPPORTING_FILES {
            break;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            collect_supporting_files(root, &path, out);
        } else if path.is_file() {
            if dir == root && name == "SKILL.md" {
                continue;
            }
            if let Ok(rel) = path.strip_prefix(root) {
                let normalized = rel.to_string_lossy().replace('\\', "/");
                out.push(normalized);
            }
        }
    }
}

/// Extracts explicit `/<skill-name>` or `$<skill-name>` mentions from user text.
fn extract_explicit_skill_mentions(text: &str) -> BTreeSet<&str> {
    let mut mentions = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        let is_prefix = ch == b'/' || ch == b'$';
        let at_boundary = i == 0
            || bytes[i - 1].is_ascii_whitespace()
            || matches!(bytes[i - 1], b'(' | b'[' | b'"' | b'\'');
        if is_prefix && at_boundary {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-' || bytes[end] == b'_')
            {
                end += 1;
            }
            if end > start {
                let next_is_path = end < bytes.len() && matches!(bytes[end], b'/' | b'\\' | b'.');
                if !next_is_path {
                    mentions.insert(&text[start..end]);
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    mentions
}

fn read_utf8_capped(path: &Path, max_bytes: usize) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|error| error.to_string())?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
        while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
            buf.pop();
        }
        let mut text = String::from_utf8(buf).map_err(|error| error.to_string())?;
        text.push_str("\n...[truncated]");
        return Ok(text);
    }
    String::from_utf8(buf).map_err(|error| error.to_string())
}

fn read_skills_config(path: &Path) -> Result<SkillsConfig, SkillError> {
    match fs::read_to_string(path) {
        Ok(raw) => toml::from_str(&raw).map_err(|error| {
            SkillError::Store(format!(
                "failed to parse skills config `{}`: {error}",
                path.display()
            ))
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SkillsConfig::default()),
        Err(error) => Err(SkillError::Store(format!(
            "failed to read skills config `{}`: {error}",
            path.display()
        ))),
    }
}

fn write_skills_config(path: &Path, config: &SkillsConfig) -> Result<(), SkillError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            SkillError::Store(format!(
                "failed to create skills config dir `{}`: {error}",
                parent.display()
            ))
        })?;
    }
    let serialized = toml::to_string_pretty(config).map_err(|error| {
        SkillError::Store(format!("failed to serialize skills config: {error}"))
    })?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, serialized).map_err(|error| {
        SkillError::Store(format!(
            "failed to write temp skills config `{}`: {error}",
            tmp.display()
        ))
    })?;
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        SkillError::Store(format!(
            "failed to replace skills config `{}`: {error}",
            path.display()
        ))
    })
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_skill_markdown_extracts_frontmatter_and_multiline_description() {
        let raw = "---\nname: de-ai-ui\ndescription: >\n  Polish AI UI\n  into crisp production craft.\n---\n\n# Steps\n1. Remove glow.\n";
        let parsed = parse_skill_markdown(raw, "fallback");
        assert_eq!(parsed.name, "de-ai-ui");
        assert_eq!(
            parsed.description,
            "Polish AI UI into crisp production craft."
        );
        assert!(parsed.body.starts_with("# Steps"));
    }

    #[test]
    fn workspace_skill_overrides_global_and_disabled_filters_prompt_index() {
        let temp = tempfile::tempdir().expect("tempdir");
        let global_dir = temp.path().join("global_skills");
        let workspace_dir = temp.path().join("workspace");
        let ws_skills_dir = workspace_dir.join(".agents").join("skills");

        fs::create_dir_all(global_dir.join("alpha")).expect("mkdir");
        fs::write(
            global_dir.join("alpha").join("SKILL.md"),
            "---\nname: alpha\ndescription: Global alpha\n---\nGlobal body",
        )
        .expect("write");

        fs::create_dir_all(global_dir.join("beta")).expect("mkdir");
        fs::write(
            global_dir.join("beta").join("SKILL.md"),
            "---\nname: beta\ndescription: Global beta\n---\nBeta body",
        )
        .expect("write");

        fs::create_dir_all(ws_skills_dir.join("alpha")).expect("mkdir");
        fs::write(
            ws_skills_dir.join("alpha").join("SKILL.md"),
            "---\nname: alpha\ndescription: Workspace alpha\n---\nWorkspace body",
        )
        .expect("write");
        fs::write(workspace_dir.join("AGENTS.md"), "Always run cargo test.").expect("write");

        let registry = SkillRegistry::load_or_default(
            temp.path().join("skills_config.toml"),
            vec![(SkillSource::Global, global_dir)],
        )
        .expect("registry");

        registry
            .update_config(SkillsConfig {
                disabled: vec!["beta".to_owned()],
            })
            .expect("disable beta");

        let listed = registry.list_skills(Some(&workspace_dir));
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "alpha");
        assert_eq!(listed[0].source, SkillSource::Workspace);
        assert!(listed[0].enabled);
        assert_eq!(listed[1].name, "beta");
        assert!(!listed[1].enabled);

        let (appendix, has_skills) = registry.build_turn_appendix(&workspace_dir, None);
        assert!(has_skills);
        let text = appendix.expect("appendix");
        assert!(text.contains("Always run cargo test."));
        assert!(text.contains("- alpha: Workspace alpha"));
        assert!(!text.contains("- beta:"));

        let loaded = registry
            .load_skill_content(Some(&workspace_dir), "alpha", None)
            .expect("load alpha");
        assert!(loaded.contains("Workspace body"));

        let err = registry
            .load_skill_content(Some(&workspace_dir), "alpha", Some("../AGENTS.md"))
            .expect_err("traversal must fail");
        assert!(err.contains("escapes"));
    }

    #[test]
    fn walks_up_to_git_root_lists_supporting_files_and_activates_explicit_mentions() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_root = temp.path().join("repo");
        let sub_dir = repo_root.join("crates").join("app");
        fs::create_dir_all(repo_root.join(".git")).expect("mkdir .git");
        fs::create_dir_all(&sub_dir).expect("mkdir subdir");
        fs::write(repo_root.join("AGENTS.md"), "Root rule.").expect("write root AGENTS");
        fs::write(sub_dir.join("AGENTS.md"), "Subdir rule.").expect("write subdir AGENTS");

        let skill_dir = repo_root.join(".agents").join("skills").join("polish");
        fs::create_dir_all(skill_dir.join("references")).expect("mkdir refs");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: polish\ndescription: Polish UI\n---\nFollow checklist.",
        )
        .expect("write skill");
        fs::write(skill_dir.join("references").join("guide.md"), "Ref guide").expect("write ref");

        let registry =
            SkillRegistry::load_or_default(temp.path().join("skills_config.toml"), Vec::new())
                .expect("registry");

        let (appendix, has_skills) =
            registry.build_turn_appendix(&sub_dir, Some("Please run /polish on this page"));
        assert!(has_skills);
        let text = appendix.expect("appendix");
        assert!(text.contains("Root rule."));
        assert!(text.contains("Subdir rule."));
        assert!(text.contains("<activated_skills>"));
        assert!(text.contains("Follow checklist."));
        assert!(text.contains("- references/guide.md"));

        // URLs like https://example.com/polish must not trigger explicit activation.
        let (no_trigger, _) =
            registry.build_turn_appendix(&sub_dir, Some("See https://example.com/polish"));
        assert!(!no_trigger.expect("appendix").contains("<activated_skills>"));

        // Dollar prefix `$polish` also activates.
        let (dollar_trigger, _) = registry.build_turn_appendix(&sub_dir, Some("Use $polish here"));
        assert!(
            dollar_trigger
                .expect("appendix")
                .contains("<activated_skills>")
        );
    }

    #[test]
    fn isolated_managed_workspace_does_not_inherit_parent_repo_agents_md() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_root = temp.path().join("repo");
        let managed_root = repo_root.join(".harness").join("sessions");
        let session_ws = managed_root.join("s-empty").join("workspace");
        let normal_sub = repo_root.join("crates").join("core");
        fs::create_dir_all(repo_root.join(".git")).expect("mkdir .git");
        fs::create_dir_all(&session_ws).expect("mkdir session ws");
        fs::create_dir_all(&normal_sub).expect("mkdir normal sub");
        fs::write(repo_root.join("AGENTS.md"), "Host repo rule.").expect("write AGENTS");

        let skill_dir = repo_root.join(".agents").join("skills").join("hostskill");
        fs::create_dir_all(&skill_dir).expect("mkdir skill");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: hostskill\ndescription: Host skill\n---\nBody.",
        )
        .expect("write skill");

        let registry =
            SkillRegistry::load_or_default(temp.path().join("skills_config.toml"), Vec::new())
                .expect("registry")
                .with_isolated_root(&managed_root);

        // Managed empty workspace inside the repo must NOT inherit host AGENTS.md or skills.
        let (isolated_appendix, isolated_has_skills) =
            registry.build_turn_appendix(&session_ws, None);
        assert!(isolated_appendix.is_none());
        assert!(!isolated_has_skills);

        // Non-isolated subdir inside the same repo still inherits both.
        let (normal_appendix, normal_has_skills) = registry.build_turn_appendix(&normal_sub, None);
        assert!(normal_has_skills);
        assert!(
            normal_appendix
                .expect("appendix")
                .contains("Host repo rule.")
        );
    }
}
