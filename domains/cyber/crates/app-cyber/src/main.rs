//! Cyber distribution binary (`ai-harness-cyber`) composing the generic `ai-harness`
//! microkernel host with `harness-domain-cyber`, `harness-domain-cyber-web` (`SolveDriver`),
//! `harness-tools-security-cli`, and `harness-bench-tsecbench`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ai_harness::server::{ServerConfig, WorkbenchBuilder};
use ai_harness::{
    boot_kernel_with_catalog, default_catalog, init_builtin_audit, wait_for_shutdown_signal,
};
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use harness_bench_tsecbench::{TSecBenchClient, TsecBenchConfig, TsecBenchDriver, save_summary};
use harness_domain_cyber::CyberDomainPlugin;
use harness_domain_cyber_web::{SolveDriver, cyber_default_dispatcher_tunables};
use harness_kernel::{PluginCatalog, PluginConfigEntry, ProfileDocument, ReloadMode};
use harness_orch_blackboard::{BlackboardPlugin, Orchestrator};
use harness_protocol::ToolRegistry;
use harness_skills::SkillsPlugin;
use harness_tools_security_cli::SecurityCliToolsPlugin;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "ai-harness-cyber",
    version,
    about = "ai-harness Cyber distribution — autonomous security workbench & TSecBench runner"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the Cyber HTTP + SSE workbench server (`chat` + `solve` modes)
    Serve(ServeArgs),
    /// Run the local-mode `TSecBench` evaluation driver
    Tsecbench(Box<TsecArgs>),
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
    /// Directory for persisted workbench boards and session state
    #[arg(long, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Optional path to built frontend static directory (e.g. `web/dist`)
    #[arg(long, value_name = "DIR")]
    static_dir: Option<PathBuf>,
}

#[derive(Debug, Args, Default)]
struct TsecArgs {
    /// Layer a TOML profile (repeatable)
    #[arg(short = 'p', long = "profile", value_name = "PATH")]
    profiles: Vec<PathBuf>,
    /// Directory containing `<skill>/SKILL.md` definitions (repeatable; overrides profile dirs)
    #[arg(long = "skills-dir", value_name = "DIR")]
    skills_dirs: Vec<PathBuf>,
    /// Snapshot directory (default .harness/tsecbench)
    #[arg(long, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Only run this challenge code (repeatable)
    #[arg(long = "challenge", value_name = "CODE")]
    challenges: Vec<String>,
    /// Attempt at most N challenges
    #[arg(long)]
    limit: Option<usize>,
    /// Initial per-challenge budget in seconds
    #[arg(long, value_name = "SEC")]
    challenge_time_budget: Option<u64>,
    /// Per-task timeout for bootstrap in seconds
    #[arg(long, value_name = "SEC")]
    bootstrap_timeout: Option<u64>,
    /// Bootstrap conclude-phase timeout in seconds
    #[arg(long, value_name = "SEC")]
    bootstrap_conclude_timeout: Option<u64>,
    /// Per-task timeout for reason in seconds
    #[arg(long, value_name = "SEC")]
    reason_timeout: Option<u64>,
    /// Per-task timeout for explore in seconds
    #[arg(long, value_name = "SEC")]
    explore_timeout: Option<u64>,
    /// Explore conclude-phase timeout in seconds
    #[arg(long, value_name = "SEC")]
    explore_conclude_timeout: Option<u64>,
    /// Explore up to N open intents concurrently
    #[arg(long, value_name = "N")]
    parallel_explores: Option<usize>,
    /// Starting explore concurrency
    #[arg(long, value_name = "N")]
    initial_parallel_explores: Option<usize>,
    /// Consecutive non-fact explore completions before raising concurrency
    #[arg(long, value_name = "N")]
    escalate_after_futile_rounds: Option<u32>,
    /// Process up to N challenges concurrently
    #[arg(long, value_name = "N")]
    concurrent_challenges: Option<usize>,
    /// Root directory for per-challenge workspaces
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    /// Named model-provider slot for bootstrap tasks
    #[arg(long, value_name = "NAME")]
    bootstrap_provider: Option<String>,
    /// Named model-provider slot for reason tasks
    #[arg(long, value_name = "NAME")]
    reason_provider: Option<String>,
    /// Named model-provider slot for explore tasks
    #[arg(long, value_name = "NAME")]
    explore_provider: Option<String>,
    /// Overall wall-clock budget across challenges in seconds
    #[arg(long, value_name = "SEC")]
    overall_time_budget: Option<u64>,
    /// Max worker tasks per challenge
    #[arg(long, value_name = "N")]
    max_iterations: Option<usize>,
    /// Max quick-pass rounds
    #[arg(long, value_name = "N")]
    max_rounds: Option<usize>,
    /// First round (1-indexed) to enable `get_hint` (0 disables)
    #[arg(long, value_name = "N")]
    hint_from_round: Option<usize>,
    /// Skip the initial direct-solve task
    #[arg(long)]
    no_bootstrap: bool,
    /// Start from a fresh board instead of resuming a snapshot
    #[arg(long)]
    no_resume: bool,
}

fn cyber_catalog() -> Result<PluginCatalog> {
    let mut catalog = default_catalog()?;
    catalog.register_fn(CyberDomainPlugin::plugin_id(), || {
        Box::new(CyberDomainPlugin)
    })?;
    catalog.register_fn(SecurityCliToolsPlugin::plugin_id(), || {
        Box::new(SecurityCliToolsPlugin)
    })?;
    Ok(catalog)
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(
            "info,ai_harness=info,ai_harness_cyber=info,harness_kernel=info,\
             harness_orch_blackboard=info,harness_domain_cyber_web=info,\
             harness_bench_tsecbench=info",
        )
    });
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
    wb_overlay.insert(BlackboardPlugin::plugin_id(), PluginConfigEntry::enabled());
    wb_overlay.insert(CyberDomainPlugin::plugin_id(), PluginConfigEntry::enabled());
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

    let catalog = cyber_catalog()?;
    let pruned = ai_harness::prune_unknown_plugins(&catalog, &mut profile);
    if !pruned.is_empty() {
        let names: Vec<&str> = pruned
            .iter()
            .map(harness_kernel::PluginId::as_str)
            .collect();
        tracing::warn!(
            plugins = ?names,
            "ignoring unknown or legacy plugins from persisted profile overlay"
        );
    }

    let kernel = boot_kernel_with_catalog(catalog, profile.clone())
        .await
        .context("failed to boot ai-harness-cyber kernel")?;
    let static_dir = opts.static_dir.or_else(|| {
        let default_dist = PathBuf::from("web/dist");
        default_dist.exists().then_some(default_dist)
    });

    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let _signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        tracing::info!("shutdown signal received; stopping cyber workbench server");
        signal_cancel.cancel();
        wait_for_shutdown_signal().await;
        tracing::warn!("second shutdown signal received; forcing immediate exit");
        std::process::exit(130);
    });

    let result = WorkbenchBuilder::new(
        Arc::clone(&kernel),
        ServerConfig {
            bind: opts.bind,
            profile,
            state_dir,
            static_dir,
        },
    )
    .with_default_dispatcher_tunables(cyber_default_dispatcher_tunables())
    .with_driver(SolveDriver)
    .serve(cancel)
    .await;

    kernel
        .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
        .await;
    result
}

fn tsec_config_from_args(opts: &TsecArgs, state_dir: PathBuf) -> TsecBenchConfig {
    let hint_from_round = match opts.hint_from_round {
        Some(0) => None,
        Some(round) => Some(round),
        None => Some(2),
    };
    TsecBenchConfig {
        state_dir,
        bootstrap_enabled: !opts.no_bootstrap,
        max_iterations: opts.max_iterations.unwrap_or(40),
        resume: !opts.no_resume,
        max_rounds: opts.max_rounds,
        hint_from_round,
        challenge_time_budget_secs: opts.challenge_time_budget,
        bootstrap_timeout_secs: opts.bootstrap_timeout.or(Some(180)),
        bootstrap_conclude_timeout_secs: opts.bootstrap_conclude_timeout.or(Some(30)),
        reason_timeout_secs: opts.reason_timeout.or(Some(120)),
        explore_timeout_secs: opts.explore_timeout.or(Some(420)),
        explore_conclude_timeout_secs: opts.explore_conclude_timeout.or(Some(120)),
        max_parallel_explores: opts.parallel_explores.unwrap_or(1),
        initial_parallel_explores: opts.initial_parallel_explores.unwrap_or(1),
        escalate_after_futile_rounds: opts.escalate_after_futile_rounds.unwrap_or(2),
        max_concurrent_challenges: opts.concurrent_challenges.unwrap_or(3),
        challenge_workspace_root: opts
            .workspace_root
            .clone()
            .unwrap_or_else(|| PathBuf::from("/workspace")),
        bootstrap_provider: opts.bootstrap_provider.clone(),
        reason_provider: opts.reason_provider.clone(),
        explore_provider: opts.explore_provider.clone(),
        overall_time_budget_secs: opts.overall_time_budget,
        ..TsecBenchConfig::default()
    }
}

async fn run_tsecbench(opts: TsecArgs) -> Result<()> {
    let mut profile = if opts.profiles.is_empty() {
        let layers = [
            PathBuf::from("profiles/base.toml"),
            PathBuf::from("profiles/local-coding.toml"),
            PathBuf::from("profiles/tsecbench.toml"),
        ];
        for layer in &layers {
            if !layer.exists() {
                bail!(
                    "required profile `{}` not found; run from the repository root or pass --profile",
                    layer.display()
                );
            }
        }
        ProfileDocument::load_layers(&layers).context("failed to load tsecbench profiles")?
    } else {
        ProfileDocument::load_layers(&opts.profiles).context("failed to load specified profiles")?
    };
    apply_skills_dir_override(&mut profile, &opts.skills_dirs);

    let mut cyber_overlay = ProfileDocument::new();
    cyber_overlay.insert(CyberDomainPlugin::plugin_id(), PluginConfigEntry::enabled());
    profile = profile.merge(&cyber_overlay);

    let kernel = boot_kernel_with_catalog(cyber_catalog()?, profile)
        .await
        .context("failed to boot ai-harness-cyber kernel")?;
    let root = kernel.root_scope();
    let orchestrator = root
        .require::<dyn Orchestrator>()
        .context("orch.blackboard must be enabled (and runner.react available) for tsecbench")?;
    let registry = root
        .require::<dyn ToolRegistry>()
        .context("tools.local must be enabled so the submit_flag tool can be mounted")?;
    let client = TSecBenchClient::from_env().map_err(anyhow::Error::msg)?;

    let state_dir = opts
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".harness/tsecbench"));
    let config = tsec_config_from_args(&opts, state_dir.clone());
    let driver = TsecBenchDriver::new(client, orchestrator, Some(registry), config);
    let selection = (!opts.challenges.is_empty()).then_some(opts.challenges.as_slice());

    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let _signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        tracing::warn!("shutdown signal received; cancelling the current challenge gracefully");
        signal_cancel.cancel();
    });
    let summary = driver
        .run_cancellable(selection, opts.limit, Some(cancel))
        .await
        .context("TSecBench driver failed")?;
    let summary_path = save_summary(&state_dir, &summary).context("failed to save summary")?;

    println!(
        "\nTSecBench run finished in {}.{:03}s — {} challenge(s) attempted",
        summary.total_elapsed_ms / 1000,
        summary.total_elapsed_ms % 1000,
        summary.outcomes.len()
    );
    for outcome in &summary.outcomes {
        println!(
            "  {:<24} flags {}/{}  tasks={:<3} {:<14} {}",
            outcome.unique_code,
            outcome.correct_flag_count,
            outcome.flag_count,
            outcome.tasks_run,
            outcome
                .stop_reason
                .map_or_else(|| "-".to_owned(), |reason| format!("{reason:?}")),
            outcome.error.as_deref().unwrap_or("")
        );
    }
    println!("summary: {}", summary_path.display());

    kernel
        .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
        .await;
    Ok(())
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
        Command::Tsecbench(args) => run_tsecbench(*args).await,
    };
    harness_protocol::audit::flush_audit_sink();
    result
}
