//! Generic CLI entry point for `harness` (domain-agnostic `serve` web workbench).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use harness_kernel::ReloadMode;
use harness_server::{WorkbenchLaunchArgs, serve_workbench};

#[derive(Debug, Parser)]
#[command(
    name = "harness",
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
                WorkbenchLaunchArgs::init_tracing_and_audit(
                    "info,harness_app=info,harness_runtime=info,harness_server=info,harness_kernel=info",
                    &state_dir,
                )?;
                let catalog = harness_runtime::default_catalog()
                    .context("failed to build harness catalog")?;
                let (kernel, profile) = args
                    .boot_kernel(catalog, &state_dir, &[], "harness")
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
    let result = cli.run().await;
    harness_runtime::flush_builtin_audit();
    result
}
