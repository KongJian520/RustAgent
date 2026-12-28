//! Provider management HTTP DTOs and handlers.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use harness_core::{CredentialId, ModelId, ProviderId};
use harness_provider::{
    Modality, ModelDescriptor, Provider, ProviderDiagnostic, ProviderDiagnosticKind, ProviderError,
    ProviderProtocol, discover_models as provider_discover_models,
};
use serde::{Deserialize, Serialize};

use super::ApiError;
use crate::state::AppState;

/// Request body for creating a provider.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateProviderRequest {
    id: String,
    name: String,
    protocol: String,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
}

/// Request body for replacing a provider.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateProviderRequest {
    name: String,
    protocol: String,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
}

/// HTTP representation of a model descriptor.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelDescriptorDto {
    id: String,
    name: String,
    enabled: bool,
    context_window: Option<u64>,
    max_output_tokens: Option<u64>,
    input_modalities: Option<Vec<String>>,
}

/// HTTP representation of a provider.
#[derive(Debug, Serialize)]
pub(super) struct ProviderResponse {
    id: String,
    name: String,
    protocol: String,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
}

/// HTTP representation of one provider configuration diagnostic.
#[derive(Debug, Serialize)]
pub(super) struct ProviderDiagnosticDto {
    provider_id: Option<String>,
    kind: &'static str,
    using_last_good: bool,
}

/// Response body for listing providers.
#[derive(Debug, Serialize)]
pub(super) struct ProviderListResponse {
    providers: Vec<ProviderResponse>,
    diagnostics: Vec<ProviderDiagnosticDto>,
}

impl CreateProviderRequest {
    fn into_provider(self) -> Result<Provider, ApiError> {
        let id = ProviderId::new(self.id)
            .map_err(|error| ProviderError::InvalidId(error.to_string()))?;
        provider_from_parts(
            id,
            &self.name,
            &self.protocol,
            self.base_url,
            self.credential_id,
            self.default_model,
            self.models,
        )
        .map_err(ApiError::from)
    }
}

impl UpdateProviderRequest {
    fn into_provider(self, id: ProviderId) -> Result<Provider, ApiError> {
        provider_from_parts(
            id,
            &self.name,
            &self.protocol,
            self.base_url,
            self.credential_id,
            self.default_model,
            self.models,
        )
        .map_err(ApiError::from)
    }
}

fn provider_from_parts(
    id: ProviderId,
    name: &str,
    protocol: &str,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
) -> Result<Provider, ProviderError> {
    let protocol = parse_protocol(protocol)?;
    let credential_id = credential_id
        .map(CredentialId::new)
        .transpose()
        .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
    let default_model = default_model
        .map(ModelId::new)
        .transpose()
        .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
    let mut descriptors = Vec::with_capacity(models.len());
    for model in models {
        descriptors.push(model.into_descriptor()?);
    }
    Ok(Provider {
        id,
        name: name.trim().to_owned(),
        protocol,
        base_url,
        credential_id,
        default_model,
        models: descriptors,
    })
}

impl ModelDescriptorDto {
    fn into_descriptor(self) -> Result<ModelDescriptor, ProviderError> {
        let id = ModelId::new(self.id)
            .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
        let input_modalities = self
            .input_modalities
            .map(|modalities| {
                modalities
                    .into_iter()
                    .map(|modality| parse_modality(&modality))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        Ok(ModelDescriptor {
            id,
            name: self.name.trim().to_owned(),
            enabled: self.enabled,
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            input_modalities,
        })
    }
}

impl From<&Provider> for ProviderResponse {
    fn from(provider: &Provider) -> Self {
        Self {
            id: provider.id.to_string(),
            name: provider.name.clone(),
            protocol: provider.protocol.as_str().to_owned(),
            base_url: provider.base_url.clone(),
            credential_id: provider.credential_id.as_ref().map(ToString::to_string),
            default_model: provider.default_model.as_ref().map(ToString::to_string),
            models: provider.models.iter().map(Into::into).collect(),
        }
    }
}

impl From<&ModelDescriptor> for ModelDescriptorDto {
    fn from(model: &ModelDescriptor) -> Self {
        Self {
            id: model.id.to_string(),
            name: model.name.clone(),
            enabled: model.enabled,
            context_window: model.context_window,
            max_output_tokens: model.max_output_tokens,
            input_modalities: model.input_modalities.as_ref().map(|modalities| {
                modalities
                    .iter()
                    .map(|modality| modality_name(*modality).to_owned())
                    .collect()
            }),
        }
    }
}

impl From<&ProviderDiagnostic> for ProviderDiagnosticDto {
    fn from(diagnostic: &ProviderDiagnostic) -> Self {
        Self {
            provider_id: diagnostic.provider_id.as_ref().map(ToString::to_string),
            kind: diagnostic_kind(&diagnostic.kind),
            using_last_good: diagnostic.using_last_good,
        }
    }
}

fn parse_protocol(value: &str) -> Result<ProviderProtocol, ProviderError> {
    [
        ProviderProtocol::OpenAiChat,
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::AnthropicMessages,
        ProviderProtocol::GeminiGenerateContent,
    ]
    .into_iter()
    .find(|protocol| protocol.as_str() == value)
    .ok_or_else(|| ProviderError::InvalidConfiguration(format!("unsupported protocol `{value}`")))
}

fn parse_modality(value: &str) -> Result<Modality, ProviderError> {
    match value {
        "text" => Ok(Modality::Text),
        "image" => Ok(Modality::Image),
        other => Err(ProviderError::InvalidConfiguration(format!(
            "unsupported input modality `{other}`"
        ))),
    }
}

const fn modality_name(modality: Modality) -> &'static str {
    match modality {
        Modality::Text => "text",
        Modality::Image => "image",
    }
}

const fn diagnostic_kind(kind: &ProviderDiagnosticKind) -> &'static str {
    match kind {
        ProviderDiagnosticKind::InvalidProviderId => "invalid_provider_id",
        ProviderDiagnosticKind::InvalidToml => "invalid_toml",
        ProviderDiagnosticKind::UnsupportedVersion(_) => "unsupported_version",
        ProviderDiagnosticKind::InvalidConfiguration(_) => "invalid_configuration",
        ProviderDiagnosticKind::ReadFailed(_) => "read_failed",
        ProviderDiagnosticKind::CredentialConflict { .. } => "credential_conflict",
    }
}

fn path_provider_id(path: Result<Path<String>, PathRejection>) -> Result<ProviderId, ApiError> {
    let Path(value) = path.map_err(ApiError::from)?;
    ProviderId::new(value)
        .map_err(|error| ApiError::from(ProviderError::InvalidId(error.to_string())))
}

pub(super) async fn list_providers(
    State(state): State<AppState>,
) -> Result<Json<ProviderListResponse>, ApiError> {
    let snapshot = state.providers.snapshot().map_err(ApiError::from)?;
    Ok(Json(ProviderListResponse {
        providers: snapshot.providers.values().map(Into::into).collect(),
        diagnostics: snapshot.diagnostics.iter().map(Into::into).collect(),
    }))
}

pub(super) async fn get_provider(
    State(state): State<AppState>,
    provider_id: Result<Path<String>, PathRejection>,
) -> Result<Json<ProviderResponse>, ApiError> {
    let provider_id = path_provider_id(provider_id)?;
    let snapshot = state.providers.snapshot().map_err(ApiError::from)?;
    let provider = snapshot
        .providers
        .get(&provider_id)
        .ok_or_else(|| ApiError::from(ProviderError::NotFound(provider_id)))?;
    Ok(Json(ProviderResponse::from(provider)))
}

pub(super) async fn create_provider(
    State(state): State<AppState>,
    payload: Result<Json<CreateProviderRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ProviderResponse>), ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    let provider = request.into_provider()?;
    let persisted = state.providers.create(provider).map_err(ApiError::from)?;
    Ok((
        StatusCode::CREATED,
        Json(ProviderResponse::from(&persisted)),
    ))
}

pub(super) async fn update_provider(
    State(state): State<AppState>,
    provider_id: Result<Path<String>, PathRejection>,
    payload: Result<Json<UpdateProviderRequest>, JsonRejection>,
) -> Result<Json<ProviderResponse>, ApiError> {
    let provider_id = path_provider_id(provider_id)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let provider = request.into_provider(provider_id)?;
    let persisted = state.providers.update(provider).map_err(ApiError::from)?;
    Ok(Json(ProviderResponse::from(&persisted)))
}

/// Request body for probing upstream models.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DiscoverModelsRequest {
    protocol: String,
    base_url: String,
    #[serde(default)]
    credential_id: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

/// Rich metadata for one discovered upstream model.
#[derive(Debug, Serialize)]
pub(super) struct DiscoveredModelResponse {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_modalities: Option<Vec<&'static str>>,
}

/// Response body containing discovered model identifiers and optional metadata.
#[derive(Debug, Serialize)]
pub(super) struct DiscoverModelsResponse {
    models: Vec<String>,
    details: Vec<DiscoveredModelResponse>,
}

pub(super) async fn discover_models(
    State(state): State<AppState>,
    payload: Result<Json<DiscoverModelsRequest>, JsonRejection>,
) -> Result<Json<DiscoverModelsResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    let protocol = parse_protocol(&request.protocol)?;
    let url = url::Url::parse(request.base_url.trim()).map_err(|error| {
        ProviderError::InvalidConfiguration(format!("`base_url` is invalid: {error}"))
    })?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ApiError::from(ProviderError::InvalidConfiguration(
            "`base_url` must use http or https and include a host".to_owned(),
        )));
    }

    let inline_key = request
        .api_key
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(harness_core::SecretString::from);

    let api_key = if inline_key.is_some() {
        inline_key
    } else if let Some(cred_id_raw) = request
        .credential_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let credential_id = CredentialId::new(cred_id_raw).map_err(ApiError::from)?;
        state
            .credentials
            .resolve(&credential_id)
            .await
            .map_err(ApiError::from)?
    } else {
        None
    };

    let discovered = provider_discover_models(protocol, url.as_str(), api_key.as_ref())
        .await
        .map_err(|error| ApiError::Agent(harness_core::AgentError::Model(error)))?;
    let models = discovered.iter().map(|item| item.id.clone()).collect();
    let details = discovered
        .into_iter()
        .map(|item| DiscoveredModelResponse {
            id: item.id,
            name: item.name,
            context_window: item.context_window,
            max_output_tokens: item.max_output_tokens,
            input_modalities: item
                .input_modalities
                .map(|list| list.into_iter().map(modality_name).collect()),
        })
        .collect();
    Ok(Json(DiscoverModelsResponse { models, details }))
}

pub(super) async fn delete_provider(
    State(state): State<AppState>,
    provider_id: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let provider_id = path_provider_id(provider_id)?;
    state
        .providers
        .delete(&provider_id)
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT)
}
