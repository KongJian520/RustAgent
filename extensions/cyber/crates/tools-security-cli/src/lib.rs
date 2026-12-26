//! Security-domain CLI tool definitions, registered lazily into the shared local catalog.
//!
//! Only tools whose underlying binary is present on `PATH` are registered at mount time,
//! preventing the model from discovering or invoking wrappers for uninstalled utilities.

use std::path::Path;
use std::sync::Arc;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{capability, EffectClass, ToolMutability};
use harness_tools_local::{CliTool, CliToolDef, LocalToolRegistry, ToolSettings};

/// Canonical plugin identifier for the security CLI tool set.
pub const PLUGIN_ID: &str = "tools.security-cli";

/// Plugin registering the preinstalled security CLI wrappers into `tools.local`'s lazy catalog.
#[derive(Debug, Default)]
pub struct SecurityCliToolsPlugin;

impl SecurityCliToolsPlugin {
    /// Returns the validated plugin identifier.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

fn binary_in_path(binary: &str) -> bool {
    let candidate = Path::new(binary);
    if candidate.components().count() > 1 {
        return is_executable_file(candidate);
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| {
        let direct = is_executable_file(&dir.join(binary));
        #[cfg(windows)]
        {
            direct || is_executable_file(&dir.join(format!("{binary}.exe")))
        }
        #[cfg(not(windows))]
        {
            direct
        }
    })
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
            let mut registered = Vec::new();
            for def in cli_defs() {
                if !binary_in_path(def.binary) {
                    continue;
                }
                registered.push(def.name);
                registry
                    .register_lazy(Arc::new(CliTool::new(def, Arc::clone(&settings))))
                    .map_err(|err| KernelError::mount_failed(Self::plugin_id(), err))?;
            }
            tracing::info!(tools = registered.len(), "mounted tools.security-cli");
            tracing::debug!(tools = ?registered, "tools.security-cli catalog");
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
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 300,
        },
        CliToolDef {
            name: "sqlmap_scan",
            binary: "sqlmap",
            description: "sqlmap SQL-injection automation. Typical: -u URL --batch --dbs. Flags: --level=5 --risk=3, --cookie=COOKIE, --data=DATA, --technique=T, --tables, --dump, --os-shell.",
            example: "[\"-u\", \"http://TARGET/item?id=1\", \"--batch\", \"--dbs\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::SideEffecting,
            default_timeout_secs: 300,
        },
        CliToolDef {
            name: "ffuf_fuzz",
            binary: "ffuf",
            description: "ffuf fast web fuzzer. Put FUZZ in URL/headers/body, use -w wordlist; -mc match status codes, -fs filter size, -t threads, -H header. Prefer /usr/share/seclists/Discovery/Web-Content/common.txt (fallback: /usr/share/dirb/wordlists/common.txt).",
            example: "[\"-u\", \"http://TARGET/FUZZ\", \"-w\", \"/usr/share/seclists/Discovery/Web-Content/common.txt\", \"-mc\", \"200,301,302,403\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "gobuster_scan",
            binary: "gobuster",
            description: "gobuster directory/DNS/vhost brute-forcer. Modes: dir, dns, vhost, fuzz. Flags: -u URL, -w WORDLIST (see /usr/share/seclists/Discovery/Web-Content or /usr/share/dirb/wordlists), -t threads, -x php,html, -k (ignore TLS errors).",
            example: "[\"dir\", \"-u\", \"http://TARGET/\", \"-w\", \"/usr/share/seclists/Discovery/Web-Content/common.txt\", \"-t\", \"30\", \"-x\", \"php,html\", \"-k\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "dirb_scan",
            binary: "dirb",
            description: "dirb web content scanner with wordlists under /usr/share/seclists/Discovery/Web-Content or /usr/share/dirb/wordlists. Usage: dirb URL [wordlist] [options]; -S silent, -N no-case, -r no-recursion, -X extensions.",
            example: "[\"http://TARGET/\", \"/usr/share/seclists/Discovery/Web-Content/common.txt\", \"-S\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "whatweb_scan",
            binary: "whatweb",
            description: "whatweb web technology fingerprinting. Usage: whatweb [OPTIONS] URL; -a level (1-4), -v verbose, --no-errors.",
            example: "[\"-a\", \"3\", \"http://TARGET/\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 120,
        },
        CliToolDef {
            name: "hydra_attack",
            binary: "hydra",
            description: "hydra network login brute-forcer. Usage: hydra [options] TARGET service; -l USER -P WORDLIST (see /usr/share/seclists/Passwords/Common-Credentials); supports http-post-form (\"path:user=^USER^&pass=^PASS^:F=error\"), http-get-form, ssh, ftp, telnet. Only use on authorized targets.",
            example: "[\"-l\", \"admin\", \"-P\", \"/usr/share/seclists/Passwords/Common-Credentials/10k-most-common.txt\", \"TARGET\", \"http-post-form\", \"/login:user=^USER^&pass=^PASS^:F=invalid\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::SideEffecting,
            default_timeout_secs: 240,
        },
        CliToolDef {
            name: "smbclient_enum",
            binary: "smbclient",
            description: "smbclient SMB/CIFS client: list shares with -L TARGET -N; connect with //TARGET/share -U user%pass then use ls/get/recurse/prompt OFF commands.",
            example: "[\"-L\", \"TARGET\", \"-N\"]",
            mutability: ToolMutability::Network,
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 120,
        },
        CliToolDef {
            name: "gdb_batch",
            binary: "gdb",
            description: "GNU gdb debugger in batch mode (non-interactive). Pass commands with -ex, e.g. -ex run -ex bt. For interactive debugging prefer session_start.",
            example: "[\"-q\", \"-batch\", \"-ex\", \"run\", \"-ex\", \"bt\", \"./chall\"]",
            mutability: ToolMutability::ExecutesProcess,
            effect_class: EffectClass::Idempotent,
            default_timeout_secs: 120,
        },
    ];
    defs.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_in_path_rejects_nonexistent_command() {
        assert!(!binary_in_path("definitely_nonexistent_binary_xyz_987654"));
    }

    #[cfg(unix)]
    #[test]
    fn binary_in_path_finds_standard_unix_shell() {
        assert!(binary_in_path("sh"));
    }
}
