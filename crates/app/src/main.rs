//! CLI entry point launching `ai-harness-rs` with layered TOML profiles, the Web console,
//! and the `tsecbench` local-mode evaluation driver.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ai_harness::{boot_kernel, build_demo_profile};
use anyhow::{Context, Result, bail};
use harness_bench_tsecbench::{TSecBenchClient, TsecBenchConfig, TsecBenchDriver, save_summary};
use harness_kernel::{PluginConfigEntry, PluginId, ProfileDocument, ReloadMode};
use harness_orch_blackboard::RunnerTaskExecutor;
use harness_protocol::{AgentRunner, ToolRegistry};
use harness_web::{BoundWebServer, WebConsolePlugin};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Default)]
struct CliOptions {
    profiles: Vec<PathBuf>,
    demo: bool,
    bind: Option<String>,
    show_help: bool,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<CliOptions> {
    let mut opts = CliOptions::default();
    let mut args = args.peekable();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.show_help = true,
            "--demo" => opts.demo = true,
            "-p" | "--profile" => {
                let path = args.next().context("--profile requires a path argument")?;
                opts.profiles.push(PathBuf::from(path));
            }
            "--bind" => {
                let addr = args
                    .next()
                    .context("--bind requires a socket address such as 127.0.0.1:3000")?;
                opts.bind = Some(addr);
            }
            other => bail!("unknown argument `{other}` (use --help for usage)"),
        }
    }

    Ok(opts)
}

fn print_help() {
    println!(
        "ai-harness-rs — Cordis-inspired modular AI agent harness\n\n\
         USAGE:\n\
         \tai-harness [OPTIONS]\n\
         \tai-harness tsecbench [OPTIONS]   Run the local-mode TSecBench evaluation driver\n\n\
         OPTIONS:\n\
         \t-p, --profile <PATH>   Layer a TOML profile file (repeatable)\n\
         \t    --demo             Use built-in zero-API-key streaming demo model\n\
         \t    --bind <ADDR>      Override Web console bind address (default 127.0.0.1:3000)\n\
         \t-h, --help             Show this help message\n\n\
         Run `ai-harness tsecbench --help` for evaluation-driver options."
    );
}

#[derive(Debug, Default)]
struct TsecCliOptions {
    profiles: Vec<PathBuf>,
    state_dir: Option<PathBuf>,
    challenges: Vec<String>,
    limit: Option<usize>,
    challenge_time_budget_secs: Option<u64>,
    task_time_budget_secs: Option<u64>,
    parallel_explores: Option<usize>,
    overall_time_budget_secs: Option<u64>,
    max_iterations: Option<usize>,
    no_bootstrap: bool,
    no_resume: bool,
    help: bool,
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    args.next()
        .with_context(|| format!("{flag} requires a value argument"))
}

fn parse_tsec_args(args: impl Iterator<Item = String>) -> Result<TsecCliOptions> {
    let mut opts = TsecCliOptions::default();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => opts.help = true,
            "-p" | "--profile" => opts
                .profiles
                .push(PathBuf::from(next_value(&mut args, &arg)?)),
            "--state-dir" => {
                opts.state_dir = Some(PathBuf::from(next_value(&mut args, &arg)?));
            }
            "--challenge" => opts.challenges.push(next_value(&mut args, &arg)?),
            "--limit" => {
                opts.limit = Some(
                    next_value(&mut args, &arg)?
                        .parse()
                        .context("--limit expects a positive integer")?,
                );
            }
            "--challenge-time-budget" => {
                opts.challenge_time_budget_secs = Some(
                    next_value(&mut args, &arg)?
                        .parse()
                        .context("--challenge-time-budget expects seconds")?,
                );
            }
            "--task-time-budget" => {
                opts.task_time_budget_secs = Some(
                    next_value(&mut args, &arg)?
                        .parse()
                        .context("--task-time-budget expects seconds")?,
                );
            }
            "--parallel-explores" => {
                opts.parallel_explores = Some(
                    next_value(&mut args, &arg)?
                        .parse()
                        .context("--parallel-explores expects a positive integer")?,
                );
            }
            "--overall-time-budget" => {
                opts.overall_time_budget_secs = Some(
                    next_value(&mut args, &arg)?
                        .parse()
                        .context("--overall-time-budget expects seconds")?,
                );
            }
            "--max-iterations" => {
                opts.max_iterations = Some(
                    next_value(&mut args, &arg)?
                        .parse()
                        .context("--max-iterations expects a positive integer")?,
                );
            }
            "--no-bootstrap" => opts.no_bootstrap = true,
            "--no-resume" => opts.no_resume = true,
            other => bail!("unknown tsecbench argument `{other}` (use `tsecbench --help`)"),
        }
    }
    Ok(opts)
}

fn print_tsec_help() {
    println!(
        "ai-harness tsecbench — local-mode TSecBench driver\n\n\
         Reads BENCHMARK_BASE_URL and BENCHMARK_TOKEN from the environment (plus the range VPN\n\
         for target access), runs a blackboard project per incomplete challenge, submits flags\n\
         through the `submit_flag` tool, and saves snapshots under --state-dir.\n\n\
         OPTIONS:\n\
         \t-p, --profile <PATH>              Layer a TOML profile (repeatable)\n\
         \t    --state-dir <DIR>             Snapshot directory (default .harness/tsecbench)\n\
         \t    --challenge <CODE>            Only run this challenge code (repeatable)\n\
         \t    --limit <N>                   Attempt at most N challenges\n\
         \t    --challenge-time-budget <SEC> Per-challenge dispatcher wall-clock budget\n\
         \t    --parallel-explores <N>       Explore up to N open intents concurrently (default 1)\n\
        \t    --overall-time-budget <SEC>   Overall wall-clock budget across challenges\n\
         \t    --max-iterations <N>          Max worker tasks per challenge (default 40)\n\
         \t    --no-bootstrap                Skip the initial direct-solve task\n\
        \t    --no-resume                   Start from a fresh board instead of resuming a snapshot\n\
         \t-h, --help                        Show this help message"
    );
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

fn load_profile(opts: &CliOptions) -> Result<ProfileDocument> {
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
[plugins."model.openai"]
enabled = false

[plugins."model.demo"]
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

async fn run_tsecbench(args: Vec<String>) -> Result<()> {
    let opts = parse_tsec_args(args.into_iter())?;
    if opts.help {
        print_tsec_help();
        return Ok(());
    }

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
    let runner = root
        .require::<dyn AgentRunner>()
        .context("runner.react must be enabled for tsecbench")?;
    let registry = root
        .require::<dyn ToolRegistry>()
        .context("tools.local must be enabled so the submit_flag tool can be mounted")?;
    let client = TSecBenchClient::from_env().map_err(anyhow::Error::msg)?;

    let state_dir = opts
        .state_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(".harness/tsecbench"));
    let config = TsecBenchConfig {
        state_dir: state_dir.clone(),
        bootstrap_enabled: !opts.no_bootstrap,
        max_iterations: opts.max_iterations.unwrap_or(40),
        resume: !opts.no_resume,
        challenge_time_budget_secs: opts.challenge_time_budget_secs,
        task_time_budget_secs: opts.task_time_budget_secs,
        max_parallel_explores: opts.parallel_explores.unwrap_or(1),
        overall_time_budget_secs: opts.overall_time_budget_secs,
        ..TsecBenchConfig::default()
    };
    let executor = Arc::new(RunnerTaskExecutor::new(root.clone(), runner));
    let driver = TsecBenchDriver::new(client, executor, Some(registry), config);
    let selection = if opts.challenges.is_empty() {
        None
    } else {
        Some(opts.challenges.as_slice())
    };
    let summary = driver
        .run(selection, opts.limit)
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
    let raw: Vec<String> = std::env::args().skip(1).collect();
    init_tracing();

    if raw.first().is_some_and(|arg| arg == "tsecbench") {
        return run_tsecbench(raw.into_iter().skip(1).collect()).await;
    }

    let opts = parse_args(raw.into_iter())?;
    if opts.show_help {
        print_help();
        return Ok(());
    }

    let profile = load_profile(&opts)?;
    let openai_enabled = profile
        .plugins
        .get(&PluginId::from_static("model.openai"))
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
             or switch to `model.demo` live in the Web Kernel Inspector"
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
