//! Exports Rust API DTOs to `web/src/api/generated/` via `ts-rs` and verifies
//! that committed TypeScript bindings have not drifted from the Rust contract.
//!
//! Run `UPDATE_TS_BINDINGS=1 cargo test -p harness-app export_ts_bindings`
//! whenever any API DTO changes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use harness_core::presets::{PresetInfo, PresetToolInfo};
use harness_core::{
    ApprovalDecision, BranchPoint, ConversationTreeNodeSummary, McpConfig, McpServerConfig,
    McpServerStatus, McpTestResult, McpToolInfo, McpToolLoading, McpTransportConfig,
    PendingApproval, Role, SessionStatus, SkillInfo, SkillSource, SkillsConfig, TodoItem, TodoList,
    TodoStatus, ToolAuditDecision, ToolAuditEntry, ToolAuditOutcome, ToolAuditPage,
    ToolPermissionAction, ToolPermissionPolicy, ToolPermissionRule, TurnStatus, WebFetchBackend,
    WebSearchBackend, WebToolsConfig,
};
use ts_rs::{Config, TS};

use super::auth::{AuthStatusResponse, LoginRequest};
use super::credentials::{CredentialInfoResponse, SetCredentialRequest};
use super::error::{ErrorDetail, ErrorResponse};
use super::events::{
    ApprovalResolvedPayload, DurableEventPayload, ResyncPayload, SessionEventPayload,
    StreamDeltaPayload, StreamToolCallPayload,
};
use super::mcp::McpServerListResponse;
use super::presets::{CreatePresetRequest, PresetListResponse, UpdatePresetRequest};
use super::providers::{
    CreateProviderRequest, DiscoverModelsRequest, DiscoverModelsResponse, DiscoveredModelResponse,
    ModelDescriptorDto, ProviderDiagnosticDto, ProviderListResponse, ProviderResponse,
    UpdateProviderRequest,
};
use super::session_files::{UploadSessionFilesResponse, UploadedFileResponse};
use super::sessions::{
    CompactSessionResponse, CompactionResponse, ContentPartResponse, ContextUsageResponse,
    ControlSessionRequest, ControlSessionResponse, CreateSessionRequest, ForkBranchRequest,
    ImageInputRequest, MessageResponse, ReasoningEffortRequest, RegenerateSessionRequest,
    SelectBranchRequest, SessionRecordResponse, SessionSummaryResponse, SessionUsageResponse,
    SubmitInboxRequest, SubmitInboxResponse, TokenUsageResponse, UpdateSessionRequest,
    WithdrawQueuedResponse,
};
use super::skills::SkillListResponse;
use super::tool_permissions::PendingApprovalListResponse;
use super::workspace_policy::{UpdateWorkspacePolicyRequest, WorkspacePolicyResponse};

type Exporter = fn(&Config) -> Result<(), ts_rs::ExportError>;

fn export_all_dtos(out_dir: &Path) {
    let cfg = Config::default().with_out_dir(out_dir);

    let exporters: &[Exporter] = &[
        // Error envelope
        ErrorResponse::export_all,
        ErrorDetail::export_all,
        // Auth
        LoginRequest::export_all,
        AuthStatusResponse::export_all,
        // Credentials
        SetCredentialRequest::export_all,
        CredentialInfoResponse::export_all,
        // Workspace policy
        WorkspacePolicyResponse::export_all,
        UpdateWorkspacePolicyRequest::export_all,
        // Presets
        PresetInfo::export_all,
        PresetToolInfo::export_all,
        PresetListResponse::export_all,
        CreatePresetRequest::export_all,
        UpdatePresetRequest::export_all,
        // Providers
        ModelDescriptorDto::export_all,
        ProviderResponse::export_all,
        ProviderDiagnosticDto::export_all,
        ProviderListResponse::export_all,
        CreateProviderRequest::export_all,
        UpdateProviderRequest::export_all,
        DiscoverModelsRequest::export_all,
        DiscoveredModelResponse::export_all,
        DiscoverModelsResponse::export_all,
        // Sessions
        SessionStatus::export_all,
        TurnStatus::export_all,
        Role::export_all,
        TodoStatus::export_all,
        TodoItem::export_all,
        TodoList::export_all,
        ContentPartResponse::export_all,
        ImageInputRequest::export_all,
        MessageResponse::export_all,
        SessionSummaryResponse::export_all,
        BranchPoint::export_all,
        ConversationTreeNodeSummary::export_all,
        TokenUsageResponse::export_all,
        ContextUsageResponse::export_all,
        SessionUsageResponse::export_all,
        CompactionResponse::export_all,
        SessionRecordResponse::export_all,
        CreateSessionRequest::export_all,
        UpdateSessionRequest::export_all,
        ReasoningEffortRequest::export_all,
        SubmitInboxRequest::export_all,
        SubmitInboxResponse::export_all,
        RegenerateSessionRequest::export_all,
        SelectBranchRequest::export_all,
        ForkBranchRequest::export_all,
        ControlSessionRequest::export_all,
        ControlSessionResponse::export_all,
        WithdrawQueuedResponse::export_all,
        CompactSessionResponse::export_all,
        UploadedFileResponse::export_all,
        UploadSessionFilesResponse::export_all,
        // SSE events
        SessionEventPayload::export_all,
        DurableEventPayload::export_all,
        StreamToolCallPayload::export_all,
        StreamDeltaPayload::export_all,
        ResyncPayload::export_all,
        ApprovalResolvedPayload::export_all,
        // Tool permissions, approvals & audit logs
        ToolPermissionAction::export_all,
        ToolPermissionRule::export_all,
        ToolPermissionPolicy::export_all,
        ApprovalDecision::export_all,
        PendingApproval::export_all,
        PendingApprovalListResponse::export_all,
        ToolAuditDecision::export_all,
        ToolAuditOutcome::export_all,
        ToolAuditEntry::export_all,
        ToolAuditPage::export_all,
        // MCP servers
        McpToolLoading::export_all,
        McpTransportConfig::export_all,
        McpServerConfig::export_all,
        McpConfig::export_all,
        McpToolInfo::export_all,
        McpServerStatus::export_all,
        McpServerListResponse::export_all,
        // Skills
        SkillSource::export_all,
        SkillInfo::export_all,
        SkillsConfig::export_all,
        SkillListResponse::export_all,
        // Web tools
        WebFetchBackend::export_all,
        WebSearchBackend::export_all,
        WebToolsConfig::export_all,
        McpTestResult::export_all,
    ];

    for export in exporters {
        export(&cfg).expect("ts-rs export should succeed");
    }
}

fn read_ts_files(dir: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return files;
    };
    for entry in entries {
        let entry = entry.expect("directory entry should be readable");
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("ts") {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let raw = fs::read_to_string(&path).expect("generated .ts file should be valid UTF-8");
        files.insert(name, normalize_lf(&raw));
    }
    files
}

fn normalize_lf(input: &str) -> String {
    input.replace("\r\n", "\n")
}

fn build_index_ts(files: &BTreeMap<String, String>) -> String {
    let mut out = String::from(
        "// This file was generated by `cargo test -p harness-app export_ts_bindings`.\n\
         // Do not edit manually.\n\n",
    );
    for file_name in files.keys() {
        if file_name == "index.ts" {
            continue;
        }
        if let Some(stem) = file_name.strip_suffix(".ts") {
            let _ = writeln!(out, "export type {{ {stem} }} from \"./{stem}\";");
        }
    }
    out
}

fn generated_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/api/generated")
}

#[test]
fn export_ts_bindings_are_up_to_date() {
    let temp = tempfile::tempdir().expect("tempdir for ts-rs bindings");
    export_all_dtos(temp.path());

    let mut expected = read_ts_files(temp.path());
    let index_content = build_index_ts(&expected);
    expected.insert("index.ts".to_owned(), index_content);

    let target_dir = generated_dir();
    if std::env::var_os("UPDATE_TS_BINDINGS").is_some() {
        fs::create_dir_all(&target_dir).expect("create web/src/api/generated");
        let existing = read_ts_files(&target_dir);
        for stale in existing.keys() {
            if !expected.contains_key(stale) {
                fs::remove_file(target_dir.join(stale)).expect("remove stale binding");
            }
        }
        for (name, content) in &expected {
            fs::write(target_dir.join(name), content).expect("write generated binding");
        }
        return;
    }

    let actual = read_ts_files(&target_dir);
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "TypeScript binding file list in `{}` is out of date.\n\
         Run: UPDATE_TS_BINDINGS=1 cargo test -p harness-app export_ts_bindings",
        target_dir.display()
    );
    for (name, expected_content) in &expected {
        let actual_content = actual
            .get(name)
            .expect("file presence verified by key comparison");
        assert_eq!(
            actual_content,
            expected_content,
            "TypeScript binding `{name}` in `{}` is out of date.\n\
             Run: UPDATE_TS_BINDINGS=1 cargo test -p harness-app export_ts_bindings",
            target_dir.display()
        );
    }
}
