//! Incremental `OpenAI` Chat Completions SSE chunk parser supporting reasoning and tool deltas.

use std::collections::HashMap;

use harness_protocol::{
    FinishReason, ModelDelta, ProtocolError, ProviderErrorKind, TokenUsage, ToolCallId,
};
use serde::Deserialize;

const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
pub(crate) struct SseDecoder {
    buffer: Vec<u8>,
    tool_call_ids: HashMap<usize, ToolCallId>,
    saw_done: bool,
}

impl SseDecoder {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) const fn saw_done(&self) -> bool {
        self.saw_done
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<ModelDelta>, ProtocolError> {
        // UTF-8 is decoded only after a complete `\n`-terminated line is available. A
        // multi-byte character may legally be split across two TCP chunks; decoding the raw
        // chunk here would spuriously fail with `non-utf8 SSE chunk`.
        let mut out = Vec::new();
        let mut rest = bytes;

        while let Some(newline_idx) = rest.iter().position(|byte| *byte == b'\n') {
            let segment = &rest[..newline_idx];
            rest = &rest[newline_idx + 1..];

            if self.buffer.len().saturating_add(segment.len()) > MAX_SSE_LINE_BYTES {
                self.buffer.clear();
                return Err(ProtocolError::Model {
                    message: format!("SSE line exceeded {MAX_SSE_LINE_BYTES} byte limit"),
                    retryable: false,
                });
            }

            if self.buffer.is_empty() {
                let line_bytes = segment.strip_suffix(b"\r").unwrap_or(segment);
                let line = std::str::from_utf8(line_bytes).map_err(|err| {
                    ProtocolError::ModelClassified {
                        kind: ProviderErrorKind::StreamDecode,
                        message: format!("non-utf8 SSE line from model: {err}"),
                        retryable: true,
                    }
                })?;
                self.process_line(line, &mut out)?;
            } else {
                self.buffer.extend_from_slice(segment);
                let mut line_bytes = std::mem::take(&mut self.buffer);
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                let line = std::str::from_utf8(&line_bytes).map_err(|err| {
                    ProtocolError::ModelClassified {
                        kind: ProviderErrorKind::StreamDecode,
                        message: format!("non-utf8 SSE line from model: {err}"),
                        retryable: true,
                    }
                })?;
                self.process_line(line, &mut out)?;
            }
        }

        if self.buffer.len().saturating_add(rest.len()) > MAX_SSE_LINE_BYTES {
            self.buffer.clear();
            return Err(ProtocolError::Model {
                message: format!("SSE line exceeded {MAX_SSE_LINE_BYTES} byte limit"),
                retryable: false,
            });
        }
        self.buffer.extend_from_slice(rest);
        Ok(out)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<ModelDelta>, ProtocolError> {
        let mut out = Vec::new();
        if !self.buffer.is_empty() {
            let remaining = std::mem::take(&mut self.buffer);
            // A truncated trailing sequence can remain if the connection dies mid-character;
            // use lossy decoding here instead of failing the whole finish path.
            let line = String::from_utf8_lossy(&remaining);
            if !line.trim().is_empty() {
                self.process_line(line.trim(), &mut out)?;
            }
        }
        Ok(out)
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<ModelDelta>) -> Result<(), ProtocolError> {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            return Ok(());
        }
        let Some(payload) = trimmed.strip_prefix("data:") else {
            return Ok(());
        };
        let data = payload.trim();
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.saw_done = true;
            return Ok(());
        }

        let chunk: StreamChunk =
            serde_json::from_str(data).map_err(|err| ProtocolError::ModelClassified {
                kind: ProviderErrorKind::StreamDecode,
                message: format!("malformed model SSE JSON `{data}`: {err}"),
                retryable: true,
            })?;

        if let Some(usage) = &chunk.usage {
            out.push(Self::decode_usage(usage));
        }

        for choice in chunk.choices {
            if let Some(delta) = choice.delta {
                if let Some(reasoning) = delta.reasoning_content.or(delta.reasoning)
                    && !reasoning.is_empty()
                {
                    out.push(ModelDelta::ReasoningText { text: reasoning });
                }
                if let Some(content) = delta.content
                    && !content.is_empty()
                {
                    out.push(ModelDelta::ContentText { text: content });
                }
                if let Some(tool_calls) = delta.tool_calls {
                    for tc in tool_calls {
                        self.decode_tool_call(tc, out);
                    }
                }
            }

            if let Some(reason_str) = choice.finish_reason {
                let reason = match reason_str.as_str() {
                    "tool_calls" | "function_call" => FinishReason::ToolCalls,
                    "length" => FinishReason::Length,
                    "content_filter" => FinishReason::ContentFilter,
                    _ => FinishReason::Stop,
                };
                out.push(ModelDelta::Finish { reason });
            }
        }

        Ok(())
    }

    fn decode_usage(usage: &StreamUsage) -> ModelDelta {
        let cached = usage
            .prompt_cache_hit_tokens
            .or_else(|| {
                usage
                    .prompt_tokens_details
                    .as_ref()
                    .and_then(|d| d.cached_tokens)
            })
            .unwrap_or(0);
        let reasoning = usage
            .completion_tokens_details
            .as_ref()
            .and_then(|d| d.reasoning_tokens)
            .unwrap_or(0);
        ModelDelta::Usage(TokenUsage {
            prompt_tokens: usage.prompt_tokens.unwrap_or(0),
            cached_prompt_tokens: cached,
            completion_tokens: usage.completion_tokens.unwrap_or(0),
            reasoning_tokens: reasoning,
        })
    }

    fn decode_tool_call(&mut self, tc: StreamToolCall, out: &mut Vec<ModelDelta>) {
        // Some OpenAI-compatible gateways send `id: ""` (and/or an empty function name) on every
        // continuation chunk instead of omitting the field. Treat an empty id as a continuation
        // of the existing call for this stream index rather than inventing a second blank id.
        let call_id = match tc.id.filter(|id| !id.trim().is_empty()) {
            Some(id) => {
                let typed = ToolCallId::new(id);
                self.tool_call_ids.insert(tc.index, typed.clone());
                typed
            }
            None => self
                .tool_call_ids
                .get(&tc.index)
                .cloned()
                .unwrap_or_else(|| {
                    let generated = ToolCallId::generate();
                    self.tool_call_ids.insert(tc.index, generated.clone());
                    generated
                }),
        };

        if let Some(func) = tc.function {
            if let Some(name) = func.name
                && !name.is_empty()
            {
                out.push(ModelDelta::ToolCallStart {
                    id: call_id.clone(),
                    name,
                });
            }
            if let Some(args) = func.arguments
                && !args.is_empty()
            {
                out.push(ModelDelta::ToolCallArgsDelta {
                    id: call_id,
                    delta: args,
                });
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<StreamUsage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Option<StreamDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCall>>,
}

#[derive(Debug, Deserialize)]
struct StreamToolCall {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<StreamFunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct StreamFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    prompt_cache_hit_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct CompletionTokensDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_deepseek_reasoning_content_tool_calls_and_usage() {
        let mut decoder = SseDecoder::new();
        let raw = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me think...\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"fs_read\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Cargo.toml\\\"}\"}}]}}]}\n",
            "data: {\"choices\":[{\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":120,\"prompt_cache_hit_tokens\":80,\"completion_tokens\":45,\"completion_tokens_details\":{\"reasoning_tokens\":20}}}\n",
            "data: [DONE]\n"
        );

        let deltas = decoder.push_bytes(raw.as_bytes()).expect("decode sse");
        assert_eq!(
            deltas,
            vec![
                ModelDelta::ReasoningText {
                    text: "Let me think...".into()
                },
                ModelDelta::ContentText {
                    text: "Hello ".into()
                },
                ModelDelta::ContentText {
                    text: "world".into()
                },
                ModelDelta::ToolCallStart {
                    id: ToolCallId::new("call_1"),
                    name: "fs_read".into()
                },
                ModelDelta::ToolCallArgsDelta {
                    id: ToolCallId::new("call_1"),
                    delta: "{\"path\":".into()
                },
                ModelDelta::ToolCallArgsDelta {
                    id: ToolCallId::new("call_1"),
                    delta: "\"Cargo.toml\"}".into()
                },
                ModelDelta::Usage(TokenUsage {
                    prompt_tokens: 120,
                    cached_prompt_tokens: 80,
                    completion_tokens: 45,
                    reasoning_tokens: 20,
                }),
                ModelDelta::Finish {
                    reason: FinishReason::ToolCalls
                },
            ]
        );
    }

    #[test]
    fn continues_tool_call_arguments_when_continuation_chunks_have_empty_id_and_name() {
        let mut decoder = SseDecoder::new();
        let chunk1 = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"shell_exec","arguments":"{\"command\": \"ls"}}]}}]}"#;
        let chunk2 = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"","function":{"name":"","arguments":" -la\"}"}}]}}]}"#;
        let raw = format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n");
        let deltas = decoder.push_bytes(raw.as_bytes()).expect("decode sse");
        assert!(deltas.iter().any(|delta| matches!(
            delta,
            ModelDelta::ToolCallStart { id, name }
                if id == &ToolCallId::new("call_1") && name == "shell_exec"
        )));
        let argument_deltas: Vec<&str> = deltas
            .iter()
            .filter_map(|delta| match delta {
                ModelDelta::ToolCallArgsDelta { id, delta } if id == &ToolCallId::new("call_1") => {
                    Some(delta.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(argument_deltas.concat(), "{\"command\": \"ls -la\"}");
        assert!(
            !deltas.iter().any(|delta| matches!(
                delta,
                ModelDelta::ToolCallStart { id, .. } if id.as_str().is_empty()
            )),
            "empty continuation ids must not start a second blank tool call"
        );
    }

    #[test]
    fn decodes_multibyte_utf8_split_across_chunks() {
        let mut decoder = SseDecoder::new();
        let raw = "data: {\"choices\":[{\"delta\":{\"content\":\"你好世界\"}}]}\n\n";
        let bytes = raw.as_bytes();
        let split = raw.find('你').expect("chinese") + 1; // middle of the 3-byte char
        let first = decoder
            .push_bytes(&bytes[..split])
            .expect("first partial chunk");
        assert!(first.is_empty(), "no complete line yet");
        let second = decoder.push_bytes(&bytes[split..]).expect("second chunk");
        assert!(
            second.iter().any(|delta| matches!(
                delta,
                ModelDelta::ContentText { text } if text == "你好世界"
            )),
            "{second:?}"
        );
    }

    #[test]
    fn rejects_unterminated_line_exceeding_max_bytes_and_clears_buffer() {
        let mut decoder = SseDecoder::new();
        let half = MAX_SSE_LINE_BYTES / 2;
        assert_eq!(
            decoder.push_bytes(&vec![b'a'; half]).expect("first half"),
            Vec::new()
        );
        let err = decoder
            .push_bytes(&vec![b'b'; half + 1])
            .expect_err("oversized unterminated line must fail");
        assert!(
            matches!(
                err,
                ProtocolError::Model {
                    retryable: false,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(
            decoder.buffer.is_empty(),
            "internal buffer must be cleared after oversized line error"
        );
    }

    #[test]
    fn tracks_done_marker_separately_from_finish_reason() {
        let mut decoder = SseDecoder::new();
        let deltas = decoder
            .push_bytes(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n")
            .expect("decode sse");
        assert!(decoder.saw_done());
        assert!(!deltas
            .iter()
            .any(|d| matches!(d, ModelDelta::Finish { .. })));

        let mut incomplete = SseDecoder::new();
        incomplete
            .push_bytes(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n")
            .expect("decode sse");
        assert!(!incomplete.saw_done());
    }

    #[test]
    fn marks_malformed_json_as_retryable_stream_decode_error() {
        let mut decoder = SseDecoder::new();
        let err = decoder
            .push_bytes(b"data: {not valid json\n\n")
            .expect_err("malformed json must fail");
        assert_eq!(
            err.provider_error_kind(),
            Some(ProviderErrorKind::StreamDecode)
        );
        assert!(err.is_retryable_stream_error());
    }

    #[test]
    fn marks_non_utf8_line_as_retryable_stream_decode_error() {
        let mut decoder = SseDecoder::new();
        let err = decoder
            .push_bytes(b"data: \xff\xfe\n")
            .expect_err("non-utf8 line must fail");
        assert_eq!(
            err.provider_error_kind(),
            Some(ProviderErrorKind::StreamDecode)
        );
        assert!(err.is_retryable_stream_error());
    }
}
