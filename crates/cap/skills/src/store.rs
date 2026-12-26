//! Filesystem discovery, caching, catalog rendering, and safe resource reads for skills.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use harness_protocol::{resolve_lexical_in_root, ContextSection, ContextSectionKind};

use crate::parser::parse_skill_markdown;
use crate::SkillError;

/// Canonical filename for a skill definition inside a skill directory.
pub const SKILL_FILENAME: &str = "SKILL.md";

/// Section label used when injecting the skill catalog into `ContextSectionKind::WorkspaceRules`.
pub const SKILLS_CATALOG_SECTION_LABEL: &str = "skills.catalog";

/// Subdirectories scanned for bundled skill resources.
const RESOURCE_SUBDIRS: &[&str] = &["references", "scripts", "assets"];

/// Lightweight metadata exposed in the `WorkspaceRules` catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMeta {
    /// Unique skill name.
    pub name: String,
    /// Concise trigger description.
    pub description: String,
    /// Optional classification tags.
    pub tags: Vec<String>,
    /// Optional tool names hinted by the skill.
    pub allowed_tools: Vec<String>,
    /// Canonical root directory of this skill.
    pub root_dir: PathBuf,
    /// Sorted list of relative resource paths bundled with this skill.
    pub resources: Vec<String>,
}

/// Full skill payload returned by `skill_load`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSkill {
    /// Skill metadata.
    pub meta: SkillMeta,
    /// Markdown instructions body.
    pub body: String,
}

#[derive(Debug, Clone)]
struct StoredSkill {
    meta: SkillMeta,
    skill_file: PathBuf,
}

/// Immutable, thread-safe registry of discovered skills.
#[derive(Debug, Clone)]
pub struct SkillRegistry {
    skills: BTreeMap<String, StoredSkill>,
    max_skill_bytes: usize,
    max_resource_bytes: usize,
}

impl SkillRegistry {
    /// Scans `dirs` in order and builds a deterministic [`SkillRegistry`].
    ///
    /// Missing directories are skipped with a debug log so default profiles remain safe when
    /// no local `skills/` folder exists. Later directories override earlier ones on name
    /// collision. Malformed `SKILL.md` files are logged as warnings and skipped so one broken
    /// skill never blocks kernel boot.
    #[must_use]
    pub fn discover(dirs: &[String], max_skill_bytes: usize, max_resource_bytes: usize) -> Self {
        let mut skills = BTreeMap::new();
        for raw_dir in dirs {
            let expanded = expand_tilde(raw_dir);
            if !expanded.exists() {
                tracing::debug!(dir = %expanded.display(), "skills directory does not exist; skipping");
                continue;
            }
            scan_root_dir(&expanded, max_skill_bytes, &mut skills);
        }
        Self {
            skills,
            max_skill_bytes,
            max_resource_bytes,
        }
    }

    /// Returns the number of discovered skills.
    #[must_use]
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// Returns `true` if no skills were discovered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// Returns all skill metadata entries sorted deterministically by `name`.
    #[must_use]
    pub fn catalog(&self) -> Vec<&SkillMeta> {
        self.skills.values().map(|entry| &entry.meta).collect()
    }

    /// Looks up metadata for a single skill by exact name.
    #[must_use]
    pub fn get_meta(&self, name: &str) -> Option<&SkillMeta> {
        self.skills.get(name).map(|entry| &entry.meta)
    }

    /// Renders a cache-stable [`ContextSection`] in [`ContextSectionKind::WorkspaceRules`].
    ///
    /// Returns `None` when no skills are registered so zero tokens are added to the prompt.
    #[must_use]
    pub fn render_catalog_section(&self) -> Option<ContextSection> {
        if self.skills.is_empty() {
            return None;
        }
        let mut content = String::from(
            "<available_skills>\n\
             The following specialized skills are available. When a task matches a skill's \
             description, call `skill_load(name)` to load its full instructions before acting, \
             and `skill_read_resource(name, path)` to inspect any bundled reference files.\n",
        );
        for entry in self.skills.values() {
            let meta = &entry.meta;
            let _ = write!(content, "- **{}**: {}", meta.name, meta.description);
            if !meta.tags.is_empty() {
                let _ = write!(content, " [tags: {}]", meta.tags.join(", "));
            }
            content.push('\n');
        }
        content.push_str("</available_skills>");
        Some(ContextSection {
            kind: ContextSectionKind::WorkspaceRules,
            label: SKILLS_CATALOG_SECTION_LABEL.into(),
            content,
        })
    }

    /// Loads the full Markdown body and metadata for `name`.
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::NotFound`], [`SkillError::FileTooLarge`], [`SkillError::Io`],
    /// or [`SkillError::InvalidFrontmatter`].
    pub fn load_skill(&self, name: &str) -> Result<LoadedSkill, SkillError> {
        let entry = self
            .skills
            .get(name)
            .ok_or_else(|| SkillError::NotFound { name: name.into() })?;
        let raw = read_bounded_utf8(&entry.skill_file, self.max_skill_bytes)?;
        let parsed = parse_skill_markdown(&entry.skill_file, &raw)?;
        Ok(LoadedSkill {
            meta: entry.meta.clone(),
            body: parsed.body,
        })
    }

    /// Reads a bundled resource file inside the named skill's root directory.
    ///
    /// Enforces both lexical and canonical path containment within the skill's root directory
    /// to prevent `..` or symlink traversal.
    ///
    /// # Errors
    ///
    /// Returns [`SkillError::NotFound`], [`SkillError::InvalidResourcePath`],
    /// [`SkillError::FileTooLarge`], or [`SkillError::Io`].
    pub fn read_resource(&self, name: &str, rel_path: &str) -> Result<String, SkillError> {
        let entry = self
            .skills
            .get(name)
            .ok_or_else(|| SkillError::NotFound { name: name.into() })?;

        let candidate = Path::new(rel_path);
        if candidate.is_absolute() || rel_path.trim().is_empty() {
            return Err(SkillError::InvalidResourcePath {
                skill: name.into(),
                path: rel_path.into(),
            });
        }

        let lexical = resolve_lexical_in_root(&entry.meta.root_dir, candidate).map_err(|_| {
            SkillError::InvalidResourcePath {
                skill: name.into(),
                path: rel_path.into(),
            }
        })?;
        let canonical = fs::canonicalize(&lexical).map_err(|source| SkillError::Io {
            path: lexical.clone(),
            source,
        })?;
        if !canonical.starts_with(&entry.meta.root_dir) || !canonical.is_file() {
            return Err(SkillError::InvalidResourcePath {
                skill: name.into(),
                path: rel_path.into(),
            });
        }

        read_bounded_utf8(&canonical, self.max_resource_bytes)
    }
}

fn scan_root_dir(root: &Path, max_skill_bytes: usize, out: &mut BTreeMap<String, StoredSkill>) {
    let direct_skill = root.join(SKILL_FILENAME);
    if direct_skill.is_file() {
        register_skill_dir(root, &direct_skill, max_skill_bytes, out);
        return;
    }

    let Ok(entries) = fs::read_dir(root) else {
        tracing::warn!(dir = %root.display(), "failed to read skills directory");
        return;
    };

    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    subdirs.sort();

    for subdir in subdirs {
        let skill_file = subdir.join(SKILL_FILENAME);
        if skill_file.is_file() {
            register_skill_dir(&subdir, &skill_file, max_skill_bytes, out);
        }
    }
}

fn register_skill_dir(
    skill_dir: &Path,
    skill_file: &Path,
    max_skill_bytes: usize,
    out: &mut BTreeMap<String, StoredSkill>,
) {
    let canonical_root = match fs::canonicalize(skill_dir) {
        Ok(path) => path,
        Err(err) => {
            tracing::warn!(dir = %skill_dir.display(), %err, "failed to canonicalize skill directory");
            return;
        }
    };
    let canonical_file = match fs::canonicalize(skill_file) {
        Ok(path) => path,
        Err(err) => {
            tracing::warn!(file = %skill_file.display(), %err, "failed to canonicalize SKILL.md");
            return;
        }
    };
    if !canonical_file.starts_with(&canonical_root) {
        tracing::warn!(file = %skill_file.display(), "skipping SKILL.md symlink escaping skill root");
        return;
    }

    let raw = match read_bounded_utf8(&canonical_file, max_skill_bytes) {
        Ok(content) => content,
        Err(err) => {
            tracing::warn!(file = %canonical_file.display(), %err, "skipping unreadable SKILL.md");
            return;
        }
    };
    let parsed = match parse_skill_markdown(&canonical_file, &raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            tracing::warn!(file = %canonical_file.display(), %err, "skipping malformed SKILL.md");
            return;
        }
    };

    let resources = collect_resources(&canonical_root);
    let meta = SkillMeta {
        name: parsed.name.clone(),
        description: parsed.description,
        tags: parsed.tags,
        allowed_tools: parsed.allowed_tools,
        root_dir: canonical_root,
        resources,
    };
    out.insert(
        parsed.name,
        StoredSkill {
            meta,
            skill_file: canonical_file,
        },
    );
}

fn collect_resources(skill_root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for subdir in RESOURCE_SUBDIRS {
        let dir_path = skill_root.join(subdir);
        if dir_path.is_dir() {
            collect_resources_recursive(skill_root, &dir_path, &mut found);
        }
    }
    found.sort();
    found
}

fn collect_resources_recursive(skill_root: &Path, current: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort();

    for path in paths {
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.'))
        {
            continue;
        }
        let Ok(canonical) = fs::canonicalize(&path) else {
            continue;
        };
        if !canonical.starts_with(skill_root) {
            continue;
        }
        if canonical.is_dir() {
            collect_resources_recursive(skill_root, &canonical, out);
        } else if canonical.is_file()
            && let Ok(rel) = canonical.strip_prefix(skill_root)
        {
            let normalized = rel
                .components()
                .map(|comp| comp.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push(normalized);
        }
    }
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Result<String, SkillError> {
    let metadata = fs::metadata(path).map_err(|source| SkillError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if metadata.len() > max_u64 {
        return Err(SkillError::FileTooLarge {
            path: path.to_path_buf(),
            bytes: metadata.len(),
            max_bytes,
        });
    }
    fs::read_to_string(path).map_err(|source| SkillError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn expand_tilde(raw: &str) -> PathBuf {
    let rest = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"));
    if let Some(subpath) = rest
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return PathBuf::from(home).join(subpath);
    }
    PathBuf::from(raw)
}
