//! Zero-dependency `SKILL.md` frontmatter and Markdown body parser.

use std::path::Path;

use crate::SkillError;

/// Parsed metadata and Markdown body extracted from a single `SKILL.md` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkill {
    /// Unique skill identifier from frontmatter `name`.
    pub name: String,
    /// Concise trigger description shown in the `WorkspaceRules` catalog.
    pub description: String,
    /// Optional classification tags.
    pub tags: Vec<String>,
    /// Optional tool names hinted by the skill.
    pub allowed_tools: Vec<String>,
    /// Markdown instructions body following the closing `---` delimiter.
    pub body: String,
}

/// Parses a `SKILL.md` document containing YAML-style frontmatter delimited by `---`.
///
/// Supports LF and CRLF line endings, quoted scalars, inline lists (`[a, b]`),
/// dash-prefixed multiline lists, and folded/literal block scalars (`>`, `|`).
///
/// # Errors
///
/// Returns [`SkillError::InvalidFrontmatter`] when delimiters, `name`, or `description`
/// are missing or malformed.
pub fn parse_skill_markdown(source: &Path, raw: &str) -> Result<ParsedSkill, SkillError> {
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let (frontmatter, body) = split_frontmatter(source, normalized)?;
    let fields = parse_frontmatter_fields(&frontmatter);

    let name = fields
        .name
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| SkillError::InvalidFrontmatter {
            path: source.to_path_buf(),
            reason: "missing required `name` field".into(),
        })?;
    validate_skill_name(source, &name)?;

    let description = fields
        .description
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| SkillError::InvalidFrontmatter {
            path: source.to_path_buf(),
            reason: "missing required `description` field".into(),
        })?;

    Ok(ParsedSkill {
        name,
        description,
        tags: fields.tags,
        allowed_tools: fields.allowed_tools,
        body: body.trim().to_owned(),
    })
}

fn validate_skill_name(source: &Path, name: &str) -> Result<(), SkillError> {
    let invalid = name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(char::is_control);
    if invalid {
        return Err(SkillError::InvalidFrontmatter {
            path: source.to_path_buf(),
            reason: format!("invalid skill name `{name}`"),
        });
    }
    Ok(())
}

fn split_frontmatter<'a>(
    source: &Path,
    raw: &'a str,
) -> Result<(Vec<&'a str>, &'a str), SkillError> {
    let mut lines = raw.split('\n');
    let first_raw = lines.next().unwrap_or("");
    if first_raw.trim_end_matches('\r').trim() != "---" {
        return Err(SkillError::InvalidFrontmatter {
            path: source.to_path_buf(),
            reason: "file must start with `---` frontmatter delimiter".into(),
        });
    }

    let mut fm_lines = Vec::new();
    let mut offset = first_raw.len() + usize::from(raw.len() > first_raw.len());
    for raw_line in lines {
        let trimmed_cr = raw_line.trim_end_matches('\r');
        offset += raw_line.len() + usize::from(raw.len() > offset + raw_line.len());
        if trimmed_cr.trim() == "---" {
            let body = raw.get(offset..).unwrap_or("");
            return Ok((fm_lines, body));
        }
        fm_lines.push(trimmed_cr);
    }

    Err(SkillError::InvalidFrontmatter {
        path: source.to_path_buf(),
        reason: "unterminated frontmatter; missing closing `---`".into(),
    })
}

#[derive(Default)]
struct FrontmatterFields {
    name: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    allowed_tools: Vec<String>,
}

enum MultilineMode {
    Folded,
    Literal,
}

fn parse_frontmatter_fields(lines: &[&str]) -> FrontmatterFields {
    let mut fields = FrontmatterFields::default();
    let mut idx = 0usize;

    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            idx += 1;
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();
        idx += 1;

        match key {
            "name" => {
                fields.name = Some(read_scalar_value(val, lines, &mut idx));
            }
            "description" => {
                fields.description = Some(read_scalar_value(val, lines, &mut idx));
            }
            "tags" => {
                fields.tags = read_list_value(val, lines, &mut idx);
            }
            "allowed_tools" | "allowed-tools" => {
                fields.allowed_tools = read_list_value(val, lines, &mut idx);
            }
            _ => {
                skip_indented_continuation(lines, &mut idx);
            }
        }
    }

    fields
}

fn read_scalar_value(val: &str, lines: &[&str], idx: &mut usize) -> String {
    let mode = match val {
        ">" | ">-" | ">+" => Some(MultilineMode::Folded),
        "|" | "|-" | "|+" => Some(MultilineMode::Literal),
        _ => None,
    };
    let Some(mode) = mode else {
        return unquote(val).to_owned();
    };

    let mut collected = Vec::new();
    while *idx < lines.len() {
        let next = lines[*idx];
        if next.trim().is_empty() {
            collected.push(String::new());
            *idx += 1;
            continue;
        }
        if !next.starts_with(' ') && !next.starts_with('\t') {
            break;
        }
        collected.push(next.trim().to_owned());
        *idx += 1;
    }

    while collected.last().is_some_and(String::is_empty) {
        collected.pop();
    }

    match mode {
        MultilineMode::Folded => collected
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        MultilineMode::Literal => collected.join("\n"),
    }
}

fn read_list_value(val: &str, lines: &[&str], idx: &mut usize) -> Vec<String> {
    if val.starts_with('[') && val.ends_with(']') {
        let inner = &val[1..val.len() - 1];
        return inner
            .split(',')
            .map(|item| unquote(item.trim()).to_owned())
            .filter(|item| !item.is_empty())
            .collect();
    }

    if !val.is_empty() {
        return vec![unquote(val).to_owned()];
    }

    let mut items = Vec::new();
    while *idx < lines.len() {
        let next = lines[*idx];
        let trimmed = next.trim();
        if trimmed.is_empty() {
            *idx += 1;
            continue;
        }
        let Some(rest) = trimmed.strip_prefix('-') else {
            if next.starts_with(' ') || next.starts_with('\t') {
                *idx += 1;
                continue;
            }
            break;
        };
        let item = unquote(rest.trim()).to_owned();
        if !item.is_empty() {
            items.push(item);
        }
        *idx += 1;
    }
    items
}

fn skip_indented_continuation(lines: &[&str], idx: &mut usize) {
    while *idx < lines.len() {
        let next = lines[*idx];
        if next.trim().is_empty() || next.starts_with(' ') || next.starts_with('\t') {
            *idx += 1;
        } else {
            break;
        }
    }
}

fn unquote(raw: &str) -> &str {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}
