//! Runtime configuration hot-reconcile, credential management, and model discovery.

mod discovery;
mod providers;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::Json;
use harness_kernel::{
    Kernel, PluginConfigEntry, PluginId, ProfileDocument, ReloadMode, Scope, SettingsRegistry,
    SettingsSection, SettingsSectionSchema,
};
use harness_orch_blackboard::Orchestrator;
use harness_protocol::{
    AgentRunner, CredentialInfo, CredentialStore, ModelProvider, StateStore, ToolRegistry,
};
use harness_runtime::{LocalToolsConfig, ReactRunnerConfig, SkillsConfig};

use super::driver::WorkbenchContext;
use super::runtime::{save_dispatcher_tunables, AppState};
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

        let runner_cfg: ReactRunnerConfig = profile.section().unwrap_or_default();
        let max_steps_per_turn = runner_cfg.max_steps_per_turn;

        let skills_cfg: SkillsConfig = profile.section().unwrap_or_default();
        let skills_dirs = skills_cfg.dirs;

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
        let settings_schemas = scope
            .resolve::<SettingsRegistry>()
            .map(|registry| registry.list())
            .unwrap_or_default();
        let settings_sections = Self::extract_settings_sections(profile);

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
            settings_schemas,
            settings_sections,
            profile_patch_path: self
                .state_dir
                .join("profile.patch.toml")
                .to_string_lossy()
                .into_owned(),
        }
    }

    fn extract_settings_sections(profile: &ProfileDocument) -> BTreeMap<String, serde_json::Value> {
        let mut out = BTreeMap::new();
        for (id, entry) in &profile.plugins {
            let mut table = entry.settings.clone();
            if id.as_str() == "provider.openai"
                && let Some(toml::Value::Array(arr)) = table.get_mut("providers")
            {
                for item in arr {
                    if let Some(tbl) = item.as_table_mut() {
                        tbl.remove("api_key");
                    }
                }
            }
            if let Ok(json_val) = serde_json::to_value(table) {
                out.insert(id.as_str().to_owned(), json_val);
            }
        }
        out
    }

    fn extract_execution_backend(profile: &ProfileDocument) -> ExecutionBackendConfig {
        let local_cfg: LocalToolsConfig = profile.section().unwrap_or_default();
        ExecutionBackendConfig {
            mode: local_cfg.execution_backend,
            docker_image: local_cfg.docker_image,
            docker_network: local_cfg.docker_network,
            docker_read_only_root: local_cfg.docker_read_only_root,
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
            if !next_profile
                .plugins
                .contains_key(&ReactRunnerConfig::plugin_id())
            {
                next_profile.set_section_enabled::<ReactRunnerConfig>(false);
            }
            next_profile
                .update_section::<ReactRunnerConfig>(|cfg| cfg.max_steps_per_turn = steps)
                .map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?;
        }

        if let Some(dirs) = skills_dirs {
            next_profile
                .update_section::<SkillsConfig>(|cfg| cfg.dirs = dirs)
                .map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?;
        }

        if let Some(exec_backend) = execution_backend {
            let mode = if exec_backend.mode.eq_ignore_ascii_case("docker") {
                "docker"
            } else {
                "local"
            };
            next_profile
                .update_section::<LocalToolsConfig>(|cfg| {
                    mode.clone_into(&mut cfg.execution_backend);
                    exec_backend
                        .docker_image
                        .trim()
                        .clone_into(&mut cfg.docker_image);
                    exec_backend
                        .docker_network
                        .trim()
                        .clone_into(&mut cfg.docker_network);
                    cfg.docker_read_only_root = exec_backend.docker_read_only_root;
                })
                .map_err(|err| (StatusCode::BAD_REQUEST, err.to_string()))?;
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

pub(crate) async fn get_config_schemas(
    State(state): State<AppState>,
) -> Json<Vec<SettingsSectionSchema>> {
    Json(state.kernel.settings_registry().list())
}

pub(crate) async fn get_config_sections(
    State(state): State<AppState>,
) -> Json<BTreeMap<String, serde_json::Value>> {
    let profile = state.profile.read().await;
    Json(RuntimeConfigService::extract_settings_sections(&profile))
}

fn json_section_to_toml_table(
    plugin_id: &PluginId,
    values: serde_json::Map<String, serde_json::Value>,
) -> Result<toml::Table, (StatusCode, String)> {
    let mut filtered = serde_json::Map::new();
    for (k, v) in values {
        if !v.is_null() {
            filtered.insert(k, v);
        }
    }
    let toml_val = toml::Value::try_from(serde_json::Value::Object(filtered)).map_err(|err| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid settings payload for `{plugin_id}`: {err}"),
        )
    })?;
    match toml_val {
        toml::Value::Table(table) => Ok(table),
        _ => Err((
            StatusCode::BAD_REQUEST,
            "settings section payload must be a JSON object".to_owned(),
        )),
    }
}

pub(crate) async fn patch_config_section(
    State(state): State<AppState>,
    AxumPath(plugin_id_raw): AxumPath<String>,
    Json(values): Json<serde_json::Map<String, serde_json::Value>>,
) -> Result<Json<RuntimeConfigUpdateResponse>, (StatusCode, String)> {
    let plugin_id = PluginId::try_new(plugin_id_raw.clone()).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            format!("invalid plugin id: {plugin_id_raw}"),
        )
    })?;
    if plugin_id.as_str() == "provider.openai" {
        return Err((
            StatusCode::BAD_REQUEST,
            "provider.openai manages provider slots and credentials; use PATCH /api/runtime/config instead".to_owned(),
        ));
    }
    if state.kernel.settings_registry().get(&plugin_id).is_none() {
        return Err((
            StatusCode::NOT_FOUND,
            format!("no registered settings schema for plugin `{plugin_id}`"),
        ));
    }

    let next_table = json_section_to_toml_table(&plugin_id, values)?;

    let mut next_profile = state.profile.read().await.clone();
    let entry = next_profile
        .plugins
        .entry(plugin_id.clone())
        .or_insert_with(PluginConfigEntry::disabled);
    entry.settings = next_table;

    let report = state
        .kernel
        .reconcile(
            next_profile.clone(),
            ReloadMode::Drain(Duration::from_secs(5)),
        )
        .await
        .map_err(|err| {
            tracing::warn!(plugin = %plugin_id, error = %err, "section hot-reconcile failed");
            (StatusCode::BAD_REQUEST, err.to_string())
        })?;

    let ctx = WorkbenchContext::new(state.clone());
    for driver in state.modes.iter() {
        driver.register_tools(&ctx);
    }

    let service = RuntimeConfigService::new(&state.kernel, &state.state_dir);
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
        plugin = %plugin_id,
        added = ?added,
        reloaded = ?reloaded,
        removed = ?removed,
        "plugin settings section hot-reconciled and persisted"
    );

    Ok(Json(RuntimeConfigUpdateResponse {
        added,
        reloaded,
        removed,
        config,
    }))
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
