use std::path::{Path, PathBuf};

use harness_protocol::{
    AgentId, ConcurrencyClass, ProtocolError, SessionId, Tool, ToolCallId, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolSpec, ToolStatus, WorkspaceView,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::*;

const PYTHON: &str = if cfg!(windows) { "py" } else { "python3" };

fn python_args(script: &str) -> Vec<String> {
    let mut args: Vec<String> = if cfg!(windows) {
        vec!["-3".into()]
    } else {
        Vec::new()
    };
    args.push("-c".into());
    args.push(script.into());
    args
}

fn process_alive(pid: &str) -> bool {
    #[cfg(unix)]
    {
        matches!(
            std::process::Command::new("kill")
                .arg("-0")
                .arg(pid)
                .status(),
            Ok(status) if status.success()
        )
    }
    #[cfg(windows)]
    {
        let filter = format!("PID eq {pid}");
        std::process::Command::new("tasklist")
            .args(["/FI", &filter, "/NH", "/FO", "CSV"])
            .output()
            .is_ok_and(|output| {
                String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                    line.split(',')
                        .nth(1)
                        .is_some_and(|column| column.trim_matches('"').trim() == pid)
                })
            })
    }
}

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
    let ws = Arc::new(LocalWorkspace::new(root, WorkspaceAccess::ReadWrite).expect("workspace"));
    let settings = ToolSettings {
        artifacts_dir: ws.root().join(".artifacts"),
        max_inline_output_bytes: 512,
        default_timeout: Duration::from_secs(5),
        max_timeout: Duration::from_secs(10),
        max_read_lines: 200,
        max_line_chars: 500,
        max_search_results: 20,
        max_search_file_bytes: 1024 * 1024,
        execution_backend: crate::ExecutionBackend::Local,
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
        interceptors: None,
        tool_registry: None,
        tool_executor: None,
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
    assert!(
        found.content.replace('\\', "/").contains("src/a.txt:2"),
        "{}",
        found.content
    );

    assert!(matches!(
        ws.resolve_path(Path::new("../escape.txt")),
        Err(ProtocolError::WorkspaceBoundary { .. })
    ));
    std::fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn exec_command_passes_argv_literally_and_defaults_to_workspace_cwd() {
    let root = temp_root("exec-argv");
    let (ws, settings) = harness(&root);
    let exec = ExecCommandTool::new(Arc::new(settings));
    let mut args = python_args("import os, sys; print(os.getcwd()); print('|'.join(sys.argv[1:]))");
    args.extend([
        "a; touch pwned".into(),
        "$(echo pwned)".into(),
        "x y".into(),
    ]);
    let out = exec
        .execute(
            invocation(
                "exec_command",
                json!({
                    "program": PYTHON,
                    "args": args
                }),
            ),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("exec");
    assert_eq!(out.status, ToolStatus::Success, "{}", out.content);
    let canonical_root = ws.root().display().to_string();
    let expected_root = canonical_root
        .strip_prefix(r"\\?\")
        .unwrap_or(&canonical_root);
    assert!(out.content.contains(expected_root), "{}", out.content);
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
                json!({"program": PYTHON, "args": python_args("import os; print(os.getcwd())"), "cwd": "sub"}),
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
                json!({"program": PYTHON, "args": python_args("import sys; print(sys.stdin.read())"), "stdin": "hello stdin\n"}),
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
                json!({"program": PYTHON, "args": python_args("print(1)"), "cwd": "../"}),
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
async fn exec_command_rejects_common_program_misuse_with_hints() {
    let root = temp_root("exec-hints");
    let (ws, settings) = harness(&root);
    let exec = ExecCommandTool::new(Arc::new(settings));

    let timeout_hint = exec
        .execute(
            invocation(
                "exec_command",
                json!({"program": "timeout", "args": ["-c", "print(1)"]}),
            ),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("timeout hint");
    assert_eq!(timeout_hint.status, ToolStatus::Error);
    assert!(
        timeout_hint.content.contains("timeout_secs"),
        "{}",
        timeout_hint.content
    );

    let self_program = exec
        .execute(
            invocation(
                "exec_command",
                json!({"program": "exec_command", "args": ["ls"]}),
            ),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("self-program hint");
    assert_eq!(self_program.status, ToolStatus::Error);
    assert!(
        self_program.content.contains("not the tool name"),
        "{}",
        self_program.content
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
                    "program": PYTHON,
                    "args": python_args("import subprocess,sys,time; child=subprocess.Popen([sys.executable,'-c','import time; time.sleep(30)']); open('grandchild.pid','w').write(str(child.pid)); time.sleep(30)"),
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
    let alive = process_alive(&pid);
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
    let outside = temp_root("artifact-outside");
    let outside_file = outside.join("secret.log");
    std::fs::write(&outside_file, "outside the namespace").expect("outside artifact");
    let artifact = settings
        .artifacts_dir
        .join(crate::settings::artifact_namespace(ws.root()))
        .join("sample.log");
    std::fs::create_dir_all(artifact.parent().expect("parent")).expect("artifact dir");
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
            invocation(
                "read_artifact",
                json!({"artifact": outside_file.display().to_string()}),
            ),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("escape");
    assert_eq!(escaped.status, ToolStatus::Error);
    assert!(
        escaped
            .content
            .contains("outside this challenge's artifacts directory"),
        "{}",
        escaped.content
    );
    std::fs::remove_dir_all(&root).expect("cleanup");
    std::fs::remove_dir_all(&outside).expect("cleanup outside");
}

#[tokio::test]
async fn finalize_creates_missing_namespace_directory() {
    let root = temp_root("artifact-ns");
    let (_ws, settings) = harness(&root);
    let call_id = ToolCallId::new("fresh-ns-call");
    let out = settings
        .finalize(
            "brand-new-namespace",
            "fs_read",
            &call_id,
            "x".repeat(1024),
            ToolStatus::Success,
        )
        .await;
    let path = out.artifact_path.expect("artifact path");
    assert!(
        path.exists(),
        "artifact was not written: {}",
        path.display()
    );
    assert!(root.join(".artifacts").join("brand-new-namespace").is_dir());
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

#[tokio::test]
async fn fs_read_streams_empty_crlf_paging_past_eof_and_lossy_utf8() {
    let root = temp_root("fs-read-stream");
    let (ws, settings) = harness(&root);
    let reader = FsReadTool::new(Arc::new(settings));

    // Empty file.
    std::fs::write(root.join("empty.txt"), b"").expect("write empty");
    let empty = reader
        .execute(
            invocation("fs_read", json!({"path": "empty.txt"})),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("read empty");
    assert_eq!(empty.status, ToolStatus::Success);
    assert_eq!(empty.content, "empty.txt (empty file, 0 bytes)");

    // CRLF + LF + non-UTF-8 bytes + trailing newline.
    let mut data = Vec::new();
    data.extend_from_slice(b"first\r\n");
    data.extend_from_slice(b"second\n");
    data.extend_from_slice(b"bad:\xff\xfe\r\n");
    data.extend_from_slice(b"fourth");
    std::fs::write(root.join("mix.txt"), &data).expect("write mix");

    let page = reader
        .execute(
            invocation(
                "fs_read",
                json!({"path": "mix.txt", "start_line": 2, "max_lines": 2}),
            ),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("read page");
    assert_eq!(page.status, ToolStatus::Success);
    assert!(
        page.content.contains("mix.txt (4 lines total)\n"),
        "{}",
        page.content
    );
    assert!(page.content.contains("     2│second\n"), "{}", page.content);
    assert!(
        page.content.contains("     3│bad:\u{FFFD}\u{FFFD}\n"),
        "{}",
        page.content
    );
    assert!(!page.content.contains("first"), "{}", page.content);
    assert!(!page.content.contains("fourth"), "{}", page.content);
    assert!(
        page.content
            .contains("... (1 more lines; call fs_read with start_line=4 to continue)"),
        "{}",
        page.content
    );

    let past_eof = reader
        .execute(
            invocation("fs_read", json!({"path": "mix.txt", "start_line": 10})),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("read past eof");
    assert_eq!(past_eof.status, ToolStatus::Success);
    assert_eq!(
        past_eof.content,
        "mix.txt has 4 lines; start_line 10 is past EOF"
    );

    std::fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn fs_read_truncates_single_raw_line_exceeding_one_mib() {
    let root = temp_root("fs-read-big-line");
    let (ws, mut settings) = harness(&root);
    settings.max_inline_output_bytes = 4096;
    let reader = FsReadTool::new(Arc::new(settings));

    let oversized = vec![b'a'; 1024 * 1024 + 100 * 1024];
    std::fs::write(root.join("big-line.txt"), &oversized).expect("write oversized line");

    let out = reader
        .execute(
            invocation("fs_read", json!({"path": "big-line.txt"})),
            context(Arc::clone(&ws)),
        )
        .await
        .expect("read oversized line");
    assert_eq!(out.status, ToolStatus::Success, "{}", out.content);
    assert!(
        out.content.contains("big-line.txt (1 lines total)"),
        "{}",
        out.content
    );
    assert!(
        out.content.contains("…[raw line exceeded 1 MiB limit]"),
        "{}",
        out.content
    );
    assert!(out.content.len() < 4096, "output must remain truncated");

    std::fs::remove_dir_all(&root).expect("cleanup");
}
