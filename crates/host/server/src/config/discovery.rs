//! Upstream provider `/models` discovery and metadata extraction.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use harness_protocol::CredentialStore;

use super::super::runtime::AppState;
use super::super::types::{DiscoverModelsRequest, DiscoverModelsResponse, DiscoveredModelInfo};

pub(super) struct ModelDiscoveryParser;

impl ModelDiscoveryParser {
    pub(super) fn normalize_modality_list(raw: &[String]) -> Vec<String> {
        let mut out = vec!["text".to_owned()];
        if raw.iter().any(|m| m.trim().eq_ignore_ascii_case("image")) {
            out.push("image".to_owned());
        }
        out
    }

    fn parse_response(
        endpoint: &str,
        status: reqwest::StatusCode,
        body: &str,
        key_ref: Option<&str>,
        has_api_key: bool,
    ) -> Result<DiscoverModelsResponse, (StatusCode, String)> {
        if !status.is_success() {
            let log_body: String = body.chars().take(512).collect();
            tracing::warn!(
                endpoint = %endpoint,
                status = %status,
                key_ref = key_ref.unwrap_or(""),
                has_api_key,
                upstream_body = %log_body,
                "provider model discovery returned non-success status"
            );
            let ui_detail = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| body.chars().take(180).collect());
            let hint = if status == reqwest::StatusCode::UNAUTHORIZED && !has_api_key {
                "（当前未配置 API Key，请先在下方写入密钥）"
            } else {
                ""
            };
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("上游返回 HTTP {status}: {ui_detail}{hint}"),
            ));
        }

        let parsed: serde_json::Value = serde_json::from_str(body).map_err(|err| {
            tracing::warn!(endpoint = %endpoint, error = %err, "failed to parse model discovery JSON");
            (
                StatusCode::BAD_GATEWAY,
                format!("模型列表 JSON 解析失败: {err}"),
            )
        })?;
        let mut by_id: BTreeMap<String, DiscoveredModelInfo> = BTreeMap::new();
        if let Some(items) = parsed.get("data").and_then(serde_json::Value::as_array) {
            for item in items {
                let Some(id) = item
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let name = item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let context_window = Self::extract_context_window(item);
                let max_output_tokens = Self::extract_max_output_tokens(item);
                let input_modalities = Self::extract_input_modalities(item);
                by_id.entry(id.to_owned()).or_insert(DiscoveredModelInfo {
                    id: id.to_owned(),
                    name,
                    context_window,
                    max_output_tokens,
                    input_modalities,
                });
            }
        }
        let models: Vec<String> = by_id.keys().cloned().collect();
        let details: Vec<DiscoveredModelInfo> = by_id.into_values().collect();
        Ok(DiscoverModelsResponse { models, details })
    }

    fn extract_positive_u32(val: Option<&serde_json::Value>) -> Option<u32> {
        val.and_then(serde_json::Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
    }

    fn extract_context_window(item: &serde_json::Value) -> Option<u32> {
        Self::extract_positive_u32(item.get("context_window"))
            .or_else(|| Self::extract_positive_u32(item.get("context_length")))
            .or_else(|| Self::extract_positive_u32(item.get("max_model_len")))
            .or_else(|| Self::extract_positive_u32(item.get("max_context_length")))
            .or_else(|| Self::extract_positive_u32(item.pointer("/top_provider/context_length")))
            .or_else(|| Self::extract_positive_u32(item.pointer("/limits/context")))
            .or_else(|| Self::extract_positive_u32(item.get("max_allowed_size")))
    }

    fn extract_max_output_tokens(item: &serde_json::Value) -> Option<u32> {
        Self::extract_positive_u32(item.get("max_output_tokens"))
            .or_else(|| Self::extract_positive_u32(item.get("max_completion_tokens")))
            .or_else(|| {
                Self::extract_positive_u32(item.pointer("/top_provider/max_completion_tokens"))
            })
            .or_else(|| Self::extract_positive_u32(item.pointer("/limits/output")))
            .or_else(|| Self::extract_positive_u32(item.get("max_tokens")))
    }

    fn extract_string_array(val: Option<&serde_json::Value>) -> Option<Vec<String>> {
        let arr = val?.as_array()?;
        let items: Vec<String> = arr
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        (!items.is_empty()).then_some(items)
    }

    fn extract_input_modalities(item: &serde_json::Value) -> Option<Vec<String>> {
        if let Some(raw) = Self::extract_string_array(item.get("input_modalities"))
            .or_else(|| Self::extract_string_array(item.pointer("/modalities/input")))
            .or_else(|| Self::extract_string_array(item.pointer("/architecture/input_modalities")))
        {
            return Some(Self::normalize_modality_list(&raw));
        }
        let vision_flag = item
            .get("supports_images")
            .and_then(serde_json::Value::as_bool)
            .or_else(|| {
                item.pointer("/capabilities/vision")
                    .and_then(serde_json::Value::as_bool)
            });
        vision_flag.map(|has_vision| {
            if has_vision {
                vec!["text".to_owned(), "image".to_owned()]
            } else {
                vec!["text".to_owned()]
            }
        })
    }
}

pub(crate) fn parse_discovered_models(
    endpoint: &str,
    status: reqwest::StatusCode,
    body: &str,
    key_ref: Option<&str>,
    has_api_key: bool,
) -> Result<DiscoverModelsResponse, (StatusCode, String)> {
    ModelDiscoveryParser::parse_response(endpoint, status, body, key_ref, has_api_key)
}

pub(crate) async fn discover_provider_models(
    State(state): State<AppState>,
    Json(req): Json<DiscoverModelsRequest>,
) -> Result<Json<DiscoverModelsResponse>, (StatusCode, String)> {
    let base_url = req.base_url.trim().trim_end_matches('/');
    if base_url.is_empty()
        || (!base_url.starts_with("http://") && !base_url.starts_with("https://"))
    {
        tracing::warn!(base_url = %base_url, "discover_provider_models rejected invalid base_url");
        return Err((
            StatusCode::BAD_REQUEST,
            "base_url must start with http:// or https://".to_owned(),
        ));
    }

    let key_ref = req
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let api_key = req
        .api_key_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let env_name = key_ref?;
            if let Some(store) = state.kernel.root_scope().resolve::<dyn CredentialStore>() {
                store.resolve(env_name)
            } else {
                std::env::var(env_name)
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            }
        });
    let has_api_key = api_key.is_some();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

    let endpoint = format!("{base_url}/models");
    let mut builder = client.get(&endpoint);
    if let Some(key) = api_key {
        builder = builder.bearer_auth(key);
    }

    let resp = builder.send().await.map_err(|err| {
        tracing::warn!(
            endpoint = %endpoint,
            key_ref = key_ref.unwrap_or(""),
            has_api_key,
            error = %err,
            "provider model discovery HTTP request failed"
        );
        (
            StatusCode::BAD_GATEWAY,
            format!("请求 {endpoint} 失败: {err}"),
        )
    })?;
    let status = resp.status();
    let body = resp.text().await.map_err(|err| {
        tracing::warn!(endpoint = %endpoint, error = %err, "failed to read model discovery response body");
        (StatusCode::BAD_GATEWAY, err.to_string())
    })?;
    let response = parse_discovered_models(&endpoint, status, &body, key_ref, has_api_key)?;
    tracing::info!(
        endpoint = %endpoint,
        count = response.models.len(),
        with_metadata = response
            .details
            .iter()
            .filter(|d| d.context_window.is_some() || d.max_output_tokens.is_some())
            .count(),
        "discovered provider models"
    );
    Ok(Json(response))
}
