//! Embedded zero-CDN stylesheet and SSE/HTMX-style progressive client script.

/// Clean developer-workbench dark theme CSS embedded directly in the binary.
pub const STYLESHEET: &str = r#"
:root {
  --bg: #0b0e14;
  --panel: #111622;
  --panel-2: #171e2e;
  --border: #242e42;
  --text: #e6edf7;
  --muted: #8b99b5;
  --accent: #5b8cff;
  --accent-hover: #749fff;
  --success: #34d399;
  --danger: #f87171;
  --warn: #fbbf24;
  --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Inter, sans-serif;
}
* { box-sizing: border-box; }
html, body {
  margin: 0; padding: 0; height: 100%;
  background: var(--bg); color: var(--text);
  font-family: var(--sans); font-size: 14px; line-height: 1.55;
}
a { color: inherit; text-decoration: none; }
button, textarea, input { font-family: inherit; font-size: inherit; }

.shell {
  display: grid;
  grid-template-columns: 230px minmax(0, 1fr) clamp(280px, 25vw, 380px);
  height: 100vh;
  overflow: hidden;
}
.shell.inspector-hidden { grid-template-columns: 230px minmax(0, 1fr); }
.shell.inspector-hidden .inspector { display: none; }
@media (max-width: 1100px) {
  .shell { grid-template-columns: 220px minmax(0, 1fr); }
  .inspector { display: none; }
  #toggle-inspector { display: none; }
}

.sidebar, .inspector {
  background: var(--panel);
  display: flex; flex-direction: column;
  overflow: hidden;
}
.sidebar { border-right: 1px solid var(--border); }
.inspector { border-left: 1px solid var(--border); }

.panel-header {
  padding: 14px 16px;
  border-bottom: 1px solid var(--border);
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
}
.brand {
  font-weight: 700; letter-spacing: -0.02em; font-size: 15px;
  display: flex; align-items: center; gap: 8px;
}
.brand-dot {
  width: 8px; height: 8px; border-radius: 50%; background: var(--success);
  box-shadow: 0 0 8px var(--success);
}
.badge {
  font-family: var(--mono); font-size: 11px;
  padding: 2px 7px; border-radius: 999px;
  background: var(--panel-2); border: 1px solid var(--border);
  color: var(--muted);
}
.badge.accent { color: #b7cdff; border-color: #344d80; background: #14203b; }
.badge.ok { color: #6ee7b7; border-color: #1f5443; background: #102b23; }

.btn {
  background: var(--panel-2); color: var(--text);
  border: 1px solid var(--border); border-radius: 7px;
  padding: 6px 11px; cursor: pointer; font-weight: 500;
  transition: background 120ms ease, border-color 120ms ease;
}
.btn:hover { background: #202a40; border-color: #384766; }
.btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.btn.primary:hover { background: var(--accent-hover); }
.btn.danger { background: #3b1920; border-color: #7f2938; color: #fecaca; }
.btn.danger:hover { background: #52202a; }
.btn.sm { padding: 4px 8px; font-size: 12px; }
.btn:disabled { opacity: 0.45; cursor: not-allowed; }

.session-list {
  flex: 1; overflow-y: auto; padding: 10px;
  display: flex; flex-direction: column; gap: 4px;
}
.session-item {
  display: block; padding: 9px 11px; border-radius: 8px;
  border: 1px solid transparent; color: var(--muted);
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
}
.session-item:hover { background: var(--panel-2); color: var(--text); }
.session-item.active {
  background: #182338; border-color: #2f4570; color: var(--text); font-weight: 500;
}

.workspace {
  display: flex; flex-direction: column; height: 100vh; overflow: hidden;
}
.workspace-header {
  padding: 12px 20px; border-bottom: 1px solid var(--border);
  display: flex; align-items: center; justify-content: space-between; gap: 12px;
  background: rgba(17, 22, 34, 0.72);
}
.workspace-title { font-weight: 600; font-size: 15px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.header-meta { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }

.timeline {
  flex: 1; overflow-y: auto; padding: 20px;
  display: flex; flex-direction: column; gap: 16px;
}
.empty-state {
  margin: auto; max-width: 520px; text-align: center;
  padding: 28px; border-radius: 12px;
  border: 1px dashed var(--border); background: var(--panel);
}
.empty-state h2 { margin: 0 0 8px; font-size: 18px; }
.empty-state p { margin: 0; color: var(--muted); }

.msg {
  max-width: 960px; width: 100%; margin: 0 auto;
  display: flex; flex-direction: column; gap: 6px;
}
.msg-role {
  font-size: 11px; text-transform: uppercase; letter-spacing: 0.06em;
  color: var(--muted); font-family: var(--mono);
  display: flex; align-items: center; gap: 8px;
}
.msg-card {
  padding: 13px 16px; border-radius: 11px;
  border: 1px solid var(--border); background: var(--panel);
  white-space: pre-wrap; word-break: break-word;
}
.msg.user .msg-card {
  background: #15213a; border-color: #2c4373;
}
.msg.error .msg-card {
  background: #2b141a; border-color: #7a2837; color: #fecaca;
}
.reasoning {
  border: 1px solid #273147; border-radius: 8px;
  background: #0e131e; margin-bottom: 8px; overflow: hidden;
}
.reasoning summary {
  cursor: pointer; padding: 7px 12px; font-size: 12px;
  color: var(--muted); font-family: var(--mono);
  user-select: none;
}
.reasoning pre {
  margin: 0; padding: 8px 12px 12px;
  font-family: var(--mono); font-size: 12px; color: #9eb0cf;
  white-space: pre-wrap; word-break: break-word;
  border-top: 1px solid #1d2536;
}
.usage-line {
  font-family: var(--mono); font-size: 11px; color: var(--muted);
}

.composer-wrap {
  border-top: 1px solid var(--border); padding: 14px 20px;
  background: var(--panel);
}
.composer {
  max-width: 960px; margin: 0 auto;
  display: flex; flex-direction: column; gap: 10px;
}
.composer textarea {
  width: 100%; min-height: 76px; max-height: 220px; resize: vertical;
  background: var(--bg); color: var(--text);
  border: 1px solid var(--border); border-radius: 9px;
  padding: 11px 13px; outline: none;
}
.composer textarea:focus { border-color: var(--accent); }
.composer-actions {
  display: flex; align-items: center; justify-content: space-between; gap: 10px;
}
.hint { font-size: 12px; color: var(--muted); }

.inspector-body {
  flex: 1; overflow-y: auto; padding: 14px 16px;
  display: flex; flex-direction: column; gap: 16px;
}
.section-title {
  font-size: 11px; text-transform: uppercase; letter-spacing: 0.08em;
  color: var(--muted); font-family: var(--mono); margin: 0 0 8px;
}
.plugin-card {
  padding: 9px 11px; border-radius: 8px;
  border: 1px solid var(--border); background: var(--panel-2);
  margin-bottom: 6px;
}
.plugin-card-head {
  display: flex; align-items: center; justify-content: space-between; gap: 8px;
  font-family: var(--mono); font-size: 12px; font-weight: 600;
}
.plugin-caps {
  margin-top: 4px; font-family: var(--mono); font-size: 11px; color: var(--muted);
}
.profile-editor {
  width: 100%; min-height: 210px; resize: vertical;
  background: var(--bg); color: #cde0ff;
  border: 1px solid var(--border); border-radius: 8px;
  padding: 10px; font-family: var(--mono); font-size: 12px; line-height: 1.45;
}
.preset-row { display: flex; gap: 6px; flex-wrap: wrap; margin-bottom: 8px; }
.status-msg { font-size: 12px; font-family: var(--mono); margin-top: 6px; min-height: 18px; }
.status-msg.ok { color: var(--success); }
.status-msg.err { color: var(--danger); }
"#;

/// Lightweight client script handling SSE token streaming, turn cancellation,
/// dynamic plugin panel loading, and live Kernel Profile hot-reconciliation.
pub const CLIENT_JS: &str = r#"
(() => {
  const root = document.getElementById('app-root');
  if (!root) return;
  const sessionId = root.dataset.sessionId;
  const timeline = document.getElementById('timeline');
  const form = document.getElementById('composer-form');
  const promptInput = document.getElementById('prompt-input');
  const sendBtn = document.getElementById('send-btn');
  const stopBtn = document.getElementById('stop-btn');
  const sseStatus = document.getElementById('sse-status');
  const toggleInspector = document.getElementById('toggle-inspector');
  if (toggleInspector) {
    toggleInspector.addEventListener('click', () => {
      root.classList.toggle('inspector-hidden');
      toggleInspector.textContent = root.classList.contains('inspector-hidden')
        ? '显示 Inspector'
        : '隐藏 Inspector';
    });
  }

  let activeTurnId = null;
  let activeNodes = null;

  function scrollBottom() {
    timeline.scrollTop = timeline.scrollHeight;
  }

  function removeEmptyState() {
    const empty = timeline.querySelector('.empty-state');
    if (empty) empty.remove();
  }

  function appendUserMessage(text) {
    removeEmptyState();
    const wrap = document.createElement('div');
    wrap.className = 'msg user';
    const role = document.createElement('div');
    role.className = 'msg-role';
    role.textContent = 'user';
    const card = document.createElement('div');
    card.className = 'msg-card';
    card.textContent = text;
    wrap.appendChild(role);
    wrap.appendChild(card);
    timeline.appendChild(wrap);
    scrollBottom();
  }

  function ensureAssistantStreamCard(turnId) {
    if (activeTurnId === turnId && activeNodes) return activeNodes;
    removeEmptyState();
    const wrap = document.createElement('div');
    wrap.className = 'msg assistant';
    wrap.dataset.turnId = turnId;

    const role = document.createElement('div');
    role.className = 'msg-role';
    role.innerHTML = '<span>assistant</span><span class="badge accent">streaming</span>';

    const card = document.createElement('div');
    card.className = 'msg-card';

    const reasoningDetails = document.createElement('details');
    reasoningDetails.className = 'reasoning';
    reasoningDetails.open = true;
    reasoningDetails.style.display = 'none';
    const summary = document.createElement('summary');
    summary.textContent = 'Reasoning / Thinking';
    const reasoningPre = document.createElement('pre');
    reasoningDetails.appendChild(summary);
    reasoningDetails.appendChild(reasoningPre);

    const contentDiv = document.createElement('div');
    contentDiv.className = 'assistant-content';

    const usageDiv = document.createElement('div');
    usageDiv.className = 'usage-line';

    card.appendChild(reasoningDetails);
    card.appendChild(contentDiv);
    wrap.appendChild(role);
    wrap.appendChild(card);
    wrap.appendChild(usageDiv);
    timeline.appendChild(wrap);
    scrollBottom();

    activeTurnId = turnId;
    activeNodes = { wrap, role, reasoningDetails, reasoningPre, contentDiv, usageDiv };
    return activeNodes;
  }

  function appendErrorBanner(message) {
    removeEmptyState();
    const wrap = document.createElement('div');
    wrap.className = 'msg error';
    const role = document.createElement('div');
    role.className = 'msg-role';
    role.textContent = 'system error';
    const card = document.createElement('div');
    card.className = 'msg-card';
    card.textContent = message;
    wrap.appendChild(role);
    wrap.appendChild(card);
    timeline.appendChild(wrap);
    scrollBottom();
  }

  function setBusy(busy) {
    sendBtn.disabled = busy;
    stopBtn.disabled = !busy;
  }

  async function refreshInspector() {
    const target = document.getElementById('kernel-inspector-panel');
    if (!target) return;
    try {
      const resp = await fetch('/api/kernel/inspector');
      if (resp.ok) target.innerHTML = await resp.text();
    } catch (_) {}
  }

  async function refreshSessions() {
    const target = document.getElementById('session-list');
    if (!target) return;
    try {
      const resp = await fetch('/api/sessions/fragment?active=' + encodeURIComponent(sessionId));
      if (resp.ok) target.innerHTML = await resp.text();
    } catch (_) {}
  }

  async function loadPluginSlots() {
    const nodes = document.querySelectorAll('[data-plugin-fragment]');
    for (const el of nodes) {
      const url = el.getAttribute('data-plugin-fragment');
      try {
        const resp = await fetch(url);
        if (resp.ok) el.innerHTML = await resp.text();
      } catch (_) {}
    }
  }

  // Open SSE stream for real-time deltas and kernel hot-reconcile notifications.
  const es = new EventSource('/api/sessions/' + encodeURIComponent(sessionId) + '/stream');
  es.onopen = () => {
    if (sseStatus) {
      sseStatus.textContent = 'SSE live';
      sseStatus.className = 'badge ok';
    }
  };
  es.onerror = () => {
    if (sseStatus) {
      sseStatus.textContent = 'SSE reconnecting';
      sseStatus.className = 'badge';
    }
  };

  es.addEventListener('harness', (evt) => {
    let data;
    try { data = JSON.parse(evt.data); } catch (_) { return; }

    if (data.kind === 'turn_started') {
      ensureAssistantStreamCard(data.turn_id);
      setBusy(true);
    } else if (data.kind === 'reasoning_delta') {
      const nodes = ensureAssistantStreamCard(data.turn_id);
      nodes.reasoningDetails.style.display = 'block';
      nodes.reasoningPre.textContent += data.text;
      scrollBottom();
    } else if (data.kind === 'content_delta') {
      const nodes = ensureAssistantStreamCard(data.turn_id);
      nodes.contentDiv.textContent += data.text;
      scrollBottom();
    } else if (data.kind === 'usage') {
      const nodes = ensureAssistantStreamCard(data.turn_id);
      nodes.usageDiv.textContent =
        `tokens: in=${data.prompt_tokens} (cached=${data.cached_prompt_tokens}) out=${data.completion_tokens}`;
    } else if (data.kind === 'turn_finished') {
      if (activeNodes) {
        const badge = activeNodes.role.querySelector('.badge');
        if (badge) { badge.textContent = 'done'; badge.className = 'badge ok'; }
        if (activeNodes.reasoningDetails.style.display !== 'none') {
          activeNodes.reasoningDetails.open = false;
        }
        if (data.usage) {
          activeNodes.usageDiv.textContent =
            `steps=${data.steps_executed} · tokens: in=${data.usage.prompt_tokens} (cached=${data.usage.cached_prompt_tokens}) out=${data.usage.completion_tokens}`;
        }
      }
      activeTurnId = null;
      activeNodes = null;
      setBusy(false);
      refreshSessions();
      refreshInspector();
    } else if (data.kind === 'turn_error') {
      if (activeNodes) {
        const badge = activeNodes.role.querySelector('.badge');
        if (badge) { badge.textContent = 'error'; badge.className = 'badge'; }
      }
      appendErrorBanner(data.message || 'Turn failed');
      activeTurnId = null;
      activeNodes = null;
      setBusy(false);
    } else if (data.kind === 'kernel_reconciled') {
      refreshInspector();
      loadPluginSlots();
    }
  });

  // Submit user message
  async function submitPrompt() {
    const prompt = promptInput.value.trim();
    if (!prompt || sendBtn.disabled) return;
    promptInput.value = '';
    appendUserMessage(prompt);
    setBusy(true);

    try {
      const resp = await fetch('/api/sessions/' + encodeURIComponent(sessionId) + '/turns', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ prompt })
      });
      if (!resp.ok) {
        const text = await resp.text();
        appendErrorBanner('Failed to start turn: ' + text);
        setBusy(false);
      }
    } catch (err) {
      appendErrorBanner('Network error: ' + err);
      setBusy(false);
    }
  }

  form.addEventListener('submit', (e) => {
    e.preventDefault();
    submitPrompt();
  });

  promptInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      submitPrompt();
    }
  });

  stopBtn.addEventListener('click', async () => {
    stopBtn.disabled = true;
    await fetch('/api/sessions/' + encodeURIComponent(sessionId) + '/cancel', { method: 'POST' });
  });

  const newSessionBtn = document.getElementById('new-session-btn');
  if (newSessionBtn) {
    newSessionBtn.addEventListener('click', async () => {
      const resp = await fetch('/api/sessions', { method: 'POST' });
      if (resp.ok) {
        const body = await resp.json();
        window.location.href = body.url;
      }
    });
  }

  // Live Kernel Profile hot-reconcile
  const profileForm = document.getElementById('profile-form');
  const profileText = document.getElementById('profile-toml');
  const profileStatus = document.getElementById('profile-status');

  if (profileForm && profileText) {
    profileForm.addEventListener('submit', async (e) => {
      e.preventDefault();
      profileStatus.textContent = 'Reconciling kernel...';
      profileStatus.className = 'status-msg';
      try {
        const resp = await fetch('/api/kernel/reconcile', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ toml: profileText.value })
        });
        const body = await resp.json();
        if (resp.ok) {
          profileStatus.textContent =
            `OK: +[${body.added.join(',')}] -[${body.removed.join(',')}] ~[${body.reloaded.join(',')}]`;
          profileStatus.className = 'status-msg ok';
          refreshInspector();
        } else {
          profileStatus.textContent = body.error || 'Reconcile failed';
          profileStatus.className = 'status-msg err';
        }
      } catch (err) {
        profileStatus.textContent = String(err);
        profileStatus.className = 'status-msg err';
      }
    });
  }

  document.querySelectorAll('[data-preset-model]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!profileText) return;
      const mode = btn.getAttribute('data-preset-model');
      let src = profileText.value;
      if (mode === 'demo') {
        src = src.replace(/(\[plugins\."provider\.openai"\][\s\S]*?enabled\s*=\s*)(true|false)/, '$1false');
        if (src.includes('[plugins."provider.demo"]')) {
          src = src.replace(/(\[plugins\."provider\.demo"\][\s\S]*?enabled\s*=\s*)(true|false)/, '$1true');
        } else {
          src += '\n[plugins."provider.demo"]\nenabled = true\nchunk_delay_ms = 20\n';
        }
      } else if (mode === 'openai') {
        src = src.replace(/(\[plugins\."provider\.demo"\][\s\S]*?enabled\s*=\s*)(true|false)/, '$1false');
        if (src.includes('[plugins."provider.openai"]')) {
          src = src.replace(/(\[plugins\."provider\.openai"\][\s\S]*?enabled\s*=\s*)(true|false)/, '$1true');
        } else {
          src += '\n[plugins."provider.openai"]\nenabled = true\ndefault = "deepseek"\n\n[[plugins."provider.openai".providers]]\nname = "deepseek"\npreset = "deepseek"\napi_key_env = "DEEPSEEK_API_KEY"\n';
        }
      }
      profileText.value = src;
    });
  });

  loadPluginSlots();
  scrollBottom();
})();
"#;
