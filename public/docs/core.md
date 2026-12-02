# Core Requirements — the harness

The agent loop, the four built-in tools, and the one door extensions knock on.
Everything about plugin processes, protocols and hooks lives in `extensions.md`.
If a change needs edits on both sides of that door, change the contract here first.

## 1. Shape

- Rust, using `rig-core` / `rig-agent`.
- Minimal: no MCP (`rmcp`), no plugin framework, no extra abstractions. MCP lives only in the bundled plugin binary `zro-mcp`, never in the `zrocore` process (see `extensions.md` §7). Subagents are likewise a bundled plugin, `zro-subagent` (§8).
- Deletion and simplification are always allowed; additions need a reason.

### Module layout

The core owns everything except plugin process handling, which lives inside
`extensions.rs`.

```text
src/
  main.rs              entry: interactive menu or --daemon server
  menu.rs              terminal menu for the running server
  backend/
    mod.rs
    config.rs          provider + workspace + agent settings
    store.rs           sqlite sessions and messages
    provider.rs        provider kinds registry (rig-core vendors) and model construction (DynModel)
    auth.rs            ChatGPT / Copilot device-code sign-in, token store, per-request credentials
    workspace.rs       the one folder agents work in
    chat.rs            ChatManager / ChatSession, history, cancel, start_turn
    turn.rs            Turn: the event log a running reply is written to
    agent/
      mod.rs           MainAgent: AgentBuilder + AgentRunner
    tools/
      mod.rs           ToolSet: read, write, edit, bash
    extensions.rs      plugin processes, plugin tools, the hook (see extensions.md)
  web/
    mod.rs  api.rs     axum routes
    page/              browser UI
```

```mermaid
flowchart TD
    U[User] --> W[web UI] --> API[web/api.rs]
    U --> M[menu.rs]
    API --> CM[chat.rs ChatManager]
    CM --> ST[(store.rs sqlite)]
    CM --> AG[agent/MainAgent]
    AG -->|AgentBuilder| T[tools/ToolSet]
    T --> B[read · write · edit · bash]
    T --> X[extensions.rs plugin tools]
    AG -->|add_hook| H[extensions.rs ExtensionHook]
    AG -->|AgentRunner| P[provider.rs model]
```

## 2. LLM loop

- Built with `AgentBuilder`; run with `AgentRunner` / `agent.prompt(..)`.
- Conversation state lives in the host (the store), not in the Rig agent.
  Each turn sends the whole history, so swapping the agent or model never loses
  context.
- A turn that called tools keeps that fact. The calls are recorded as their own
  `tool` rows in `messages` (`ChatSession::pending_tools` → `Store::append_turn`),
  and the next send replays each one as a `[ran <name> <args>]` line on the reply
  it belongs to. The model sees what it already ran instead of running it again.
  Those rows never reach the chat view: `ChatManager::get_messages` drops them,
  and so does the session message count.
- The app shows the question and the answer; the model sees the calls as well.
- A turn runs on the server, not on a request. Starting one returns at once; its events
  (`user`, `tool`, `delta`, `error`, `done`) go to an append-only `Turn` log that any
  number of clients follow, from the start or from where they left off (`turn.rs`).
  One turn per chat; a second start is refused (`409`).
- Streaming text reaches the UI as it arrives, and a refresh or a second client picks
  the running turn up instead of losing it.
- A run can be cancelled mid-flight; cancelling drops the stream.
- `max_turns` caps tool-calling loops (currently 64).

## 3. Built-in tools

Exactly four, all bound to the chat's workspace folder (each chat has its own):

| Tool | Job |
|---|---|
| `read` | Read a file, or one window of it |
| `write` | Write a whole file |
| `edit` | Replace one exact snippet |
| `bash` | Run one shell command inside the workspace: bash (else `sh`) on Linux and macOS, PowerShell on Windows |

Each tool declares the arguments it takes (`ToolSpec`), and the model is told
about them before it picks one. A tool's answer is text; the model gets it in
the same run that asked for it.

- Output is capped (`50 KB`, `2000` lines) so a big file cannot flood the model.
- `bash` has a timeout (`120s`) and is killed on drop.
- Tools run only inside the workspace root.
- The tool list reaches `AgentBuilder` through one seam (`ToolSet::tools()`),
  so a new tool source needs no change in `agent.rs`.

## 4. The extension seam (host side only)

The core promises extension plugins exactly three things:

```mermaid
flowchart LR
    subgraph Core
      AB[AgentBuilder]
      HK[AgentHook on HookStack]
      RL["/reload"]
    end
    subgraph "extensions.rs"
      SL[tool slot] 
      HS[hook slot]
      LC[lifecycle]
    end
    AB -.-> SL
    HK -.-> HS
    RL -.-> LC
    SL --> PL[plugin process]
    HS --> PL
    LC --> PL
```

1. **A tool slot.** Each plugin tool becomes a `DynamicTool` registered on
   `AgentBuilder`. Plugin tools work with or without a workspace folder, and a plugin
   tool named like a built-in (`read`, `write`, `edit`, `bash`) replaces it, so any
   built-in can be swapped for a safer or smarter one. `agent::tools()` is the one
   place the two sources are merged.
2. **A hook slot.** Exactly one `ExtensionHook` is installed with
   `AgentBuilder::add_hook`, and only when a plugin subscribed to a tool hook.
   Turn hooks (`before_turn`, `after_turn`, `turn_cancelled`) are called by `ChatManager` around the run.
   `agent/mod.rs` sees `HookEvent` in and `HookDecision` out; it never sees a
   process.
3. **A lifecycle.** Folders are scanned at startup and on reload.
   `ChatManager::load_extensions` starts them, `set_extensions` swaps the set and
   rebuilds every idle agent. History lives in `messages`, so nothing is lost.
   An agent mid-turn keeps its old plugin set until that turn ends.
   The trigger is `POST /api/extensions` (Settings → *Reload plugins*); there is
   no terminal command, since the app has no terminal chat.

The core does **not** know:

- which language a plugin is written in,
- how messages are framed on the wire,
- what a plugin's `init` reply contains,
- what `allow` / `block` / `modify` mean beyond calling the hook.

Those are defined in `extensions.md`.

## 5. Robustness at the seam

- A broken plugin is skipped and logged, never fatal.
- Every child-process call is bounded by a timeout.
- Child `stderr` goes to host logs, never to the model as tool output.
- A plugin that dies mid-run yields a tool error, not a crashed harness.

## 6. Interfaces the host must expose

| Need | Where |
|---|---|
| Rebuild agent, keep history | `/reload` (REPL command or HTTP route) |
| Record what a turn ran | `ChatSession::pending_tools` → `Store::append_turn` |
| Run a turn | chat session |
| Cancel a turn | cancel flag checked between fragments |
| Settings (provider, model, workspace, agent) | config store |

## 7. Out of scope

- Plugin packaging, registries, versioning.
- Hot-reloading a single plugin without a full `/reload`.
- Network plugins, remote plugins, sandboxing beyond the workspace folder.
