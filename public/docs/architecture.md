# Architecture — how zrocore fits together

One binary, two ways to run it, one folder of state. This file is the map:
what each layer owns, what crosses between them, and which way the arrows point.
`core.md` states the requirements, `modules.md` the module contract; this one
describes the thing as it is built.

## 1. The whole picture

```mermaid
flowchart TB
    subgraph host["one process: zrocore"]
        direction TB

        subgraph entry["entry"]
            MAIN["main.rs<br/>--daemon or menu"]
            MENU["menu.rs<br/>terminal menu"]
        end

        subgraph web["web"]
            ROUTER["web/mod.rs<br/>axum router"]
            API["web/api.rs<br/>handlers"]
            PAGE["web/page<br/>html · css · js"]
        end

        subgraph core["backend"]
            CFG["config.rs<br/>AppConfig"]
            STORE[("store.rs<br/>sqlite data.db")]
            WS["workspace.rs<br/>a chat's folder"]
            CM["chat.rs<br/>ChatManager"]
            CS["chat.rs<br/>ChatSession"]
            AG["agent/mod.rs<br/>MainAgent"]
            TS["lua.rs<br/>Lua modules"]
            EXT["modules.rs<br/>module processes · tools · hook"]
        end

        MODEL["provider.rs<br/>OpenAI-compatible API"]
        CHILD["child processes<br/>bash · modules"]
    end

    MAIN --> MENU
    MAIN --> ROUTER
    MENU -->|start · stop · url| ROUTER
    PAGE -.->|http| ROUTER
    ROUTER --> API

    API --> CM
    API --> CFG
    API -->|list only| TS

    CM -->|one per session| CS
    CM --> STORE
    CM -->|default folder| WS
    CS -->|one per session| AG
    CS --> STORE

    AG -->|AgentBuilder| TS
    AG -->|prompt| MODEL
    TS -->|read · write · edit| WS
    TS -->|spawn| CHILD
    TS --> EXT
```

Read it as three concentric jobs:

| Layer | Owns | Never does |
|---|---|---|
| `web/` | HTTP shape, JSON, the browser app | hold conversation state |
| `backend/` | sessions, model calls, tools, files | know about HTTP |
| outside | the model, the shell | get trusted blindly |

## 2. Startup

```mermaid
sequenceDiagram
    participant U as user
    participant M as main.rs
    participant S as store.rs
    participant W as web/mod.rs
    participant A as web/api.rs

    U->>M: zrocore
    M->>M: read --daemon flag
    alt --daemon
        M->>S: Store::open(~/.zroagent/data.db)
        M->>M: AppConfig::load(store)
        M->>M: reopen the default workspace
        M->>W: create_router(AppState)
        M->>M: bind 127.0.0.1:20099
    else interactive
        M->>M: same setup, then menu
        M->>U: menu: open · hide · exit
        U->>M: hide
        M->>M: re-exec itself with --daemon, detached
    end
    U->>A: GET /api/sessions
    A->>S: list_sessions()
    A-->>U: JSON
```

`AppState` is the only thing shared across requests:

```rust
pub struct AppState {
    pub chat_manager: Arc<ChatManager>,
    pub config: Arc<RwLock<AppConfig>>,
    pub store: Arc<Store>,
}
```

Two locks, one each: `RwLock<AppConfig>` for settings, `Mutex<Connection>` inside
the store. Nothing else in the app holds a global lock.

## 3. A turn, end to end

The interesting path. Everything else is bookkeeping around it.

A turn belongs to the server, not to a connection. Sending a message *starts* it;
reading the answer is a separate request that any client can make, at any time.

```mermaid
sequenceDiagram
    autonumber
    participant B as browser
    participant A as web/api.rs
    participant CM as ChatManager
    participant T as Turn (event log)
    participant AG as MainAgent
    participant M as model
    participant DB as store

    B->>A: POST /api/chat {session_id, message}
    A->>CM: start_turn(..)
    CM->>CM: one turn per chat, else 409
    CM-->>A: ok
    A-->>B: 202
    B->>A: GET /api/chat/stream?session_id&from=0
    A->>CM: turn(session_id)
    A-->>B: SSE follows the Turn

    Note over CM,AG: a spawned task, independent of any request
    CM->>T: user
    CM->>CM: modules: before_turn (may rewrite or refuse)
    CM->>AG: respond_stream(history, calls_tx)
    AG->>M: prompt + history, max_turns 64
    loop until the model stops
        M-->>AG: text fragments
        AG-->>CM: text
        CM->>T: delta
        T-->>B: delta
        M-->>AG: tool call
        AG-->>CM: call recorded
        CM->>T: tool
    end
    CM->>DB: append_turn(user, reply, calls)  one transaction
    CM->>T: error (if any), then done
    T-->>B: done
    CM->>CM: modules: after_turn
```

Facts worth holding on to:

1. **One turn per chat.** A second `POST /api/chat` while one runs gets `409`.
   Other chats are unaffected.
2. **The `Turn` is an append-only log** (`user`, `tool`, `delta`, `error`, `done`;
   every `data` field is JSON). A follower reads it from an index, so a client that
   joins late replays from the start, and one that drops reconnects with `from=<seen>`.
   Closing a connection never stops the turn.
3. **Refresh, a second tab, another device**: `GET /api/messages` returns
   `{messages, running}`. If `running`, the client follows the turn from 0 and
   draws the same thing the first client saw. The turn is saved and unlisted under one
   lock, so a reader sees it running *or* stored, never both and never neither.
4. **Cancelling sets a flag** checked between fragments; the stream is dropped and the
   turn is saved with the question only. Modules that subscribed get `turn_cancelled` once
   (also when the chat is deleted mid-turn), without making the cancel request wait.
5. **The agent is rebuilt, not kept.** Settings, model or folder changes build a
   fresh `MainAgent`; history is replayed from the store, so nothing is lost.
6. **Keep-alive comments** go out every 15s, so a quiet stretch (a long tool run)
   does not look like a dead connection to a proxy such as `tailscale serve`.

## 4. History and the tool records

This is the part that looks trivial and is not.

```mermaid
flowchart LR
    subgraph store["messages table"]
        U1["user: list the files"]
        A1["assistant: three files found"]
        T1["tool: bash {cmd:ls}"]
        U2["user: and now?"]
    end

    subgraph view["what the chat shows"]
        V1["user: list the files"]
        V2["assistant: three files found"]
        V3["user: and now?"]
    end

    subgraph prompt["what the model gets next"]
        P1["user: list the files"]
        P2["assistant: three files found<br/>[ran bash {cmd:ls}]"]
        P3["user: and now?"]
    end

    store -->|filter role != tool| view
    store -->|fold tool rows onto the reply above| prompt
```

- Every call the model makes is recorded (`ToolCallRecord`), parked on the
  session (`pending_tools`), and written in the same transaction as the reply.
- The chat view and the sidebar count drop `role = "tool"` rows.
- The next prompt appends them to the reply they belong to as a text line.

**Known shortcut.** The replay is text, not a real `ToolUse` / `ToolResult` pair.
Real pairs need a result for every call id, and Rig rejects a dangling one, so a
replay would have to invent results. The text form cannot break a request. Upgrade
to real pairs when a provider starts needing them.

## 5. Tools and the workspace

```mermaid
flowchart TD
    AG[MainAgent] -->|agent::tools| EXT[modules.rs]
    EXT --> L[lua.rs: fresh interpreter per call]
    EXT --> P[module processes]
    EXT -->|deferred: tool_search · use_tool| DT[(deferred module tools)]
    L --> S[basic: read · bash · edit · write]
    S -->|zro.read · zro.write| R[Workspace::resolve]
    S -->|zro.exec| C[shell in the chat's folder]
    R -->|canonical path must start with root| OK[(allowed)]
    R -->|.. or symlink escape| NO[(rejected)]
```

- Folders are saved in settings (`AppConfig.workspaces`); one is the default for new
  chats. Each chat keeps its own folder, picked in the chat composer and stored per
  session, so chats in different folders can run side by side.
- `Workspace::resolve` is the only way a tool reaches a path; it canonicalises and
  refuses anything outside the root, symlinks included.
- `basic` caps output (50 KB / 2000 lines); `bash` times out (120s by default) and is
  killed with what it started.
- A module tool replaces a `basic` one of the same name, unless it is **deferred**. Deferred
  tools are hidden from the model; when any exist the core adds `tool_search` and
  `use_tool`, and the model finds and runs them through those. The agent's hook and the
  chat's tool records unwrap a `use_tool` call to the inner tool name and args.

## 6. What the browser talks to

| Route | Verb | Handler | Backed by |
|---|---|---|---|
| `/` · `/assets/*` | GET | the browser app | embedded in release builds, read from `src/web/page/` in debug; `no-cache` |
| `/api/sessions` | GET | `list_sessions` | store + live sessions; hidden chats left out unless `?all=1`, `?parent=<id>` lists only that chat's children (hidden or not); summaries carry `model`, `provider`, `parent`, `hidden` |
| `/api/session` | POST | `create_session` | ChatManager; optional `model`, `provider` and per-chat `instructions` (1..20,000 chars, replaces the agent's for this chat), `tools` (`{"allow":[..]}` or `{"deny":[..]}`), `hidden` (bool), `parent` (existing session id); bad values are `400` |
| `/api/sessions/:id` | PATCH · DELETE | rename, set this chat's folder / delete (works on hidden chats; deleting a parent deletes nothing else) | ChatManager |
| `/api/messages` | GET | `get_messages` | `{messages, running, context: {used, window}}`; `used` is the provider's token count after the last turn (a 4-chars-a-token guess before one), `window` the model's context size |
| `/api/chat` | POST | `chat_handler` | starts a turn (`provider`, `model` per request), `202` or `409` |
| `/api/chat/stream` | GET | `chat_stream_handler` | follows the running turn, SSE; `204` if none |
| `/api/chat/cancel` | POST | `chat_cancel_handler` | cancel flag; tells modules `turn_cancelled` once |
| `/api/providers` | GET · POST | providers, keys masked, with `auth` and (sign-in kinds) `signed_in` / add one, optional `kind` | `AppConfig.providers` |
| `/api/providers/:id` | PUT · DELETE | change (the kind never does) · remove (the last stays; a sign-in goes with it) | `AppConfig.providers` |
| `/api/provider-kinds` | GET | every kind: `[{id, label, auth, base_url, base_url_required, base_url_default, can_list_models, hint}]` | `provider::KINDS` |
| `/api/providers/:id/login` | POST · GET · DELETE | start a device-code sign-in (`{state: pending, verification_uri, user_code}`) / its state (`signed_out`, `pending`, `signed_in`, `failed` + `error`) / cancel and delete the stored sign-in; `400` unless the kind is `oauth` | `auth::LOGINS`, `~/.zroagent/auth/` |
| `/api/providers/:id/default` | POST | new chats start on this one | first in the list |
| `/api/config` | GET · POST | the model new chats start with | `AppConfig.model` |
| `/api/agent` | GET · PUT | agent settings | `AppConfig.main_agent` |
| `/api/agent/default` | GET | built-in agent settings | `AgentSettings::default()` |
| `/api/workspace` | GET | `list_workspace` | folder browser, one level |
| `/api/workspaces` | GET · POST · DELETE | saved folders | `AppConfig.workspaces` |
| `/api/workspaces/default` | PUT | folder new chats start in | `AppConfig.workspace` |
| `/api/tools` | GET | `get_tools` | every tool: `[{name, description, source, deferred}]`, `source` is `built-in` (the two search tools) or the module's name; the settings Modules tab shows them with a deferred label |
| `/api/modules` | GET | `get_modules` | loaded modules, their pages `{title, path, url}` + tool names |
| `/modules/:name/*path` | GET | module pages | read-only files from the module's `web/` folder, `no-cache`, same guard |
| `/api/modules` | POST | `reload_modules` | reload modules, rebuild idle agents |
| `/api/sessions/:id/commands` | GET | `get_commands` | the `/` commands modules offer this chat: `[{name, description}]` |
| `/api/sessions/:id/compact` | POST | `compact_session` | replaces the chat's history with a summary the model writes; `200 {used, window}`, `400` while a turn runs. A chat also does this itself before a turn once it holds 80% of the window; the turn stream then carries `compacted`, and `usage` after each turn |
| `/api/sessions/:id/tools/:name` | POST | `run_tool` | runs one tool in a chat outside a turn (a module's script); the chat's tool list and the hooks apply; `200 {result}` or `400` with the reason |
| `/api/modules/:name/scripts` | GET | `get_scripts` | a Lua module's scripts: `[{file, content, changed, versions}]` |
| `/api/modules/:name/scripts/:file` | POST | `change_script` | `{content, apply}` → `{failures, applied}`; runs the new code |
| `/api/modules/:name/scripts/:file/restore` | POST | `restore_script` | `{version}`: `pristine` or one of `versions` |
| `/api/modules/:name/rpc` | POST | `module_rpc` | a module page's request, sent to that module as an `rpc` message; `200` with its `result`, `400` with its `error`; same guard |
| `/api/models` | GET · POST | models of a saved provider (`?provider=`) / of unsaved form values | provider |

**Provider kinds.** `provider::KINDS` is the registry: each kind names a rig-core vendor
and says how it authenticates (`api_key`, `none` for local Ollama / llama.cpp, `oauth`),
whether its base URL is fixed, optional (the vendor's default) or required (Azure, a custom
OpenAI-compatible server), and whether it can list models; `ProviderConfig::model()` and
`list_models()` dispatch through it. `openai-compatible` (the default kind, so old configs
load unchanged) speaks Chat Completions, and `openai-compatible-responses` speaks the
Responses API to a server of your own; the other kinds use the route rig-core picks. A
kind that cannot be built returns a model that fails each turn with the reason. The
`chatgpt` and `copilot` kinds store no key: `backend/auth.rs` runs rig-core's device-code
sign-in in a background task, keeps the tokens in `~/.zroagent/auth/<provider id>/` (files
0600, rig's `FileTokenStore`), and wraps the HTTP client so each request carries the current
token, refreshed when expired. A turn on a signed-out provider fails asking for a sign-in.

The page is `index.html`, three scripts, one stylesheet, and HTML fragments fetched
per view. No bundler, no build step. Release builds embed these files in the binary
(`web/page.rs`), so zrocore runs from any folder; debug builds read them from disk, so
a CSS or fragment change shows on refresh. Rust changes need a rebuild and a daemon restart.

**Module pages.** A module may declare pages in `init`; the sidebar lists them and shows
one in an iframe on `/modules/<module>/<path>`. They are static files and run in the app's own
origin, so they have the same access as the app, including the API that starts turns:
a module needs the same trust as any installed module. A page reaches its own module
through `rpc` (`modules.md` §2.6); the model and the hooks never see it.

**Chat context and the API for modules.** Every `tool` and `event` message carries a
`context` (`session_id`, `workspace`, `model`, `provider`, `parent`), built per chat when its
agent is rebuilt (`Modules::for_session`); `init` and `rpc` have none. Each module process
also gets `ZRO_API_URL` (`http://127.0.0.1:<port>`, `PORT` or 20099), so a module can call the
routes above (same guard; a client without an `Origin` header and a local `Host` passes) with
the trust of a module page. `modules.md` §2.7.

**Per-chat overrides.** `POST /api/session` can give a chat its own instructions, tool
allow/deny list, `hidden` flag and `parent`. They live in the `sessions` table (columns
`instructions`, `tools`, `hidden`, `parent`),
survive restarts, and apply on top of the global agent settings every turn; the tool list also
filters `tool_search` / `use_tool`. `modules.md` §2.8.

**Bundled module.** At startup `build_app` calls `backend/bundled.rs`, which installs the
MCP client, Subagents, Memory and Improve modules into
`~/.zroagent/modules/{mcp,subagent,memory,improve}/`
before modules load: it refreshes each page and writes
the program (`zro-mcp`, `zro-subagent`, `zro-memory`, `zro-improve`) as the `module` file (each its own crate under
`modules/`; `build.rs`
compiles them separately and zrocore embeds the programs and their `web/` folders, so the
core never links their code). No MCP servers are configured by default; the user adds them.
MCP therefore lives only in its module, outside the core process, and subagents are
ordinary hidden chats driven through the app's own HTTP API. Details in `modules.md` §7
§8, §9 (Memory) and §10 (Improve).

**Who may call the API.** The agent runs shell commands, so `web/guard.rs` rejects any
request whose `Host` is not this machine (`localhost`, `127.0.0.1`, `[::1]`, or a
`*.ts.net` name for `tailscale.sh`) or whose `Origin` is another site. There is no CORS:
the page is same-origin. This stops other websites and DNS rebinding, not people who can
reach the port themselves; on a tailnet, Tailscale's own access rules are the login.

## 7. Where state lives

```mermaid
flowchart LR
    subgraph disk["~/.zroagent/"]
        DB[("data.db<br/>sessions · messages · settings")]
        PID["daemon.pid"]
        LOG["daemon.log"]
    end
    subgraph memory["in the process"]
        MAP["ChatManager.sessions<br/>HashMap id → Arc&lt;Mutex&lt;ChatSession&gt;&gt;"]
        CFG["AppState.config<br/>RwLock&lt;AppConfig&gt;"]
    end
    MAP <-->|load on first use<br/>save after each turn| DB
    CFG <-->|load at start<br/>save on change| DB
```

A session is in memory only while it is open; it is loaded from the store on
first touch and written after every turn. Restarting loses nothing that was
saved, and no turn is half-saved — the transaction covers question, reply and
calls together.

## 8. Failure behaviour

| Failure | What happens |
|---|---|
| Provider down or 5xx | Turn fails, error reaches the chat, question is kept |
| Provider hangs | 120s timeout on the turn |
| Model loop | `max_turns(64)` stops it |
| `bash` hangs | 120s timeout, process killed |
| Tool writes outside root | Refused by `Workspace::resolve` |
| Module folder broken | Skipped and logged at startup |
| Cancel mid-stream | Stream dropped, question saved, no reply row |
| Client refreshes or drops mid-turn | Turn keeps running and is saved; the page follows it again from the log |
| Second message while a turn runs | `409`; the page shows the running turn instead |
| Daemon killed | Restart re-binds the port; the store is untouched |
| Browser holds old UI | `Cache-Control: no-cache` on page and assets |

## 9. What is not built yet

Kept here so the map stays honest; `core.md` §4 and `modules.md` hold the
requirements these answer to.

| Gap | Where it lands |
|---|---|
| Real `ToolUse` / `ToolResult` replay (calls are replayed as text today) | `chat.rs` history |
| A module timing out mid-call is not retried until reload | `modules.rs` |
| No `bun` on this machine, so `module.ts` folders are skipped here | install bun |
| Module code is not sandboxed beyond the timeout (30s `init`, 10s events, 10s tool calls unless the module declares up to 300s) | `modules.rs` |
