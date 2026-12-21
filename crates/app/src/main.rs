//! CLI entry point launching `ai-harness-rs`: console mode, the Web console and the
//! `tsecbench` local-mode evaluation driver. Argument parsing is handled by `clap`.

use std::path::PathBuf;
use std::time::Duration;

use ai_harness::{boot_kernel, build_demo_profile, init_builtin_audit};
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use harness_bench_tsecbench::{TSecBenchClient, TsecBenchConfig, TsecBenchDriver, save_summary};
use harness_kernel::{PluginConfigEntry, PluginId, ProfileDocument, ReloadMode};
use harness_protocol::{Orchestrator, ToolRegistry};
use harness_web::{BoundWebServer, WebConsolePlugin};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "ai-harness",
    version,
    about = "ai-harness-rs — Cordis-inspired modular AI agent harness"
)]
struct Cli {
    #[command(flatten)]
    console: ConsoleArgs,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Args, Default)]
struct ConsoleArgs {
    /// Layer a TOML profile file (repeatable)
    #[arg(short = 'p', long = "profile", value_name = "PATH")]
    profiles: Vec<PathBuf>,
    /// Use the built-in zero-API-key streaming demo model
    #[arg(long)]
    demo: bool,
    /// Override Web console bind address (default 127.0.0.1:3000)
    #[arg(long, value_name = "ADDR")]
    bind: Option<String>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the local-mode `TSecBench` evaluation driver
    Tsecbench(TsecArgs),
}

#[derive(Debug, Args, Default)]
struct TsecArgs {
    /// Layer a TOML profile (repeatable)
    #[arg(short = 'p', long = "profile", value_name = "PATH")]
    profiles: Vec<PathBuf>,
    /// Snapshot directory (default .harness/tsecbench)
    #[arg(long, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Only run this challenge code (repeatable)
    #[arg(long = "challenge", value_name = "CODE")]
    challenges: Vec<String>,
    /// Attempt at most N challenges
    #[arg(long)]
    limit: Option<usize>,
    /// Per-challenge dispatcher wall-clock budget in seconds
    #[arg(long, value_name = "SEC")]
    challenge_time_budget: Option<u64>,
    /// Per-task timeout for bootstrap in seconds (Cairn default 120; 0 disables)
    #[arg(long, value_name = "SEC")]
    bootstrap_timeout: Option<u64>,
    /// Bootstrap conclude-phase timeout in seconds (Cairn default 30)
    #[arg(long, value_name = "SEC")]
    bootstrap_conclude_timeout: Option<u64>,
    /// Per-task timeout for reason in seconds (Cairn default 45; no conclude fallback)
    #[arg(long, value_name = "SEC")]
    reason_timeout: Option<u64>,
    /// Per-task timeout for explore in seconds (Cairn default 600)
    #[arg(long, value_name = "SEC")]
    explore_timeout: Option<u64>,
    /// Explore conclude-phase timeout in seconds (Cairn default 120)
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
    /// Process up to N challenges concurrently (default 3; platform allows 3 active containers)
    #[arg(long, value_name = "N")]
    concurrent_challenges: Option<usize>,
    /// Root directory for per-challenge workspaces (default /workspace)
    #[arg(long, value_name = "DIR")]
    workspace_root: Option<PathBuf>,
    /// Named model-provider slot for bootstrap tasks (default: default provider)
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
    /// Skip the initial direct-solve task
    #[arg(long)]
    no_bootstrap: bool,
    /// Start from a fresh board instead of resuming a snapshot
    #[arg(long)]
    no_resume: bool,
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(
            "info,harness_kernel=info,harness_web=info,harness_orch_blackboard=info,\
             harness_bench_tsecbench=info",
        )
    });
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn load_profile(opts: &ConsoleArgs) -> Result<ProfileDocument> {
    let mut profile = if opts.profiles.is_empty() {
        let default_base = PathBuf::from("profiles/base.toml");
        let default_web = PathBuf::from("profiles/web.toml");
        if default_base.exists() && default_web.exists() {
            let mut layers = vec![default_base, default_web];
            if opts.demo {
                let demo_layer = PathBuf::from("profiles/demo.toml");
                if demo_layer.exists() {
                    layers.push(demo_layer);
                }
            }
            ProfileDocument::load_layers(&layers).context("failed to load default profiles")?
        } else {
            build_demo_profile(&PathBuf::from(".harness"), "127.0.0.1:3000", 20)
                .context("failed to build fallback demo profile")?
        }
    } else {
        ProfileDocument::load_layers(&opts.profiles).context("failed to load specified profiles")?
    };

    if opts.demo {
        let demo_overlay = ProfileDocument::from_toml_str(
            r#"
[plugins."provider.openai"]
enabled = false

[plugins."provider.demo"]
enabled = true
chunk_delay_ms = 20
"#,
        )?;
        profile = profile.merge(&demo_overlay);
    }

    if let Some(addr) = &opts.bind {
        let mut settings = toml::Table::new();
        settings.insert("bind_addr".into(), toml::Value::String(addr.clone()));
        let mut overlay = ProfileDocument::new();
        overlay.insert(
            WebConsolePlugin::plugin_id(),
            PluginConfigEntry::with_settings(settings),
        );
        profile = profile.merge(&overlay);
    }

    Ok(profile)
}

async fn run_console(opts: ConsoleArgs) -> Result<()> {
    let profile = load_profile(&opts)?;
    let openai_enabled = profile
        .plugins
        .get(&PluginId::from_static("provider.openai"))
        .is_some_and(|cfg| cfg.enabled);

    let kernel = boot_kernel(profile)
        .await
        .context("failed to boot ai-harness kernel")?;

    if let Some(bound) = kernel.root_scope().resolve::<BoundWebServer>() {
        tracing::info!("Web console ready at http://{}", bound.local_addr);
    }
    if openai_enabled && std::env::var("DEEPSEEK_API_KEY").is_err() {
        tracing::warn!(
            "DEEPSEEK_API_KEY is not set; either export it, restart with `--demo`, \
             or switch to `provider.demo` live in the Web Kernel Inspector"
        );
    }

    tracing::info!("Press Ctrl-C to shut down gracefully");
    tokio::signal::ctrl_c()
        .await
        .context("failed to listen for Ctrl-C")?;

    tracing::info!("Shutting down kernel...");
    kernel
        .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
        .await;
    Ok(())
}

fn tsec_config_from_args(opts: &TsecArgs, state_dir: PathBuf) -> TsecBenchConfig {
    TsecBenchConfig {
        state_dir,
        bootstrap_enabled: !opts.no_bootstrap,
        max_iterations: opts.max_iterations.unwrap_or(40),
        resume: !opts.no_resume,
        challenge_time_budget_secs: opts.challenge_time_budget,
        bootstrap_timeout_secs: opts.bootstrap_timeout.or(Some(120)),
        bootstrap_conclude_timeout_secs: opts.bootstrap_conclude_timeout.or(Some(30)),
        reason_timeout_secs: opts.reason_timeout.or(Some(45)),
        explore_timeout_secs: opts.explore_timeout.or(Some(600)),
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
    let profile = if opts.profiles.is_empty() {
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

    let kernel = boot_kernel(profile)
        .await
        .context("failed to boot ai-harness kernel")?;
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
    let selection = if opts.challenges.is_empty() {
        None
    } else {
        Some(opts.challenges.as_slice())
    };
    // SIGINT/SIGTERM trigger a graceful stop: the in-flight task is dropped, the board
    // snapshot is saved, and the active challenge container is closed before exit.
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

async fn wait_for_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::warn!(%err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_tracing();

    let audit_path = std::env::var_os("AI_HARNESS_AUDIT_LOG")
        .map_or_else(|| PathBuf::from(".harness/audit.jsonl"), PathBuf::from);
    init_builtin_audit(audit_path).context("failed to initialize built-in audit trail")?;

    if let Some(command) = cli.command {
        match command {
            Command::Tsecbench(args) => return run_tsecbench(args).await,
        }
    }
    run_console(cli.console).await
}
