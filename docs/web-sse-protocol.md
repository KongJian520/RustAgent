# Harness Web Workbench — HTTP, SSE & Runtime Hot-Reconcile Protocol

Backend command:
`harness serve --bind 127.0.0.1:8787 --static-dir web/dist`

By default, the workbench binds to `127.0.0.1` and accepts CORS requests only from its own loopback port, local Vite dev ports (`5173`/`5174`), and origins explicitly listed in `HARNESS_CORS_ALLOW_ORIGINS`.
Binding to a non-loopback address requires `HARNESS_API_TOKEN`; when set, `/api/*` routes enforce `Authorization: Bearer <token>` (or `?token=<token>` on the `/api/events` SSE endpoint for browser `EventSource`).

`harness serve` automatically mounts `orch.blackboard` and the enabled extension drivers (such as Cyber's `solve` mode) on top of the active profile.

## REST Endpoints

### Sessions & Steering
- `GET /api/sessions` → `WorkbenchSession[]`
- `POST /api/sessions` → body `{ mode: "chat" | "solve" | <driver_id>, url: string, prompt: string, deferStart?: boolean }` → `WorkbenchSession`
  - Persists `session.json` (including `kernelSessionId` so restarts resume the exact conversation history) under `<state_dir>/<session_id>/`.
  - Cyber `solve` mode persists `board.json` under `<state_dir>/<session_id>/board.json` and attaches a live `BoardObserver` plus explicit `parent_session_id` routing.
- `DELETE /api/sessions/{id}` → `204 No Content`
- `POST /api/sessions/{id}/inbox` → body `{ intent: "hint" | "dispatch" | "progress", content: string, attachments?: UploadedFileItem[] }` → `202 Accepted`
  - Maps `hint` / `dispatch` into `harness_protocol::SessionInbox` (`ControlMessage::new(ControlSource::User, ...)`), or appends a new turn in `chat` mode.
- `POST /api/sessions/{id}/control` → body `{ action: "start" | "pause" | "resume" | "stop" | "abort" }`
  - `pause`: aborts the active task while preserving persisted state.
  - `resume`: reloads persisted state and respawns execution.
- `GET /api/sessions/{id}/files` / `POST /api/sessions/{id}/files` → list or upload files into the session's isolated `workspace/uploads/` directory.

### Cyber Extension Endpoints (when enabled)
- `POST /api/sessions/{id}/lanes/{lane_id}/clear-wait` → clears `waiting_on` on both the live snapshot and persisted `board.json`.

### Runtime Configuration & Zero-Restart Hot-Reconcile
- `GET /api/config/schemas` / `GET /api/config/sections` / `PATCH /api/config/sections/{plugin_id}` → typed plugin settings registration & live updates (`provider.openai` is rejected here and managed via `/api/runtime/config`).
- `GET /api/runtime/config` → `RuntimeConfigView`
  - Returns live `DispatcherTunables`, active `provider.openai` slots, `runner.react.maxStepsPerTurn`, `skillsDirs`, kernel slots, and all profile plugins with enabled states.
- `PATCH /api/runtime/config` → body `RuntimeConfigPatch` → `RuntimeConfigUpdateResponse` (`{ added, reloaded, removed, config }`)
  - Mutates the in-memory `ProfileDocument` and invokes `Kernel::reconcile(next_profile, ReloadMode::Drain(5s))` live without restarting `harness serve`.
- `PUT /api/credentials/{key_ref}` / `DELETE /api/credentials/{key_ref}` → manages host control-plane credentials.
- `POST /api/providers/discover-models` → queries upstream OpenAI-compatible `/models` endpoints.

## Unified SSE Stream (`GET /api/events`)

All live updates flow through the single global SSE endpoint `/api/events`.

- **Sequence replay**: clients pass `Last-Event-ID` (automatically sent by `EventSource`) or `?after_seq=<seq>`.
- **Control events**:
  - `event: ready` — `{ "latest_seq": <u64> }` once replay finishes and live streaming starts.
  - `event: resync` — `{ "reason": "server_restarted" | "buffer_evicted" | "lagged", "latest_seq": <u64>, "skipped"?: <u64> }` when the cursor cannot be replayed contiguously.
- **Graceful shutdown**: open SSE streams listen to the server shutdown `CancellationToken` and close promptly on `Ctrl+C` / `SIGTERM`.
- **Data frames**: each `data:` frame has an incrementing SSE `id:` and a JSON-encoded `ServerSseEvent`:

```json
{ "type": "token.delta", "session_id": "...", "message_id": "...", "delta": "...", "channel": "text" }
{ "type": "tool.lifecycle", "session_id": "...", "message_id": "...", "tool": { "id": "...", "name": "...", "effect": "Pure", "summary": "...", "output": "...", "status": "done" } }
{ "type": "board.snapshot", "session_id": "...", "board": { "facts": [], "lanes": [], "intents": [] }, "step": 3, "progress": 68 }
{ "type": "inbox.ack", "session_id": "...", "item": { "id": "...", "text": "...", "intent": "hint", "consumed": true } }
{ "type": "audit.event", "session_id": "...", "entry": { "time": "22:04:11", "event": "...", "detail": "..." } }
{ "type": "session.status", "session_id": "...", "status": "running" }
```
