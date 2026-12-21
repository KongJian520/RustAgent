//! Security-domain CLI tool definitions, registered lazily into the shared local catalog.

use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{ToolMutability, capability};
use harness_tools_local::{CliTool, CliToolDef, LocalToolRegistry, ToolSettings};

/// Canonical plugin identifier for the security CLI tool set.
pub const PLUGIN_ID: &str = "tools.security-cli";

/// Plugin registering the preinstalled security CLI wrappers into tools.local's lazy catalog.
#[derive(Debug, Default)]
pub struct SecurityCliToolsPlugin;

impl SecurityCliToolsPlugin {
    /// Returns the validated plugin identifier.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for SecurityCliToolsPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        Ok(PluginManifest::new(Self::plugin_id())
            .requires(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        _config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let registry = scope.resolve::<LocalToolRegistry>().ok_or_else(|| {
                KernelError::ServiceNotFound {
                    service: "LocalToolRegistry (is tools.local enabled?)".into(),
                }
            })?;
            let settings =
                scope
                    .resolve::<ToolSettings>()
                    .ok_or_else(|| KernelError::ServiceNotFound {
                        service: "ToolSettings (is tools.local enabled?)".into(),
                    })?;
            for def in cli_defs() {
                registry
                    .register_lazy(Arc::new(CliTool::new(def, Arc::clone(&settings))))
                    .map_err(|err| KernelError::mount_failed(Self::plugin_id(), err))?;
            }
            Ok(())
        })
    }
}

fn cli_defs() -> Vec<CliToolDef> {
    let defs = [
        CliToolDef {
            name: "nmap_scan",
            binary: "nmap",
            description: "Nmap network and port scanner: host discovery, service/version detection, NSE scripts. Common flags: -Pn, -sV, -sC, -p-, --open, -T4, -oN - (stdout).",
            example: "[\"-Pn\", \"-sV\", \"-sC\", \"-p-\", \"TARGET\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 300,
        },
        CliToolDef {
            name: "sqlmap_scan",
            binary: "sqlmap",
            description: "sqlmap SQL-injection automation. Typical: -u URL --batch --dbs. Flags: --level=5 --risk=3, --cookie=COOKIE, --data=DATA, --technique=T, --tables, --dump, --os-shell.",
            example: "[\"-u\", \"http://TARGET/item?id=1\", \"--batch\", \"--dbs\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 300,
        },
        CliToolDef {
            name: "ffuf_fuzz",
            binary: "ffuf",
            description: "ffuf fast web fuzzer. Put FUZZ in URL/headers/body, use -w wordlist; -mc match status codes, -fs filter size, -t threads, -H header. Wordlists: /usr/share/dirb/wordlists/common.txt (and SecLists if present).",
            example: "[\"-u\", \"http://TARGET/FUZZ\", \"-w\", \"/usr/share/dirb/wordlists/common.txt\", \"-mc\", \"200,301,302,403\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "gobuster_scan",
            binary: "gobuster",
            description: "gobuster directory/DNS/vhost brute-forcer. Modes: dir, dns, vhost, fuzz. Flags: -u URL, -w WORDLIST (see /usr/share/dirb/wordlists), -t threads, -x php,html, -k (ignore TLS errors).",
            example: "[\"dir\", \"-u\", \"http://TARGET/\", \"-w\", \"/usr/share/dirb/wordlists/common.txt\", \"-t\", \"30\", \"-x\", \"php,html\", \"-k\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "dirb_scan",
            binary: "dirb",
            description: "dirb web content scanner with built-in wordlists under /usr/share/dirb/wordlists. Usage: dirb URL [wordlist] [options]; -S silent, -N no-case, -r no-recursion, -X extensions.",
            example: "[\"http://TARGET/\", \"/usr/share/dirb/wordlists/common.txt\", \"-S\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "whatweb_scan",
            binary: "whatweb",
            description: "whatweb web technology fingerprinting. Usage: whatweb [OPTIONS] URL; -a level (1-4), -v verbose, --no-errors.",
            example: "[\"-a\", \"3\", \"http://TARGET/\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 120,
        },
        CliToolDef {
            name: "hydra_attack",
            binary: "hydra",
            description: "hydra network login brute-forcer. Usage: hydra [options] TARGET service; -l USER -P WORDLIST; supports http-post-form (\"path:user=^USER^&pass=^PASS^:F=error\"), http-get-form, ssh, ftp, telnet. Only use on authorized targets.",
            example: "[\"-l\", \"admin\", \"-P\", \"/usr/share/dirb/wordlists/common.txt\", \"TARGET\", \"http-post-form\", \"/login:user=^USER^&pass=^PASS^:F=invalid\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "smbclient_enum",
            binary: "smbclient",
            description: "smbclient SMB/CIFS client: list shares with -L TARGET -N; connect with //TARGET/share -U user%pass then use ls/get/recurse/prompt OFF commands.",
            example: "[\"-L\", \"TARGET\", \"-N\"]",
            mutability: ToolMutability::Network,
            default_timeout_secs: 120,
        },
        CliToolDef {
            name: "gdb_batch",
            binary: "gdb",
            description: "GNU gdb debugger in batch mode (non-interactive). Pass commands with -ex, e.g. -ex run -ex bt. Combine with objdump/readelf/pwntools for pwn challenges.",
            example: "[\"-q\", \"-batch\", \"-ex\", \"run\", \"-ex\", \"bt\", \"./chall\"]",
            mutability: ToolMutability::ExecutesProcess,
            default_timeout_secs: 120,
        },
    ];
    defs.into_iter().collect()
}
