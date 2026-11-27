# Architecture — how zrocore fits together

One binary, two ways to run it, one folder of state. This file is the map:
what each layer owns, what crosses between them, and which way the arrows point.
`core.md` states the requirements, `extensions.md` the plugin contract; this one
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
            API["web/api.rs<br/>12 handlers"]
            PAGE["web/page<br/>html · css · js"]
        end

        subgraph core["backend"]
            CFG["config.rs<br/>AppConfig"]
            STORE[("store.rs<br/>sqlite data.db")]
            WS["workspace.rs<br/>the one folder"]
            CM["chat.rs<br/>ChatManager"]
            CS["chat.rs<br/>ChatSession"]
            AG["agent/mod.rs<br/>MainAgent"]
            TS["tools/mod.rs<br/>ToolSet"]
            EXT["extensions.rs<br/>plugin processes · tools · hook"]
        end

        MODEL["provider.rs<br/>OpenAI-compatible API"]
        CHILD["child processes<br/>bash · plugins"]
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
        M->>S: Store::open(~/.zrocore/data.db)
        M->>M: AppConfig::load(store)
        M->>M: reopen saved workspace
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

```mermaid
sequenceDiagram
    autonumber
    participant B as browser
    participant A as web/api.rs
    participant CM as ChatManager
    participant CS as ChatSession
    participant AG as MainAgent
    participant M as model
    participant T as tools
    participant DB as store

    B->>A: GET /api/chat/stream?session&content
    A->>CM: send_message_stream(..)
    CM->>CS: lock session
    CS->>CS: apply_settings(provider, folder, agent)
    CS->>CS: select_model(..) maybe rebuild
    CS->>AG: respond_stream(history(content), calls_tx)
    AG->>M: prompt + history, max_turns 64
    loop until the model stops
        M-->>AG: text fragments
        AG-->>CS: text
        CS-->>A: fragment
        A-->>B: SSE chunk
        M-->>AG: tool call
        AG->>T: run the tool, in-workspace
        T-->>AG: result text
        AG-->>CS: call recorded
    end
    CS->>CS: finish_stream(content, reply, cancelled)
    CS->>DB: append_turn(user, reply, calls)  one transaction
    A-->>B: done
```

Three facts worth holding on to:

1. **The session lock covers the turn.** A second message to the same chat waits;
   a different chat is unaffected (`listing_sessions_is_not_blocked_by_a_busy_session`).
2. **Cancelling drops the stream.** A `cancel` flag is checked between fragments;
   the drop ends the run and the turn is saved with the question only.
3. **The agent is rebuilt, not kept.** Settings, model or folder changes build a
   fresh `MainAgent`; history is replayed from the store, so nothing is lost.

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
    AG[MainAgent] -->|ToolSet::tools| TS
    TS --> B1[read]
    TS --> B2[write]
    TS --> B3[edit]
    TS --> B4[bash]
    TS -->|plugin tools| X[extensions.rs]

    B1 --> R[Workspace::resolve]
    B2 --> R
    B3 --> R
    B4 -->|cwd| R
    R -->|canonical path must start with root| OK[(allowed)]
    R -->|.. or symlink escape| NO[(rejected)]
```

- One folder per chat, chosen in settings, stored per session.
- `Workspace::resolve` is the only way a tool reaches a path; it canonicalises and
  refuses anything outside the root, symlinks included.
- Output is capped (50 KB / 2000 lines), `bash` is killed on drop and times out (120s).
- The tool list reaches `AgentBuilder` through one call, so a new tool source
  needs no change in `agent.rs`.

## 6. What the browser talks to

| Route | Verb | Handler | Backed by |
|---|---|---|---|
| `/` · `/assets/*` | GET | static files | `src/web/page/`, `no-cache` |
| `/api/sessions` | GET | `list_sessions` | store + live sessions |
| `/api/session` | POST | `create_session` | ChatManager |
| `/api/sessions/:id` | PATCH · DELETE | rename / delete | ChatManager |
| `/api/messages` | GET | `get_messages` | session, tool rows filtered |
| `/api/chat/stream` | GET | `chat_stream_handler` | one turn, SSE |
| `/api/chat` | POST | `chat_handler` | one turn, buffered |
| `/api/chat/cancel` | POST | `chat_cancel_handler` | cancel flag |
| `/api/config` | GET · POST | `get` / `update_config` | `AppConfig` |
| `/api/agent` | GET · PUT | agent settings | `AppConfig.main_agent` |
| `/api/workspace` | GET | `list_workspace` | `Workspace` |
| `/api/tools` | GET | `get_tools` | `ToolSet::specs` |
| `/api/extensions` | GET | `get_extensions` | loaded plugins + tool names |
| `/api/extensions` | POST | `reload_extensions` | reload plugins, rebuild idle agents |
| `/api/models` | GET · POST | saved / fetched models | provider |

## Multiple providers

`AppConfig.providers` is a list and always has been; the app only ever used the
first entry. Requests may now name one:

- `provider_id` on `POST /api/session`, `POST /api/chat`, `GET /api/chat/stream`
  and `/api/models`. `AppConfig::provider_or_first` looks the id up and falls back
  to the first entry, so an unknown or missing id still works.
- `POST /api/config` takes `provider_id` and edits *that* entry, moving it to the
  front so it becomes the default. `GET /api/config` returns `providers[]`
  `{id, base_url, api_key (masked), model}` for the settings picker.

There is no providers CRUD endpoint yet: add entries by hand to `providers` in the
stored config JSON. Every kind is still OpenAI-compatible — see `ProviderConfig::model`.

The page is `index.html`, three scripts, one stylesheet, and HTML fragments fetched
per view. No bundler, no build step — a CSS or fragment change shows on refresh.
Rust changes need a rebuild and a daemon restart.

## 7. Where state lives

```mermaid
flowchart LR
    subgraph disk["~/.zrocore/"]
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
| Extension folder broken | Skipped and logged at startup |
| Cancel mid-stream | Stream dropped, question saved, no reply row |
| Daemon killed | Restart re-binds the port; the store is untouched |
| Browser holds old UI | `Cache-Control: no-cache` on page and assets |

## 9. What is not built yet

Kept here so the map stays honest; `core.md` §4 and `extensions.md` hold the
requirements these answer to.

| Gap | Where it lands |
|---|---|
| Real `ToolUse` / `ToolResult` replay (calls are replayed as text today) | `chat.rs` history |
| A plugin timing out mid-call is not retried until reload | `extensions.rs` |
| No `bun` on this machine, so `plugin.ts` folders are skipped here | install bun |
| Plugin code is not sandboxed beyond the timeout | `extensions.rs` |
