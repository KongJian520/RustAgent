//! Conversation compaction planning and summary request construction.
//!
//! Compaction is a durable, model-assisted alternative to the per-request context
//! trimming in [`crate::agent`]: instead of dropping old turns from a single
//! request, an older prefix of the conversation is replaced by a persisted
//! natural-language summary. Planning and request construction are pure; the
//! session runtime stays in charge of persistence, scheduling, and invoking the
//! [`ConversationCompactor`].
//!
//! The lifecycle is:
//!
//! 1. [`choose_compaction_cutoff`] picks a turn-aligned cut point so the newly
//!    summarized prefix never splits a user turn or a tool-call group.
//! 2. [`build_compaction_request`] builds the summarization request for the
//!    newly covered messages, optionally folding in a previous summary, and
//!    requests a JSON object `{ "summary": string }` via structured output.
//! 3. [`build_effective_messages`] produces the message list for later model
//!    calls: one system summary message followed by the remaining verbatim turns.
//! 4. [`estimate_messages_tokens`] helps callers decide when compaction is due.

use async_trait::async_trait;

use crate::AgentError;
use crate::agent::{estimate_message_tokens, is_user_turn_start};
use crate::model::{
    ContentPart, JsonSpec, Message, ModelOptions, ModelRef, ModelRequest, ResponseFormat, Role,
};

mod compactor;

pub use compactor::ModelCompactor;

/// Label prefixed to the compacted summary carried by [`summary_message`].
pub const SUMMARY_PREFIX: &str =
    "Conversation summary of earlier turns (compacted context, not a new user request):";

/// Whether and when conversation compaction runs automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionConfig {
    /// Whether automatic compaction runs before a turn.
    pub enabled: bool,
    /// Estimated context utilization percentage (`1..=100`) that triggers
    /// automatic compaction.
    pub threshold_percent: u8,
    /// Number of recent user turns kept verbatim after compaction.
    pub keep_recent_turns: usize,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_percent: 85,
            keep_recent_turns: 2,
        }
    }
}

/// Summarizes conversation messages into a standalone summary for compaction.
#[async_trait]
pub trait ConversationCompactor: Send + Sync {
    /// Produces a summary of `messages`, merging `previous_summary` when supplied.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError`] when the summarization model call fails or yields
    /// no usable summary text.
    async fn compact(
        &self,
        model: ModelRef,
        previous_summary: Option<&str>,
        messages: &[Message],
        max_output_tokens: Option<u32>,
    ) -> Result<String, AgentError>;
}

/// Name of the JSON schema requested for structured compaction responses.
pub const COMPACTION_SUMMARY_SCHEMA_NAME: &str = "conversation_summary";

/// System prompt for the model call that produces a conversation summary.
///
/// It instructs the model to preserve user goals, decisions, file paths and
/// edits, tool outcomes, and open issues, to merge any previous summary into a
/// single standalone summary, never to invent facts, and to return the summary
/// as a JSON object with a single `summary` field.
pub const COMPACTION_SYSTEM_PROMPT: &str = concat!(
    "You are the conversation-compaction component of a coding agent harness. ",
    "Your job is to rewrite the earlier part of a conversation between a user and ",
    "an AI coding assistant as a compact, faithful summary that another model can ",
    "use to continue the work without seeing the original messages.\n",
    "\n",
    "Preserve the following whenever they appear in the transcript or the existing summary:\n",
    "- the user's goals, requirements, constraints, and explicit preferences;\n",
    "- decisions that were made and why, including alternatives that were rejected;\n",
    "- file and directory paths that were read, created, edited, or deleted, and what changed;\n",
    "- important tool calls and their outcomes, including test, build, lint, and command results;\n",
    "- errors, failures, and unresolved problems;\n",
    "- the current state of the work, completed steps, and open questions;\n",
    "- instructions or constraints that must keep applying after compaction.\n",
    "\n",
    "Writing rules:\n",
    "- Return a single JSON object with exactly one field, \"summary\", whose value is a string ",
    "containing the summary. Example: {\"summary\": \"...\"}\n",
    "- Write the summary value as concise plain text using short paragraphs and simple \"- \" ",
    "bullet points. Do not use code fences, tables, or markdown headings inside the summary.\n",
    "- Do not invent facts, paths, commands, results, or decisions that are not supported ",
    "by the transcript or the existing summary. If something is unknown or unverified, ",
    "say so explicitly.\n",
    "- When an existing summary is provided, merge it with the new transcript into one ",
    "updated, standalone summary. Do not merely append to it, and do not mention that ",
    "compaction happened unless it affects the work.\n",
    "- Summarize only. Do not answer the user's requests, do not call tools, and do not ",
    "address the user directly.\n",
    "- Return only the JSON object, with no code fences, preamble, or closing remarks.",
);

const PREVIOUS_SUMMARY_HEADER: &str = "Existing summary of the conversation so far \
(it covers turns that are not shown in the transcript below):";
const TRANSCRIPT_HEADER: &str = "Transcript of the earlier conversation messages to summarize:";
const NEW_SUMMARY_INSTRUCTION: &str = "Produce a standalone summary of the transcript above \
following the system instructions. Return only a JSON object with a \"summary\" field.";
const UPDATED_SUMMARY_INSTRUCTION: &str = "Merge the existing summary above with the transcript \
into one updated, standalone summary following the system instructions. \
Return only a JSON object with a \"summary\" field.";
const EMPTY_TRANSCRIPT_PLACEHOLDER: &str =
    "(no conversation messages were provided for summarization)";

/// Chooses a turn-aligned cut point for summarizing an older prefix of `messages`.
///
/// `existing_compacted_messages` is the length of the prefix already covered by
/// the previous summary (or `0` when nothing has been compacted yet). Only
/// genuine user turns (`is_user_turn_start`) at indices `>=
/// existing_compacted_messages` count as turn starts, so tool-result messages
/// and malformed leading non-user messages never create a false boundary.
///
/// Returns `Some(cutoff)` where `messages[..cutoff]` is the prefix that should
/// be covered by the summary and `messages[cutoff..]` remains verbatim:
///
/// - `cutoff` always points at a user turn start, so the suffix is internally
///   turn-aligned and never cuts through a tool-call group;
/// - `existing_compacted_messages < cutoff < messages.len()`, meaning at least
///   one previously uncompacted turn is folded into the summary and at least one
///   turn stays verbatim;
/// - the last `keep_recent_turns.max(1)` user turns after
///   `existing_compacted_messages` are kept verbatim.
///
/// Returns `None` when `existing_compacted_messages > messages.len()`, when
/// there are no new turn starts at or after the existing cutoff, or when the
/// number of new user turns is not greater than the number of kept turns (so
/// summarizing would not shrink the conversation).
///
/// `keep_recent_turns` is treated as `1` when `0` is supplied: compaction never
/// summarizes the whole conversation, because at least one live user turn must
/// remain as the continuation anchor for the next model call.
#[must_use]
pub fn choose_compaction_cutoff(
    messages: &[Message],
    existing_compacted_messages: usize,
    keep_recent_turns: usize,
) -> Option<usize> {
    if existing_compacted_messages > messages.len() {
        return None;
    }
    let keep = keep_recent_turns.max(1);
    let turn_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .skip(existing_compacted_messages)
        .filter(|(_, message)| is_user_turn_start(message))
        .map(|(index, _)| index)
        .collect();
    if turn_starts.len() <= keep {
        return None;
    }
    let cutoff = turn_starts[turn_starts.len() - keep];
    (cutoff > existing_compacted_messages && cutoff < messages.len()).then_some(cutoff)
}

/// Builds the system message that carries a compacted summary of earlier turns.
///
/// The summary is trimmed of surrounding whitespace and prefixed with
/// [`SUMMARY_PREFIX`] so later model calls can tell it apart from a live user
/// instruction.
#[must_use]
pub fn summary_message(summary: &str) -> Message {
    Message {
        role: Role::System,
        parts: vec![ContentPart::Text(format!(
            "{SUMMARY_PREFIX}\n\n{}",
            summary.trim()
        ))],
        provider_meta: None,
        usage: None,
        turn_id: None,
    }
}

/// Builds the effective message list for a model call using persisted compaction state.
///
/// - When `compaction` holds a non-empty summary and `0 < compacted_messages <=
///   messages.len()`, returns one [`summary_message`] followed by the verbatim
///   suffix `messages[compacted_messages..]`. When the suffix starts at a user
///   turn (the boundary produced by [`choose_compaction_cutoff`]), the returned
///   sequence passes [`validate_sequence`](crate::agent::validate_sequence)
///   because system messages are ignored by structural validation.
/// - When `compaction` is `None` or blank, `compacted_messages == 0`, or
///   `compacted_messages > messages.len()`, returns a full clone of `messages`.
///
/// A `compacted_messages` equal to `messages.len()` is accepted: the result is
/// only the summary system message.
#[must_use]
pub fn build_effective_messages(
    messages: &[Message],
    compaction: Option<&str>,
    compacted_messages: usize,
) -> Vec<Message> {
    let summary = compaction.map(str::trim).filter(|text| !text.is_empty());
    match summary {
        Some(summary) if compacted_messages > 0 && compacted_messages <= messages.len() => {
            let mut effective = Vec::with_capacity(
                messages
                    .len()
                    .saturating_sub(compacted_messages)
                    .saturating_add(1),
            );
            effective.push(summary_message(summary));
            effective.extend_from_slice(&messages[compacted_messages..]);
            effective
        }
        _ => messages.to_vec(),
    }
}

/// Builds the model request that summarizes `messages_to_summarize`.
///
/// The request uses [`COMPACTION_SYSTEM_PROMPT`] as its system prompt and no
/// tools. Its messages are:
///
/// 1. when `previous_summary` is `Some` and non-blank, a user message carrying
///    the existing summary as context for an incremental update;
/// 2. a user message with a plain-text transcript of `messages_to_summarize`
///    (role, text, tool call name/arguments/`call_id`, tool result
///    name/status/content, and an `[image]` marker with the MIME type and
///    optional name) followed by instructions to produce the standalone
///    updated summary. Reasoning parts are omitted because they are verbose,
///    provider-internal, and not needed to preserve user-visible outcomes.
///    Image base64 payloads are omitted as well: a text-only summary request
///    cannot forward them to the model and they would only waste context.
///
/// An empty transcript is rendered as an explicit placeholder rather than
/// producing a malformed request. `max_output_tokens` is applied to
/// `options.max_tokens`.
///
/// The request asks for a JSON object `{ "summary": string }` through
/// `options.response_format`. Callers must still tolerate plain-text responses
/// from providers or models that ignore structured output.
#[must_use]
pub fn build_compaction_request(
    model: ModelRef,
    previous_summary: Option<&str>,
    messages_to_summarize: &[Message],
    max_output_tokens: Option<u32>,
) -> ModelRequest {
    let previous_summary = previous_summary
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let mut messages = Vec::with_capacity(usize::from(previous_summary.is_some()) + 1);
    if let Some(summary) = previous_summary {
        messages.push(Message::user(format!(
            "{PREVIOUS_SUMMARY_HEADER}\n\n{summary}"
        )));
    }
    let instruction = if previous_summary.is_some() {
        UPDATED_SUMMARY_INSTRUCTION
    } else {
        NEW_SUMMARY_INSTRUCTION
    };
    messages.push(Message::user(format!(
        "{TRANSCRIPT_HEADER}\n\n{}\n\n---\n{instruction}",
        TranscriptRenderer::render(messages_to_summarize)
    )));
    ModelRequest {
        model,
        system: Some(COMPACTION_SYSTEM_PROMPT.to_owned()),
        messages,
        tools: Vec::new(),
        options: ModelOptions {
            max_tokens: max_output_tokens,
            response_format: Some(ResponseFormat::JsonSpec(JsonSpec {
                name: COMPACTION_SUMMARY_SCHEMA_NAME.to_owned(),
                description: Some("A standalone summary of the compacted conversation.".to_owned()),
                schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "summary": {
                            "type": "string",
                            "description": "The standalone summary of the earlier conversation."
                        }
                    },
                    "required": ["summary"],
                    "additionalProperties": false
                }),
            })),
            ..ModelOptions::default()
        },
    }
}

/// Sums the conservative pre-flight token estimates for `messages`.
///
/// Uses [`estimate_message_tokens`] per message and saturating addition, so
/// malformed or extremely large histories cannot overflow.
#[must_use]
pub fn estimate_messages_tokens(messages: &[Message]) -> u64 {
    messages
        .iter()
        .map(estimate_message_tokens)
        .fold(0, u64::saturating_add)
}

struct TranscriptRenderer;

impl TranscriptRenderer {
    fn render(messages: &[Message]) -> String {
        if messages.is_empty() {
            return EMPTY_TRANSCRIPT_PLACEHOLDER.to_owned();
        }
        let rendered: Vec<String> = messages.iter().map(Self::render_message).collect();
        rendered.join("\n\n")
    }

    fn render_message(message: &Message) -> String {
        let role = message.role.as_str();
        let body: Vec<String> = message.parts.iter().filter_map(Self::render_part).collect();
        if body.is_empty() {
            format!("[{role}]\n(empty message)")
        } else {
            format!("[{role}]\n{}", body.join("\n"))
        }
    }

    fn render_part(part: &ContentPart) -> Option<String> {
        match part {
            ContentPart::Text(text) => {
                if text.trim().is_empty() {
                    None
                } else {
                    Some(text.clone())
                }
            }
            ContentPart::Image(image) => {
                let details = match image.name.as_deref().map(str::trim) {
                    Some(name) if !name.is_empty() => {
                        format!("mime_type={} name={name}", image.mime_type)
                    }
                    _ => format!("mime_type={}", image.mime_type),
                };
                Some(format!(
                    "[image] {details} (base64 payload omitted from text transcript)"
                ))
            }
            // Reasoning traces are intentionally omitted: they are verbose, provider
            // specific, and not required to preserve user-visible outcomes.
            ContentPart::Reasoning(_) => None,
            ContentPart::ToolCall(call) => {
                let arguments = serde_json::to_string(&call.arguments)
                    .unwrap_or_else(|_| "<unserializable arguments>".to_owned());
                Some(format!(
                    "[tool call] name={} call_id={} arguments={arguments}",
                    call.name, call.call_id
                ))
            }
            ContentPart::ToolResult {
                call_id,
                name,
                content,
                is_error,
            } => {
                let status = if *is_error { "error" } else { "ok" };
                Some(format!(
                    "[tool result] name={name} call_id={call_id} status={status}\n{content}"
                ))
            }
        }
    }
}
