//! Runtime configuration hot-reconcile, credential management, and model discovery.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use harness_kernel::{Kernel, PluginConfigEntry, PluginId, ProfileDocument, ReloadMode, Scope};
use harness_orch_blackboard::Orchestrator;
use harness_protocol::{
    AgentRunner, CredentialInfo, CredentialSource, CredentialStore, ModelProvider, StateStore,
    ToolRegistry, now_unix_ms,
};

use super::runtime::{AppState, save_dispatcher_tunables};
use super::types::{
    DiscoverModelsRequest, DiscoverModelsResponse, DispatcherTunables, ExecutionBackendConfig,
    KernelSlotView, PluginRuntimeView, ProviderEntryView, RuntimeConfigPatch,
    RuntimeConfigUpdateResponse, RuntimeConfigView, SetCredentialRequest,
};

fn preset_defaults(preset: &str) -> (&'static str, &'static str, &'static str) {
    match preset {
        "deepseek" => (
            "https://api.deepseek.com/v1",
            "deepseek-reasoner",
            "DEEPSEEK_API_KEY",
        ),
        "openai" => ("https://api.openai.com/v1", "gpt-4o", "OPENAI_API_KEY"),
        "openrouter" => (
            "https://openrouter.ai/api/v1",
            "anthropic/claude-sonnet-4",
            "OPENROUTER_API_KEY",
        ),
        "ollama" => (
            "http://127.0.0.1:11434/v1",
            "qwen2.5-coder:14b",
            "OLLAMA_API_KEY",
        ),
        _ => ("", "", "OPENAI_API_KEY"),
    }
}

fn inspect_credential(scope: &Scope, key_ref: &str) -> CredentialInfo {
    if let Some(store) = scope.resolve::<dyn CredentialStore>() {
        return store.describe(key_ref);
    }
    match std::env::var(key_ref) {
        Ok(val) if !val.trim().is_empty() => CredentialInfo {
            key_ref: key_ref.to_owned(),
            configured: true,
            source: CredentialSource::Env,
            masked_preview: None,
            writable: false,
        },
        _ => CredentialInfo {
            key_ref: key_ref.to_owned(),
            configured: false,
            source: CredentialSource::None,
            masked_preview: None,
            writable: false,
        },
    }
}

fn persist_profile_patch(
    state_dir: &std::path::Path,
    profile: &ProfileDocument,
) -> Result<(), String> {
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
    std::fs::create_dir_all(state_dir)
        .map_err(|err| format!("failed to create state dir {}: {err}", state_dir.display()))?;
    let target = state_dir.join("profile.patch.toml");
    let tmp = state_dir.join("profile.patch.toml.tmp");
    std::fs::write(&tmp, serialized)
        .map_err(|err| format!("failed to write {}: {err}", tmp.display()))?;
    std::fs::rename(&tmp, &target)
        .map_err(|err| format!("failed to replace {}: {err}", target.display()))?;
    Ok(())
}

fn normalize_modality_list(raw: &[String]) -> Vec<String> {
    let mut out = vec!["text".to_owned()];
    if raw
        .iter()
        .any(|m| m.trim().eq_ignore_ascii_case("image"))
    {
        out.push("image".to_owned());
    }
    out
}

pub(crate) fn extract_runtime_config(
    kernel: &Kernel,
    profile: &ProfileDocument,
    dispatcher: &DispatcherTunables,
    state_dir: &std::path::Path,
) -> RuntimeConfigView {
    let scope = kernel.root_scope();
    let mut default_provider = String::new();
    let mut providers = Vec::new();

    if let Some(entry) = profile.plugins.get(&PluginId::from_static("provider.openai")) {
        default_provider = entry
            .settings
            .get("default")
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(arr) = entry
            .settings
            .get("providers")
            .and_then(toml::Value::as_array)
        {
            for item in arr {
                let Some(tbl) = item.as_table() else {
                    continue;
                };
                let name = tbl
                    .get("name")
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if name.is_empty() {
                    continue;
                }
                let preset = tbl
                    .get("preset")
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let (def_url, def_model, _) = preset_defaults(&preset);
                let base_url = tbl
                    .get("base_url")
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(def_url)
                    .to_owned();
                let mut models: Vec<String> = tbl
                    .get("models")
                    .and_then(toml::Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(toml::Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let default_model = tbl
                    .get("default_model")
                    .or_else(|| tbl.get("model"))
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| models.first().cloned())
                    .unwrap_or_else(|| def_model.to_owned());
                if models.is_empty() && !default_model.is_empty() {
                    models.push(default_model.clone());
                }
                let fallback_ref = format!("harness.cred.{name}");
                let api_key_env = tbl
                    .get("api_key_env")
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map_or(fallback_ref, ToOwned::to_owned);
                let timeout_secs = tbl
                    .get("timeout_secs")
                    .and_then(toml::Value::as_integer)
                    .and_then(|v| u64::try_from(v).ok())
                    .unwrap_or(120);
                let max_concurrency = tbl
                    .get("max_concurrency")
                    .and_then(toml::Value::as_integer)
                    .and_then(|v| usize::try_from(v).ok());
                let mut model_modalities = BTreeMap::new();
                if let Some(mod_tbl) = tbl
                    .get("model_modalities")
                    .and_then(toml::Value::as_table)
                {
                    for (model_id, val) in mod_tbl {
                        let key = model_id.trim();
                        if key.is_empty() {
                            continue;
                        }
                        if let Some(items) = val.as_array() {
                            let raw: Vec<String> = items
                                .iter()
                                .filter_map(toml::Value::as_str)
                                .map(ToOwned::to_owned)
                                .collect();
                            model_modalities.insert(key.to_owned(), normalize_modality_list(&raw));
                        }
                    }
                }
                let credential = inspect_credential(&scope, &api_key_env);
                providers.push(ProviderEntryView {
                    is_default: !default_provider.is_empty() && name == default_provider,
                    name,
                    preset,
                    base_url,
                    default_model,
                    models,
                    model_modalities,
                    api_key_env,
                    timeout_secs,
                    max_concurrency,
                    credential,
                });
            }
        }
    }
    if default_provider.is_empty()
        && let Some(first) = providers.first_mut()
    {
        first.is_default = true;
        default_provider.clone_from(&first.name);
    }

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
        .map(|p| {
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
        })
        .unwrap_or_else(|| "mounted".to_owned());

    let kernel_slots = vec![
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
                format!("{} tools", loaded_tools.len())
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
    ];

    let active_model = providers
        .iter()
        .find(|p| p.is_default)
        .or_else(|| providers.first())
        .map(|p| {
            if !p.default_model.is_empty() {
                p.default_model.clone()
            } else {
                p.models.first().cloned().unwrap_or_default()
            }
        })
        .unwrap_or_default();

    let local_settings = profile
        .plugins
        .get(&PluginId::from_static("tools.local"))
        .map(|e| &e.settings);
    let execution_backend = ExecutionBackendConfig {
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
    };

    RuntimeConfigView {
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
        profile_patch_path: state_dir
            .join("profile.patch.toml")
            .to_string_lossy()
            .into_owned(),
    }
}


pub(crate) async fn get_runtime_config(State(state): State<AppState>) -> Json<RuntimeConfigView> {
    let profile = state.profile.read().await;
    let dispatcher = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Json(extract_runtime_config(
        &state.kernel,
        &profile,
        &dispatcher,
        &state.state_dir,
    ))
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

    if let Some(toggles) = patch.plugin_toggles {
        for (id_str, enabled) in toggles {
            let Ok(plugin_id) = PluginId::try_new(id_str.clone()) else {
                return Err((StatusCode::BAD_REQUEST, format!("invalid plugin id: {id_str}")));
            };
            let entry = next_profile
                .plugins
                .entry(plugin_id)
                .or_insert_with(PluginConfigEntry::disabled);
            entry.enabled = enabled;
        }
    }

    if let Some(steps) = patch.max_steps_per_turn {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("runner.react"))
            .or_insert_with(PluginConfigEntry::disabled);
        entry
            .settings
            .insert("max_steps_per_turn".into(), toml::Value::Integer(i64::from(steps)));
    }

    if let Some(dirs) = patch.skills_dirs {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("skills"))
            .or_insert_with(PluginConfigEntry::enabled);
        entry.settings.insert(
            "dirs".into(),
            toml::Value::Array(dirs.into_iter().map(toml::Value::String).collect()),
        );
    }

    if let Some(exec_backend) = patch.execution_backend {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("tools.local"))
            .or_insert_with(PluginConfigEntry::enabled);
        let mode = if exec_backend.mode.eq_ignore_ascii_case("docker") {
            "docker"
        } else {
            "local"
        };
        entry
            .settings
            .insert("execution_backend".into(), toml::Value::String(mode.to_owned()));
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

    if patch.providers.is_some() || patch.default_provider.is_some() || patch.active_model.is_some() {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("provider.openai"))
            .or_insert_with(PluginConfigEntry::enabled);

        if let Some(providers) = patch.providers {
            let cred_store = state.kernel.root_scope().resolve::<dyn CredentialStore>();
            let mut used_key_refs = std::collections::HashSet::<String>::new();
            let mut seq: usize = 0;
            let mut arr = Vec::with_capacity(providers.len());
            for prov in providers {
                let trimmed_name = prov.name.trim();
                if trimmed_name.is_empty() {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "provider name must not be empty".to_owned(),
                    ));
                }
                let mut tbl = toml::Table::new();
                tbl.insert("name".into(), toml::Value::String(trimmed_name.to_owned()));
                let is_deepseek = prov.preset.as_deref().map(str::trim) == Some("deepseek");
                if is_deepseek {
                    tbl.insert("preset".into(), toml::Value::String("deepseek".to_owned()));
                }
                if let Some(base_url) = prov.base_url.as_deref().map(str::trim)
                    && !base_url.is_empty()
                {
                    tbl.insert("base_url".into(), toml::Value::String(base_url.to_owned()));
                }
                let cleaned_models: Vec<String> = prov
                    .models
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty())
                    .collect();
                if !cleaned_models.is_empty() {
                    tbl.insert(
                        "models".into(),
                        toml::Value::Array(
                            cleaned_models
                                .iter()
                                .cloned()
                                .map(toml::Value::String)
                                .collect(),
                        ),
                    );
                }
                if let Some(modalities_map) = prov.model_modalities {
                    let mut mod_tbl = toml::Table::new();
                    for (model_id, raw_mods) in modalities_map {
                        let key = model_id.trim();
                        if key.is_empty() {
                            continue;
                        }
                        let normalized = normalize_modality_list(&raw_mods);
                        mod_tbl.insert(
                            key.to_owned(),
                            toml::Value::Array(
                                normalized.into_iter().map(toml::Value::String).collect(),
                            ),
                        );
                    }
                    if !mod_tbl.is_empty() {
                        tbl.insert("model_modalities".into(), toml::Value::Table(mod_tbl));
                    }
                }
                let effective_default_model = prov
                    .default_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| cleaned_models.first().cloned());
                if let Some(model) = effective_default_model {
                    tbl.insert("default_model".into(), toml::Value::String(model));
                }
                let resolved_key_ref = match prov
                    .api_key_env
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(explicit) if !used_key_refs.contains(explicit) => explicit.to_owned(),
                    _ => loop {
                        seq += 1;
                        let cand = format!("harness.cred.{}-{seq}", now_unix_ms());
                        if !used_key_refs.contains(&cand) {
                            break cand;
                        }
                    },
                };
                used_key_refs.insert(resolved_key_ref.clone());
                if let Some(secret) = prov
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let store = cred_store.as_ref().ok_or_else(|| {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            "CredentialStore capability plugin is not mounted".to_owned(),
                        )
                    })?;
                    store.set(&resolved_key_ref, secret).map_err(|err| {
                        tracing::warn!(
                            provider = %trimmed_name,
                            key_ref = %resolved_key_ref,
                            error = %err,
                            "failed to store provider api key"
                        );
                        (StatusCode::BAD_REQUEST, err.to_string())
                    })?;
                }
                tbl.insert("api_key_env".into(), toml::Value::String(resolved_key_ref));
                if let Some(timeout) = prov.timeout_secs {
                    tbl.insert(
                        "timeout_secs".into(),
                        toml::Value::Integer(i64::try_from(timeout).unwrap_or(120)),
                    );
                }
                if let Some(max_c) = prov.max_concurrency
                    && max_c > 0
                {
                    tbl.insert(
                        "max_concurrency".into(),
                        toml::Value::Integer(i64::try_from(max_c).unwrap_or(1)),
                    );
                }
                arr.push(toml::Value::Table(tbl));
            }
            entry.settings.insert("providers".into(), toml::Value::Array(arr));
        }

        if let Some(def) = patch.default_provider {
            let trimmed = def.trim();
            if trimmed.is_empty() {
                entry.settings.remove("default");
            } else {
                entry
                    .settings
                    .insert("default".into(), toml::Value::String(trimmed.to_owned()));
            }
        }

        if let Some(active_model) = patch.active_model.as_deref().map(str::trim)
            && !active_model.is_empty()
        {
            let active_prov_name = entry
                .settings
                .get("default")
                .and_then(toml::Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(toml::Value::Array(arr)) = entry.settings.get_mut("providers") {
                let target_idx = arr
                    .iter()
                    .position(|v| {
                        active_prov_name.as_deref().is_some_and(|want| {
                            v.get("name").and_then(toml::Value::as_str) == Some(want)
                        })
                    })
                    .or_else(|| (!arr.is_empty()).then_some(0));
                if let Some(idx) = target_idx
                    && let Some(tbl) = arr[idx].as_table_mut()
                {
                    tbl.insert(
                        "default_model".into(),
                        toml::Value::String(active_model.to_owned()),
                    );
                }
            }
        }
    }

    let report = state
        .kernel
        .reconcile(next_profile.clone(), ReloadMode::Drain(Duration::from_secs(5)))
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "runtime config hot-reconcile failed");
            (StatusCode::BAD_REQUEST, err.to_string())
        })?;

    // Re-register workbench-level tools (such as `report_flag`) in case `tools.local` reloaded.
    for driver in state.modes.iter() {
        driver.register_tools(&state);
    }

    // Only persist `profile.patch.toml` after `kernel.reconcile` succeeds.
    persist_profile_patch(&state.state_dir, &next_profile).map_err(|err| {
        tracing::warn!(error = %err, "failed to persist profile.patch.toml");
        (StatusCode::INTERNAL_SERVER_ERROR, err)
    })?;

    *state.profile.write().await = next_profile.clone();

    let dispatcher = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let config = extract_runtime_config(
        &state.kernel,
        &next_profile,
        &dispatcher,
        &state.state_dir,
    );

    let added: Vec<String> = report.added.into_iter().map(|p| p.as_str().to_owned()).collect();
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
        (StatusCode::BAD_GATEWAY, format!("请求 {endpoint} 失败: {err}"))
    })?;
    let status = resp.status();
    let body = resp.text().await.map_err(|err| {
        tracing::warn!(endpoint = %endpoint, error = %err, "failed to read model discovery response body");
        (StatusCode::BAD_GATEWAY, err.to_string())
    })?;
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
        let ui_detail = serde_json::from_str::<serde_json::Value>(&body)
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

    let parsed: serde_json::Value = serde_json::from_str(&body).map_err(|err| {
        tracing::warn!(endpoint = %endpoint, error = %err, "failed to parse model discovery JSON");
        (
            StatusCode::BAD_GATEWAY,
            format!("模型列表 JSON 解析失败: {err}"),
        )
    })?;
    let mut models: Vec<String> = parsed
        .get("data")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
        .map(ToOwned::to_owned)
        .collect();
    models.sort();
    models.dedup();
    tracing::info!(endpoint = %endpoint, count = models.len(), "discovered provider models");
    Ok(Json(DiscoverModelsResponse { models }))
}

