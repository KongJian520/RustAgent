//! Compile-time checked, auto-escaped Maud HTML views and HTMX fragments.

use harness_kernel::{KernelSnapshot, ScopeSnapshot};
use harness_protocol::{ChatMessage, MessageRole, SessionId, SessionMeta, SlotRegion, UiSlot};
use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::assets::{CLIENT_JS, STYLESHEET};

/// View model passed to the main console page template.
pub(crate) struct ConsolePageModel {
    pub(crate) active_session: SessionMeta,
    pub(crate) sessions: Vec<SessionMeta>,
    pub(crate) messages: Vec<ChatMessage>,
    pub(crate) active_model: String,
    pub(crate) active_runner: String,
    pub(crate) project_id: Option<String>,
    pub(crate) workspace: Option<String>,
    pub(crate) kernel_snapshot: Option<KernelSnapshot>,
    pub(crate) active_profile_toml: Option<String>,
    pub(crate) slots: Vec<UiSlot>,
}

/// Renders the full three-column pure-Rust developer workbench page.
pub(crate) fn render_console_page(model: &ConsolePageModel) -> Markup {
    html! {
        (DOCTYPE)
        html lang="zh-CN" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { "ai-harness-rs · " (model.active_session.title) }
                style { (PreEscaped(STYLESHEET)) }
            }
            body {
                div id="app-root" class="shell" data-session-id=(model.active_session.session_id.to_string()) {
                    (render_sidebar(model))
                    (render_workspace(model))
                    (render_inspector_drawer(model))
                }
                script { (PreEscaped(CLIENT_JS)) }
            }
        }
    }
}

fn render_sidebar(model: &ConsolePageModel) -> Markup {
    let sidebar_slots: Vec<&UiSlot> = model
        .slots
        .iter()
        .filter(|s| s.region == SlotRegion::SidebarNav)
        .collect();
    html! {
        aside class="sidebar" {
            div class="panel-header" {
                div class="brand" {
                    span class="brand-dot" {}
                    span { "ai-harness-rs" }
                }
                button id="new-session-btn" class="btn primary sm" type="button" { "+ 新会话" }
            }
            div id="session-list" class="session-list" {
                (render_session_list(&model.sessions, model.active_session.session_id))
            }
            @for slot in sidebar_slots {
                div style="padding: 10px; border-top: 1px solid var(--border);" {
                    div class="section-title" { (slot.title) }
                    div data-plugin-fragment=(format!("/plugins/{}/fragment", slot.id)) {
                        span class="hint" { "Loading plugin panel..." }
                    }
                }
            }
        }
    }
}

fn render_workspace(model: &ConsolePageModel) -> Markup {
    html! {
        main class="workspace" {
            header class="workspace-header" {
                div class="workspace-title" { (model.active_session.title) }
                div class="header-meta" {
                    @if let Some(project) = &model.project_id {
                        span class="badge accent" title="Project / challenge" { (project) }
                    }
                    @if let Some(workspace) = &model.workspace {
                        span class="badge" title="AI working directory" { "workspace: " (workspace) }
                    }
                    span class="badge accent" { "model: " (model.active_model) }
                    span class="badge" { "runner: " (model.active_runner) }
                    span id="sse-status" class="badge" { "SSE connecting" }
                    button id="toggle-inspector" class="btn sm" type="button" { "隐藏 Inspector" }
                }
            }
            section id="timeline" class="timeline" {
                @if model.messages.is_empty() {
                    div class="empty-state" {
                        h2 { "可拆卸微内核 Agent 对话台" }
                        p {
                            "消息会实时通过 SSE 流式返回，并持久化到 JSONL Session Tree 与 SQLite。"
                            " 你可以在右侧 Kernel Inspector 查看实时 Scope 树，并在线热切换模型插件。"
                        }
                    }
                } @else {
                    @for msg in &model.messages {
                        (render_chat_message(msg))
                    }
                }
            }
            div class="composer-wrap" {
                form id="composer-form" class="composer" {
                    textarea id="prompt-input" name="prompt" placeholder="输入消息... (Enter 发送，Shift+Enter 换行)" autofocus {}
                    div class="composer-actions" {
                        span class="hint" {
                            @if let Some(workspace) = &model.workspace {
                                "Workspace: " (workspace) " · "
                            }
                            "Session: " (model.active_session.session_id.to_string())
                        }
                        div style="display:flex; gap:8px;" {
                            button id="stop-btn" class="btn danger" type="button" disabled { "停止" }
                            button id="send-btn" class="btn primary" type="submit" { "发送" }
                        }
                    }
                }
            }
        }
    }
}

fn render_inspector_drawer(model: &ConsolePageModel) -> Markup {
    let inspector_slots: Vec<&UiSlot> = model
        .slots
        .iter()
        .filter(|s| s.region == SlotRegion::RightInspector)
        .collect();
    html! {
        aside class="inspector" {
            div class="panel-header" {
                span class="brand" { "Kernel Inspector" }
                span class="badge" { "Cordis-rs" }
            }
            div class="inspector-body" {
                div id="kernel-inspector-panel" {
                    (render_kernel_inspector(model.kernel_snapshot.as_ref()))
                }
                @if let Some(toml_text) = &model.active_profile_toml {
                    div {
                        div class="section-title" { "Live Profile Hot-Reconcile (TOML)" }
                        div class="preset-row" {
                            button class="btn sm" type="button" data-preset-model="demo" { "切到 Demo 模型" }
                            button class="btn sm" type="button" data-preset-model="openai" { "切到 OpenAI/DeepSeek" }
                        }
                        form id="profile-form" {
                            textarea id="profile-toml" class="profile-editor" spellcheck="false" { (toml_text) }
                            div style="margin-top:8px; display:flex; justify-content:flex-end;" {
                                button class="btn primary sm" type="submit" { "热应用 Profile" }
                            }
                            div id="profile-status" class="status-msg" {}
                        }
                    }
                }
                @for slot in inspector_slots {
                    div {
                        div class="section-title" { (slot.title) }
                        div data-plugin-fragment=(format!("/plugins/{}/fragment", slot.id)) {
                            span class="hint" { "Loading plugin panel..." }
                        }
                    }
                }
            }
        }
    }
}

/// Renders the sidebar session list fragment.
pub(crate) fn render_session_list(sessions: &[SessionMeta], active: SessionId) -> Markup {
    html! {
        @if sessions.is_empty() {
            div class="hint" style="padding: 8px;" { "暂无会话" }
        } @else {
            @for session in sessions {
                @let is_active = session.session_id == active;
                a href=(format!("/sessions/{}", session.session_id))
                  class=(if is_active { "session-item active" } else { "session-item" })
                  title=(session.title) {
                    (session.title)
                }
            }
        }
    }
}

/// Renders a single persisted conversation message.
pub(crate) fn render_chat_message(msg: &ChatMessage) -> Markup {
    let (cls, label) = match msg.role {
        MessageRole::User => ("msg user", "user"),
        MessageRole::Assistant => ("msg assistant", "assistant"),
        MessageRole::Tool => ("msg tool", "tool"),
        MessageRole::System | _ => ("msg system", "system"),
    };

    html! {
        div class=(cls) {
            div class="msg-role" {
                span { (label) }
            }
            div class="msg-card" {
                @if let Some(reasoning) = &msg.reasoning {
                    @if !reasoning.is_empty() {
                        details class="reasoning" {
                            summary { "Reasoning / Thinking" }
                            pre { (reasoning) }
                        }
                    }
                }
                @if !msg.tool_calls.is_empty() {
                    details class="reasoning" {
                        summary { "Tool calls (" (msg.tool_calls.len()) ")" }
                        @for call in &msg.tool_calls {
                            div style="margin:6px 0;" {
                                div class="msg-role" {
                                    span { (call.name) " · " (call.id.to_string()) }
                                }
                                pre { (serde_json::to_string_pretty(&call.arguments).unwrap_or_default()) }
                            }
                        }
                    }
                }
                div { (msg.content) }
            }
        }
    }
}

/// Renders the live kernel plugin & scope tree fragment.
pub(crate) fn render_kernel_inspector(snapshot: Option<&KernelSnapshot>) -> Markup {
    html! {
        @if let Some(snap) = snapshot {
            div {
                div class="section-title" {
                    "Mounted Plugins (" (snap.mounted_plugins.len()) ")"
                }
                @for plugin in &snap.mounted_plugins {
                    div class="plugin-card" {
                        div class="plugin-card-head" {
                            span { (plugin.id.as_str()) }
                            span class="badge ok" { (plugin.scope_id.to_string()) }
                        }
                        @if !plugin.provides.is_empty() {
                            div class="plugin-caps" {
                                "provides: "
                                (plugin.provides.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
                            }
                        }
                        @if !plugin.requires.is_empty() {
                            div class="plugin-caps" {
                                "requires: "
                                (plugin.requires.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
                            }
                        }
                    }
                }
            }
            div style="margin-top: 12px;" {
                div class="section-title" { "Active Scope Tree" }
                (render_scope_node(&snap.root_scope, 0))
            }
        } @else {
            div class="hint" { "Kernel inspector handle not attached to root scope." }
        }
    }
}

fn render_scope_node(node: &ScopeSnapshot, depth: usize) -> Markup {
    let indent = format!(
        "padding-left: {}px; font-family: var(--mono); font-size: 11px; margin-bottom: 3px;",
        depth * 12
    );
    html! {
        div style=(indent) {
            span style="color: var(--accent);" { (node.id.to_string()) }
            " · "
            span { (node.label) }
            @if node.active_tasks > 0 {
                " "
                span class="badge" { (node.active_tasks) " tasks" }
            }
        }
        @for child in &node.children {
            (render_scope_node(child, depth + 1))
        }
    }
}
