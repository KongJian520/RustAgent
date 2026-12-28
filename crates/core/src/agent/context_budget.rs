//! Pre-send context budget estimation, turn/tool-group trimming, and sequence validation.
//!
//! This module controls how much historical conversation is included in a single
//! [`ModelRequest`] without mutating durable session history. It is intentionally
//! distinct from provider-reported [`TokenUsage`](crate::model::TokenUsage):
//! estimates here are conservative pre-flight bounds used solely for trimming.
//!
//! # Scope note on multimodal content
//!
//! [`ContentPart`] currently covers text, reasoning, tool calls, and tool results.
//! If image or binary attachment variants are added later, [`estimate_content_part_tokens`]
//! must assign a dedicated fixed/tiled token estimate rather than scaling raw bytes.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use crate::agent::AgentError;
use crate::model::{ContentPart, Message, ModelOptions, ModelRef, ModelRequest, Role};
use crate::tool::ToolSpec;

/// Default maximum output tokens reserved when neither request options nor
/// model metadata specify an explicit output limit.
pub const DEFAULT_MAX_OUTPUT_RESERVE: u64 = 8_192;

/// Minimum safety margin (in tokens) reserved for estimator inaccuracy on
/// small context windows.
pub const MIN_SAFETY_MARGIN_TOKENS: u64 = 512;

/// Default target utilization percentage (of `history_budget`) when trimming is
/// triggered, providing hysteresis so consecutive tool steps keep a stable
/// prompt-cache prefix instead of trimming one turn on every step.
pub const DEFAULT_TRIM_TARGET_PERCENT: u8 = 75;

const PER_MESSAGE_OVERHEAD_TOKENS: u64 = 6;
const TOOL_CALL_OVERHEAD_TOKENS: u64 = 16;
const TOOL_RESULT_OVERHEAD_TOKENS: u64 = 12;
const TOOL_SPEC_OVERHEAD_TOKENS: u64 = 24;
const CALIBRATION_EMA_ALPHA: f64 = 0.3;
const MAX_CALIBRATION_FACTOR: f64 = 4.0;

/// Budget configuration for a single model's context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    /// Total model context window in tokens.
    pub context_window: u64,
    /// Model-configured maximum output tokens, if known.
    pub max_output_tokens: Option<u64>,
    /// Target utilization percentage (`1..=100`) to trim down to when history
    /// exceeds the available input budget.
    pub trim_target_percent: u8,
}

impl ContextBudget {
    /// Creates a context budget using the default hysteresis target (`75%`).
    #[must_use]
    pub const fn new(context_window: u64, max_output_tokens: Option<u64>) -> Self {
        Self {
            context_window,
            max_output_tokens,
            trim_target_percent: DEFAULT_TRIM_TARGET_PERCENT,
        }
    }

    /// Overrides the trim target utilization percentage (clamped to `1..=100`).
    #[must_use]
    pub const fn with_trim_target_percent(mut self, percent: u8) -> Self {
        self.trim_target_percent = if percent == 0 {
            1
        } else if percent > 100 {
            100
        } else {
            percent
        };
        self
    }
}

/// Identifies which portion of a request caused a context budget failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetExceededScope {
    /// System prompt, system messages, and tool schemas alone exceed the usable input budget.
    FixedOverhead,
    /// Fixed overhead plus the protected current turn exceed the usable input budget.
    CurrentTurn,
}

impl fmt::Display for BudgetExceededScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FixedOverhead => f.write_str("fixed_overhead"),
            Self::CurrentTurn => f.write_str("current_turn"),
        }
    }
}

/// Structural invariant violation detected in a conversation message sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceViolation {
    /// The first non-system message is not a genuine user turn start.
    LeadingNonUserMessage {
        /// Role of the invalid leading message.
        role: Role,
    },
    /// A tool result appeared without a matching preceding assistant tool call.
    UnexpectedToolResult {
        /// Call identifier of the orphaned or mismatched tool result.
        call_id: String,
    },
    /// An assistant message issued tool calls whose results were not all present.
    MissingToolResults {
        /// Unsatisfied tool call identifiers.
        call_ids: Vec<String>,
    },
    /// A non-tool-result message interrupted an open tool-call group.
    UnexpectedMessageInToolGroup {
        /// Tool call identifiers still awaiting results.
        expected_call_ids: Vec<String>,
    },
}

impl fmt::Display for SequenceViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeadingNonUserMessage { role } => {
                write!(
                    f,
                    "first non-system message must be a user turn, found {role:?}"
                )
            }
            Self::UnexpectedToolResult { call_id } => {
                write!(
                    f,
                    "unexpected or orphaned tool result for call_id `{call_id}`"
                )
            }
            Self::MissingToolResults { call_ids } => {
                write!(
                    f,
                    "missing tool results for call_ids: {}",
                    call_ids.join(", ")
                )
            }
            Self::UnexpectedMessageInToolGroup { expected_call_ids } => {
                write!(
                    f,
                    "non-tool message interrupted pending tool calls: {}",
                    expected_call_ids.join(", ")
                )
            }
        }
    }
}

/// Summary produced by [`trim_messages_for_budget`] and [`prepare_model_request`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrimOutcome {
    /// Raw (uncalibrated) estimated input tokens for the resulting request.
    pub raw_estimated_input_tokens: u64,
    /// Calibrated estimated input tokens for the resulting request.
    pub estimated_input_tokens: u64,
    /// Usable input budget after output reserve and safety margin (`0` when unconfigured).
    pub usable_input_budget: u64,
    /// Remaining budget available for conversation messages (`0` when unconfigured).
    pub history_budget: u64,
    /// Number of older turns dropped.
    pub dropped_turns: usize,
    /// Number of individual messages dropped (including any malformed leading prefix).
    pub dropped_messages: usize,
    /// Whether any messages were dropped or rewritten.
    pub trimmed: bool,
}

/// Per-model closed-loop calibrator comparing pre-flight estimates against
/// provider-reported prompt token counts.
///
/// Maintained ratios are clamped to `[1.0, 4.0]` so calibration never makes the
/// pre-flight estimator *less* conservative than the baseline heuristic.
#[derive(Debug, Default)]
pub struct TokenCalibrator {
    ratios: Mutex<HashMap<ModelRef, f64>>,
}

impl TokenCalibrator {
    /// Creates an empty calibrator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current calibration multiplier (`>= 1.0`) for `model`.
    #[must_use]
    pub fn factor_for(&self, model: &ModelRef) -> f64 {
        let guard = self
            .ratios
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(model).copied().unwrap_or(1.0)
    }

    /// Updates the calibration multiplier for `model` from one real model call.
    pub fn record(&self, model: &ModelRef, raw_estimated_tokens: u64, actual_prompt_tokens: u64) {
        if raw_estimated_tokens == 0 || actual_prompt_tokens == 0 {
            return;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "token counts fit comfortably within f64 mantissa precision for ratio estimation"
        )]
        let observed = (actual_prompt_tokens as f64) / (raw_estimated_tokens as f64);
        if !observed.is_finite() {
            return;
        }
        let mut guard = self
            .ratios
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = guard.get(model).copied().unwrap_or(1.0);
        let updated = (CALIBRATION_EMA_ALPHA * observed + (1.0 - CALIBRATION_EMA_ALPHA) * previous)
            .clamp(1.0, MAX_CALIBRATION_FACTOR);
        guard.insert(model.clone(), updated);
    }
}

/// Returns `true` when `message` carries tool results (either via `Role::Tool`
/// or Anthropic-style `Role::User` messages containing `ContentPart::ToolResult`).
#[must_use]
pub fn is_tool_result_message(message: &Message) -> bool {
    message.role == Role::Tool
        || message
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::ToolResult { .. }))
}

/// Returns `true` when `message` starts a genuine user turn (not a tool result).
#[must_use]
pub fn is_user_turn_start(message: &Message) -> bool {
    message.role == Role::User && !is_tool_result_message(message)
}

/// Validates structural invariants required for a safe provider request:
///
/// 1. The first non-system message (if any) must be a genuine user turn start.
/// 2. Every assistant `ToolCall` must be immediately followed by matching
///    `ToolResult` message(s) covering all issued `call_id`s.
/// 3. No orphaned `Tool` / `ToolResult` message may appear outside a matching
///    tool-call group.
///
/// # Errors
///
/// Returns [`SequenceViolation`] describing the first structural defect found.
pub fn validate_sequence(messages: &[Message]) -> Result<(), SequenceViolation> {
    let mut saw_non_system = false;
    let mut pending_call_ids: Vec<&str> = Vec::new();

    for message in messages {
        if message.role == Role::System {
            continue;
        }
        if !saw_non_system {
            saw_non_system = true;
            if !is_user_turn_start(message) {
                return Err(SequenceViolation::LeadingNonUserMessage { role: message.role });
            }
        }

        if !pending_call_ids.is_empty() {
            if !is_tool_result_message(message) {
                return Err(SequenceViolation::UnexpectedMessageInToolGroup {
                    expected_call_ids: pending_call_ids.into_iter().map(str::to_owned).collect(),
                });
            }
            consume_tool_results(message, &mut pending_call_ids)?;
            continue;
        }

        if is_tool_result_message(message) {
            let call_id = message
                .parts
                .iter()
                .find_map(|part| match part {
                    ContentPart::ToolResult { call_id, .. } => Some(call_id.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "<missing>".to_owned());
            return Err(SequenceViolation::UnexpectedToolResult { call_id });
        }

        if message.role == Role::Assistant {
            for part in &message.parts {
                if let ContentPart::ToolCall(call) = part {
                    pending_call_ids.push(call.call_id.as_str());
                }
            }
        }
    }

    if !pending_call_ids.is_empty() {
        return Err(SequenceViolation::MissingToolResults {
            call_ids: pending_call_ids.into_iter().map(str::to_owned).collect(),
        });
    }

    Ok(())
}

fn consume_tool_results(
    message: &Message,
    pending_call_ids: &mut Vec<&str>,
) -> Result<(), SequenceViolation> {
    let mut matched_any = false;
    for part in &message.parts {
        if let ContentPart::ToolResult { call_id, .. } = part {
            matched_any = true;
            if let Some(pos) = pending_call_ids
                .iter()
                .position(|id| *id == call_id.as_str())
            {
                pending_call_ids.remove(pos);
            } else {
                return Err(SequenceViolation::UnexpectedToolResult {
                    call_id: call_id.clone(),
                });
            }
        }
    }
    if !matched_any {
        return Err(SequenceViolation::UnexpectedToolResult {
            call_id: "<empty>".to_owned(),
        });
    }
    Ok(())
}

/// Validates one turn slice (guaranteed non-empty, starting at a user turn).
fn validate_turn_slice(turn: &[&Message]) -> Result<(), SequenceViolation> {
    let mut pending_call_ids: Vec<&str> = Vec::new();
    for (idx, message) in turn.iter().enumerate() {
        if idx == 0 && !is_user_turn_start(message) {
            return Err(SequenceViolation::LeadingNonUserMessage { role: message.role });
        }
        if !pending_call_ids.is_empty() {
            if !is_tool_result_message(message) {
                return Err(SequenceViolation::UnexpectedMessageInToolGroup {
                    expected_call_ids: pending_call_ids.into_iter().map(str::to_owned).collect(),
                });
            }
            consume_tool_results(message, &mut pending_call_ids)?;
            continue;
        }
        if is_tool_result_message(message) {
            let call_id = message
                .parts
                .iter()
                .find_map(|part| match part {
                    ContentPart::ToolResult { call_id, .. } => Some(call_id.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "<missing>".to_owned());
            return Err(SequenceViolation::UnexpectedToolResult { call_id });
        }
        if message.role == Role::Assistant {
            for part in &message.parts {
                if let ContentPart::ToolCall(call) = part {
                    pending_call_ids.push(call.call_id.as_str());
                }
            }
        }
    }
    if !pending_call_ids.is_empty() {
        return Err(SequenceViolation::MissingToolResults {
            call_ids: pending_call_ids.into_iter().map(str::to_owned).collect(),
        });
    }
    Ok(())
}

/// Conservatively estimates tokens for a UTF-8 string.
///
/// ASCII characters are estimated at `ceil(len / 4)` tokens; non-ASCII
/// characters (such as CJK) are estimated at `1` token per scalar value (plus
/// conservative rounding) so multilingual prompts are not systematically
/// underestimated.
#[must_use]
pub fn estimate_text_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let mut ascii_bytes: u64 = 0;
    let mut non_ascii_chars: u64 = 0;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii_bytes = ascii_bytes.saturating_add(1);
        } else {
            non_ascii_chars = non_ascii_chars.saturating_add(1);
        }
    }
    let ascii_tokens = ascii_bytes.div_ceil(4);
    ascii_tokens.saturating_add(non_ascii_chars)
}

/// Estimates tokens for a single [`ContentPart`], aligned with what
/// `genai_bridge` transmits on the wire (including `Reasoning` blocks).
#[must_use]
pub fn estimate_content_part_tokens(part: &ContentPart) -> u64 {
    match part {
        ContentPart::Text(text) | ContentPart::Reasoning(text) => estimate_text_tokens(text),
        ContentPart::ToolCall(call) => {
            let args_text = serde_json::to_string(&call.arguments).unwrap_or_default();
            TOOL_CALL_OVERHEAD_TOKENS
                .saturating_add(estimate_text_tokens(&call.call_id))
                .saturating_add(estimate_text_tokens(&call.name))
                .saturating_add(estimate_text_tokens(&args_text))
        }
        ContentPart::ToolResult {
            call_id,
            name,
            content,
            ..
        } => TOOL_RESULT_OVERHEAD_TOKENS
            .saturating_add(estimate_text_tokens(call_id))
            .saturating_add(estimate_text_tokens(name))
            .saturating_add(estimate_text_tokens(content)),
    }
}

/// Estimates tokens for a single [`Message`].
#[must_use]
pub fn estimate_message_tokens(message: &Message) -> u64 {
    let parts_tokens: u64 = message
        .parts
        .iter()
        .map(estimate_content_part_tokens)
        .fold(0, u64::saturating_add);
    PER_MESSAGE_OVERHEAD_TOKENS.saturating_add(parts_tokens)
}

/// Estimates tokens for a single [`ToolSpec`].
#[must_use]
pub fn estimate_tool_spec_tokens(tool: &ToolSpec) -> u64 {
    let schema_text = serde_json::to_string(&tool.schema).unwrap_or_default();
    TOOL_SPEC_OVERHEAD_TOKENS
        .saturating_add(estimate_text_tokens(&tool.name))
        .saturating_add(estimate_text_tokens(&tool.description))
        .saturating_add(estimate_text_tokens(&schema_text))
}

fn estimate_fixed_overhead_raw(
    system: Option<&str>,
    system_messages: &[&Message],
    tools: &[ToolSpec],
) -> u64 {
    let mut total: u64 = 0;
    if let Some(prompt) = system
        && !prompt.is_empty()
    {
        total = total
            .saturating_add(PER_MESSAGE_OVERHEAD_TOKENS)
            .saturating_add(estimate_text_tokens(prompt));
    }
    for msg in system_messages {
        total = total.saturating_add(estimate_message_tokens(msg));
    }
    for tool in tools {
        total = total.saturating_add(estimate_tool_spec_tokens(tool));
    }
    total
}

fn apply_calibration(raw_tokens: u64, calibration_factor: f64) -> u64 {
    let factor = if calibration_factor.is_finite() {
        calibration_factor.clamp(1.0, MAX_CALIBRATION_FACTOR)
    } else {
        1.0
    };
    if (factor - 1.0).abs() <= f64::EPSILON {
        return raw_tokens;
    }
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "calibrated token count is positive and bounded by 4x u64 token count"
    )]
    let scaled = (raw_tokens as f64 * factor).ceil() as u64;
    scaled.max(raw_tokens)
}

/// Computes the usable input token budget for a single model call.
#[must_use]
pub fn compute_usable_input_budget(budget: &ContextBudget, options: &ModelOptions) -> u64 {
    let raw_output_reserve = options
        .max_tokens
        .map(u64::from)
        .or(budget.max_output_tokens)
        .unwrap_or_else(|| (budget.context_window / 4).min(DEFAULT_MAX_OUTPUT_RESERVE));
    // Never allow output reserve to consume more than half of the context window.
    let reserved_output = raw_output_reserve.min(budget.context_window / 2);
    let safety_margin = (budget.context_window / 20).max(MIN_SAFETY_MARGIN_TOKENS);
    budget
        .context_window
        .saturating_sub(reserved_output)
        .saturating_sub(safety_margin)
}

/// Trims older historical turns from `messages` so the request fits within
/// `budget` while preserving:
///
/// - all `Role::System` messages (counted as fixed overhead),
/// - the entire protected current turn (including any active tool-call / reasoning chain),
/// - atomic turn and tool-call/tool-result grouping, and
/// - structural sequence validity verified by [`validate_sequence`].
///
/// When `budget` is `None`, returns `Cow::Borrowed(messages)` untouched.
///
/// # Errors
///
/// Returns [`AgentError::ContextBudgetExceeded`] when fixed overhead or the
/// protected current turn cannot fit in the usable input budget, or
/// [`AgentError::InvalidMessageSequence`] when the protected current turn
/// itself violates structural invariants.
pub fn trim_messages_for_budget<'a>(
    messages: &'a [Message],
    system: Option<&str>,
    tools: &[ToolSpec],
    options: &ModelOptions,
    budget: Option<&ContextBudget>,
    calibration_factor: f64,
) -> Result<(Cow<'a, [Message]>, TrimOutcome), AgentError> {
    let Some(budget) = budget else {
        let raw_total = compute_raw_request_tokens(system, messages, tools);
        return Ok((
            Cow::Borrowed(messages),
            TrimOutcome {
                raw_estimated_input_tokens: raw_total,
                estimated_input_tokens: apply_calibration(raw_total, calibration_factor),
                ..TrimOutcome::default()
            },
        ));
    };

    let usable_input_budget = compute_usable_input_budget(budget, options);
    let system_messages: Vec<&Message> = messages
        .iter()
        .filter(|message| message.role == Role::System)
        .collect();
    let non_system: Vec<&Message> = messages
        .iter()
        .filter(|message| message.role != Role::System)
        .collect();

    let fixed_overhead_raw = estimate_fixed_overhead_raw(system, &system_messages, tools);
    let fixed_overhead = apply_calibration(fixed_overhead_raw, calibration_factor);
    if fixed_overhead > usable_input_budget {
        return Err(AgentError::ContextBudgetExceeded {
            scope: BudgetExceededScope::FixedOverhead,
            estimated_tokens: fixed_overhead,
            budget_tokens: usable_input_budget,
            dropped_turns: 0,
        });
    }
    let history_budget = usable_input_budget.saturating_sub(fixed_overhead);

    if non_system.is_empty() {
        return Ok((
            Cow::Borrowed(messages),
            TrimOutcome {
                raw_estimated_input_tokens: fixed_overhead_raw,
                estimated_input_tokens: fixed_overhead,
                usable_input_budget,
                history_budget,
                ..TrimOutcome::default()
            },
        ));
    }

    trim_non_system_turns(
        messages,
        &system_messages,
        non_system,
        budget,
        fixed_overhead_raw,
        fixed_overhead,
        usable_input_budget,
        history_budget,
        calibration_factor,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper separating fixed-overhead accounting from turn-suffix trimming"
)]
fn trim_non_system_turns<'a>(
    messages: &'a [Message],
    system_messages: &[&Message],
    non_system: Vec<&Message>,
    budget: &ContextBudget,
    fixed_overhead_raw: u64,
    fixed_overhead: u64,
    usable_input_budget: u64,
    history_budget: u64,
    calibration_factor: f64,
) -> Result<(Cow<'a, [Message]>, TrimOutcome), AgentError> {
    let (leading_malformed_count, turns) = segment_turns(non_system);
    if turns.is_empty() {
        let violation =
            validate_sequence(messages)
                .err()
                .unwrap_or(SequenceViolation::LeadingNonUserMessage {
                    role: messages[0].role,
                });
        return Err(AgentError::InvalidMessageSequence(violation.to_string()));
    }

    let last_turn_idx = turns.len() - 1;
    if let Err(violation) = validate_turn_slice(&turns[last_turn_idx]) {
        return Err(AgentError::InvalidMessageSequence(violation.to_string()));
    }

    let min_valid_turn_idx = first_valid_suffix_index(&turns[..last_turn_idx]);
    let turn_raw_tokens: Vec<u64> = turns
        .iter()
        .map(|turn| estimate_turn_tokens(turn))
        .collect();
    let valid_history_raw: u64 = turn_raw_tokens[min_valid_turn_idx..]
        .iter()
        .copied()
        .fold(0, u64::saturating_add);
    let total_valid_raw = fixed_overhead_raw.saturating_add(valid_history_raw);
    let total_valid_calibrated = apply_calibration(total_valid_raw, calibration_factor);

    if leading_malformed_count == 0
        && min_valid_turn_idx == 0
        && total_valid_calibrated <= usable_input_budget
    {
        return Ok((
            Cow::Borrowed(messages),
            TrimOutcome {
                raw_estimated_input_tokens: total_valid_raw,
                estimated_input_tokens: total_valid_calibrated,
                usable_input_budget,
                history_budget,
                dropped_turns: 0,
                dropped_messages: 0,
                trimmed: false,
            },
        ));
    }

    let target_percent = u64::from(budget.trim_target_percent.clamp(1, 100));
    let target_total_budget =
        fixed_overhead.saturating_add(history_budget.saturating_mul(target_percent) / 100);
    let (keep_from, remaining_history_raw, remaining_total_calibrated) = select_turn_suffix(
        &turn_raw_tokens,
        min_valid_turn_idx,
        last_turn_idx,
        fixed_overhead_raw,
        valid_history_raw,
        total_valid_calibrated,
        usable_input_budget,
        target_total_budget,
        calibration_factor,
    );

    if remaining_total_calibrated > usable_input_budget {
        return Err(AgentError::ContextBudgetExceeded {
            scope: BudgetExceededScope::CurrentTurn,
            estimated_tokens: remaining_total_calibrated,
            budget_tokens: usable_input_budget,
            dropped_turns: keep_from,
        });
    }

    let dropped_turn_messages: usize = turns[..keep_from].iter().map(Vec::len).sum();
    let dropped_messages = leading_malformed_count.saturating_add(dropped_turn_messages);
    let kept = build_and_validate_kept_messages(system_messages, &turns[keep_from..])?;

    let final_raw = fixed_overhead_raw.saturating_add(remaining_history_raw);
    Ok((
        Cow::Owned(kept),
        TrimOutcome {
            raw_estimated_input_tokens: final_raw,
            estimated_input_tokens: remaining_total_calibrated,
            usable_input_budget,
            history_budget,
            dropped_turns: keep_from,
            dropped_messages,
            trimmed: dropped_messages > 0,
        },
    ))
}

fn segment_turns<'a>(non_system: Vec<&'a Message>) -> (usize, Vec<Vec<&'a Message>>) {
    let mut leading_malformed_count: usize = 0;
    let mut turns: Vec<Vec<&'a Message>> = Vec::new();
    for message in non_system {
        if is_user_turn_start(message) {
            turns.push(vec![message]);
        } else if let Some(current) = turns.last_mut() {
            current.push(message);
        } else {
            leading_malformed_count = leading_malformed_count.saturating_add(1);
        }
    }
    (leading_malformed_count, turns)
}

fn first_valid_suffix_index(historical_turns: &[Vec<&Message>]) -> usize {
    let mut min_valid_turn_idx: usize = 0;
    for (idx, turn) in historical_turns.iter().enumerate() {
        if validate_turn_slice(turn).is_err() {
            min_valid_turn_idx = idx + 1;
        }
    }
    min_valid_turn_idx
}

fn estimate_turn_tokens(turn: &[&Message]) -> u64 {
    turn.iter()
        .map(|msg| estimate_message_tokens(msg))
        .fold(0, u64::saturating_add)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal hysteresis suffix helper keeps trim_messages_for_budget concise"
)]
fn select_turn_suffix(
    turn_raw_tokens: &[u64],
    min_valid_turn_idx: usize,
    last_turn_idx: usize,
    fixed_overhead_raw: u64,
    valid_history_raw: u64,
    total_valid_calibrated: u64,
    usable_input_budget: u64,
    target_total_budget: u64,
    calibration_factor: f64,
) -> (usize, u64, u64) {
    let mut keep_from = min_valid_turn_idx;
    let mut remaining_history_raw = valid_history_raw;
    let mut remaining_total_calibrated = total_valid_calibrated;

    if remaining_total_calibrated > usable_input_budget {
        while keep_from < last_turn_idx && remaining_total_calibrated > target_total_budget {
            remaining_history_raw =
                remaining_history_raw.saturating_sub(turn_raw_tokens[keep_from]);
            keep_from += 1;
            remaining_total_calibrated = apply_calibration(
                fixed_overhead_raw.saturating_add(remaining_history_raw),
                calibration_factor,
            );
        }
    }
    (keep_from, remaining_history_raw, remaining_total_calibrated)
}

fn build_and_validate_kept_messages(
    system_messages: &[&Message],
    kept_turns: &[Vec<&Message>],
) -> Result<Vec<Message>, AgentError> {
    let mut kept =
        Vec::with_capacity(system_messages.len() + kept_turns.iter().map(Vec::len).sum::<usize>());
    for sys in system_messages {
        kept.push((*sys).clone());
    }
    for turn in kept_turns {
        for msg in turn {
            kept.push((*msg).clone());
        }
    }
    if let Err(violation) = validate_sequence(&kept) {
        return Err(AgentError::InvalidMessageSequence(violation.to_string()));
    }
    Ok(kept)
}

/// Shared request-preparation entry point used before invoking [`ChatModel::stream`](crate::model::ChatModel::stream).
///
/// Centralizing budget trimming here ensures `ReActExecutor` and any future
/// model-calling path (such as compaction or title generation) enforce the
/// exact same invariants.
///
/// # Errors
///
/// Propagates [`AgentError`] from [`trim_messages_for_budget`].
pub fn prepare_model_request(
    request: &ModelRequest,
    budget: Option<&ContextBudget>,
    calibration_factor: f64,
) -> Result<(ModelRequest, TrimOutcome), AgentError> {
    let (messages, outcome) = trim_messages_for_budget(
        &request.messages,
        request.system.as_deref(),
        &request.tools,
        &request.options,
        budget,
        calibration_factor,
    )?;

    let prepared = ModelRequest {
        model: request.model.clone(),
        system: request.system.clone(),
        messages: messages.into_owned(),
        tools: request.tools.clone(),
        options: request.options.clone(),
    };
    Ok((prepared, outcome))
}

fn compute_raw_request_tokens(
    system: Option<&str>,
    messages: &[Message],
    tools: &[ToolSpec],
) -> u64 {
    let mut total: u64 = 0;
    if let Some(prompt) = system
        && !prompt.is_empty()
    {
        total = total
            .saturating_add(PER_MESSAGE_OVERHEAD_TOKENS)
            .saturating_add(estimate_text_tokens(prompt));
    }
    for msg in messages {
        total = total.saturating_add(estimate_message_tokens(msg));
    }
    for tool in tools {
        total = total.saturating_add(estimate_tool_spec_tokens(tool));
    }
    total
}
