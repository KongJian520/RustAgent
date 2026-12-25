# RustAgent Web Workbench — HTTP, SSE & Runtime Hot-Reconcile Protocol

Backend command:
`ai-harness serve --bind 127.0.0.1:8787 --state-dir .harness-state --static-dir web/dist`

`ai-harness serve` automatically mounts `orch.blackboard` and `app.capabilities` on top of the active profile so `solve` mode, `SessionInbox`, and live `Board` observation work out of the box.

## REST Endpoints

### Sessions & Steering
- `GET /api/sessions` → `WorkbenchSession[]`
- `POST /api/sessions` → body `{ mode: "solve" | "chat", url: string, prompt: string }` → `WorkbenchSession`
  - Persists `board.json` under `<state_dir>/<session_id>/board.json` and attaches a live `BoardObserver` to `DispatcherConfig`.
- `POST /api/sessions/{id}/inbox` → body `{ intent: "hint" | "dispatch" | "progress", content: string }` → `202 Accepted`
  - Maps `hint` / `dispatch` into `harness_protocol::SessionInbox` (`ControlMessage::new(ControlSource::User, ...)`), or appends a new turn in `chat` mode.
- `POST /api/sessions/{id}/lanes/{lane_id}/clear-wait` → clears `waiting_on` on both the live snapshot and persisted `board.json`.
- `POST /api/sessions/{id}/control` → body `{ action: "pause" | "resume" | "stop" }`
  - `pause`: aborts the active orchestrator task while preserving persisted `board.json`.
  - `resume`: reloads persisted `board.json` via `load_board` and respawns `Orchestrator::run`.

### Runtime Configuration & Zero-Restart Hot-Reconcile
- `GET /api/runtime/config` → `RuntimeConfigView`
  - Returns live `DispatcherTunables`, active `provider.openai` summary (`defaultName`, `preset`, `model`, `baseUrl`, `hasApiKey`), `runner.react.maxStepsPerTurn`, `skillsDirs`, and all profile plugins with enabled states.
- `PATCH /api/runtime/config` → body `RuntimeConfigPatch` → `RuntimeConfigUpdateResponse` (`{ added, reloaded, removed, config }`)
  - Mutates the in-memory `ProfileDocument` and invokes `Kernel::reconcile(next_profile, ReloadMode::Drain(5s))` live without restarting `ai-harness serve`.

## SSE Stream (`GET /api/sessions/{id}/events`)

Each `data:` frame is a JSON-encoded `ServerSseEvent`:

```json
{ "type": "token.delta", "session_id": "...", "message_id": "...", "delta": "...", "channel": "text" }
{ "type": "tool.lifecycle", "session_id": "...", "message_id": "...", "tool": { "id": "...", "name": "...", "effect": "Pure", "summary": "...", "output": "...", "status": "done" } }
{ "type": "board.snapshot", "session_id": "...", "board": { "facts": [], "lanes": [], "intents": [] }, "step": 3, "progress": 68 }
{ "type": "inbox.ack", "session_id": "...", "item": { "id": "...", "text": "...", "intent": "hint", "consumed": true } }
{ "type": "audit.event", "session_id": "...", "entry": { "time": "22:04:11", "event": "...", "detail": "..." } }
{ "type": "session.status", "session_id": "...", "status": "running" }
```
