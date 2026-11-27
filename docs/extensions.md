# Extension Requirements — the plugins

How a plugin process is found, started, talked to, and trusted.
The host side is `backend/extensions.rs` only. The core lists its two
obligations (tool slot, hook slot) in `core.md`; nothing here required a change
outside `extensions.rs` plus one line in `agent/mod.rs` that installs the hook.

**Where this stands today:** implemented as written. `Extensions` owns the
processes, hands Rig one `DynamicTool` per declared tool, and hands Rig one
`ExtensionHook`. Settings → Workspace → *Reload plugins* (`POST
/api/extensions`) restarts them all; `/api/extensions` lists what is loaded.

## 1. Files and placement

```mermaid
flowchart LR
    S[startup or /reload] --> U1["~/.zrocore/extensions/*/"]
    S --> U2["./.zrocore/extensions/*/"]
    U1 --> D{which file?}
    U2 --> D
    D -->|plugin.py| PY["python3 plugin.py"]
    D -->|plugin.ts| TS["bun run plugin.ts"]
    D -->|plugin.js| JS["bun run · node fallback"]
    D -->|plugin| EX["./plugin"]
    D -->|none| SKIP[skip + log]
```

- Self-contained in a single `src/extensions.rs` module.
- Uses `tokio::process::Command` and `serde_json`. No `rmcp`, no plugin crates.
- Scanned on startup and on `/reload`:
  - `~/.zrocore/extensions/*/` (user installs)
  - `./.zrocore/extensions/*/` (per project)
- A project plugin wins over a user plugin of the same name: project folders are
  scanned first and the later duplicate folder is skipped.
- No manifest file. The first matching entry in a folder decides how to run it:

| File | Command |
|---|---|
| `plugin.py` | `python3 plugin.py` |
| `plugin.ts` | `bun run plugin.ts` |
| `plugin.js` | `bun run plugin.js`, else `node plugin.js` |
| `plugin` (executable) | `./plugin` |
| none of the above | skip the folder, log it |

## 2. Protocol — JSONL over stdin/stdout

One JSON object per line, both directions. No length prefixes, no framing tricks.

### 2.1 `init`

Host → plugin, once at startup:

```json
{"type":"init"}
```

Plugin → host:

```json
{"name":"my-plugin","tools":[{"name":"...","description":"...","parameters":{}}],"hooks":["before_tool_call"]}
```

- `tools` may be empty. Each entry becomes one Rig `DynamicTool`.
- `hooks` lists the events the plugin wants. Unknown names are ignored.
- A plugin that never answers `init` within the timeout is dropped.
- A plugin whose `init` fails or is malformed is dropped and logged.

### 2.2 `event`

Host → plugin, for every subscribed hook:

```json
{"type":"event","event":"before_tool_call","payload":{"tool":"bash","args":"{\"command\":\"ls\"}"}}
```

`args` is the raw JSON string the model produced, exactly as Rig holds it, and
`after_tool_result` adds `"result":"..."`. A plugin parses `args` when it needs
to look inside: `JSON.parse(args)` in JS, `json.loads(args)` in Python.

Plugin → host, exactly one of:

| Reply | Meaning |
|---|---|
| `{"action":"allow"}` | Continue unchanged |
| `{"action":"block","reason":"..."}` | Tool is not run; reason goes back to the model |
| `{"action":"modify","payload":{...}}` | Run the tool with the new args |

Rules:

- `before_tool_call` is asked before a tool runs; `block` and `modify` apply.
- `after_tool_result` is asked after a tool answers; only `modify` (replace the
  result text) is meaningful. `block` there is treated as `allow`.
- A `modify` payload is read as `{"args": ...}` before the call and
  `{"result": "..."}` after it. A bare payload is used as-is.
- With several subscribers, plugins are asked in folder order. The first `block`
  wins and the remaining plugins are not asked.
- A timeout or a malformed reply counts as `allow`. A safety guard must not
  freeze the harness, and a broken plugin must not block tools by accident.

### 2.3 `tool`

```mermaid
sequenceDiagram
    participant M as model
    participant H as host (extensions.rs)
    participant P as plugin process
    M->>H: tool call
    H->>H: before_tool_call hook
    alt blocked
        H-->>M: reason
    else allowed / modified
        H->>P: {"type":"tool","name":...}
        P-->>H: {"result"} or {"error"}
        H->>H: after_tool_result hook
        H-->>M: result text
    end
```

Host → plugin, when the model calls one of its tools:

```json
{"type":"tool","name":"my_tool","args":{"path":"a.txt"}}
```

Plugin → host, exactly one of:

```json
{"result":"..."}
{"error":"..."}
```

Rules:

- `error` becomes a tool error the model can read and retry.
- Result text is capped by the same budget as built-in tools (`50 KB`, `2000` lines).
- At most one call is in flight per plugin at a time; a second call queues.

## 3. Process management

```mermaid
stateDiagram-v2
    [*] --> Spawned: folder matched
    Spawned --> Ready: init answered
    Spawned --> Dead: init timeout / bad reply
    Ready --> Busy: event or tool
    Busy --> Ready: reply within 10s
    Busy --> Ready: timeout (event=allow, tool=error)
    Ready --> Dead: child exited
    Dead --> Spawned: /reload
```

- One process per plugin, kept alive for the whole session (not per call).
- Every stdin write and stdout read is wrapped in
  `tokio::time::timeout` — `10s` for the event and tool messages.
- Child `stderr` is inherited by the host, so it lands in the daemon log with
  the plugin's own prefixing; it never reaches tool output.
- `kill_on_drop`, so quitting the host reaps every child.
- A plugin that exits mid-session fails the current call with a tool error; it is
  not restarted until `/reload`.
- One call at a time per process, enforced by an `Option<Process>` guard: a
  concurrent call answers `plugin is busy` instead of interleaving lines.

## 4. Rig integration (the only two touch points)

1. **Tools.** Every tool from `init` becomes one Rig `DynamicTool` whose
   parameter schema is the one the plugin declared, registered with
   `AgentBuilder::dynamic_tool`. The handler calls the process and turns
   `error` into a `ToolExecutionError`.
2. **Hooks.** One `ExtensionHook` added with `AgentBuilder::add_hook`, so it sits
   on Rig's `HookStack`. It translates:
   - `on_dispatch` of an `EffectKind::ToolCall` → `before_tool_call`, replying
     `Proceed` / `Deny(PermissionDenied)` / `Patch(ToolCall { args })`
   - `on_outcome` of a tool result → `after_tool_result`, replying `Proceed` or
     `Replace` with the patched text

   `agent/mod.rs` owns the Rig types; `extensions.rs` owns the protocol. The
   seam between them is `HookEvent` (tool, args, optional result) and
   `HookDecision` (Allow, Block, Modify).

## 5. Errors and logging

| Situation | Behaviour |
|---|---|
| Missing `python3` / `bun` / `node` | Folder skipped, logged once |
| `init` timeout | Plugin dropped, logged |
| Event timeout | Treated as `allow`, logged |
| Tool timeout | Tool error to the model, logged |
| Child died | Tool error; restart on `/reload` |
| Malformed JSON line | Line discarded, logged; connection kept |

## 6. Examples

Two examples ship in `examples/`, each roughly 20 lines:

- `examples/echo-tool/plugin.py` — declares one custom tool, answers `tool` calls.
- `examples/guard-plugin/plugin.js` — subscribes to `before_tool_call` and blocks
  `git push --force` and `rm -rf /`. JS rather than TS because `bun` is optional
  and `node` cannot run TypeScript; the file is written to be valid TS too.

Copy either folder into `~/.zrocore/extensions/`, hit *Reload plugins*, and it
is live.

Their one job is to show the whole contract: read a line, match `type`, write a
line. A plugin that needs more than that is doing something the core should own.

## 7. Out of scope

- Binary protocols, streaming partial tool output.
- Plugin-to-plugin calls.
- Sandboxing plugin code beyond the timeout and the workspace folder.
- Any host code change needed to support a new plugin language (if you add one,
  it belongs in `extensions.rs`).
