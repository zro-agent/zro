# Extension Requirements — the plugins

How a plugin process is found, started, talked to, and trusted.
The host side is `extensions.rs` only. The core lists its two obligations
(tool slot, hook slot) in `core.md`; nothing here may require a change outside
`extensions.rs` plus the one line that installs the hooks.

**Where this stands today:** this file is the target. What the code does now is
the older, smaller form — a folder holding `tool.json` describes one tool, and
the host runs that tool by substituting `{name}` placeholders into a shell
command (`tools/extension.rs`). There is no `init` handshake, no long-lived
process, no `event` message and no hook slot. The three-message protocol in §2
is what replaces that, and it is not written yet.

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
- A project plugin with the same name wins over a user plugin (last scanned wins,
  project folders scanned second).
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
{"type":"event","event":"before_tool_call","payload":{"tool":"bash","args":{"command":"ls"}}}
```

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
- With several subscribers, events run in scan order. Every subscriber is asked,
  even after one already said `block` — one plugin's veto must not hide another's
  `modify`. The first `block` wins; later `modify` replies are still applied to
  the payload the next plugin sees.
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
- Child `stderr` is forwarded to host logs, prefixed with the plugin name,
  never appended to tool output.
- `kill_on_drop`, so quitting the host reaps every child.
- A plugin that exits or crashes mid-session is marked dead: further calls
  return a tool error, and `/reload` restarts it.

## 4. Rig integration (the only two touch points)

1. **Tools.** Every tool from `init` is wrapped as `SubprocessTool` implementing
   Rig's `DynamicTool` / `PortableTool`; the host registers it on `AgentBuilder`.
2. **Hooks.** One `ExtensionHook` on the agent's `HookStack` translates Rig's
   dispatch/outcome events into protocol events:
   - before-dispatch of a tool call → `before_tool_call`
   - after the tool outcome → `after_tool_result`
   and maps replies back: `allow` → `Proceed`, `block` → `Deny`,
   `modify` → `Patch`.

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

Two examples ship in `examples/`, each roughly 20 lines, and both are written
against the protocol in §2 (they land with it, not before):

- `plugin.py` — declares one custom tool, answers `tool` calls.
- `plugin.ts` — subscribes to `before_tool_call`, blocks a dangerous pattern.

Their one job is to show the whole contract: read a line, match `type`, write a
line. A plugin that needs more than that is doing something the core should own.

## 7. Out of scope

- Binary protocols, streaming partial tool output.
- Plugin-to-plugin calls.
- Sandboxing plugin code beyond the timeout and the workspace folder.
- Any host code change needed to support a new plugin language (if you add one,
  it belongs in `extensions.rs`).
