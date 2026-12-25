//! Generic CLI entry point for `ai-harness` (domain-agnostic `serve` web workbench).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use ai_harness::server::{ServerConfig, serve_workbench};
use ai_harness::{init_builtin_audit, wait_for_shutdown_signal};
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use harness_kernel::{PluginConfigEntry, ProfileDocument, ReloadMode};
use harness_skills::SkillsPlugin;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "ai-harness",
    version,
    about = "ai-harness-rs — domain-agnostic modular AI agent microkernel host"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the generic HTTP + SSE web workbench server (Chat mode)
    Serve(ServeArgs),
}

#[derive(Debug, Args)]
struct ServeArgs {
    /// Layer a TOML profile (repeatable)
    #[arg(short = 'p', long = "profile", value_name = "PATH")]
    profiles: Vec<PathBuf>,
    /// Directory containing `<skill>/SKILL.md` definitions (repeatable; overrides profile dirs)
    #[arg(long = "skills-dir", value_name = "DIR")]
    skills_dirs: Vec<PathBuf>,
    /// Socket address to bind the HTTP/SSE server
    #[arg(long, default_value = "127.0.0.1:8787")]
    bind: SocketAddr,
    /// Directory for persisted workbench session state
    #[arg(long, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Optional path to built frontend static directory (e.g. `web/dist`)
    #[arg(long, value_name = "DIR")]
    static_dir: Option<PathBuf>,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,ai_harness=info,harness_kernel=info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn apply_skills_dir_override(profile: &mut ProfileDocument, dirs: &[PathBuf]) {
    if dirs.is_empty() {
        return;
    }
    let mut settings = toml::Table::new();
    settings.insert(
        "dirs".into(),
        toml::Value::Array(
            dirs.iter()
                .map(|dir| toml::Value::String(dir.display().to_string()))
                .collect(),
        ),
    );
    let mut overlay = ProfileDocument::new();
    overlay.insert(
        SkillsPlugin::plugin_id(),
        PluginConfigEntry::with_settings(settings),
    );
    *profile = profile.merge(&overlay);
}

async fn run_serve(opts: ServeArgs) -> Result<()> {
    let mut profile = if opts.profiles.is_empty() {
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
        ProfileDocument::load_layers(&layers)
            .context("failed to load default workbench profiles")?
    } else {
        ProfileDocument::load_layers(&opts.profiles).context("failed to load specified profiles")?
    };
    let state_dir = opts
        .state_dir
        .unwrap_or_else(|| PathBuf::from(".harness/workbench"));

    let patch_path = state_dir.join("profile.patch.toml");
    if patch_path.exists() {
        match ProfileDocument::from_file(&patch_path) {
            Ok(patch) => {
                tracing::info!(path = %patch_path.display(), "loaded persisted profile patch overlay");
                profile = profile.merge(&patch);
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

    apply_skills_dir_override(&mut profile, &opts.skills_dirs);

    let mut wb_overlay = ProfileDocument::new();
    wb_overlay.insert(
        ai_harness::InboxCapabilityPlugin::plugin_id(),
        PluginConfigEntry::enabled(),
    );
    let mut cred_settings = toml::Table::new();
    cred_settings.insert(
        "path".into(),
        toml::Value::String(
            state_dir
                .join(".credentials.toml")
                .to_string_lossy()
                .into_owned(),
        ),
    );
    wb_overlay.insert(
        harness_kernel::PluginId::from_static(ai_harness::CREDENTIAL_PLUGIN_ID),
        PluginConfigEntry::with_settings(cred_settings),
    );
    profile = profile.merge(&wb_overlay);

    let catalog = ai_harness::default_catalog().context("failed to build ai-harness catalog")?;
    let pruned = ai_harness::prune_unknown_plugins(&catalog, &mut profile);
    if !pruned.is_empty() {
        let names: Vec<&str> = pruned
            .iter()
            .map(harness_kernel::PluginId::as_str)
            .collect();
        tracing::warn!(
            plugins = ?names,
            "ignoring unknown or cross-distribution plugins from persisted profile overlay"
        );
    }

    let kernel = ai_harness::boot_kernel_with_catalog(catalog, profile.clone())
        .await
        .context("failed to boot ai-harness kernel")?;
    let static_dir = opts.static_dir.or_else(|| {
        let default_dist = PathBuf::from("web/dist");
        default_dist.exists().then_some(default_dist)
    });

    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let _signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        tracing::info!(
            "shutdown signal received; stopping workbench server (press Ctrl+C again to force exit)"
        );
        signal_cancel.cancel();
        wait_for_shutdown_signal().await;
        tracing::warn!("second shutdown signal received; forcing immediate exit");
        std::process::exit(130);
    });

    let result = serve_workbench(
        std::sync::Arc::clone(&kernel),
        ServerConfig {
            bind: opts.bind,
            profile,
            state_dir,
            static_dir,
        },
        cancel,
    )
    .await;

    kernel
        .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
        .await;
    result
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_tracing();

    let audit_path = std::env::var_os("AI_HARNESS_AUDIT_LOG")
        .map_or_else(|| PathBuf::from(".harness/audit.jsonl"), PathBuf::from);
    init_builtin_audit(audit_path).context("failed to initialize built-in audit trail")?;

    let result = match cli.command {
        Command::Serve(args) => run_serve(args).await,
    };
    harness_protocol::audit::flush_audit_sink();
    result
}
