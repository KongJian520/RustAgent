//! Generic CLI entry point for `ai-harness` (domain-agnostic `serve` web workbench).

use std::sync::Arc;
use std::time::Duration;

use ai_harness::WorkbenchLaunchArgs;
use ai_harness::server::serve_workbench;
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use harness_kernel::ReloadMode;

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
    Serve(WorkbenchLaunchArgs),
}

impl Cli {
    async fn run(self) -> Result<()> {
        match self.command {
            Command::Serve(args) => {
                let state_dir = args.resolve_state_dir();
                let catalog =
                    ai_harness::default_catalog().context("failed to build ai-harness catalog")?;
                let (kernel, profile) = args
                    .boot_kernel(catalog, &state_dir, &[], "ai-harness")
                    .await?;
                let cancel = WorkbenchLaunchArgs::spawn_shutdown_handler("workbench server");
                let result = serve_workbench(
                    Arc::clone(&kernel),
                    args.into_server_config(profile, state_dir),
                    cancel,
                )
                .await;
                kernel
                    .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
                    .await;
                result
            }
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    WorkbenchLaunchArgs::init_tracing_and_audit("info,ai_harness=info,harness_kernel=info")?;
    let result = cli.run().await;
    ai_harness::flush_builtin_audit();
    result
}
