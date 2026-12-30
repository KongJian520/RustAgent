//! Provider management HTTP DTOs and handlers.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use harness_core::provider::{
    Modality, ModelDescriptor, Provider, ProviderDiagnostic, ProviderDiagnosticKind, ProviderError,
    ProviderProtocol, discover_models as provider_discover_models,
};
use harness_core::{CredentialId, ModelId, ProviderId, SecretString};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ApiError;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_providers).post(create_provider))
        .route("/discover-models", post(discover_models))
        .route(
            "/{provider_id}",
            get(get_provider)
                .put(update_provider)
                .delete(delete_provider),
        )
        .route(
            "/{provider_id}/discover-models",
            post(discover_provider_models),
        )
}

/// Request body for creating a provider.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateProviderRequest {
    id: String,
    name: String,
    protocol: String,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
}

/// Request body for replacing a provider.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProviderRequest {
    name: String,
    protocol: String,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
}

/// HTTP representation of a model descriptor.
#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ModelDescriptor")]
pub(crate) struct ModelDescriptorDto {
    id: String,
    name: String,
    enabled: bool,
    #[ts(type = "number | null")]
    context_window: Option<u64>,
    #[ts(type = "number | null")]
    max_output_tokens: Option<u64>,
    input_modalities: Option<Vec<String>>,
}

/// HTTP representation of a provider.
#[derive(Debug, Serialize, TS)]
pub(crate) struct ProviderResponse {
    id: String,
    name: String,
    protocol: String,
    base_url: String,
    credential_id: Option<String>,
    default_model: Option<String>,
    models: Vec<ModelDescriptorDto>,
}

/// HTTP representation of one provider configuration diagnostic.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "ProviderDiagnostic")]
pub(crate) struct ProviderDiagnosticDto {
    provider_id: Option<String>,
    kind: &'static str,
    using_last_good: bool,
}

/// Response body for listing providers.
#[derive(Debug, Serialize, TS)]
pub(crate) struct ProviderListResponse {
    providers: Vec<ProviderResponse>,
    diagnostics: Vec<ProviderDiagnosticDto>,
}

impl CreateProviderRequest {
    fn into_provider(self) -> Result<Provider, ApiError> {
        let id = ProviderId::new(self.id)
            .map_err(|error| ProviderError::InvalidId(error.to_string()))?;
        Self::build_provider(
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

    fn build_provider(
        id: ProviderId,
        name: &str,
        protocol: &str,
        base_url: String,
        credential_id: Option<String>,
        default_model: Option<String>,
        models: Vec<ModelDescriptorDto>,
    ) -> Result<Provider, ProviderError> {
        let protocol = protocol
            .parse::<ProviderProtocol>()
            .map_err(ProviderError::InvalidConfiguration)?;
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
}

impl UpdateProviderRequest {
    fn into_provider(self, id: ProviderId) -> Result<Provider, ApiError> {
        CreateProviderRequest::build_provider(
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

impl ModelDescriptorDto {
    fn into_descriptor(self) -> Result<ModelDescriptor, ProviderError> {
        let id = ModelId::new(self.id)
            .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
        let input_modalities = self
            .input_modalities
            .map(|modalities| {
                modalities
                    .into_iter()
                    .map(|modality| {
                        modality
                            .parse::<Modality>()
                            .map_err(ProviderError::InvalidConfiguration)
                    })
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
                    .map(|modality| modality.as_str().to_owned())
                    .collect()
            }),
        }
    }
}

impl From<&ProviderDiagnostic> for ProviderDiagnosticDto {
    fn from(diagnostic: &ProviderDiagnostic) -> Self {
        let kind = match diagnostic.kind {
            ProviderDiagnosticKind::InvalidProviderId => "invalid_provider_id",
            ProviderDiagnosticKind::InvalidToml => "invalid_toml",
            ProviderDiagnosticKind::UnsupportedVersion(_) => "unsupported_version",
            ProviderDiagnosticKind::InvalidConfiguration(_) => "invalid_configuration",
            ProviderDiagnosticKind::ReadFailed(_) => "read_failed",
            ProviderDiagnosticKind::CredentialConflict { .. } => "credential_conflict",
        };
        Self {
            provider_id: diagnostic.provider_id.as_ref().map(ToString::to_string),
            kind,
            using_last_good: diagnostic.using_last_good,
        }
    }
}

impl ApiError {
    fn parse_provider_id(path: Result<Path<String>, PathRejection>) -> Result<ProviderId, Self> {
        let Path(value) = path.map_err(|_| {
            Self::from(ProviderError::InvalidId(
                "invalid provider id path".to_owned(),
            ))
        })?;
        ProviderId::new(value)
            .map_err(|error| Self::from(ProviderError::InvalidId(error.to_string())))
    }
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
    let provider_id = ApiError::parse_provider_id(provider_id)?;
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
    let provider_id = ApiError::parse_provider_id(provider_id)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let provider = request.into_provider(provider_id)?;
    let persisted = state.providers.update(provider).map_err(ApiError::from)?;
    Ok(Json(ProviderResponse::from(&persisted)))
}

/// Request body for probing upstream models of an unsaved draft provider.
///
/// Only accepts an explicit inline `api_key`; stored credentials are never
/// resolved against caller-supplied URLs.
#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiscoverModelsRequest {
    protocol: String,
    base_url: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    api_key: Option<String>,
}

/// Rich metadata for one discovered upstream model.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "DiscoveredModelInfo")]
pub(crate) struct DiscoveredModelResponse {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    input_modalities: Option<Vec<&'static str>>,
}

/// Response body containing discovered model identifiers and optional metadata.
#[derive(Debug, Serialize, TS)]
pub(crate) struct DiscoverModelsResponse {
    models: Vec<String>,
    details: Vec<DiscoveredModelResponse>,
}

pub(super) async fn discover_models(
    payload: Result<Json<DiscoverModelsRequest>, JsonRejection>,
) -> Result<Json<DiscoverModelsResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    let protocol = request
        .protocol
        .parse::<ProviderProtocol>()
        .map_err(ProviderError::InvalidConfiguration)?;
    let url = url::Url::parse(request.base_url.trim()).map_err(|error| {
        ProviderError::InvalidConfiguration(format!("`base_url` is invalid: {error}"))
    })?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ApiError::from(ProviderError::InvalidConfiguration(
            "`base_url` must use http or https and include a host".to_owned(),
        )));
    }

    let api_key = request
        .api_key
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(SecretString::from);

    discover_models_response(protocol, url.as_str(), api_key.as_ref()).await
}

pub(super) async fn discover_provider_models(
    State(state): State<AppState>,
    provider_id: Result<Path<String>, PathRejection>,
) -> Result<Json<DiscoverModelsResponse>, ApiError> {
    let provider_id = ApiError::parse_provider_id(provider_id)?;
    let snapshot = state.providers.snapshot().map_err(ApiError::from)?;
    let provider = snapshot
        .providers
        .get(&provider_id)
        .ok_or_else(|| ApiError::from(ProviderError::NotFound(provider_id)))?;

    let api_key = match provider.credential_id.as_ref() {
        Some(credential_id) => state
            .credentials
            .resolve(credential_id)
            .await
            .map_err(ApiError::from)?,
        None => None,
    };

    discover_models_response(
        provider.protocol,
        provider.base_url.as_str(),
        api_key.as_ref(),
    )
    .await
}

async fn discover_models_response(
    protocol: ProviderProtocol,
    base_url: &str,
    api_key: Option<&SecretString>,
) -> Result<Json<DiscoverModelsResponse>, ApiError> {
    let discovered = provider_discover_models(protocol, base_url, api_key)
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
                .map(|list| list.into_iter().map(Modality::as_str).collect()),
        })
        .collect();
    Ok(Json(DiscoverModelsResponse { models, details }))
}

pub(super) async fn delete_provider(
    State(state): State<AppState>,
    provider_id: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let provider_id = ApiError::parse_provider_id(provider_id)?;
    state
        .providers
        .delete(&provider_id)
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT)
}
