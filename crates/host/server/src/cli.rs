//! Shared CLI launch helpers for `harness` workbench binaries.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::Args;
use harness_kernel::{Kernel, PluginCatalog, PluginConfigEntry, PluginId, ProfileDocument};
use harness_protocol::HarnessPaths;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use harness_runtime::{
    boot_kernel_with_catalog_and_paths, init_builtin_audit, prune_unknown_plugins,
    wait_for_shutdown_signal, InboxCapabilityPlugin, LocalCredentialConfig, SkillsConfig,
};

use crate::ServerConfig;

/// Reusable `serve` CLI flags shared across `harness` and domain distributions.
#[derive(Debug, Args)]
pub struct WorkbenchLaunchArgs {
    /// Layer a TOML profile (repeatable)
    #[arg(short = 'p', long = "profile", value_name = "PATH")]
    pub profiles: Vec<PathBuf>,
    /// Directory containing `<skill>/SKILL.md` definitions (repeatable; overrides profile dirs)
    #[arg(long = "skills-dir", value_name = "DIR")]
    pub skills_dirs: Vec<PathBuf>,
    /// Socket address to bind the HTTP/SSE server
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub bind: SocketAddr,
    /// Directory for persisted workbench session state
    #[arg(long, value_name = "DIR")]
    pub state_dir: Option<PathBuf>,
    /// Optional path to built frontend static directory (e.g. `web/dist`)
    #[arg(long, value_name = "DIR")]
    pub static_dir: Option<PathBuf>,
}

impl WorkbenchLaunchArgs {
    /// Initializes tracing with `RUST_LOG` fallback and opens the built-in JSONL audit trail
    /// inside `state_dir` (unless overridden by `AI_HARNESS_AUDIT_LOG`).
    ///
    /// # Errors
    ///
    /// Returns an error if the built-in audit sink cannot be initialized.
    pub fn init_tracing_and_audit(default_filter: &str, state_dir: &Path) -> Result<()> {
        let filter =
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
        let format = std::env::var("AI_HARNESS_LOG_FORMAT").unwrap_or_default();
        match format.trim().to_ascii_lowercase().as_str() {
            "pretty" => {
                let _ = tracing_subscriber::fmt()
                    .pretty()
                    .with_env_filter(filter)
                    .try_init();
            }
            "full" => {
                let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
            }
            _ => {
                let _ = tracing_subscriber::fmt()
                    .compact()
                    .with_env_filter(filter)
                    .try_init();
            }
        }

        let audit_path = std::env::var_os("AI_HARNESS_AUDIT_LOG")
            .filter(|val| !val.is_empty())
            .map_or_else(|| state_dir.join("audit.jsonl"), PathBuf::from);
        init_builtin_audit(audit_path).context("failed to initialize built-in audit trail")?;
        Ok(())
    }

    /// Resolves the host control-plane state directory, defaulting outside the workspace.
    #[must_use]
    pub fn resolve_state_dir(&self) -> PathBuf {
        self.state_dir
            .clone()
            .unwrap_or_else(HarnessPaths::resolve_default_state_dir)
    }

    /// Resolves the static web frontend directory, falling back to `web/dist` when present.
    #[must_use]
    pub fn resolve_static_dir(&self) -> Option<PathBuf> {
        self.static_dir.clone().or_else(|| {
            let default_dist = PathBuf::from("web/dist");
            default_dist.exists().then_some(default_dist)
        })
    }

    /// Loads base profiles, applies persisted `profile.patch.toml` and `--skills-dir` overrides,
    /// and merges required workbench capability plugins plus `extra_plugins`.
    ///
    /// # Errors
    ///
    /// Returns an error if the specified or default profile files cannot be loaded.
    pub fn build_profile(
        &self,
        state_dir: &Path,
        extra_plugins: &[PluginId],
    ) -> Result<ProfileDocument> {
        let mut profile = self.load_base_profile()?;
        Self::merge_persisted_patch(&mut profile, state_dir);
        self.apply_skills_dir_override(&mut profile);

        let mut wb_overlay = ProfileDocument::new();
        for plugin_id in extra_plugins {
            wb_overlay.insert(plugin_id.clone(), PluginConfigEntry::enabled());
        }
        wb_overlay.insert(
            InboxCapabilityPlugin::plugin_id(),
            PluginConfigEntry::enabled(),
        );
        wb_overlay
            .set_section(&LocalCredentialConfig {
                path: Some(state_dir.join(".credentials.toml")),
            })
            .context("failed to configure credentials.local section")?;
        Ok(profile.merge(&wb_overlay))
    }

    /// Prepares the merged profile, prunes plugins absent from `catalog`, and boots the kernel.
    ///
    /// # Errors
    ///
    /// Propagates profile loading and kernel boot failures.
    pub async fn boot_kernel(
        &self,
        catalog: PluginCatalog,
        state_dir: &Path,
        extra_plugins: &[PluginId],
        kernel_label: &str,
    ) -> Result<(Arc<Kernel>, ProfileDocument)> {
        let mut profile = self.build_profile(state_dir, extra_plugins)?;
        let pruned = prune_unknown_plugins(&catalog, &mut profile);
        if !pruned.is_empty() {
            let names: Vec<&str> = pruned.iter().map(PluginId::as_str).collect();
            tracing::warn!(
                plugins = ?names,
                "ignoring unknown or cross-distribution plugins from persisted profile overlay"
            );
        }
        let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let paths =
            HarnessPaths::default_for_workspace(workspace_root, Some(state_dir.to_path_buf()));
        let kernel = boot_kernel_with_catalog_and_paths(catalog, profile.clone(), Some(paths))
            .await
            .with_context(|| format!("failed to boot {kernel_label} kernel"))?;
        Ok((kernel, profile))
    }

    /// Converts launch arguments and resolved runtime paths into a [`ServerConfig`].
    #[must_use]
    pub fn into_server_config(self, profile: ProfileDocument, state_dir: PathBuf) -> ServerConfig {
        let static_dir = self.resolve_static_dir();
        let api_token = std::env::var("HARNESS_API_TOKEN")
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        ServerConfig {
            bind: self.bind,
            profile,
            state_dir,
            static_dir,
            api_token,
        }
    }

    /// Spawns a background task cancelling the returned token on first `Ctrl+C`/`SIGTERM`
    /// and forcing process exit on a second signal.
    #[must_use]
    pub fn spawn_shutdown_handler(server_label: &'static str) -> CancellationToken {
        let cancel = CancellationToken::new();
        let signal_cancel = cancel.clone();
        let _signal_task = tokio::spawn(async move {
            wait_for_shutdown_signal().await;
            tracing::info!(
                "shutdown signal received; stopping {server_label} (press Ctrl+C again to force exit)"
            );
            signal_cancel.cancel();
            wait_for_shutdown_signal().await;
            tracing::warn!("second shutdown signal received; forcing immediate exit");
            std::process::exit(130);
        });
        cancel
    }

    fn load_base_profile(&self) -> Result<ProfileDocument> {
        if !self.profiles.is_empty() {
            return ProfileDocument::load_layers(&self.profiles)
                .context("failed to load specified profiles");
        }
        let layers = [
            PathBuf::from("profiles/base.toml"),
            PathBuf::from("profiles/local-coding.toml"),
        ];
        for layer in &layers {
            if !layer.exists() {
                bail!(
                    "required profile `{}` not found; run from the repository root or pass --profile",
                    layer.display()
                );
            }
        }
        ProfileDocument::load_layers(&layers).context("failed to load default workbench profiles")
    }

    fn merge_persisted_patch(profile: &mut ProfileDocument, state_dir: &Path) {
        let patch_path = state_dir.join("profile.patch.toml");
        if !patch_path.exists() {
            return;
        }
        match ProfileDocument::from_file(&patch_path) {
            Ok(patch) => {
                tracing::info!(
                    path = %patch_path.display(),
                    "loaded persisted profile patch overlay"
                );
                *profile = profile.merge(&patch);
            }
            Err(err) => {
                tracing::warn!(
                    path = %patch_path.display(),
                    error = %err,
                    "failed to load persisted profile.patch.toml; continuing with base profile"
                );
            }
        }
    }

    fn apply_skills_dir_override(&self, profile: &mut ProfileDocument) {
        if self.skills_dirs.is_empty() {
            return;
        }
        let dirs: Vec<String> = self
            .skills_dirs
            .iter()
            .map(|dir| dir.display().to_string())
            .collect();
        if let Err(err) = profile.update_section::<SkillsConfig>(|cfg| cfg.dirs = dirs) {
            tracing::warn!(error = %err, "failed to apply --skills-dir override");
        }
    }
}
