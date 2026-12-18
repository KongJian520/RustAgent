//! CLI entry point launching `ai-harness-rs` with layered TOML profiles and Web console.

use std::path::PathBuf;
use std::time::Duration;

use ai_harness::{boot_kernel, build_demo_profile};
use anyhow::{Context, Result, bail};
use harness_kernel::{PluginConfigEntry, PluginId, ProfileDocument, ReloadMode};
use harness_web::{BoundWebServer, WebConsolePlugin};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Default)]
struct CliOptions {
    profiles: Vec<PathBuf>,
    demo: bool,
    bind: Option<String>,
    show_help: bool,
}

fn parse_args() -> Result<CliOptions> {
    let mut opts = CliOptions::default();
    let mut args = std::env::args().skip(1);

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
         \tai-harness [OPTIONS]\n\n\
         OPTIONS:\n\
         \t-p, --profile <PATH>   Layer a TOML profile file (repeatable)\n\
         \t    --demo             Use built-in zero-API-key streaming demo model\n\
         \t    --bind <ADDR>      Override Web console bind address (default 127.0.0.1:3000)\n\
         \t-h, --help             Show this help message"
    );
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

#[tokio::main]
async fn main() -> Result<()> {
    let opts = parse_args()?;
    if opts.show_help {
        print_help();
        return Ok(());
    }

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,harness_kernel=info,harness_web=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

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
