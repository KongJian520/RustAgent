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
}

/// Validated exploration direction proposed by a reason task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentDraft {
    /// Source fact identifiers (must exist on the board).
    pub from: Vec<String>,
    /// What to explore.
    pub description: String,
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
    /// New directions to explore.
    Intents(Vec<IntentDraft>),
    /// No new direction needed.
    Noop,
}

/// Outcome of an `explore` task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExploreOutcome {
    /// The intent produced a confirmed finding.
    Fact(FactDraft),
    /// The direction was exhausted without a usable result.
    Abandon {
        /// Why the worker gave up.
        reason: String,
    },
}

/// Extracts the first `{` through the last `}` and parses it as JSON, tolerating markdown
/// fences or short prose around the object.
///
/// # Errors
///
/// Returns a message when no JSON object can be found or parsed.
pub fn extract_json(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    let start = trimmed
        .find('{')
        .ok_or_else(|| "worker output contained no JSON object".to_owned())?;
    let end = trimmed
        .rfind('}')
        .ok_or_else(|| "worker output contained no complete JSON object".to_owned())?;
    if end < start {
        return Err("worker output contained a malformed JSON region".into());
    }
    serde_json::from_str::<Value>(&trimmed[start..=end])
        .map_err(|err| format!("worker output was not valid JSON: {err}"))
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
    Ok(FactDraft {
        description: required_string(value, "description")?,
        evidence: optional_string_array(value, "evidence")?,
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
    Ok(IntentDraft {
        from,
        description: required_string(value, "description")?,
    })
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
    if let Some(complete) = value.get("complete") {
        if complete.is_null() {
            return Err("`complete` must be an object".into());
        }
        return Ok(ReasonOutcome::Complete(parse_completion(complete)?));
    }
    if let Some(intents) = value.get("intents") {
        if intents.is_null() {
            return Ok(ReasonOutcome::Noop);
        }
        let array = intents
            .as_array()
            .ok_or_else(|| "`intents` must be an array".to_owned())?;
        if array.is_empty() {
            return Ok(ReasonOutcome::Noop);
        }
        let mut drafts = Vec::with_capacity(array.len());
        for item in array {
            drafts.push(parse_intent(item)?);
        }
        return Ok(ReasonOutcome::Intents(drafts));
    }
    if value.get("noop").and_then(Value::as_bool) == Some(true)
        || value.as_object().is_some_and(serde_json::Map::is_empty)
    {
        return Ok(ReasonOutcome::Noop);
    }
    Err("reason output must contain `complete`, `intents`, or be an empty object".into())
}

/// Parses the output of an `explore` task.
///
/// # Errors
///
/// Returns a message when the output is not one of the documented shapes.
pub fn parse_explore(raw: &str) -> Result<ExploreOutcome, String> {
    let value = extract_json(raw)?;
    if let Some(fact) = value.get("fact") {
        if fact.is_null() {
            return Err("`fact` must be an object".into());
        }
        return Ok(ExploreOutcome::Fact(parse_fact(fact)?));
    }
    if value.get("abandon").and_then(Value::as_bool) == Some(true) {
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .map_or_else(|| "abandoned by worker".to_owned(), str::to_owned);
        return Ok(ExploreOutcome::Abandon { reason });
    }
    if value.as_object().is_some_and(serde_json::Map::is_empty) {
        return Ok(ExploreOutcome::Abandon {
            reason: "worker returned an empty result".into(),
        });
    }
    Err("explore output must contain `fact` or `abandon`".into())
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
            ReasonOutcome::Intents(items) => assert_eq!(items.len(), 1),
            other => panic!("unexpected: {other:?}"),
        }

        let explore = parse_explore(r#"{"abandon": true, "reason": "dead end"}"#).expect("explore");
        assert_eq!(
            explore,
            ExploreOutcome::Abandon {
                reason: "dead end".into()
            }
        );
        assert!(parse_reason(r#"{"complete": {"from": [], "description": "x"}}"#).is_err());
    }
}
