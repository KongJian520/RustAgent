//! Local action layer: filesystem/shell tools, canonical workspace boundaries, and
//! artifact spilling. Registers a [`ToolRegistry`] and a [`WorkspaceView`] into its scope.

mod artifact;
mod catalog;
mod cli_tools;
mod exec;
mod fs_tools;
mod registry;
mod settings;
mod shell;
mod workspace;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope};
use harness_protocol::{
    Tool, ToolMutability, ToolRegistry, WorkspaceAccess, WorkspaceView, capability,
};
use serde::Deserialize;

pub use artifact::ArtifactReadTool;
pub use catalog::{
    TOOL_LOAD, TOOL_SEARCH, TOOL_UNLOAD, ToolLoadTool, ToolSearchTool, ToolUnloadTool,
};
pub use cli_tools::{CliTool, CliToolDef};
pub use exec::ExecCommandTool;
pub use fs_tools::{FsEditTool, FsListTool, FsReadTool, FsSearchTool, FsWriteTool};
pub use registry::LocalToolRegistry;
pub use settings::ToolSettings;
pub use shell::ShellExecTool;
pub use workspace::LocalWorkspace;

/// Canonical plugin identifier for the local tools plugin.
pub const PLUGIN_ID: &str = "tools.local";

const fn default_max_inline_output_bytes() -> usize {
    16 * 1024
}

const fn default_timeout_secs() -> u64 {
    60
}

const fn default_max_timeout_secs() -> u64 {
    600
}

const fn default_max_read_lines() -> usize {
    400
}

const fn default_max_line_chars() -> usize {
    2_000
}

const fn default_max_search_results() -> usize {
    120
}

const fn default_max_search_file_bytes() -> u64 {
    2 * 1024 * 1024
}

fn default_workspace_root() -> String {
    ".".into()
}

fn default_artifacts_dir() -> String {
    ".harness/artifacts".into()
}

/// Configuration table deserialized for `tools.local`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LocalToolsConfig {
    /// Workspace root directory; resolves relative to the process working directory.
    pub workspace_root: String,
    /// Directory for spilled tool output; relative paths resolve against the workspace root.
    pub artifacts_dir: String,
    /// Inline byte budget before output is spilled to an artifact.
    pub max_inline_output_bytes: usize,
    /// Default shell timeout in seconds.
    pub default_timeout_secs: u64,
    /// Hard upper bound for shell timeouts in seconds.
    pub max_timeout_secs: u64,
    /// Default maximum lines returned by `fs_read`.
    pub max_read_lines: usize,
    /// Maximum characters kept per line by `fs_read` / `fs_search`.
    pub max_line_chars: usize,
    /// Default maximum matches returned by `fs_search`.
    pub max_search_results: usize,
    /// Maximum size of a single file scanned by `fs_search`.
    pub max_search_file_bytes: u64,
}

impl Default for LocalToolsConfig {
    fn default() -> Self {
        Self {
            workspace_root: default_workspace_root(),
            artifacts_dir: default_artifacts_dir(),
            max_inline_output_bytes: default_max_inline_output_bytes(),
            default_timeout_secs: default_timeout_secs(),
            max_timeout_secs: default_max_timeout_secs(),
            max_read_lines: default_max_read_lines(),
            max_line_chars: default_max_line_chars(),
            max_search_results: default_max_search_results(),
            max_search_file_bytes: default_max_search_file_bytes(),
        }
    }
}

impl LocalToolsConfig {
    fn parse(config: &toml::Table) -> Result<Self, KernelError> {
        toml::Value::Table(config.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: LocalToolsPlugin::plugin_id(),
                source,
            })
    }
}

/// Kernel plugin mounting the local filesystem and shell tools.
#[derive(Debug, Default)]
pub struct LocalToolsPlugin;

impl LocalToolsPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

fn lazy_catalog_defs() -> Vec<CliToolDef> {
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

impl Plugin for LocalToolsPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let _ = LocalToolsConfig::parse(config)?;
        Ok(PluginManifest::new(Self::plugin_id())
            .provides(capability::key(capability::TOOL_REGISTRY))
            .provides(capability::key(capability::WORKSPACE_VIEW)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg = LocalToolsConfig::parse(config)?;

            let workspace = LocalWorkspace::new(&cfg.workspace_root, WorkspaceAccess::ReadWrite)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            let root = workspace.root().to_path_buf();
            let artifacts_raw = PathBuf::from(&cfg.artifacts_dir);
            let artifacts_dir = if artifacts_raw.is_absolute() {
                artifacts_raw
            } else {
                root.join(artifacts_raw)
            };
            std::fs::create_dir_all(&artifacts_dir)
                .map_err(|err| KernelError::mount_failed(id.clone(), err))?;

            let default_timeout_secs = cfg.default_timeout_secs.max(1);
            let settings = Arc::new(ToolSettings {
                artifacts_dir,
                max_inline_output_bytes: cfg.max_inline_output_bytes,
                default_timeout: Duration::from_secs(default_timeout_secs),
                max_timeout: Duration::from_secs(cfg.max_timeout_secs.max(default_timeout_secs)),
                max_read_lines: cfg.max_read_lines.max(1),
                max_line_chars: cfg.max_line_chars.max(80),
                max_search_results: cfg.max_search_results.max(1),
                max_search_file_bytes: cfg.max_search_file_bytes.max(1024),
            });

            let tools: Vec<Arc<dyn Tool>> = vec![
                Arc::new(FsReadTool::new(Arc::clone(&settings))),
                Arc::new(FsWriteTool),
                Arc::new(FsEditTool),
                Arc::new(FsListTool::new(Arc::clone(&settings))),
                Arc::new(FsSearchTool::new(Arc::clone(&settings))),
                Arc::new(ExecCommandTool::new(Arc::clone(&settings))),
                Arc::new(ArtifactReadTool::new(Arc::clone(&settings))),
            ];

            let registry = Arc::new(LocalToolRegistry::new());
            let mut names = Vec::with_capacity(tools.len());
            for tool in tools {
                names.push(tool.spec().name);
                registry
                    .register(tool)
                    .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            }

            // Always-visible meta-tools for lazy discovery of the optional catalog.
            let weak = Arc::downgrade(&registry);
            for tool in [
                Arc::new(ToolSearchTool::new(weak.clone())) as Arc<dyn Tool>,
                Arc::new(ToolLoadTool::new(weak.clone())),
                Arc::new(ToolUnloadTool::new(weak)),
            ] {
                names.push(tool.spec().name);
                registry
                    .register(tool)
                    .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            }

            // Preinstalled security CLI tools. Their schemas live in the hidden catalog and
            // only enter the model context after `tool_search` + `tool_load`.
            let catalog_defs = lazy_catalog_defs();
            let mut catalog_names = Vec::with_capacity(catalog_defs.len());
            for def in catalog_defs {
                catalog_names.push(def.name);
                registry
                    .register_lazy(Arc::new(CliTool::new(def, Arc::clone(&settings))))
                    .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
            }

            scope.provide::<dyn WorkspaceView>(Arc::new(workspace))?;
            scope.provide::<dyn ToolRegistry>(registry)?;
            tracing::info!(
                workspace = %root.display(),
                artifacts = %settings.artifacts_dir.display(),
                tools = ?names,
                lazy_catalog = ?catalog_names,
                "mounted tools.local"
            );
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use harness_protocol::{
        AgentId, ConcurrencyClass, ProtocolError, SessionId, Tool, ToolCallId, ToolExecContext,
        ToolInvocation, ToolMutability, ToolOutput, ToolSpec, ToolStatus, WorkspaceView,
    };
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("harness-tools-{tag}-{nanos}"));
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    fn harness(root: &Path) -> (Arc<LocalWorkspace>, ToolSettings) {
        let ws =
            Arc::new(LocalWorkspace::new(root, WorkspaceAccess::ReadWrite).expect("workspace"));
        let settings = ToolSettings {
            artifacts_dir: ws.root().join(".artifacts"),
            max_inline_output_bytes: 512,
            default_timeout: Duration::from_secs(5),
            max_timeout: Duration::from_secs(10),
            max_read_lines: 200,
            max_line_chars: 500,
            max_search_results: 20,
            max_search_file_bytes: 1024 * 1024,
        };
        std::fs::create_dir_all(&settings.artifacts_dir).expect("artifacts dir");
        (ws, settings)
    }

    fn context(ws: Arc<LocalWorkspace>) -> ToolExecContext {
        ToolExecContext {
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            workspace: ws,
            cancel: CancellationToken::new(),
            output_sink: None,
        }
    }

    fn invocation(tool: &str, arguments: serde_json::Value) -> ToolInvocation {
        ToolInvocation {
            call_id: ToolCallId::new(format!("call-test-{}", uuid_like())),
            tool: tool.into(),
            arguments,
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            mutability: ToolMutability::ReadOnly,
        }
    }

    fn uuid_like() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    }

    #[tokio::test]
    async fn write_read_edit_list_search_roundtrip() {
        let root = temp_root("roundtrip");
        let (ws, settings) = harness(&root);
        let ctx = context(Arc::clone(&ws));
        let writer = FsWriteTool;
        let reader = FsReadTool::new(Arc::new(settings.clone()));
        let editor = FsEditTool;
        let lister = FsListTool::new(Arc::new(settings.clone()));
        let searcher = FsSearchTool::new(Arc::new(settings));

        let written = writer
            .execute(
                invocation(
                    "fs_write",
                    json!({"path": "src/a.txt", "content": "alpha\nbeta\ngamma\n"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("write");
        assert_eq!(written.status, ToolStatus::Success, "{}", written.content);

        editor
            .execute(
                invocation(
                    "fs_edit",
                    json!({"path": "src/a.txt", "old_string": "beta", "new_string": "BETA"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("edit");

        let read = reader
            .execute(
                invocation("fs_read", json!({"path": "src/a.txt", "start_line": 2})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("read");
        assert!(read.content.contains("2│BETA"), "{}", read.content);
        assert!(read.content.contains("gamma"), "{}", read.content);

        let listing = lister
            .execute(invocation("fs_list", json!({"path": "src"})), ctx.clone())
            .await
            .expect("list");
        assert!(listing.content.contains("a.txt"), "{}", listing.content);

        let found = searcher
            .execute(
                invocation("fs_search", json!({"pattern": "BET."})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("search");
        assert!(found.content.contains("src/a.txt:2"), "{}", found.content);

        assert!(matches!(
            ws.resolve_path(Path::new("../escape.txt")),
            Err(ProtocolError::WorkspaceBoundary { .. })
        ));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn spill_large_output_to_artifact_and_preview() {
        let root = temp_root("spill");
        let (ws, settings) = harness(&root);
        let shell = ShellExecTool::new(Arc::new(settings));
        let out = shell
            .execute(
                invocation(
                    "shell_exec",
                    json!({"command": "python3 -c \"print('abcdefghij' * 500)\""}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell");
        assert_eq!(out.status, ToolStatus::Success, "{}", out.content);
        let artifact = out.artifact_path.expect("artifact path");
        assert!(artifact.exists());
        let content = std::fs::read_to_string(&artifact).expect("read artifact");
        assert!(content.len() > 5000);
        assert!(
            out.content.len() < 900,
            "preview too large: {}",
            out.content.len()
        );
        assert!(out.content.contains("truncated"));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn shell_timeout_and_nonzero_exit() {
        let root = temp_root("shell");
        let (ws, settings) = harness(&root);
        let shell = ShellExecTool::new(Arc::new(settings));
        let failed = shell
            .execute(
                invocation("shell_exec", json!({"command": "echo oops >&2; exit 7"})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell");
        assert_eq!(failed.status, ToolStatus::Error);
        assert!(
            failed.content.contains("exit_code: 7"),
            "{}",
            failed.content
        );
        assert!(failed.content.contains("oops"), "{}", failed.content);

        let start = std::time::Instant::now();
        let timed_out = shell
            .execute(
                invocation(
                    "shell_exec",
                    json!({"command": "sleep 30", "timeout_secs": 1}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell");
        assert!(
            timed_out.content.contains("timed out"),
            "{}",
            timed_out.content
        );
        assert!(start.elapsed() < Duration::from_secs(8));
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn exec_command_passes_argv_literally_and_defaults_to_workspace_cwd() {
        let root = temp_root("exec-argv");
        let (ws, settings) = harness(&root);
        let exec = ExecCommandTool::new(Arc::new(settings));
        let out = exec
            .execute(
                invocation(
                    "exec_command",
                    json!({
                        "program": "python3",
                        "args": [
                            "-c",
                            "import os, sys; print(os.getcwd()); print('|'.join(sys.argv[1:]))",
                            "a; touch pwned",
                            "$(echo pwned)",
                            "x y"
                        ]
                    }),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("exec");
        assert_eq!(out.status, ToolStatus::Success, "{}", out.content);
        assert!(
            out.content.contains(&ws.root().display().to_string()),
            "{}",
            out.content
        );
        assert!(
            out.content.contains("a; touch pwned|$(echo pwned)|x y"),
            "{}",
            out.content
        );
        assert!(
            !root.join("pwned").exists(),
            "shell metacharacters must not execute"
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn exec_command_cwd_stdin_boundary_and_shell_rejection() {
        let root = temp_root("exec-cwd");
        let (ws, settings) = harness(&root);
        std::fs::create_dir_all(root.join("sub")).expect("subdir");
        let exec = ExecCommandTool::new(Arc::new(settings));

        let cwd_out = exec
            .execute(
                invocation(
                    "exec_command",
                    json!({"program": "python3", "args": ["-c", "import os; print(os.getcwd())"], "cwd": "sub"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("cwd exec");
        assert_eq!(cwd_out.status, ToolStatus::Success, "{}", cwd_out.content);
        assert!(
            cwd_out
                .content
                .contains(&root.join("sub").display().to_string()),
            "{}",
            cwd_out.content
        );

        let stdin_out = exec
            .execute(
                invocation(
                    "exec_command",
                    json!({"program": "python3", "args": ["-c", "import sys; print(sys.stdin.read())"], "stdin": "hello stdin\n"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("stdin exec");
        assert_eq!(
            stdin_out.status,
            ToolStatus::Success,
            "{}",
            stdin_out.content
        );
        assert!(
            stdin_out.content.contains("hello stdin"),
            "{}",
            stdin_out.content
        );

        let boundary = exec
            .execute(
                invocation(
                    "exec_command",
                    json!({"program": "python3", "args": ["-c", "print(1)"], "cwd": "../"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("boundary");
        assert_eq!(boundary.status, ToolStatus::Error);
        assert!(
            boundary.content.contains("escapes workspace root"),
            "{}",
            boundary.content
        );

        let shell = exec
            .execute(
                invocation(
                    "exec_command",
                    json!({"program": "sh", "args": ["-c", "echo pwned"]}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("shell rejected");
        assert_eq!(shell.status, ToolStatus::Error);
        assert!(
            shell.content.contains("shell interpreters are not allowed"),
            "{}",
            shell.content
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn exec_command_timeout_kills_grandchildren_in_process_group() {
        let root = temp_root("exec-timeout");
        let (ws, settings) = harness(&root);
        let exec = ExecCommandTool::new(Arc::new(settings));
        let start = std::time::Instant::now();
        let timed_out = exec
            .execute(
                invocation(
                    "exec_command",
                    json!({
                        "program": "python3",
                        "args": ["-c", "import subprocess,time; child=subprocess.Popen(['sleep','30']); open('grandchild.pid','w').write(str(child.pid)); time.sleep(30)"],
                        "timeout_secs": 1
                    }),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("timeout exec");
        assert_eq!(timed_out.status, ToolStatus::Error);
        assert!(
            timed_out.content.contains("timed out"),
            "{}",
            timed_out.content
        );
        assert!(start.elapsed() < Duration::from_secs(8));
        let pid = std::fs::read_to_string(root.join("grandchild.pid"))
            .expect("pid file")
            .trim()
            .to_owned();
        let alive = matches!(
            std::process::Command::new("kill")
                .arg("-0")
                .arg(&pid)
                .status(),
            Ok(status) if status.success()
        );
        assert!(
            !alive,
            "grandchild sleep process {pid} survived process-group timeout kill"
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[tokio::test]
    async fn read_artifact_reads_paged_ranges_and_rejects_escape() {
        let root = temp_root("artifact-reader");
        let (ws, settings) = harness(&root);
        let artifact = settings.artifacts_dir.join("sample.log");
        std::fs::write(&artifact, "abcdefghij").expect("artifact");
        let tool = ArtifactReadTool::new(Arc::new(settings));
        let first = tool
            .execute(
                invocation(
                    "read_artifact",
                    json!({"artifact": "sample.log", "offset": 0, "limit": 4}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("first page");
        assert_eq!(first.status, ToolStatus::Success, "{}", first.content);
        assert!(
            first.content.contains("content:\nabcd"),
            "{}",
            first.content
        );
        assert!(
            first.content.contains("next_offset: 4"),
            "{}",
            first.content
        );
        assert!(first.content.contains("eof: false"), "{}", first.content);
        let escaped = tool
            .execute(
                invocation("read_artifact", json!({"artifact": "/etc/passwd"})),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("escape");
        assert_eq!(escaped.status, ToolStatus::Error);
        assert!(
            escaped.content.contains("escapes the artifacts directory"),
            "{}",
            escaped.content
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    struct DummyScopedCatalogTool;

    impl Tool for DummyScopedCatalogTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "dummy_scoped_catalog".into(),
                description: "dummy".into(),
                input_schema: json!({"type":"object"}),
                mutability: ToolMutability::ReadOnly,
                concurrency: ConcurrencyClass::Parallel,
            }
        }

        fn execute(
            &self,
            _call: ToolInvocation,
            _ctx: ToolExecContext,
        ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
            Box::pin(async { Ok(ToolOutput::ok("ok")) })
        }
    }

    #[tokio::test]
    async fn scoped_tool_registry_isolates_lazy_load_and_unload_across_workers() {
        let root = temp_root("scope-registry");
        let (ws, _settings) = harness(&root);
        let base = Arc::new(crate::registry::LocalToolRegistry::new());
        let weak = Arc::downgrade(&base);
        for tool in [
            Arc::new(crate::catalog::ToolSearchTool::new(weak.clone())) as Arc<dyn Tool>,
            Arc::new(crate::catalog::ToolLoadTool::new(weak.clone())),
            Arc::new(crate::catalog::ToolUnloadTool::new(weak)),
        ] {
            base.register(tool).expect("register meta");
        }
        base.register_lazy(Arc::new(DummyScopedCatalogTool))
            .expect("register lazy");
        let worker_a = base.scoped_view().expect("overlay A");
        let worker_b = base.scoped_view().expect("overlay B");

        let loaded = worker_a
            .get(crate::catalog::TOOL_LOAD)
            .expect("load tool")
            .execute(
                invocation(
                    crate::catalog::TOOL_LOAD,
                    json!({"name": "dummy_scoped_catalog"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("execute load");
        assert_eq!(loaded.status, ToolStatus::Success, "{}", loaded.content);
        assert!(worker_a.get("dummy_scoped_catalog").is_some());
        assert!(
            worker_b.get("dummy_scoped_catalog").is_none(),
            "sibling must not see load"
        );
        assert!(
            base.get("dummy_scoped_catalog").is_none(),
            "base must not be mutated"
        );

        let unloaded = worker_a
            .get(crate::catalog::TOOL_UNLOAD)
            .expect("unload tool")
            .execute(
                invocation(
                    crate::catalog::TOOL_UNLOAD,
                    json!({"name": "dummy_scoped_catalog"}),
                ),
                context(Arc::clone(&ws)),
            )
            .await
            .expect("execute unload");
        assert_eq!(unloaded.status, ToolStatus::Success, "{}", unloaded.content);
        assert!(worker_a.get("dummy_scoped_catalog").is_none());
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
