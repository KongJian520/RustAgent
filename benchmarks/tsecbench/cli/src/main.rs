//! Headless `TSecBench` automated evaluation binary (`harness-tsecbench`).
//!
//! Compiles with zero HTTP server (`axum` / `tower-http`) and zero frontend dependencies,
//! extending [`harness_runtime::default_catalog`] with `harness-domain-cyber` and
//! `harness-tools-security-cli`.

mod probe;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Parser;
use harness_bench_tsecbench::{save_summary, TSecBenchClient, TsecBenchConfig, TsecBenchDriver};
use harness_domain_cyber::CyberDomainPlugin;
use harness_kernel::{PluginCatalog, PluginConfigEntry, PluginId, ProfileDocument, ReloadMode};
use harness_orch_blackboard::Orchestrator;
use harness_protocol::{EventEnvelope, HarnessPaths, ToolRegistry};
use harness_runtime::{
    boot_kernel_with_catalog_and_paths, default_catalog, flush_builtin_audit, init_builtin_audit,
    prune_unknown_plugins, wait_for_shutdown_signal, SkillsConfig,
};
use harness_tools_security_cli::SecurityCliToolsPlugin;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser, Default)]
#[command(
    name = "harness-tsecbench",
    version,
    about = "Headless TSecBench automated evaluation runner powered by harness-runtime"
)]
struct TsecArgs {
    /// Layer a TOML profile (repeatable)
    #[arg(short = 'p', long = "profile", value_name = "PATH")]
    profiles: Vec<PathBuf>,
    /// Directory containing `<skill>/SKILL.md` definitions (repeatable; overrides profile dirs)
    #[arg(long = "skills-dir", value_name = "DIR")]
    skills_dirs: Vec<PathBuf>,
    /// Snapshot directory (defaults to host control-plane state dir / tsecbench)
    #[arg(long, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Only run this challenge code (repeatable)
    #[arg(long = "challenge", value_name = "CODE")]
    challenges: Vec<String>,
    /// Attempt at most N challenges
    #[arg(long)]
    limit: Option<usize>,
    /// Initial per-challenge budget in seconds; each newly verified flag adds this much again
    #[arg(long, value_name = "SEC")]
    challenge_time_budget: Option<u64>,
    /// Per-task timeout for bootstrap in seconds (default 180; 0 disables)
    #[arg(long, value_name = "SEC")]
    bootstrap_timeout: Option<u64>,
    /// Bootstrap conclude-phase timeout in seconds (default 30)
    #[arg(long, value_name = "SEC")]
    bootstrap_conclude_timeout: Option<u64>,
    /// Per-task timeout for reason in seconds (default 120)
    #[arg(long, value_name = "SEC")]
    reason_timeout: Option<u64>,
    /// Per-task timeout for explore in seconds (default 420)
    #[arg(long, value_name = "SEC")]
    explore_timeout: Option<u64>,
    /// Explore conclude-phase timeout in seconds (default 120)
    #[arg(long, value_name = "SEC")]
    explore_conclude_timeout: Option<u64>,
    /// Explore up to N open intents concurrently (adaptive ceiling, default 1)
    #[arg(long, value_name = "N")]
    parallel_explores: Option<usize>,
    /// Starting explore concurrency (default 1; escalates on futile completions)
    #[arg(long, value_name = "N")]
    initial_parallel_explores: Option<usize>,
    /// Consecutive non-fact explore completions before raising concurrency by one (0 disables)
    #[arg(long, value_name = "N")]
    escalate_after_futile_rounds: Option<u32>,
    /// Process up to N challenges concurrently (default 3)
    #[arg(long, value_name = "N")]
    concurrent_challenges: Option<usize>,
    /// Root directory for per-challenge workspaces (default /workspace)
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
    /// Max worker tasks per challenge (default 40)
    #[arg(long, value_name = "N")]
    max_iterations: Option<usize>,
    /// Max quick-pass rounds; failed challenges re-enter the queue each round
    #[arg(long, value_name = "N")]
    max_rounds: Option<usize>,
    /// First round (1-indexed) to enable `get_hint` (default 2; 0 disables)
    #[arg(long, value_name = "N")]
    hint_from_round: Option<usize>,
    /// Skip the initial direct-solve task
    #[arg(long)]
    no_bootstrap: bool,
    /// Start from a fresh board instead of resuming a snapshot
    #[arg(long)]
    no_resume: bool,
    /// Optional read-only HTTP probe & Observatory UI bind address (e.g. `0.0.0.0:9090`, or env `AI_HARNESS_PROBE_BIND`)
    #[arg(long, value_name = "ADDR")]
    probe_bind: Option<SocketAddr>,
    /// Run only the read-only probe server against `--state-dir` without executing challenges
    #[arg(long)]
    probe_only: bool,
}

fn resolve_probe_bind(opts: &TsecArgs) -> Result<Option<SocketAddr>> {
    if let Some(bind) = opts.probe_bind {
        return Ok(Some(bind));
    }
    match std::env::var("AI_HARNESS_PROBE_BIND") {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<SocketAddr>()
            .map(Some)
            .with_context(|| format!("invalid AI_HARNESS_PROBE_BIND value `{raw}`")),
        _ => Ok(None),
    }
}

fn build_headless_catalog() -> Result<PluginCatalog> {
    let mut catalog = default_catalog()?;
    catalog.register_fn(SecurityCliToolsPlugin::plugin_id(), || {
        Box::new(SecurityCliToolsPlugin)
    })?;
    catalog.register_fn(CyberDomainPlugin::plugin_id(), || {
        Box::new(CyberDomainPlugin)
    })?;
    Ok(catalog)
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

fn load_tsec_profile(opts: &TsecArgs) -> Result<ProfileDocument> {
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

    if !opts.skills_dirs.is_empty() {
        let dirs: Vec<String> = opts
            .skills_dirs
            .iter()
            .map(|dir| dir.display().to_string())
            .collect();
        profile
            .update_section::<SkillsConfig>(|cfg| cfg.dirs = dirs)
            .context("failed to apply --skills-dir override")?;
    }

    let mut cyber_overlay = ProfileDocument::new();
    cyber_overlay.insert(CyberDomainPlugin::plugin_id(), PluginConfigEntry::enabled());
    Ok(profile.merge(&cyber_overlay))
}

async fn run_probe_only(bind: SocketAddr, state_dir: PathBuf) -> Result<()> {
    let cancel = CancellationToken::new();
    let probe_handle = probe::start_probe_server(bind, state_dir, None, cancel.clone()).await?;
    wait_for_shutdown_signal().await;
    tracing::info!("shutdown signal received; stopping TSecBench probe server");
    cancel.cancel();
    let _ = probe_handle.await;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let opts = TsecArgs::parse();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(
            "info,harness_tsecbench_cli=info,harness_runtime=info,harness_kernel=info,\
             harness_orch_blackboard=info,harness_bench_tsecbench=info",
        )
    });
    let _ = tracing_subscriber::fmt()
        .compact()
        .with_env_filter(filter)
        .try_init();

    let state_dir = opts
        .state_dir
        .clone()
        .unwrap_or_else(|| HarnessPaths::resolve_default_state_dir().join("tsecbench"));

    let probe_bind = resolve_probe_bind(&opts)?;

    if opts.probe_only {
        let bind = probe_bind.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 9090)));
        return run_probe_only(bind, state_dir).await;
    }

    let workspace_root = opts
        .workspace_root
        .clone()
        .unwrap_or_else(|| PathBuf::from("/workspace"));
    let paths = HarnessPaths::default_for_workspace(workspace_root, Some(state_dir.clone()));

    init_builtin_audit(paths.audit_log_path()).context("failed to open audit sink")?;

    let mut profile = load_tsec_profile(&opts)?;
    let catalog = build_headless_catalog()?;
    let pruned = prune_unknown_plugins(&catalog, &mut profile);
    if !pruned.is_empty() {
        let names: Vec<&str> = pruned.iter().map(PluginId::as_str).collect();
        tracing::warn!(
            plugins = ?names,
            "ignoring unknown plugins from tsecbench profile"
        );
    }

    let kernel = boot_kernel_with_catalog_and_paths(catalog, profile, Some(paths))
        .await
        .context("failed to boot headless cyber kernel")?;

    let root = kernel.root_scope();
    let orchestrator = root
        .require::<dyn Orchestrator>()
        .context("orch.blackboard must be enabled for tsecbench")?;
    let registry = root
        .require::<dyn ToolRegistry>()
        .context("tools.local must be enabled so the submit_flag tool can be mounted")?;
    let client = TSecBenchClient::from_env()?;

    let config = tsec_config_from_args(&opts, state_dir.clone());
    let driver = TsecBenchDriver::new(client, orchestrator, Some(registry), config);
    let selection = (!opts.challenges.is_empty()).then_some(opts.challenges.as_slice());

    let cancel = CancellationToken::new();
    let probe_handle = if let Some(bind) = probe_bind {
        let live_rx = root.bus().subscribe::<EventEnvelope>();
        Some(
            probe::start_probe_server(bind, state_dir.clone(), Some(live_rx), cancel.clone())
                .await?,
        )
    } else {
        None
    };
    let signal_cancel = cancel.clone();
    let _signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        tracing::warn!("shutdown signal received; cancelling the current challenge gracefully");
        signal_cancel.cancel();
    });

    let summary = driver
        .run_cancellable(selection, opts.limit, Some(cancel.clone()))
        .await
        .context("TSecBench driver failed")?;
    if let Some(handle) = probe_handle {
        cancel.cancel();
        let _ = handle.await;
    }
    let summary_path = save_summary(&state_dir, &summary).context("failed to save summary")?;
    log_run_summary(&summary, &summary_path);

    kernel
        .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
        .await;
    flush_builtin_audit();
    Ok(())
}

fn log_run_summary(
    summary: &harness_bench_tsecbench::TsecBenchSummary,
    summary_path: &std::path::Path,
) {
    tracing::info!(
        elapsed_secs = format!(
            "{}.{:03}",
            summary.total_elapsed_ms / 1000,
            summary.total_elapsed_ms % 1000
        ),
        challenges = summary.outcomes.len(),
        summary_path = %summary_path.display(),
        "TSecBench run finished"
    );
    for outcome in &summary.outcomes {
        tracing::info!(
            challenge = %outcome.unique_code,
            correct_flags = outcome.correct_flag_count,
            total_flags = outcome.flag_count,
            tasks = outcome.tasks_run,
            stop_reason = ?outcome.stop_reason,
            error = outcome.error.as_deref().unwrap_or(""),
            "challenge outcome"
        );
    }
}
