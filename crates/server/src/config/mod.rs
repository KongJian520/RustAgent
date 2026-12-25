//! Runtime configuration hot-reconcile, credential management, and model discovery.

mod discovery;
mod providers;

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use harness_kernel::{Kernel, PluginConfigEntry, PluginId, ProfileDocument, ReloadMode, Scope};
use harness_orch_blackboard::Orchestrator;
use harness_protocol::{
    AgentRunner, CredentialInfo, CredentialStore, ModelProvider, StateStore, ToolRegistry,
};

use super::driver::WorkbenchContext;
use super::runtime::{AppState, save_dispatcher_tunables};
use super::types::{
    DispatcherTunables, ExecutionBackendConfig, KernelSlotView, PluginRuntimeView,
    ProviderEntryView, RuntimeConfigPatch, RuntimeConfigUpdateResponse, RuntimeConfigView,
    SetCredentialRequest,
};

use self::providers::ProviderConfigCodec;

pub(crate) use self::discovery::discover_provider_models;
#[cfg(test)]
pub(crate) use self::discovery::parse_discovered_models;

struct RuntimeConfigService<'a> {
    kernel: &'a Kernel,
    state_dir: &'a Path,
}

impl<'a> RuntimeConfigService<'a> {
    const fn new(kernel: &'a Kernel, state_dir: &'a Path) -> Self {
        Self { kernel, state_dir }
    }

    fn extract_view(
        &self,
        profile: &ProfileDocument,
        dispatcher: &DispatcherTunables,
        modes: Vec<String>,
    ) -> RuntimeConfigView {
        let scope = self.kernel.root_scope();
        let (default_provider, providers) =
            ProviderConfigCodec::new(&scope).extract_providers(profile);

        let max_steps_per_turn = profile
            .plugins
            .get(&PluginId::from_static("runner.react"))
            .and_then(|e| e.settings.get("max_steps_per_turn"))
            .and_then(toml::Value::as_integer)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(32);

        let skills_dirs = profile
            .plugins
            .get(&PluginId::from_static("skills"))
            .and_then(|e| e.settings.get("dirs"))
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(toml::Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let plugins = profile
            .plugins
            .iter()
            .map(|(id, entry)| PluginRuntimeView {
                id: id.as_str().to_owned(),
                enabled: entry.enabled,
            })
            .collect();

        let mut loaded_tools: Vec<String> = scope
            .resolve::<dyn ToolRegistry>()
            .map(|reg| reg.specs().into_iter().map(|spec| spec.name).collect())
            .unwrap_or_default();
        loaded_tools.sort();

        let kernel_slots = Self::build_kernel_slots(
            &scope,
            &providers,
            max_steps_per_turn,
            dispatcher,
            loaded_tools.len(),
        );

        let active_model = providers
            .iter()
            .find(|p| p.is_default)
            .or_else(|| providers.first())
            .map(|p| {
                if p.default_model.is_empty() {
                    p.models.first().cloned().unwrap_or_default()
                } else {
                    p.default_model.clone()
                }
            })
            .unwrap_or_default();

        let execution_backend = Self::extract_execution_backend(profile);

        RuntimeConfigView {
            modes,
            dispatcher: dispatcher.clone(),
            default_provider,
            active_model,
            providers,
            max_steps_per_turn,
            skills_dirs,
            plugins,
            loaded_tools,
            kernel_slots,
            execution_backend,
            profile_patch_path: self
                .state_dir
                .join("profile.patch.toml")
                .to_string_lossy()
                .into_owned(),
        }
    }

    fn extract_execution_backend(profile: &ProfileDocument) -> ExecutionBackendConfig {
        let local_settings = profile
            .plugins
            .get(&PluginId::from_static("tools.local"))
            .map(|e| &e.settings);
        ExecutionBackendConfig {
            mode: local_settings
                .and_then(|t| t.get("execution_backend"))
                .and_then(toml::Value::as_str)
                .unwrap_or("local")
                .to_owned(),
            docker_image: local_settings
                .and_then(|t| t.get("docker_image"))
                .and_then(toml::Value::as_str)
                .unwrap_or("ubuntu:24.04")
                .to_owned(),
            docker_network: local_settings
                .and_then(|t| t.get("docker_network"))
                .and_then(toml::Value::as_str)
                .unwrap_or("bridge")
                .to_owned(),
            docker_read_only_root: local_settings
                .and_then(|t| t.get("docker_read_only_root"))
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn build_kernel_slots(
        scope: &Scope,
        providers: &[ProviderEntryView],
        max_steps_per_turn: u32,
        dispatcher: &DispatcherTunables,
        loaded_tools_count: usize,
    ) -> Vec<KernelSlotView> {
        let has_model = scope.resolve::<dyn ModelProvider>().is_some();
        let has_runner = scope.resolve::<dyn AgentRunner>().is_some();
        let has_orch = scope.resolve::<dyn Orchestrator>().is_some();
        let has_tools = scope.resolve::<dyn ToolRegistry>().is_some();
        let has_store = scope.resolve::<dyn StateStore>().is_some();
        let cred_store = scope.resolve::<dyn CredentialStore>();
        let has_creds = cred_store.is_some();

        let active_provider_detail = providers
            .iter()
            .find(|p| p.is_default)
            .or_else(|| providers.first())
            .map_or_else(
                || "mounted".to_owned(),
                |p| {
                    let base = if p.default_model.is_empty() {
                        p.name.clone()
                    } else {
                        format!("{} · {}", p.name, p.default_model)
                    };
                    if providers.len() > 1 {
                        format!("{base} (+{})", providers.len() - 1)
                    } else {
                        base
                    }
                },
            );

        vec![
            KernelSlotView {
                capability: "ModelProvider".to_owned(),
                plugin_hint: "provider.openai".to_owned(),
                mounted: has_model,
                detail: if has_model {
                    active_provider_detail
                } else {
                    "unloaded".to_owned()
                },
            },
            KernelSlotView {
                capability: "CredentialStore".to_owned(),
                plugin_hint: "credentials.local".to_owned(),
                mounted: has_creds,
                detail: cred_store.map_or_else(
                    || "unloaded".to_owned(),
                    |store| format!("{} managed refs", store.list_refs().len()),
                ),
            },
            KernelSlotView {
                capability: "AgentRunner".to_owned(),
                plugin_hint: "runner.react".to_owned(),
                mounted: has_runner,
                detail: if has_runner {
                    format!("max_steps={max_steps_per_turn}")
                } else {
                    "unloaded".to_owned()
                },
            },
            KernelSlotView {
                capability: "Orchestrator".to_owned(),
                plugin_hint: "orch.blackboard".to_owned(),
                mounted: has_orch,
                detail: if has_orch {
                    format!("max_iter={}", dispatcher.max_iterations)
                } else {
                    "unloaded".to_owned()
                },
            },
            KernelSlotView {
                capability: "ToolRegistry".to_owned(),
                plugin_hint: "tools.*".to_owned(),
                mounted: has_tools,
                detail: if has_tools {
                    format!("{loaded_tools_count} tools")
                } else {
                    "unloaded".to_owned()
                },
            },
            KernelSlotView {
                capability: "StateStore".to_owned(),
                plugin_hint: "storage.jsonl / sqlite".to_owned(),
                mounted: has_store,
                detail: if has_store {
                    "mounted".to_owned()
                } else {
                    "unloaded".to_owned()
                },
            },
        ]
    }

    fn apply_basic_patches(
        next_profile: &mut ProfileDocument,
        plugin_toggles: Option<HashMap<String, bool>>,
        max_steps_per_turn: Option<u32>,
        skills_dirs: Option<Vec<String>>,
        execution_backend: Option<ExecutionBackendConfig>,
    ) -> Result<(), (StatusCode, String)> {
        if let Some(toggles) = plugin_toggles {
            for (id_str, enabled) in toggles {
                let Ok(plugin_id) = PluginId::try_new(id_str.clone()) else {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("invalid plugin id: {id_str}"),
                    ));
                };
                let entry = next_profile
                    .plugins
                    .entry(plugin_id)
                    .or_insert_with(PluginConfigEntry::disabled);
                entry.enabled = enabled;
            }
        }

        if let Some(steps) = max_steps_per_turn {
            let entry = next_profile
                .plugins
                .entry(PluginId::from_static("runner.react"))
                .or_insert_with(PluginConfigEntry::disabled);
            entry.settings.insert(
                "max_steps_per_turn".into(),
                toml::Value::Integer(i64::from(steps)),
            );
        }

        if let Some(dirs) = skills_dirs {
            let entry = next_profile
                .plugins
                .entry(PluginId::from_static("skills"))
                .or_insert_with(PluginConfigEntry::enabled);
            entry.settings.insert(
                "dirs".into(),
                toml::Value::Array(dirs.into_iter().map(toml::Value::String).collect()),
            );
        }

        if let Some(exec_backend) = execution_backend {
            let entry = next_profile
                .plugins
                .entry(PluginId::from_static("tools.local"))
                .or_insert_with(PluginConfigEntry::enabled);
            let mode = if exec_backend.mode.eq_ignore_ascii_case("docker") {
                "docker"
            } else {
                "local"
            };
            entry.settings.insert(
                "execution_backend".into(),
                toml::Value::String(mode.to_owned()),
            );
            entry.settings.insert(
                "docker_image".into(),
                toml::Value::String(exec_backend.docker_image.trim().to_owned()),
            );
            entry.settings.insert(
                "docker_network".into(),
                toml::Value::String(exec_backend.docker_network.trim().to_owned()),
            );
            entry.settings.insert(
                "docker_read_only_root".into(),
                toml::Value::Boolean(exec_backend.docker_read_only_root),
            );
        }
        Ok(())
    }

    fn persist_profile_patch(&self, profile: &ProfileDocument) -> Result<(), String> {
        let mut sanitized = profile.clone();
        // Never persist raw api_key values into profile.patch.toml; secrets live exclusively
        // in the write-only CredentialStore (`.credentials.toml`).
        if let Some(entry) = sanitized
            .plugins
            .get_mut(&PluginId::from_static("provider.openai"))
            && let Some(toml::Value::Array(arr)) = entry.settings.get_mut("providers")
        {
            for item in arr {
                if let Some(tbl) = item.as_table_mut() {
                    tbl.remove("api_key");
                }
            }
        }
        let serialized = toml::to_string_pretty(&sanitized)
            .map_err(|err| format!("failed to serialize profile.patch.toml: {err}"))?;
        std::fs::create_dir_all(self.state_dir).map_err(|err| {
            format!(
                "failed to create state dir {}: {err}",
                self.state_dir.display()
            )
        })?;
        let target = self.state_dir.join("profile.patch.toml");
        let tmp = self.state_dir.join("profile.patch.toml.tmp");
        std::fs::write(&tmp, serialized)
            .map_err(|err| format!("failed to write {}: {err}", tmp.display()))?;
        std::fs::rename(&tmp, &target)
            .map_err(|err| format!("failed to replace {}: {err}", target.display()))?;
        Ok(())
    }
}

pub(crate) async fn get_runtime_config(State(state): State<AppState>) -> Json<RuntimeConfigView> {
    let profile = state.profile.read().await;
    let dispatcher = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Json(
        RuntimeConfigService::new(&state.kernel, &state.state_dir).extract_view(
            &profile,
            &dispatcher,
            state.modes.ids(),
        ),
    )
}

pub(crate) async fn patch_runtime_config(
    State(state): State<AppState>,
    Json(patch): Json<RuntimeConfigPatch>,
) -> Result<Json<RuntimeConfigUpdateResponse>, (StatusCode, String)> {
    if let Some(next_dispatcher) = patch.dispatcher {
        save_dispatcher_tunables(&state.state_dir, &next_dispatcher);
        *state
            .dispatcher_defaults
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next_dispatcher;
    }

    let mut next_profile = state.profile.read().await.clone();
    let service = RuntimeConfigService::new(&state.kernel, &state.state_dir);

    RuntimeConfigService::apply_basic_patches(
        &mut next_profile,
        patch.plugin_toggles,
        patch.max_steps_per_turn,
        patch.skills_dirs,
        patch.execution_backend,
    )?;

    ProviderConfigCodec::new(&state.kernel.root_scope()).apply_patch(
        &mut next_profile,
        patch.providers,
        patch.default_provider,
        patch.active_model.as_deref(),
    )?;

    let report = state
        .kernel
        .reconcile(
            next_profile.clone(),
            ReloadMode::Drain(Duration::from_secs(5)),
        )
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "runtime config hot-reconcile failed");
            (StatusCode::BAD_REQUEST, err.to_string())
        })?;

    // Re-register driver-level tools in case `tools.local` reloaded.
    let ctx = WorkbenchContext::new(state.clone());
    for driver in state.modes.iter() {
        driver.register_tools(&ctx);
    }

    // Only persist `profile.patch.toml` after `kernel.reconcile` succeeds.
    service
        .persist_profile_patch(&next_profile)
        .map_err(|err| {
            tracing::warn!(error = %err, "failed to persist profile.patch.toml");
            (StatusCode::INTERNAL_SERVER_ERROR, err)
        })?;

    *state.profile.write().await = next_profile.clone();

    let dispatcher = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let config = service.extract_view(&next_profile, &dispatcher, state.modes.ids());

    let added: Vec<String> = report
        .added
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .collect();
    let reloaded: Vec<String> = report
        .reloaded
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .collect();
    let removed: Vec<String> = report
        .removed
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .collect();
    tracing::info!(
        added = ?added,
        reloaded = ?reloaded,
        removed = ?removed,
        default_provider = %config.default_provider,
        active_model = %config.active_model,
        "runtime config hot-reconciled and persisted"
    );

    Ok(Json(RuntimeConfigUpdateResponse {
        added,
        reloaded,
        removed,
        config,
    }))
}

pub(crate) async fn put_credential(
    State(state): State<AppState>,
    AxumPath(key_ref): AxumPath<String>,
    Json(req): Json<SetCredentialRequest>,
) -> Result<Json<CredentialInfo>, (StatusCode, String)> {
    let store = state
        .kernel
        .root_scope()
        .resolve::<dyn CredentialStore>()
        .ok_or_else(|| {
            tracing::warn!(key_ref = %key_ref, "put_credential rejected: CredentialStore not mounted");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "CredentialStore capability plugin is not mounted".to_owned(),
            )
        })?;
    store.set(&key_ref, &req.secret).map_err(|err| {
        tracing::warn!(key_ref = %key_ref, error = %err, "failed to store credential");
        (StatusCode::BAD_REQUEST, err.to_string())
    })?;
    let info = store.describe(&key_ref);
    tracing::info!(key_ref = %key_ref, source = ?info.source, "stored managed credential");
    Ok(Json(info))
}

pub(crate) async fn delete_credential(
    State(state): State<AppState>,
    AxumPath(key_ref): AxumPath<String>,
) -> Result<Json<CredentialInfo>, (StatusCode, String)> {
    let store = state
        .kernel
        .root_scope()
        .resolve::<dyn CredentialStore>()
        .ok_or_else(|| {
            tracing::warn!(key_ref = %key_ref, "delete_credential rejected: CredentialStore not mounted");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "CredentialStore capability plugin is not mounted".to_owned(),
            )
        })?;
    store.unset(&key_ref).map_err(|err| {
        tracing::warn!(key_ref = %key_ref, error = %err, "failed to unset credential");
        (StatusCode::BAD_REQUEST, err.to_string())
    })?;
    let info = store.describe(&key_ref);
    tracing::info!(key_ref = %key_ref, fallback_source = ?info.source, "removed managed credential");
    Ok(Json(info))
}
