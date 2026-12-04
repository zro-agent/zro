# Module Requirements — the modules

How a module is found, run, talked to, and trusted. Most of this file is the protocol
of **process modules**; **Lua modules** run inside zro and are §12.
The host side is `backend/modules.rs`, with Lua in `backend/lua.rs`. The core lists its two
obligations (tool slot, hook slot) in `core.md`; nothing here required a change
outside `modules.rs` plus one line in `agent/mod.rs` that installs the hook.

**Where this stands today:** implemented as written. `Modules` owns the
processes, hands Rig one `DynamicTool` per declared tool, and hands Rig one
`ModuleHook`. Settings → Modules → *Reload modules* (`POST
/api/modules`) restarts them all; `/api/modules` lists what is loaded.

## 1. Files and placement

```mermaid
flowchart LR
    S[startup or /reload] --> U1["~/.zroagent/modules/*/"]
    S --> U2["./.zroagent/modules/*/"]
    U1 --> D{which file?}
    U2 --> D
    D -->|module.lua| LUA["run inside zro (§12)"]
    D -->|module.py| PY["python3 module.py"]
    D -->|module.ts| TS["bun run module.ts"]
    D -->|module.js| JS["bun run · node fallback"]
    D -->|module| EX["./module"]
    D -->|none| SKIP[skip + log]
```

- Process modules use `tokio::process::Command` and `serde_json`. No `rmcp`, no module crates (MCP lives in the bundled module, §7).
- Scanned on startup and on `/reload`:
  - `~/.zroagent/modules/*/` (user installs)
  - `./.zroagent/modules/*/` (per project)
- A project module wins over a user module of the same name: project folders are
  scanned first and the later duplicate folder is skipped.
- No manifest file. The first matching entry in a folder decides how to run it:

| File | Command |
|---|---|
| `module.lua` | run inside zro (§12) |
| `module.py` | `python3 module.py` |
| `module.ts` | `bun run module.ts` |
| `module.js` | `bun run module.js`, else `node module.js` |
| `module` (executable) | `./module` |
| none of the above | skip the folder, log it |

## 2. Protocol — JSONL over stdin/stdout

One JSON object per line, both directions. No length prefixes, no framing tricks.
The host sends four message types: `init`, `event`, `tool` and `rpc`. Each gets exactly one reply line.

### 2.1 `init`

Host → module, once at startup:

```json
{"type":"init"}
```

Module → host:

```json
{"name":"my-module","tools":[{"name":"...","description":"...","parameters":{},"deferred":false}],"hooks":["before_tool_call"],"pages":[{"title":"My page","path":"index.html"}],"timeout":10}
```

- `tools` may be empty. Each entry becomes one Rig `DynamicTool`, unless it is
  `"deferred": true` (see §2.4).
- A tool named like a `basic` one (`read`, `write`, `edit`, `bash`) replaces it for every chat,
  unless the tool is deferred.
- A tool with `"workspace": true` is offered only in a chat that has a folder.
- `instructions` is optional: `{"mode":"append"|"replace","text":"..."}` (`append` by default; blank text is
  ignored). `append` adds `text` after the agent's instructions, in folder order. `replace` puts
  `text` in place of the default instructions, the first module to ask winning; a chat that has
  its own instructions (§2.8) keeps them, and appended text still follows. Read once at `init`, so
  change it by reloading the module.
- `pages` is optional: static pages served from the module's `web/` folder (see §2.5).
- `hooks` lists the events the module wants: `before_tool_call`, `after_tool_result`,
  `before_turn`, `after_turn`, `turn_cancelled`, `turn_ended`, `commands`. Unknown names are ignored.
- `timeout` is optional: the seconds a `tool` call or an `rpc` may take for this
  module. Default `10`, clamped to `1..300`. It does not apply to `init` or events.
- `init` itself gets `30` seconds, because a module may launch other programs while
  starting. A module that never answers `init` within that time is dropped.
- A module whose `init` fails or is malformed is dropped and logged.

### 2.2 `event`

Host → module, for every subscribed hook:

```json
{"type":"event","event":"before_tool_call","payload":{"tool":"bash","args":"{\"command\":\"ls\"}"}}
```

Every event (and every `tool`, §2.3) also carries a `context` object saying which chat
the call belongs to (§2.7). `args` is the raw JSON string the model produced, exactly as Rig holds it, and
`after_tool_result` adds `"result":"..."`. A module parses `args` when it needs
to look inside: `JSON.parse(args)` in JS, `json.loads(args)` in Python.

Module → host, exactly one of:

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
- `before_turn` is asked before the model sees the user's message, with
  `{"message": "..."}`. `block` ends the turn with the reason shown in the chat and
  nothing saved; `modify` with `{"message": "..."}` changes what the model reads for
  this turn only, while history keeps what the user typed.
  `{"context": "..."}` adds information instead: core sends it as a separate block,
  labelled with the module's name, just ahead of the message. It is not saved, and
  other modules' `before_turn` hooks never see it.
- `after_turn` is a notification once a turn finished cleanly and was saved, with
  `{"message": "...", "reply": "..."}`. The reply is read and ignored; answer `allow`.
  It runs after the reply has reached the page, so a slow module never delays it.
- `commands` is asked when the person types `/` in a chat: answer
  `{"action":"modify","payload":{"commands":[{"name","description"}]}}`. The page offers
  them beside its own `/compact`. Choosing one only types `/name `; act on it in
  `before_turn`, by the message's first word.
- `turn_ended` is a notification after every turn, however it went:
  `{"message", "reply", "status": "ok"|"failed"|"cancelled", "error", "calls":
  [{"name", "args", "result"}]}`. `result` is cut to 4,000 characters. Use it to learn
  from failures, which `after_turn` never sees.
- `turn_cancelled` is a notification, with `{"session_id": "..."}`, sent once when a running
  turn is cancelled (`POST /api/chat/cancel`) or when its chat is deleted while a turn runs.
  Repeated cancel requests while the turn winds down do not send it again. The reply is
  ignored; answer `allow`. It is sent without blocking the cancel request.
- With several subscribers, modules are asked in folder order. The first `block`
  wins and the remaining modules are not asked.
- An event gets `10` seconds. A timeout or a malformed reply counts as `allow`. A safety guard must not
  freeze the harness, and a broken module must not block tools by accident.

### 2.3 `tool`

```mermaid
sequenceDiagram
    participant M as model
    participant H as host (modules.rs)
    participant P as module process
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

Host → module, when the model calls one of its tools:

```json
{"type":"tool","name":"my_tool","args":{"path":"a.txt"},"context":{"session_id":"..."}}
```

`context` is described in §2.7 (shortened here).

Module → host, exactly one of:

```json
{"result":"..."}
{"error":"..."}
```

Rules:

- `error` becomes a tool error the model can read and retry.
- Keep results small: `basic` caps its own at `50 KB` and `2000` lines.
- A call gets `10` seconds unless the module declared a `timeout` in `init` (§2.1).
- At most one call is in flight per module at a time. Others wait their turn, for as long
  as the module's tool timeout, then fail with `module is busy`.
- A caller that gives up (a cancelled turn) leaves the call to finish; a reply that comes
  after its timeout is dropped. Neither costs the module its process.

### 2.4 Deferred tools

A tool declared with `"deferred": true` (a field next to `name`, `description`,
`parameters`) is **not shown to the model up front**. For modules with many tools,
such as an MCP bridge, this keeps the prompt small.

- When at least one deferred tool exists, the core registers two small tools of its own
  (none otherwise):
  - `tool_search(query)` returns the deferred tools whose name or description contain
    every word of `query` (case-insensitive, up to 10) as a JSON array of
    `{name, description, parameters}`. An empty query lists them (up to 10). With no
    match it returns a plain-text hint, not an array.
  - `use_tool(name, args)` runs one deferred tool by exact `name` with an `args`
    object. An unknown name is a tool error telling the model to use `tool_search`.
- The call reaches the module as an ordinary `tool` message (§2.3), with the inner
  name and `args`. The module must validate its own args: the host does not check
  them against `parameters`.
- Hooks see the inner call: for `use_tool`, `before_tool_call` and `after_tool_result`
  carry the **inner** tool name and args, so a guard sees the real tool. `block`
  stops it; `modify` of `args` changes the inner args. The chat transcript also
  records the inner name and args.
- A module tool replaces a `basic` one of the same name only when it is not deferred;
  deferred tools are reachable only through `use_tool`.

### 2.5 Pages

`init` may declare `"pages": [{"title": "MCP", "path": "index.html"}]`.

- Files are served read-only from the module folder's `web/` subfolder at
  `/modules/<module-name>/<path>`. `<module-name>` is the `name` from `init`; if it has
  characters other than letters, digits, `.`, `-`, `_`, the pages are not served and a
  warning is logged.
- A path resolves inside `web/` only: `..` and symlinks pointing out of it are refused.
  Unknown files are `404`. Responses are `no-cache`, and the same same-origin guard as
  the rest of the app applies.
- `GET /api/modules` lists each module's pages as `{title, path, url}`.
- The chat sidebar lists every module page above the *new chat* button. Clicking one
  shows it in place of the transcript, in an iframe on `/modules/<module>/<path>`; choosing
  a chat or *new chat* returns to the transcript.
- A page can talk to its module with `rpc` (§2.6).
- **Security:** a module page runs in the app's own origin with the same access as the
  app itself. It can call the whole API, including starting turns that run shell
  commands, and every module's `rpc`. A module therefore needs the same trust as any
  installed module: install only modules you trust.

### 2.6 `rpc`

Host → module, when the module's **own web page** calls `POST /api/modules/<module-name>/rpc`
with a JSON body. The body is passed on untouched as `payload`:

```json
{"type":"rpc","payload":{"action":"save","value":3}}
```

Module → host, exactly one of:

```json
{"result":{"saved":true}}
{"error":"text"}
```

- `result` (any JSON value except `null`) is returned to the page as the response body,
  HTTP `200`.
- `error` is returned as HTTP `400` with the text as a plain-text body.
- A reply with neither (for example `{"action":"allow"}`, or `{"result":null}`) means the
  module does not support `rpc`: HTTP `400`, "the module does not answer rpc requests". A
  module with no page, or that ignores unknown types, therefore needs no change.
- An unknown module name is a `400`; a busy, dead or timed-out module is a `400` with the
  reason. The time limit is the module's `timeout` (§2.1, default `10` seconds).
- An `rpc` carries no `context`: it comes from a page, not from a chat.
- `rpc` is never sent by the model and never goes through hooks. The same same-origin
  guard as the rest of the app applies.
- It is how a page reads and writes module state, for example a config file in the
  module folder. The module answers `rpc` one message at a time like every other message.
- **Security:** pages and `rpc` share the module's trust level. Any page of the app's
  origin can call any module's `rpc`, so a module must validate the payload it acts on.

### 2.7 Session context and the app's API

Every `tool` and `event` message carries `"context"`, describing the chat the call belongs
to:

```json
"context": {"session_id": "…", "workspace": "/abs/path", "model": "…", "provider": "…", "parent": null}
```

- `session_id`: the chat. `workspace`: its absolute folder, or `null` when it has none.
  `model` and `provider` (the provider's id): what the chat runs on. `parent`: the id of
  the chat that started this one (`POST /api/session`, §2.8), or `null`.
- It is built per chat when that chat's agent is rebuilt (`Modules::for_session`), so
  it is present on tool calls, on every hook event (`before_tool_call`, `after_tool_result`,
  `before_turn`, `after_turn`, `turn_cancelled`, `turn_ended`) and on deferred tools run through `use_tool`.
- `init` and `rpc` messages have no `context`.
- Every module process gets the environment variable `ZRO_API_URL`
  (`http://127.0.0.1:<port>`, the port from `PORT`, default `20099`). A module can call the
  app's own HTTP API with it: start chats, read messages, and so on. Requests pass the
  same-origin guard as long as the `Host` is local and no foreign `Origin` is sent, so a
  plain HTTP client (no `Origin` header) works.
- **Security:** this is the same trust level as a module page: the whole API, including
  starting turns that run shell commands.

**Running a tool from a module.** `POST /api/sessions/<id>/tools/<name>` with the tool's
arguments as the JSON body runs one tool in that chat's folder and answers
`{"result":"text"}`; a refusal or failure is `400` with the reason as text. Built-ins, module
tools and deferred tools all work, the chat's own tool list applies, and `before_tool_call` /
`after_tool_result` hooks see the call as if the model had made it. It works while the chat's
turn is running, so a tool of yours can call other tools mid-turn. A module handles one call at
a time (§2.3), so a tool must not call another tool of its own module: the inner call waits
out the timeout and fails with `module is busy`. A hook of its own on that inner call waits the
same way, then counts as `allow`.

### 2.8 Per-chat overrides (`POST /api/session`)

A module (or page) can start a chat that differs from the global settings. All fields are
optional:

| Field | Meaning |
|---|---|
| `instructions` | Replaces the agent's instructions for this chat only (1 to 20,000 characters, else `400`). Applied on top of the global agent settings every turn. |
| `tools` | `{"allow": [names]}` or `{"deny": [names]}`, exactly one key. Applies to built-ins, module tools and the `tool_search` / `use_tool` pair, and decides which deferred tools `tool_search` can find. |
| `hidden` | `true` keeps the chat out of `GET /api/sessions` unless `?all=1`. |
| `parent` | An existing session id, else `400`. Shown to modules as `context.parent`. |

- They are stored with the chat (columns `instructions`, `tools`, `hidden`, `parent`) and
  survive restarts.
- `GET /api/sessions` omits hidden chats unless `?all=1`; `?parent=<id>` lists only that
  chat's children, hidden or not. Summaries carry `parent` and `hidden`, next to `model`
  and `provider`.
- Hidden chats can still be opened by id: `GET /api/messages`, `POST /api/chat`,
  `DELETE /api/sessions/:id`, and `PATCH /api/sessions/:id` for the folder.
- Deleting a parent deletes nothing else.

## 3. Process management

Process modules only. A Lua module has no process: each call gets a fresh interpreter,
under the same timeouts, and calls run side by side.

```mermaid
stateDiagram-v2
    [*] --> Spawned: folder matched
    Spawned --> Ready: init answered (30s)
    Spawned --> Dead: init timeout / bad reply
    Ready --> Busy: event, tool or rpc
    Busy --> Ready: reply in time
    Busy --> Ready: timeout (event=allow, tool or rpc=error)
    Ready --> Dead: child exited
    Dead --> Spawned: /reload
```

- One process per module, kept alive for the whole session (not per call).
- Every stdin write and stdout read is wrapped in
  `tokio::time::timeout`: `30s` for `init`, `10s` for events (`turn_cancelled` included), and for `tool` and
  `rpc` messages `10s` or the module's own `timeout` from `init` (at most `300s`).
- Child `stderr` is inherited by the host, so it lands in the daemon log with
  the module's own prefixing; it never reaches tool output.
- `kill_on_drop`, so quitting the host reaps every child.
- A module that exits mid-session fails the current call with a tool error; it is
  not restarted until `/reload`.
- One call at a time per process, behind an async lock: concurrent calls queue instead
  of interleaving lines.

## 4. Rig integration (the only two touch points)

1. **Tools.** Every non-deferred tool from `init` becomes one Rig `DynamicTool` whose
   parameter schema is the one the module declared, registered with
   `AgentBuilder::dynamic_tool`. The handler calls the process and turns
   `error` into a `ToolExecutionError`. Deferred tools are not registered; only
   `tool_search` and `use_tool` are (§2.4).
2. **Hooks.** One `ModuleHook` added with `AgentBuilder::add_hook`, so it sits
   on Rig's `HookStack`. It translates:
   - `on_dispatch` of an `EffectKind::ToolCall` → `before_tool_call`, replying
     `Proceed` / `Deny(PermissionDenied)` / `Patch(ToolCall { args })`
   - `on_outcome` of a tool result → `after_tool_result`, replying `Proceed` or
     `Replace` with the patched text

   `agent/mod.rs` owns the Rig types; `modules.rs` owns the protocol. The
   seam between them is `HookEvent` (tool, args, optional result) and
   `HookDecision` (Allow, Block, Modify).

## 5. Errors and logging

| Situation | Behaviour |
|---|---|
| Missing `python3` / `bun` / `node` | Folder skipped, logged once |
| `init` timeout (30s) | Module dropped, logged |
| Event timeout | Treated as `allow`, logged |
| Tool timeout | Tool error to the model, logged |
| `rpc` error or timeout | HTTP `400` to the page |
| Child died | Tool error; restart on `/reload` |
| Malformed JSON line | Line discarded, logged; connection kept |

## 6. Examples

`building-modules.md` holds complete, tested recipes: a tool (§5.1), a guard that blocks
`git push --force` (§5.2), turn hooks, deferred tools, pages, `rpc` and a module that reads its chat's `context` (§5.9). Copy a recipe into
`~/.zroagent/modules/<name>/`, hit *Reload modules*, and it is live.

The bundled modules are larger examples: `basic` in Lua (`modules/basic/`), and MCP (§7),
Subagents (§8), Memory (§9) and Improve (§10) as Rust processes. MCP uses deferred tools, a page and `rpc` together; Subagents uses the chat
`context`, the app's API (`ZRO_API_URL`), per-chat overrides and the `turn_cancelled` hook.

The process contract is small on purpose: read a line, match `type`, write a line. A module that
needs more than that is doing something the core should own.

## 7. Bundled module: MCP

zrocore ships two modules (this one and §8). This one is an MCP client. MCP lives only here, in a second binary
`zro-mcp` (its own crate in `modules/mcp/`; `build.rs` compiles it separately and embeds the
program in `zrocore`); the core process contains no MCP code.

- **Install.** At every startup, before modules load, `backend/bundled.rs` installs it
  into `~/.zroagent/modules/mcp/`: it refreshes `web/index.html` (embedded from
  `modules/mcp/web/`) and writes the embedded `zro-mcp` program as the folder's `module` file. It never touches `servers.json`. If `zro-mcp` is not beside
  `zrocore`, it logs a warning and skips. A folder named `mcp` that has someone else's
  module file (not our symlink) is never overwritten.
- **No servers by default.** Servers are listed in `~/.zroagent/modules/mcp/servers.json`,
  `{"servers":[{"name":"...","command":"...","args":[],"env":{}}]}`, or edited on its page
  (sidebar entry *MCP*, `/modules/mcp/index.html`), which saves through `rpc`
  (`{"action":"status"}` and `{"action":"save","servers":[...]}`). A `name` is 1-40
  lowercase letters, digits, `-` or `_`, and unique.
- **Remote servers and OAuth.** An entry with `"url"` instead of `"command"` is a remote MCP
  server (streamable HTTP; set one of the two, not both). If it answers 401 and there is no
  saved sign-in, its status is `needs_sign_in` and its card on the page has *Sign in*. Sign-in
  is the standard flow: discovery (protected-resource and authorization-server metadata),
  dynamic client registration, authorization code with PKCE. The page asks `rpc`
  `{"action":"oauth_start","name","redirect_uri"}` and opens the returned URL; the server
  redirects the browser to `/modules/mcp/callback.html` on this app, which sends the code to
  `{"action":"oauth_callback","code","state"}` and reloads modules. `redirect_uri` must end with
  `/modules/mcp/callback.html` and a sign-in is only accepted for a `state` this module issued.
  Tokens are saved per server in `oauth/<name>.json` beside `servers.json` (readable only by
  the user) and refreshed when they run out; `{"action":"oauth_signout","name"}` deletes them.
- **Tools.** Each server is spawned over stdio as an MCP server. All its tools are
  registered as **deferred** tools named `<server>.<tool>`, so the model finds them with
  `tool_search` and runs them with `use_tool`. `init` declares `"timeout": 120`, so a
  tool call may take up to 120 seconds.
- **Reload.** The tool list is read at startup and on *Settings → Modules → Reload*.
  Saving servers from the page restarts them, but the model only sees changed tools
  after a reload.
- **Security.** An MCP server is an arbitrary program run with your permissions. None is
  configured by default, and the page warns about it. Add only servers you trust.

## 8. Bundled module: Subagents

The second module lets the agent delegate work. Its program is `zro-subagent` (own crate in
`modules/subagent/`, built and embedded like `zro-mcp`) and it installs into
`~/.zroagent/modules/subagent/` the same way as §7. It never touches `config.json` or
`personas.json`.

- **A subagent is a hidden child chat.** The module creates it with `POST /api/session`
  (`hidden: true`, `parent: <calling chat>`, plus `instructions`, `tools`, `provider`, `model`
  from a persona; §2.8), sets its folder with `PATCH /api/sessions/<id>`, starts it with
  `POST /api/chat` and follows it over `/api/chat/stream`, reconnecting on drops (5 failures in
  a row marks the run failed). Hidden chats are only listed with `GET /api/sessions?all=1`.
- **Tools** (all non-deferred, `init` declares `"timeout": 120`): `subagent_start`
  (`task`, optional `persona`, `model`, `folder`; returns the id at once),
  `subagent_result` (`id`, optional `wait_seconds` up to 100), `subagent_cancel` and
  `subagent_list` (the runs started from the calling chat).
- **Limits** in `config.json`: `max_depth` (1-3, default 1: a subagent cannot start
  subagents) and `max_concurrent` (1-16, default 4, per calling chat). Depth is taken from the
  caller's `context` (`parent` set means at least 1).
- **Personas** in `personas.json`: `[{"name","instructions","tools":{"allow":[...]}|{"deny":[...]},"model","provider"}]`.
  A `name` is 1-40 lowercase letters, digits, `-` or `_`; instructions are 1-20000 characters.
  A new install gets one persona, `researcher` (reads and runs read-only commands, `edit` and `write` denied), created once when `personas.json` does not exist; delete it on the page and it stays deleted.
- **Cancelling.** The module subscribes to `turn_cancelled`: stopping a chat's turn cancels
  its running subagents.
- **Page and `rpc`** (`/modules/subagent/index.html`): `status`, `save_personas`, `save_config`
  and `clear_finished` (deletes finished child chats). Runs are kept in memory only: a reload
  of modules forgets them (the child chats stay).
- **Security.** A subagent runs tools in its folder with the same permissions as the main
  agent. Personas can narrow its tools; nothing widens them.

## 9. Bundled module: Memory

Facts that last across chats. Its program is `zro-memory` (own crate in `modules/memory/`,
built and embedded like the others), installed into `~/.zroagent/modules/memory/`. A
`.bundled` file marks the folder as the app's to update.

- **Page** (`/modules/memory/index.html`): per folder, list, filter, add, edit and forget facts,
  and set `config.json` (the extractor model
  is picked from one list of every provider's models). It uses `rpc` (`list`, `save`, `forget`, `save_config`). Forgetting
  appends an empty fact that supersedes the old one, so the text stays in the file.

- **Store:** `<chat folder>/.zro/memory.jsonl` (a chat without a folder uses `memory.jsonl`
  in the module's folder). One fact a line: `id`, `subject`, `text`, `created`,
  `supersedes`. Lines are only appended; a new fact on a subject supersedes the old one.
  It is plain text you can edit. Add `.zro/` to `.gitignore` unless you want it shared.
- **Recall:** `before_turn` returns up to 5 facts sharing words with the message as
  `context`. The tools `recall(query)` and `remember(subject, text)` do it on request.
  Matching is by keyword, so a paraphrase can miss.
- **Learning:** after a turn that finished, a hidden child chat with no tools reads the
  exchange, returns up to 3 facts, and is deleted. Messages under three words are skipped.
  Child chats (`parent` set) neither recall nor teach.
- **`config.json`:** `{"capture": false}` stops learning; `model` and `provider` pick a
  cheaper extractor (default: the chat's own). Capture costs one model call per turn.
- **Trust:** what was said in a chat can end up in a later one. The extractor is told to
  skip secrets, which is not a guarantee.

## 10. Bundled module: Improve

The first version of a self-improving loop, with the person as the test step. Program
`zro-improve` (crate `modules/improve/`), installed into `~/.zroagent/modules/improve/`.

- **Log:** `turn_ended` records each turn (message, reply, status, error, tool calls, all
  shortened) in `state.json` in the module folder, the newest 30 per chat folder. Child
  chats are not logged.
- **Review:** only when asked on the page. A hidden child chat with no tools reads the log
  and proposes up to 3 rules with their evidence. The model for it is picked on the page
  (default: the reviewed chat's own). Rejected rules are not proposed again.
- **Approve:** on the page (`/modules/improve/index.html`), where the wording can be edited.
  At most 15 rules per folder.
- **Apply:** `before_turn` adds the approved rules as `context`.
- **Limits:** nothing tests whether a rule helps. Rules are advice to the model, not
  enforcement. Review is by the same API an agent with `bash` can reach, so approval is not a
  security boundary: the agent could approve a rule or edit `state.json`.

## 11. Improve and Lua tools

On the Improve page, a script of a Lua module can be picked for review. A child chat with
no tools reads the script and the logged turns that called it, and may propose a whole new
file. The page shows the difference. **Run checks** and **Apply** both run the proposed
code (its examples include shell commands), so each asks first; read the diff before
either. Improve itself never applies a change.

## 12. Lua modules

A folder with `module.lua` is run by zro itself (it wins over any other entry file).
Memory is capped at 256 MB. Every call gets a fresh interpreter, so
calls run side by side, an edit applies to the next call, and nothing is kept between
calls. `module.lua` returns a table:

```lua
return {
  name = "hello",
  tools = {{
    name = "greet", description = "Say hello.",
    run = function(args, context) return "Hello, " .. (args.name or "world") end,
  }},
}
```

`name`, `hooks`, `pages`, `timeout`, `instructions` and each tool's `name`, `description`,
`parameters`, `deferred`, `workspace` mean what they do in `init`. Optional functions:
`tool(name, args, context)` for tools without `run`, `event(event, payload, context)`
returning `{action=...}`, and `rpc(payload)`. `error("text", 0)` is the tool error.

Only the `string`, `table`, `math`, `utf8` and `coroutine` libraries are there, plus `zro`:
`read(path)`, `read_lines(path, first, limit)`, `write(path, content)` (all kept to the
chat's folder), `exec(command, timeout_ms)` → `{status, stdout, stderr}` (a shell, so as
powerful as one), `include(file)` (a file of this module), `cap_head`, `cap_tail`,
`windows`.

**Changing scripts.** `tests.lua` returns examples (`tool`, `args`, `files`, `result` or
`error`, `after`) that a change must pass; it cannot be changed through the app. A change
is swapped in with one rename and the old file kept in `.history/`. `basic` also keeps the
shipped copy in `.pristine/`: a script that will not load is read from there, and
Settings → Modules restores it. An upgrade replaces only the files you have not edited.
The agent has a shell and can reach these files and the app's API, so none of this is a
security boundary against it.

## 13. Bundled module: Skills

`zro-skills` (crate `modules/skills/`). A skill is a folder with `SKILL.md`:

```markdown
---
name: review
description: Check the last change for mistakes
---
Read the diff, then ...
```

- Looked for in `~/.zroagent/skills/*/`, then the chat folder's `.zro/skills/*/`, which wins
  on a name clash. Without front matter the folder name and first text line are used. Names
  are letters, digits, `-`, `_`; `compact` is taken. Read afresh each time: no reload.
- `before_turn` lists the names and descriptions as `context`; the `use_skill(name)` tool
  returns the text and the skill's folder.
- A message starting `/name` is replaced, for that turn, by the skill and the rest of the
  message. History keeps what was typed, so a later turn no longer sees the skill's text.
- A project's skills are instructions from that project: open folders you trust.

## 14. Out of scope

- HTTP routes of a module's own (pages are static files; they call the app's API).
- Binary protocols, streaming partial tool output.
- Pushing data from a module to its page (the page asks with `rpc`; it is not a stream).
- Module-to-module calls.
- Sandboxing module code beyond the timeout and the workspace folder.
- Any host code change needed to support a new module language (if you add one,
  it belongs in `modules.rs`).
