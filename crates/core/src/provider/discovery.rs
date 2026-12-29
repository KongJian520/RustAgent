//! Upstream `/models` discovery with rich capacity and modality metadata extraction.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

use crate::{ExposeSecret, ModelError, SecretString};
use serde_json::Value;

use crate::provider::genai_bridge::GenaiBridge;
use crate::provider::{Modality, ProviderProtocol};

/// Metadata extracted for one model advertised by an upstream `/models` endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredModel {
    /// Upstream model identifier.
    pub id: String,
    /// Optional human-readable display name.
    pub name: Option<String>,
    /// Optional context window capacity in tokens.
    pub context_window: Option<u64>,
    /// Optional maximum output token limit.
    pub max_output_tokens: Option<u64>,
    /// Optional normalized input modalities.
    pub input_modalities: Option<Vec<Modality>>,
}

impl DiscoveredModel {
    pub(crate) fn parse_models_json(body: &str) -> Result<Vec<Self>, ModelError> {
        let parsed: Value = serde_json::from_str(body).map_err(|_| ModelError::Upstream)?;
        let mut by_id: BTreeMap<String, Self> = BTreeMap::new();

        if let Some(items) = parsed.get("data").and_then(Value::as_array) {
            for item in items {
                if let Some(model) = Self::from_json(item) {
                    by_id.entry(model.id.clone()).or_insert(model);
                }
            }
        }

        Ok(by_id.into_values().collect())
    }

    fn from_json(item: &Value) -> Option<Self> {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())?
            .to_owned();
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        Some(Self {
            id,
            name,
            context_window: Self::extract_context_window(item),
            max_output_tokens: Self::extract_max_output_tokens(item),
            input_modalities: Self::extract_input_modalities(item),
        })
    }

    fn positive_u64(value: Option<&Value>) -> Option<u64> {
        value.and_then(Value::as_u64).filter(|&n| n > 0)
    }

    fn extract_context_window(item: &Value) -> Option<u64> {
        Self::positive_u64(item.get("context_window"))
            .or_else(|| Self::positive_u64(item.get("context_length")))
            .or_else(|| Self::positive_u64(item.get("max_model_len")))
            .or_else(|| Self::positive_u64(item.get("max_context_length")))
            .or_else(|| Self::positive_u64(item.get("input_token_limit")))
            .or_else(|| Self::positive_u64(item.pointer("/top_provider/context_length")))
            .or_else(|| Self::positive_u64(item.pointer("/limits/context")))
            .or_else(|| Self::positive_u64(item.get("max_allowed_size")))
    }

    fn extract_max_output_tokens(item: &Value) -> Option<u64> {
        Self::positive_u64(item.get("max_output_tokens"))
            .or_else(|| Self::positive_u64(item.get("max_completion_tokens")))
            .or_else(|| Self::positive_u64(item.get("output_token_limit")))
            .or_else(|| Self::positive_u64(item.pointer("/top_provider/max_completion_tokens")))
            .or_else(|| Self::positive_u64(item.pointer("/limits/output")))
            .or_else(|| Self::positive_u64(item.get("max_tokens")))
    }

    fn extract_input_modalities(item: &Value) -> Option<Vec<Modality>> {
        let raw = item
            .get("input_modalities")
            .or_else(|| item.pointer("/modalities/input"))
            .or_else(|| item.pointer("/architecture/input_modalities"))
            .and_then(Value::as_array);
        if let Some(arr) = raw {
            let mut out = vec![Modality::Text];
            if arr
                .iter()
                .filter_map(Value::as_str)
                .any(|m| m.trim().eq_ignore_ascii_case("image"))
            {
                out.push(Modality::Image);
            }
            return Some(out);
        }

        let vision_flag = item
            .get("supports_images")
            .and_then(Value::as_bool)
            .or_else(|| {
                item.pointer("/capabilities/vision")
                    .and_then(Value::as_bool)
            });
        vision_flag.map(|has_vision| {
            if has_vision {
                vec![Modality::Text, Modality::Image]
            } else {
                vec![Modality::Text]
            }
        })
    }
}

/// Maximum response body size accepted from an upstream `/models` endpoint (2 MiB).
const MAX_DISCOVERY_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Lists models and any advertised metadata from an upstream OpenAI-compatible
/// `/models` endpoint.
///
/// # Errors
///
/// Returns [`ModelError`] when the protocol is unsupported, authentication fails,
/// the upstream request fails, redirects, exceeds the response size limit, or
/// the response JSON cannot be parsed.
pub async fn discover_models(
    protocol: ProviderProtocol,
    base_url: &str,
    api_key: Option<&SecretString>,
) -> Result<Vec<DiscoveredModel>, ModelError> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
        .ok_or(ModelError::Internal)?;

    let _ = GenaiBridge::protocol_to_adapter_kind(protocol)?;
    let endpoint = format!("{}models", GenaiBridge::normalize_endpoint(base_url));
    let mut request = client.get(&endpoint);
    if let Some(secret) = api_key {
        request = request.bearer_auth(secret.expose_secret());
    }

    let response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            ModelError::Timeout
        } else {
            ModelError::Transport
        }
    })?;

    let status = response.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => ModelError::AuthenticationFailed,
            408 => ModelError::Timeout,
            429 => ModelError::RateLimited,
            _ => ModelError::Upstream,
        });
    }

    let body = read_bounded_text(response, MAX_DISCOVERY_RESPONSE_BYTES).await?;
    DiscoveredModel::parse_models_json(&body)
}

async fn read_bounded_text(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, ModelError> {
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(ModelError::Upstream);
    }

    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ModelError::Transport)? {
        if buffer.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ModelError::Upstream);
        }
        buffer.extend_from_slice(&chunk);
    }

    String::from_utf8(buffer).map_err(|_| ModelError::Upstream)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::{DiscoveredModel, MAX_DISCOVERY_RESPONSE_BYTES, discover_models};
    use crate::provider::{Modality, ProviderProtocol};
    use crate::{ModelError, SecretString};

    async fn spawn_http_once(response: Vec<u8>) -> (u16, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let port = listener.local_addr().expect("local addr").port();
        let hit = Arc::new(AtomicBool::new(false));
        let hit_for_task = Arc::clone(&hit);

        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                hit_for_task.store(true, Ordering::SeqCst);
                let mut buf = [0_u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(&response).await;
                let _ = socket.shutdown().await;
            }
        });

        (port, hit)
    }

    #[tokio::test]
    async fn discover_models_does_not_follow_redirects() {
        let (target_port, target_hit) = spawn_http_once(
            b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}"
                .to_vec(),
        )
        .await;
        let redirect_response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/v1/models\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (redirect_port, redirect_hit) = spawn_http_once(redirect_response.into_bytes()).await;

        let secret = SecretString::from("sk-redirect-secret".to_owned());
        let error = discover_models(
            ProviderProtocol::OpenAiResponses,
            &format!("http://127.0.0.1:{redirect_port}/v1/"),
            Some(&secret),
        )
        .await
        .expect_err("redirect response must be rejected");

        assert!(
            matches!(error, ModelError::Upstream),
            "expected ModelError::Upstream, got {error:?}"
        );
        assert!(redirect_hit.load(Ordering::SeqCst));
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never receive the request"
        );
    }

    #[tokio::test]
    async fn discover_models_rejects_oversized_response_body() {
        let oversized_len = MAX_DISCOVERY_RESPONSE_BYTES + 64;
        let mut response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {oversized_len}\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        response.resize(response.len() + oversized_len, b' ');

        let (port, _) = spawn_http_once(response).await;
        let error = discover_models(
            ProviderProtocol::OpenAiResponses,
            &format!("http://127.0.0.1:{port}/v1/"),
            None,
        )
        .await
        .expect_err("oversized discovery body must be rejected");

        assert!(
            matches!(error, ModelError::Upstream),
            "expected ModelError::Upstream, got {error:?}"
        );
    }

    #[test]
    fn parses_capacity_and_modality_metadata_across_gateway_formats() {
        let body = r#"{
            "data": [
                {
                    "id": "model-a",
                    "name": "Model A",
                    "context_window": 131072,
                    "max_output_tokens": 16384,
                    "input_modalities": ["text", "image"]
                },
                {
                    "id": "model-b",
                    "top_provider": {
                        "context_length": 200000,
                        "max_completion_tokens": 32768
                    },
                    "capabilities": { "vision": false }
                },
                {
                    "id": "model-c"
                }
            ]
        }"#;

        let models = DiscoveredModel::parse_models_json(body).expect("parse models");
        assert_eq!(models.len(), 3);

        assert_eq!(models[0].id, "model-a");
        assert_eq!(models[0].name.as_deref(), Some("Model A"));
        assert_eq!(models[0].context_window, Some(131_072));
        assert_eq!(models[0].max_output_tokens, Some(16_384));
        assert_eq!(
            models[0].input_modalities,
            Some(vec![Modality::Text, Modality::Image])
        );

        assert_eq!(models[1].id, "model-b");
        assert_eq!(models[1].context_window, Some(200_000));
        assert_eq!(models[1].max_output_tokens, Some(32_768));
        assert_eq!(models[1].input_modalities, Some(vec![Modality::Text]));

        assert_eq!(models[2].id, "model-c");
        assert_eq!(models[2].context_window, None);
        assert_eq!(models[2].max_output_tokens, None);
        assert_eq!(models[2].input_modalities, None);
    }
}
