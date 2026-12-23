//! Tolerant parsing of the structured JSON contract returned by worker tasks.

use serde_json::Value;

/// Validated goal-completion claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionDraft {
    /// Fact identifiers that together prove the goal.
    pub from: Vec<String>,
    /// Explanation of why they prove it.
    pub description: String,
}

/// Validated new fact claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactDraft {
    /// Confirmed incremental finding.
    pub description: String,
    /// Supporting evidence references.
    pub evidence: Vec<String>,
    /// Optional lightweight semantic tags (e.g. `cred`, `asset`, `vuln`, `flag`).
    pub tags: Vec<String>,
}

/// Validated exploration direction proposed by a reason task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentDraft {
    /// Source fact identifiers (must exist on the board).
    pub from: Vec<String>,
    /// What to explore.
    pub description: String,
    /// Optional execution lane for plan metadata.
    pub lane: Option<String>,
    /// Optional upstream intent/plan dependencies.
    pub after: Vec<String>,
    /// Optional active wait condition description.
    pub waiting_on: Option<String>,
    /// Optional linked plan item identifier.
    pub plan_item_id: Option<String>,
}

/// Validated request to retire/retract a previously recorded fact that was disproven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetractDraft {
    /// Fact identifier to retire (e.g. `f2`).
    pub id: String,
    /// Concrete counter-evidence or reason why the fact is no longer valid.
    pub reason: String,
}

/// Outcome of a `bootstrap` task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootstrapOutcome {
    /// The goal is already satisfied.
    Complete(CompletionDraft),
    /// One durable finding was produced.
    Fact(FactDraft),
    /// Nothing useful was found.
    Noop,
}

/// Outcome of a `reason` task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReasonOutcome {
    /// The goal is satisfied.
    Complete(CompletionDraft),
    /// New directions to explore, optionally retracting disproven facts first.
    Intents {
        /// Facts to retire before opening the new intents.
        retract: Vec<RetractDraft>,
        /// New exploration directions.
        intents: Vec<IntentDraft>,
    },
    /// Retract disproven facts without opening new intents yet.
    Retract(Vec<RetractDraft>),
    /// Clear active wait conditions on existing open intents once prerequisites are met.
    ClearWaiting(Vec<String>),
    /// No new direction needed.
    Noop,
}

/// Outcome of an `explore` task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExploreOutcome {
    /// The intent produced a confirmed finding (optionally retracting disproven facts).
    Fact {
        /// New confirmed finding.
        fact: FactDraft,
        /// Earlier facts disproven during this exploration.
        retract: Vec<RetractDraft>,
    },
    /// The direction was exhausted without a usable result.
    Abandon {
        /// Why the worker gave up.
        reason: String,
        /// Earlier facts disproven during this exploration.
        retract: Vec<RetractDraft>,
    },
}

/// Extracts a JSON object from worker output. Prefer the last fenced code block, then
/// scan the whole text for a complete JSON value from every `{` position. A valid object
/// with a top-level contract key wins over incidental JSON/log fragments such as `FLAG{x}`.
///
/// # Errors
///
/// Returns a message when no JSON object can be found or parsed.
pub fn extract_json(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("worker output contained no JSON object".to_owned());
    }
    let mut fenced = trimmed.split("```").skip(1).step_by(2).collect::<Vec<_>>();
    fenced.reverse();
    for block in fenced {
        let block = block.trim_start();
        let block = block.strip_prefix("json").unwrap_or(block).trim_start();
        if let Some(value) = find_json_object(block) {
            return Ok(value);
        }
    }
    if let Some(value) = find_json_object(trimmed) {
        return Ok(value);
    }
    if trimmed.contains('{') {
        Err("worker output was not valid JSON: no complete JSON object".to_owned())
    } else {
        Err("worker output contained no JSON object".to_owned())
    }
}

fn find_json_object(text: &str) -> Option<Value> {
    let mut fallback = None;
    for (index, _) in text.match_indices('{') {
        let mut values = serde_json::Deserializer::from_str(&text[index..]).into_iter::<Value>();
        if let Some(Ok(Value::Object(map))) = values.next() {
            let value = Value::Object(map);
            if has_contract_key(&value) {
                return Some(value);
            }
            if fallback.is_none() {
                fallback = Some(value);
            }
        }
    }
    fallback
}

fn has_contract_key(value: &Value) -> bool {
    [
        "fact",
        "abandon",
        "complete",
        "intents",
        "noop",
        "retract",
        "clear_waiting",
    ]
    .iter()
    .any(|key| value.get(key).is_some())
}

fn required_string(value: &Value, field: &str) -> Result<String, String> {
    let text = value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("`{field}` must be a string"))?;
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Err(format!("`{field}` must not be empty"));
    }
    Ok(text)
}

fn string_array(value: &Value, field: &str) -> Result<Vec<String>, String> {
    let array = value
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("`{field}` must be an array of strings"))?;
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        let text = item
            .as_str()
            .ok_or_else(|| format!("`{field}` must contain only strings"))?;
        out.push(text.to_owned());
    }
    Ok(out)
}

fn optional_string_array(value: &Value, field: &str) -> Result<Vec<String>, String> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(_) => string_array(value, field),
    }
}

fn optional_string(value: &Value, field: &str) -> Result<Option<String>, String> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => Err(format!("`{field}` must be a string when present")),
    }
}

fn parse_completion(value: &Value) -> Result<CompletionDraft, String> {
    if !value.is_object() {
        return Err("`complete` must be an object".into());
    }
    let from = string_array(value, "from")?;
    if from.is_empty() {
        return Err("`complete.from` must cite at least one fact".into());
    }
    Ok(CompletionDraft {
        from,
        description: required_string(value, "description")?,
    })
}

fn parse_fact(value: &Value) -> Result<FactDraft, String> {
    if !value.is_object() {
        return Err("`fact` must be an object".into());
    }
    let evidence: Vec<String> = optional_string_array(value, "evidence")?
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect();
    if evidence.is_empty() {
        return Err("`fact.evidence` must contain at least one non-empty evidence item".into());
    }
    let mut tags = Vec::new();
    for raw in optional_string_array(value, "tags")? {
        let tag = raw.trim().to_ascii_lowercase();
        if !tag.is_empty() && !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    Ok(FactDraft {
        description: required_string(value, "description")?,
        evidence,
        tags,
    })
}

fn parse_intent(value: &Value) -> Result<IntentDraft, String> {
    if !value.is_object() {
        return Err("each intent must be an object".into());
    }
    let from = string_array(value, "from")?;
    if from.is_empty() {
        return Err("an intent must cite at least one source fact in `from`".into());
    }
    let mut after = Vec::new();
    for dependency in optional_string_array(value, "after")? {
        let dependency = dependency.trim();
        if !dependency.is_empty() && !after.iter().any(|item| item == dependency) {
            after.push(dependency.to_owned());
        }
    }
    Ok(IntentDraft {
        from,
        description: required_string(value, "description")?,
        lane: optional_string(value, "lane")?,
        after,
        waiting_on: optional_string(value, "waiting_on")?,
        plan_item_id: optional_string(value, "plan_item_id")?,
    })
}

fn parse_retracts(value: &Value) -> Result<Vec<RetractDraft>, String> {
    let Some(raw) = value.get("retract") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let array = raw
        .as_array()
        .ok_or_else(|| "`retract` must be an array of objects".to_owned())?;
    let mut out = Vec::with_capacity(array.len());
    for item in array {
        if !item.is_object() {
            return Err("each `retract` entry must be an object".into());
        }
        out.push(RetractDraft {
            id: required_string(item, "id")?,
            reason: required_string(item, "reason")?,
        });
    }
    Ok(out)
}

/// Parses the output of a `bootstrap` task.
///
/// # Errors
///
/// Returns a message when no recognised outcome object is present.
pub fn parse_bootstrap(raw: &str) -> Result<BootstrapOutcome, String> {
    let value = extract_json(raw)?;
    if let Some(complete) = value.get("complete") {
        if complete.is_null() {
            return Err("`complete` must be an object".into());
        }
        return Ok(BootstrapOutcome::Complete(parse_completion(complete)?));
    }
    if let Some(fact) = value.get("fact") {
        if fact.is_null() {
            return Err("`fact` must be an object".into());
        }
        return Ok(BootstrapOutcome::Fact(parse_fact(fact)?));
    }
    if value.get("noop").and_then(Value::as_bool) == Some(true)
        || value.as_object().is_some_and(serde_json::Map::is_empty)
    {
        return Ok(BootstrapOutcome::Noop);
    }
    Err("bootstrap output must contain `complete`, `fact`, or `noop`".into())
}

/// Parses the output of a `reason` task.
///
/// # Errors
///
/// Returns a message when the output is not one of the documented shapes.
pub fn parse_reason(raw: &str) -> Result<ReasonOutcome, String> {
    let value = extract_json(raw)?;
    let retract = parse_retracts(&value)?;
    if let Some(complete) = value.get("complete") {
        if complete.is_null() {
            return Err("`complete` must be an object".into());
        }
        return Ok(ReasonOutcome::Complete(parse_completion(complete)?));
    }
    if let Some(intents) = value.get("intents") {
        if intents.is_null() {
            return Ok(if retract.is_empty() {
                ReasonOutcome::Noop
            } else {
                ReasonOutcome::Retract(retract)
            });
        }
        let array = intents
            .as_array()
            .ok_or_else(|| "`intents` must be an array".to_owned())?;
        if array.is_empty() {
            return Ok(if retract.is_empty() {
                ReasonOutcome::Noop
            } else {
                ReasonOutcome::Retract(retract)
            });
        }
        let mut drafts = Vec::with_capacity(array.len());
        for item in array {
            drafts.push(parse_intent(item)?);
        }
        return Ok(ReasonOutcome::Intents {
            retract,
            intents: drafts,
        });
    }
    let clear_waiting = optional_string_array(&value, "clear_waiting")?;
    if !clear_waiting.is_empty() {
        return Ok(ReasonOutcome::ClearWaiting(clear_waiting));
    }
    if !retract.is_empty() {
        return Ok(ReasonOutcome::Retract(retract));
    }
    if value.get("noop").and_then(Value::as_bool) == Some(true)
        || value.as_object().is_some_and(serde_json::Map::is_empty)
    {
        return Ok(ReasonOutcome::Noop);
    }
    Err("reason output must contain `complete`, `intents`, `retract`, or be an empty object".into())
}

/// Parses the output of an `explore` task.
///
/// # Errors
///
/// Returns a message when the output is not one of the documented shapes.
pub fn parse_explore(raw: &str) -> Result<ExploreOutcome, String> {
    let value = extract_json(raw)?;
    let retract = parse_retracts(&value)?;
    if let Some(fact) = value.get("fact") {
        if fact.is_null() {
            return Err("`fact` must be an object".into());
        }
        return Ok(ExploreOutcome::Fact {
            fact: parse_fact(fact)?,
            retract,
        });
    }
    if value.get("abandon").and_then(Value::as_bool) == Some(true) {
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .map_or_else(|| "abandoned by worker".to_owned(), str::to_owned);
        return Ok(ExploreOutcome::Abandon { reason, retract });
    }
    if !retract.is_empty() {
        return Ok(ExploreOutcome::Abandon {
            reason: "retracted disproven fact(s)".into(),
            retract,
        });
    }
    if value.as_object().is_some_and(serde_json::Map::is_empty) {
        return Ok(ExploreOutcome::Abandon {
            reason: "worker returned an empty result".into(),
            retract: Vec::new(),
        });
    }
    Err("explore output must contain `fact`, `abandon`, or `retract`".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_fenced_and_prose_wrapped_output() {
        let raw = "Here is my result:\n```json\n{\"fact\": {\"description\": \"found\"}}\n```\n";
        let value = extract_json(raw).expect("json");
        assert!(value.get("fact").is_some());
        assert!(extract_json("no json at all").is_err());
    }

    #[test]
    fn extract_json_ignores_flag_braces_and_prefers_contract_object() {
        let raw = r#"The flag may look like FLAG{not_json}; final result:
```json
{"fact": {"description": "found", "evidence": ["FLAG{literal}"]}}
```
"#;
        let value = extract_json(raw).expect("json after flag braces");
        assert_eq!(value["fact"]["description"], "found");

        let nested = r#"log {"inner": 1} then {"fact": {"description": "ok"}}"#;
        let value = extract_json(nested).expect("outer contract object");
        assert!(value.get("fact").is_some());
    }

    #[test]
    fn parses_each_contract_shape() {
        assert_eq!(
            parse_bootstrap(r#"{"noop": true}"#).expect("noop"),
            BootstrapOutcome::Noop
        );
        let bootstrap = parse_bootstrap(
            r#"{"fact": {"description": "port 80 open", "evidence": ["curl -I"]}}"#,
        )
        .expect("fact");
        assert!(matches!(bootstrap, BootstrapOutcome::Fact(_)));

        let reason =
            parse_reason(r#"{"intents": [{"from": ["f1"], "description": "probe web server"}]}"#)
                .expect("reason");
        match reason {
            ReasonOutcome::Intents { retract, intents } => {
                assert_eq!(retract.len(), 0);
                assert_eq!(intents.len(), 1);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let explore = parse_explore(r#"{"abandon": true, "reason": "dead end"}"#).expect("explore");
        assert_eq!(
            explore,
            ExploreOutcome::Abandon {
                reason: "dead end".into(),
                retract: Vec::new(),
            }
        );
        assert!(parse_reason(r#"{"complete": {"from": [], "description": "x"}}"#).is_err());
    }

    #[test]
    fn parses_retract_in_reason_and_explore() {
        let reason = parse_reason(
            r#"{"retract": [{"id": "f2", "reason": "false positive"}], "intents": [{"from": ["f1"], "description": "try ssh"}]}"#,
        )
        .expect("reason with retract");
        match reason {
            ReasonOutcome::Intents { retract, intents } => {
                assert_eq!(retract.len(), 1);
                assert_eq!(retract[0].id, "f2");
                assert_eq!(intents.len(), 1);
            }
            other => panic!("unexpected: {other:?}"),
        }

        let retract_only = parse_reason(r#"{"retract": [{"id": "f3", "reason": "stale"}]}"#)
            .expect("retract only");
        assert!(matches!(retract_only, ReasonOutcome::Retract(items) if items.len() == 1));

        let explore = parse_explore(
            r#"{"abandon": true, "reason": "404", "retract": [{"id": "f2", "reason": "endpoint missing"}]}"#,
        )
        .expect("explore abandon with retract");
        match explore {
            ExploreOutcome::Abandon { reason, retract } => {
                assert_eq!(reason, "404");
                assert_eq!(retract.len(), 1);
                assert_eq!(retract[0].id, "f2");
            }
            ExploreOutcome::Fact { .. } => {
                panic!("unexpected: parsed a Fact from an abandon input")
            }
        }
    }

    #[test]
    fn rejects_fact_without_evidence() {
        assert!(parse_explore(r#"{"fact": {"description": "port 80 open"}}"#).is_err());
        assert!(
            parse_explore(r#"{"fact": {"description": "port 80 open", "evidence": []}}"#).is_err()
        );
        assert!(
            parse_explore(r#"{"fact": {"description": "port 80 open", "evidence": ["   "]}}"#)
                .is_err()
        );
        assert!(parse_bootstrap(r#"{"fact": {"description": "port 80 open"}}"#).is_err());
    }
}
