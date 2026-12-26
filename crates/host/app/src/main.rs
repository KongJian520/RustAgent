//! Unified CLI entry point for `harness` (`serve` web workbench with optional feature extensions).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
#[cfg(feature = "cyber")]
use harness_domain_cyber::CyberDomainPlugin;
#[cfg(feature = "cyber")]
use harness_domain_cyber_web::{cyber_default_dispatcher_tunables, SolveDriver};
use harness_kernel::{PluginCatalog, PluginId, ReloadMode};
#[cfg(feature = "cyber")]
use harness_orch_blackboard::BlackboardPlugin;
use harness_server::{WorkbenchBuilder, WorkbenchLaunchArgs};
#[cfg(feature = "cyber")]
use harness_tools_security_cli::SecurityCliToolsPlugin;

#[derive(Debug, Parser)]
#[command(
    name = "harness",
    version,
    about = "ai-harness-rs — modular AI agent microkernel host & workbench"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the HTTP + SSE web workbench server (Chat mode + enabled feature extensions)
    Serve(WorkbenchLaunchArgs),
}

impl Cli {
    async fn run(self) -> Result<()> {
        match self.command {
            Command::Serve(args) => {
                let state_dir = args.resolve_state_dir();
                WorkbenchLaunchArgs::init_tracing_and_audit(
                    "info,harness_app=info,harness_runtime=info,harness_server=info,\
                     harness_kernel=info,harness_orch_blackboard=info,harness_domain_cyber_web=info",
                    &state_dir,
                )?;
                let catalog = Self::build_catalog()?;
                let extra_plugins = Self::default_extra_plugins();
                let (kernel, profile) = args
                    .boot_kernel(catalog, &state_dir, &extra_plugins, "harness")
                    .await?;
                let cancel = WorkbenchLaunchArgs::spawn_shutdown_handler("workbench server");
                let builder = WorkbenchBuilder::new(
                    Arc::clone(&kernel),
                    args.into_server_config(profile, state_dir),
                );
                #[cfg(feature = "cyber")]
                let builder = builder
                    .with_default_dispatcher_tunables(cyber_default_dispatcher_tunables())
                    .with_driver(SolveDriver);
                let result = builder.serve(cancel).await;
                kernel
                    .shutdown(ReloadMode::Drain(Duration::from_secs(5)))
                    .await;
                result
            }
        }
    }

    fn build_catalog() -> Result<PluginCatalog> {
        #[cfg(feature = "cyber")]
        {
            let mut catalog =
                harness_runtime::default_catalog().context("failed to build harness catalog")?;
            catalog.register_fn(CyberDomainPlugin::plugin_id(), || {
                Box::new(CyberDomainPlugin)
            })?;
            catalog.register_fn(SecurityCliToolsPlugin::plugin_id(), || {
                Box::new(SecurityCliToolsPlugin)
            })?;
            Ok(catalog)
        }
        #[cfg(not(feature = "cyber"))]
        {
            harness_runtime::default_catalog().context("failed to build harness catalog")
        }
    }

    fn default_extra_plugins() -> Vec<PluginId> {
        #[cfg(feature = "cyber")]
        {
            vec![
                BlackboardPlugin::plugin_id(),
                CyberDomainPlugin::plugin_id(),
            ]
        }
        #[cfg(not(feature = "cyber"))]
        {
            Vec::new()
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
