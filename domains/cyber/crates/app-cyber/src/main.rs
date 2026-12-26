//! Cyber workbench binary (`harness-cyber`) composing `harness-runtime` and `harness-server`
//! with `harness-domain-cyber`, `harness-domain-cyber-web` (`SolveDriver`),
//! and `harness-tools-security-cli`.
//!
//! For headless `TSecBench` automated evaluation (zero HTTP/web dependencies), use
//! `harness-tsecbench` (`domains/cyber/crates/tsecbench-cli`).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};
use harness_domain_cyber::CyberDomainPlugin;
use harness_domain_cyber_web::{SolveDriver, cyber_default_dispatcher_tunables};
use harness_kernel::{PluginCatalog, ReloadMode};
use harness_orch_blackboard::BlackboardPlugin;
use harness_runtime::default_catalog;
use harness_server::{WorkbenchBuilder, WorkbenchLaunchArgs};
use harness_tools_security_cli::SecurityCliToolsPlugin;

#[derive(Debug, Parser)]
#[command(
    name = "harness-cyber",
    version,
    about = "harness Cyber distribution — autonomous security workbench server"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start the Cyber HTTP + SSE workbench server (`chat` + `solve` modes)
    Serve(WorkbenchLaunchArgs),
}

impl Cli {
    async fn run(self) -> Result<()> {
        match self.command {
            Command::Serve(args) => {
                let state_dir = args.resolve_state_dir();
                WorkbenchLaunchArgs::init_tracing_and_audit(
                    "info,harness_cyber_app=info,harness_runtime=info,harness_server=info,\
                     harness_kernel=info,harness_orch_blackboard=info,harness_domain_cyber_web=info",
                    &state_dir,
                )?;
                let catalog = Self::cyber_catalog()?;
                let extra_plugins = [
                    BlackboardPlugin::plugin_id(),
                    CyberDomainPlugin::plugin_id(),
                ];
                let (kernel, profile) = args
                    .boot_kernel(catalog, &state_dir, &extra_plugins, "harness-cyber")
                    .await?;
                let cancel = WorkbenchLaunchArgs::spawn_shutdown_handler("cyber workbench server");
                let result = WorkbenchBuilder::new(
                    Arc::clone(&kernel),
                    args.into_server_config(profile, state_dir),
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
        }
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
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let result = cli.run().await;
    harness_runtime::flush_builtin_audit();
    result
}
