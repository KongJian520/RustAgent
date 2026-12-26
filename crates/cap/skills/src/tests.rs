//! Unit and integration tests for `harness-skills`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use harness_context::ContextPlugin;
use harness_kernel::{Kernel, PluginCatalog, PluginConfigEntry, ProfileDocument, ReloadMode};
use harness_protocol::{
    AgentId, ContextAssembler, ContextSection, ContextSectionKind, SessionId, ToolCallId,
    ToolExecContext, ToolInvocation, ToolMutability, ToolOutput, ToolRegistry, ToolStatus,
    WorkspaceAccess,
};
use harness_tools_local::{LocalToolsPlugin, LocalWorkspace};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    parse_skill_markdown, SkillError, SkillRegistry, SkillsPlugin, SKILL_LOAD, SKILL_READ_RESOURCE,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "harness-skills-test-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write test file");
}

fn test_exec_ctx(root: &Path) -> ToolExecContext {
    let workspace = LocalWorkspace::new(root, WorkspaceAccess::ReadOnly).expect("workspace");
    ToolExecContext {
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        workspace: Arc::new(workspace),
        cancel: CancellationToken::new(),
        output_sink: None,
        interceptors: None,
        tool_registry: None,
        tool_executor: None,
    }
}

async fn invoke_tool(
    registry: &Arc<dyn ToolRegistry>,
    name: &str,
    arguments: serde_json::Value,
    workspace_root: &Path,
) -> ToolOutput {
    let tool = registry.get(name).expect("tool registered");
    tool.execute(
        ToolInvocation {
            call_id: ToolCallId::new("c1"),
            tool: name.into(),
            arguments,
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            mutability: ToolMutability::ReadOnly,
        },
        test_exec_ctx(workspace_root),
    )
    .await
    .expect("execute tool")
}

async fn boot_skills_kernel(
    workspace_root: &Path,
    skills_root: &Path,
) -> (Kernel, ProfileDocument) {
    let mut catalog = PluginCatalog::new();
    catalog
        .register_fn(ContextPlugin::plugin_id(), || Box::new(ContextPlugin))
        .expect("register context");
    catalog
        .register_fn(LocalToolsPlugin::plugin_id(), || Box::new(LocalToolsPlugin))
        .expect("register local tools");
    catalog
        .register_fn(SkillsPlugin::plugin_id(), || Box::new(SkillsPlugin))
        .expect("register skills");

    let mut skills_settings = toml::Table::new();
    skills_settings.insert(
        "dirs".into(),
        toml::Value::Array(vec![toml::Value::String(skills_root.display().to_string())]),
    );
    let mut local_settings = toml::Table::new();
    local_settings.insert(
        "workspace_root".into(),
        toml::Value::String(workspace_root.display().to_string()),
    );
    local_settings.insert(
        "artifacts_dir".into(),
        toml::Value::String(workspace_root.join("artifacts").display().to_string()),
    );

    let mut profile = ProfileDocument::new();
    profile.insert(ContextPlugin::plugin_id(), PluginConfigEntry::enabled());
    profile.insert(
        LocalToolsPlugin::plugin_id(),
        PluginConfigEntry::with_settings(local_settings),
    );
    profile.insert(
        SkillsPlugin::plugin_id(),
        PluginConfigEntry::with_settings(skills_settings),
    );

    let kernel = Kernel::new(catalog);
    kernel
        .reconcile(profile.clone(), ReloadMode::Drain(Duration::from_secs(2)))
        .await
        .expect("boot kernel");
    (kernel, profile)
}

#[test]
fn parses_frontmatter_with_crlf_quotes_lists_and_folded_description() {
    let raw = concat!(
        "---\r\n",
        "name: \"web-audit\"\r\n",
        "description: >\r\n",
        "  Audit web applications for\r\n",
        "  authentication and injection bugs.\r\n",
        "tags: [web, \"owasp\", auth]\r\n",
        "allowed_tools:\r\n",
        "  - exec_command\r\n",
        "  - fs_read\r\n",
        "---\r\n",
        "# Checklist\r\n",
        "1. Inspect routes.\r\n",
    );

    let parsed = parse_skill_markdown(Path::new("SKILL.md"), raw).expect("parse skill");
    assert_eq!(parsed.name, "web-audit");
    assert_eq!(
        parsed.description,
        "Audit web applications for authentication and injection bugs."
    );
    assert_eq!(parsed.tags, vec!["web", "owasp", "auth"]);
    assert_eq!(parsed.allowed_tools, vec!["exec_command", "fs_read"]);
    assert!(parsed.body.starts_with("# Checklist"));
}

#[test]
fn rejects_missing_delimiters_and_unsafe_skill_names() {
    let err = parse_skill_markdown(Path::new("SKILL.md"), "no frontmatter")
        .expect_err("missing frontmatter must be rejected");
    assert!(matches!(err, SkillError::InvalidFrontmatter { .. }));

    let bad_name = "---\nname: ../escape\ndescription: bad\n---\nbody";
    let err = parse_skill_markdown(Path::new("SKILL.md"), bad_name)
        .expect_err("unsafe skill name must be rejected");
    assert!(matches!(err, SkillError::InvalidFrontmatter { .. }));
}

#[test]
fn discovery_overrides_by_directory_order_and_blocks_path_traversal() {
    let base = TempDir::new("base");
    let overlay = TempDir::new("overlay");
    let secret = TempDir::new("secret");
    write_file(&secret.path().join("secret.txt"), "top-secret");

    write_file(
        &base.path().join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: base alpha\n---\nBase body",
    );
    write_file(
        &base.path().join("alpha/references/guide.md"),
        "Base reference",
    );
    write_file(
        &overlay.path().join("alpha/SKILL.md"),
        "---\nname: alpha\ndescription: overlay alpha\n---\nOverlay body",
    );
    write_file(
        &overlay.path().join("alpha/references/guide.md"),
        "Overlay reference",
    );

    let dirs = vec![
        base.path().display().to_string(),
        overlay.path().display().to_string(),
    ];
    let registry = SkillRegistry::discover(&dirs, 64 * 1024, 128 * 1024);
    assert_eq!(registry.len(), 1);

    let loaded = registry.load_skill("alpha").expect("load alpha");
    assert_eq!(loaded.meta.description, "overlay alpha");
    assert_eq!(loaded.body, "Overlay body");
    assert_eq!(loaded.meta.resources, vec!["references/guide.md"]);

    let resource = registry
        .read_resource("alpha", "references/guide.md")
        .expect("read guide");
    assert_eq!(resource, "Overlay reference");

    let traversal = registry.read_resource("alpha", "../../secret.txt");
    assert!(matches!(
        traversal,
        Err(SkillError::InvalidResourcePath { .. })
    ));

    let abs = registry.read_resource(
        "alpha",
        &secret.path().join("secret.txt").display().to_string(),
    );
    assert!(matches!(abs, Err(SkillError::InvalidResourcePath { .. })));
}

#[tokio::test]
async fn skills_plugin_injects_workspace_rules_and_registers_tools_with_clean_dispose() {
    let temp = TempDir::new("plugin");
    let skills_root = temp.path().join("skills");
    write_file(
        &skills_root.join("triage/SKILL.md"),
        "---\nname: triage\ndescription: Triage crash dumps and logs.\ntags: [debug]\n---\n\
         Step 1: Inspect stack traces.",
    );
    write_file(
        &skills_root.join("triage/references/commands.md"),
        "Use `bt full` in gdb.",
    );

    let (kernel, mut profile) = boot_skills_kernel(temp.path(), &skills_root).await;
    let root = kernel.root_scope();
    let assembler = root
        .require::<dyn ContextAssembler>()
        .expect("context assembler");
    let sections = vec![
        ContextSection {
            kind: ContextSectionKind::DynamicState,
            label: "agent.role".into(),
            content: "ROLE_SECTION".into(),
        },
        ContextSection {
            kind: ContextSectionKind::StaticSystem,
            label: "runner.system".into(),
            content: "SYSTEM_SECTION".into(),
        },
    ];
    let (req, _budget) = assembler
        .assemble(SessionId::new(), sections, Vec::new(), Vec::new())
        .await
        .expect("assemble");

    let sys = &req.messages[0].content;
    let pos_sys = sys.find("SYSTEM_SECTION").expect("static system");
    let pos_skills = sys.find("<available_skills>").expect("skills catalog");
    let pos_role = sys.find("ROLE_SECTION").expect("dynamic state");
    assert!(pos_sys < pos_skills && pos_skills < pos_role);
    assert!(sys.contains("**triage**: Triage crash dumps and logs."));

    let tool_registry = root.require::<dyn ToolRegistry>().expect("tool registry");
    let load_out = invoke_tool(
        &tool_registry,
        SKILL_LOAD,
        json!({"name": "triage"}),
        temp.path(),
    )
    .await;
    assert_eq!(load_out.status, ToolStatus::Success);
    assert!(load_out.content.contains("Step 1: Inspect stack traces."));
    assert!(load_out.content.contains("references/commands.md"));

    let res_out = invoke_tool(
        &tool_registry,
        SKILL_READ_RESOURCE,
        json!({"name": "triage", "path": "references/commands.md"}),
        temp.path(),
    )
    .await;
    assert_eq!(res_out.status, ToolStatus::Success);
    assert!(res_out.content.contains("bt full"));

    // Disable skills via hot-reconcile and verify both hook and tools are cleaned up.
    profile.insert(SkillsPlugin::plugin_id(), PluginConfigEntry::disabled());
    kernel
        .reconcile(profile, ReloadMode::Drain(Duration::from_secs(2)))
        .await
        .expect("disable skills");

    assert!(tool_registry.get(SKILL_LOAD).is_none());
    assert!(tool_registry.get(SKILL_READ_RESOURCE).is_none());

    let (req_after, _) = assembler
        .assemble(
            SessionId::new(),
            vec![ContextSection {
                kind: ContextSectionKind::StaticSystem,
                label: "runner.system".into(),
                content: "SYSTEM_SECTION".into(),
            }],
            Vec::new(),
            Vec::new(),
        )
        .await
        .expect("assemble after disable");
    assert!(!req_after.messages[0].content.contains("<available_skills>"));

    kernel.shutdown(ReloadMode::Immediate).await;
}
