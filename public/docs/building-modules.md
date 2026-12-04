# Building a module

This guide is written so a person or an LLM can build a working zrocore module from it alone. Follow it literally. The exact protocol reference is `modules.md`; this file tells you what to write.

## 0. Start here: a Lua module

Write Lua unless you need to keep something in memory, run in the background or call an
HTTP API; for those, write a process module (§1 onwards). zro runs Lua itself, so nothing
has to be installed. Save this as `~/.zroagent/modules/todos/module.lua`:

```lua
return {
  name = "todos",
  hooks = { "before_tool_call" },
  tools = {
    {
      name = "count_todos",
      description = "Count the TODO lines in one file of the workspace.",
      workspace = true, -- offered only in a chat with a folder
      parameters = {
        type = "object",
        properties = { path = { type = "string", description = "Path relative to the workspace." } },
        required = { "path" },
      },
      run = function(args)
        if type(args.path) ~= "string" then error("path is required", 0) end
        local count = 0
        for line in (zro.read(args.path) .. "\n"):gmatch("(.-)\n") do
          if line:find("TODO", 1, true) then count = count + 1 end
        end
        return string.format("%d TODO line(s) in %s", count, args.path)
      end,
    },
  },
  -- Asked before every tool call. `payload.args` is the model's JSON, as a string.
  event = function(event, payload, context)
    if event == "before_tool_call" and payload.tool == "bash" and payload.args:find("push.-%-%-force") then
      return { action = "block", reason = "force-pushing is not allowed here" }
    end
    return { action = "allow" }
  end,
}
```

Then **Settings → Modules → Reload modules**.

- Every call runs the file afresh: no variable survives to the next call, and an edit to a
  tool's code applies at once. Reload after changing names, descriptions or parameters.
- There is no `io`, `os`, `require` or `load`. Use `zro` (`modules.md` §12).
- There is no JSON library and no HTTP. `zro.exec` runs a shell command in the chat's folder.
- Raise a tool error with `error("message", 0)`.
- The hooks, their payloads and replies are those of §4.4, returned as tables.
- To split a module into files, `zro.include("file.lua")`. Add `tests.lua` (see
  `modules/basic/tests.lua`) if the Improve page should be able to check changes.

**The rest of this guide is about process modules**, except where it says otherwise.

## 1. What a module is

A process module is a **folder** containing **one script**. zrocore starts the script once, keeps it running, and talks to it by writing **one JSON object per line to its stdin** and reading **one JSON object per line from its stdout**. Every message gets exactly one reply line. There are four message types: `init`, `tool`, `event`, `rpc`. `tool` and `event` carry a `context` object naming the chat (section 4.5).

A module can do six things:

| Capability | You declare | Use it to |
|---|---|---|
| **Add a tool** | `tools` in the `init` reply | Give the model a new ability (query an API, search a database) |
| **Guard or edit a tool call** | hook `before_tool_call` | Block or change a call before it runs |
| **Edit a tool result** | hook `after_tool_result` | Redact or reshape what the model reads |
| **Handle a user turn** | hooks `before_turn`, `after_turn`, `turn_cancelled` | Rewrite or refuse a message; log or notify after a reply; clean up when a turn is cancelled |
| **Add a static page** | `pages` in the `init` reply, files in `web/` | Show a small UI in the chat sidebar that can call the app's API |
| **Answer its page** | handle `{"type":"rpc"}` | Let the page read and write the module's own state (section 5.8) |

A module can also **replace a `basic` tool** (`read`, `write`, `edit`, `bash`) by declaring a (non-deferred) tool with the same name, and can **defer** its tools (section 5.6) so a large set does not fill the prompt.

A module cannot: add HTTP routes of its own or add model providers. It receives no chat history in messages, but it can read it, and start chats, through the app's own API (section 5.9). Its pages are static files, but they can call that API (section 5.7) and the module itself through `rpc` (section 5.8). Do not try the rest. If you need those, say so rather than faking it.

## 2. Where to put it

```
~/.zroagent/modules/<name>/     # available in every chat
./.zroagent/modules/<name>/     # only when zrocore was started in that project folder
```

If both have a folder of the same name, the project one wins. The folder name is the fallback module name.

Inside the folder, the **first** match decides how it runs:

| File | Command |
|---|---|
| `module.lua` | run by zro itself (§0) |
| `module.py` | `python3 module.py` |
| `module.ts` | `bun run module.ts` (needs `bun`) |
| `module.js` | `bun run module.js`, else `node module.js` |
| `module` (executable file) | `./module` |

The script runs with the module folder as its working directory. There is **no manifest and no registration**: nothing is written to a database. zrocore finds modules by scanning the folders at startup and on **Settings → Modules → Reload**.

## 3. The loop every module has

Read a line. Parse it. Look at `type`. Print one line. Flush.

```python
import json, sys

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "my-module", "tools": [], "hooks": []}
    elif message["type"] == "tool":
        reply = {"result": "..."}
    elif message["type"] == "rpc":  # only if your page calls you; else drop this branch
        reply = {"result": message["payload"]}
    else:  # "event", or any type you do not know
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
```

Hard rules, each of which has broken real modules:

1. **Exactly one reply line per message.** Never zero, never two.
2. **Flush after every reply.** Python: `flush=True`. Node: `process.stdout.write(JSON.stringify(reply) + "\n")`. Buffered output looks like a hang.
3. **Only JSON on stdout.** Anything else (debug prints, logs) goes to **stderr**, which lands in `~/.zroagent/daemon.log` and never reaches the model.
4. **Answer in time** or the call fails. `init` gets 30 seconds. Events (hooks) get 10 seconds; a hook timeout counts as `allow`. Tool calls and `rpc` get 10 seconds unless you declare `"timeout": <seconds>` in your `init` reply (clamped to 1..300); a tool timeout is an error to the model, an `rpc` timeout is an HTTP 400 to the page.
5. **Handle one message at a time.** Calls to one module are not concurrent; others queue, and fail with `module is busy` if they wait longer than your tool timeout.
6. **Never crash on a message you don't understand.** Reply `{"action":"allow"}` for unknown message types and events. For `rpc` that reply means "this module does not support rpc".

## 4. Messages

### 4.1 `init`: once, at startup

Host sends:

```json
{"type":"init"}
```

You reply with your registration:

```json
{
  "name": "my-module",
  "tools": [
    {
      "name": "weather",
      "description": "Current weather for a city.",
      "parameters": {
        "type": "object",
        "properties": {"city": {"type": "string"}},
        "required": ["city"]
      }
    }
  ],
  "hooks": ["before_tool_call"],
  "pages": [{"title": "Weather", "path": "index.html"}]
}
```

- `tools` and `hooks` may be empty or omitted.
- `description` is what the model reads to decide when to call the tool. Make it specific.
- `parameters` is a JSON Schema for the arguments. Omit it for free-form arguments.
- `"deferred": true` on a tool hides it from the model until it searches for it. See section 5.6.
- `pages` is optional: `[{"title": "...", "path": "index.html"}]`, files under `web/`. See section 5.7.
- `"timeout": <seconds>` is optional: how long a `tool` call or `rpc` may take. Default 10, clamped to 1..300. Declare it only if a call can really take longer.
- `hooks` may contain: `before_tool_call`, `after_tool_result`, `before_turn`, `after_turn`, `turn_cancelled`, `turn_ended`, `commands`. Unknown names are ignored. Only subscribe to what you handle.
- `init` may take up to 30 seconds (you may start other programs there). If it is not answered in time or is malformed, the module is dropped and logged.

### 4.2 `tool`: when the model calls one of your tools

Host sends:

```json
{"type":"tool","name":"weather","args":{"city":"Oslo"},"context":{"session_id":"…","workspace":"/home/me/proj","model":"…","provider":"…","parent":null}}
```

`args` is an already-parsed object. You reply with **one** of:

```json
{"result":"Oslo: 4°C, light rain"}
{"error":"city not found"}
```

An `error` becomes a tool error the model can read and retry, so make the message useful. Results are cut to 50 KB or 2000 lines; keep them short.

### 4.3 `rpc`: when your own page calls you

Host sends (only when your page does `POST /api/modules/<your-name>/rpc`; the JSON body arrives untouched as `payload`):

```json
{"type":"rpc","payload":{"action":"load"}}
```

You reply with **one** of:

```json
{"result": <any JSON except null>}
{"error":"text"}
```

`result` goes to the page as the response body (HTTP 200). `error` becomes HTTP 400 with the text as a plain-text body. A reply with neither (for example `{"action":"allow"}`) means you do not support `rpc`: the page gets a 400, "the module does not answer rpc requests". The model never sends `rpc` and hooks never see it. See section 5.8.

### 4.4 `event`: for each hook you subscribed to

Host sends:

```json
{"type":"event","event":"<hook name>","payload":{...},"context":{...}}
```

You reply with **one** of:

```json
{"action":"allow"}
{"action":"block","reason":"why, shown to the model or user"}
{"action":"modify","payload":{...}}
```

A timeout, a crash or an unreadable reply all count as `allow`, so a broken module never blocks anything by accident. If several modules subscribe, they are asked in folder order and the first `block` wins.

What each hook gets and what `block` / `modify` mean:

| Hook | `payload` you receive | `block` does | `modify` payload |
|---|---|---|---|
| `before_tool_call` | `{"tool":"bash","args":"{\"command\":\"ls\"}"}` | Tool does not run; `reason` goes back to the model | `{"args": {…}}`: new arguments as a **JSON object** |
| `after_tool_result` | same, plus `"result":"…"` | Treated as `allow` | `{"result":"new text"}` |
| `before_turn` | `{"message":"user text"}` | Turn ends; `reason` is shown in the chat; nothing is saved | `{"message":"new text"}`: what the model reads this turn only; history keeps the original. `{"context":"…"}`: sent to the model as its own labelled block before the message, this turn only; the message is untouched. Prefer it for adding information; both may be given |
| `after_turn` | `{"message":"…","reply":"…"}` | (ignored) | (ignored). Reply `allow`. |
| `turn_cancelled` | `{"session_id":"…"}` | (ignored) | (ignored). Reply `allow`. |
| `commands` | `{}`: the person typed `/` | (ignored) | `{"commands":[{"name","description"}]}`; act on `/name …` in `before_turn` |
| `turn_ended` | `{"message":"…","reply":"…","status":"ok"\|"failed"\|"cancelled","error":null,"calls":[{"name","args","result"}]}`: every turn, however it ended | (ignored) | (ignored). Reply `allow`. |

Gotchas:

- In `before_tool_call`, `args` arrives as a **string** holding JSON (exactly what the model produced). Parse it: `json.loads(payload["args"])` in Python, `JSON.parse(payload.args)` in JS. The modified `args` you send back must be a JSON **object**, not a string.
- `after_turn` fires only for a turn that finished cleanly and was saved, after the reply has already reached the page. A slow `after_turn` never delays anything.
- `turn_cancelled` fires once when a running turn is cancelled or its chat is deleted while a turn runs. Repeated cancel requests do not repeat it. It is sent without blocking the cancel request.
- Tool names the model uses for built-ins are exactly `read`, `write`, `edit`, `bash`. A `bash` call's arguments contain `command`.
- A call to a deferred tool arrives in hooks under the **inner** tool name and args, not as `use_tool` (section 5.6).

### 4.5 `context`: which chat is calling

Every `tool` and `event` message has a `context` object. `init` and `rpc` messages do not (an `rpc` comes from a page, not a chat).

```json
{"session_id":"…","workspace":"/abs/path or null","model":"…","provider":"provider id","parent":"id of the chat that started this one, or null"}
```

Deferred tools run through `use_tool` and every hook event carry it too. Read it with `message.get("context")`; do not assume it exists on `init` or `rpc`. Every module process also has the environment variable `ZRO_API_URL` (section 5.9).

## 5. Recipes

### 5.1 A tool (Python)

`~/.zroagent/modules/dice/module.py`:

```python
import json, random, sys

TOOL = {
    "name": "roll",
    "description": "Roll an n-sided die and return the number.",
    "parameters": {
        "type": "object",
        "properties": {"sides": {"type": "integer", "minimum": 2}},
        "required": ["sides"],
    },
}

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "dice", "tools": [TOOL]}
    elif message["type"] == "tool":
        sides = message["args"].get("sides")
        if not isinstance(sides, int) or sides < 2:
            reply = {"error": "sides must be an integer of at least 2"}
        else:
            reply = {"result": str(random.randint(1, sides))}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
```

### 5.2 A guard (Node)

`~/.zroagent/modules/no-force-push/module.js`. Blocks `git push --force`:

```js
const readline = require("readline").createInterface({ input: process.stdin });
const say = (reply) => process.stdout.write(JSON.stringify(reply) + "\n");

readline.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.type === "init") {
    return say({ name: "no-force-push", hooks: ["before_tool_call"] });
  }
  if (message.event === "before_tool_call" && message.payload.tool === "bash") {
    const { command = "" } = JSON.parse(message.payload.args || "{}");
    if (/git\s+push\b.*--force/.test(command)) {
      return say({ action: "block", reason: "force-push is not allowed here" });
    }
  }
  say({ action: "allow" });
});
```

### 5.3 Rewrite or refuse the user's message (Python)

```python
# in the event branch, for hooks: ["before_turn"]
text = message["payload"]["message"]
if "password" in text.lower():
    reply = {"action": "block", "reason": "Do not paste passwords into the chat."}
else:
    reply = {"action": "modify", "payload": {"message": text + "\n\n(Answer briefly.)"}}
```

### 5.4 Replace a `basic` tool

To change `read`, `write`, `edit` or `bash`, usually edit its Lua file in `~/.zroagent/modules/basic/` (`modules.md` §12). A module of your own can also declare a tool with the same name, with the same parameters; it then replaces the `basic` one everywhere. A deferred tool never replaces one. You take over its safety (workspace confinement, size caps, timeouts).

### 5.5 Do something after every reply (Python)

```python
# hooks: ["after_turn"]; always answer allow
with open("/tmp/turns.log", "a") as log:
    log.write(json.dumps(message["payload"]) + "\n")
reply = {"action": "allow"}
```

### 5.6 Defer a large tool set (Python)

Mark a tool `"deferred": true` and the model does not see it in its prompt. When any deferred tool exists, zrocore gives the model two extra tools:

- `tool_search(query)`: returns up to 10 deferred tools whose name or description contain **every** word of `query`, as a JSON array of `{name, description, parameters}`. An empty query lists up to 10.
- `use_tool(name, args)`: runs one deferred tool by its exact `name` with an `args` object. An unknown name is a tool error that tells the model to use `tool_search`.

Use it when you have many tools. The bundled `mcp` module is the real-world example: it registers every tool of every MCP server as a deferred tool named `<server>.<tool>`, with a page and `rpc` (section 5.8). A deferred tool is still an ordinary `tool` message to you.

```python
import json, sys

TOOLS = [
    {"name": "issue_get", "deferred": True,
     "description": "Fetch one issue by number.",
     "parameters": {"type": "object",
                    "properties": {"number": {"type": "integer"}},
                    "required": ["number"]}},
    {"name": "issue_list", "deferred": True,
     "description": "List open issues.",
     "parameters": {"type": "object", "properties": {}}},
]

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "issues", "tools": TOOLS}
    elif message["type"] == "tool":
        args = message["args"]
        if message["name"] == "issue_get" and isinstance(args.get("number"), int):
            reply = {"result": "issue %d: example" % args["number"]}
        elif message["name"] == "issue_list":
            reply = {"result": "1, 2, 3"}
        else:
            reply = {"error": "bad tool or arguments"}  # you validate; the host does not
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
```

What the model does: `tool_search {"query":"issue"}` returns both tools with their schemas, then `use_tool {"name":"issue_get","args":{"number":2}}` runs one.

Rules:

1. **Validate `args` yourself.** The host does not check them against `parameters`.
2. Hooks and the chat transcript see the **inner** call: for `use_tool`, `before_tool_call` / `after_tool_result` carry `payload.tool == "issue_get"` and its args, so a guard sees the real tool. `block` stops it; `modify` with `{"args": {...}}` changes the inner args.
3. Only non-deferred tools can replace a built-in; deferred tools are reachable only through `use_tool`.

### 5.7 Add a page (any language)

A page is a static file the chat sidebar links to. Declare it in `init` and put the file in `web/` inside the module folder.

To match the app's look (colours, fonts, light and dark), add `<link rel="stylesheet" href="/assets/styles/theme.css">` and `<script src="/assets/lib/theme.js"></script>` to the page's `<head>`. Add `<link rel="stylesheet" href="/assets/styles/module.css">` after it for the base look (layout, buttons, fields, `.card`, `.row`, `.stack`, `.notice`, `.badge`), so a page styles only what is its own. Size things with the scale: `--space-0`…`--space-4`, `--text-xs`…`--text-2xl`, `--radius-s|m|l|pill`, `--pad-control|small|card`. Colour with: `--bg`, `--bg-raised`, `--bg-input`, `--line`, `--text`, `--text-dim`, `--accent`, `--ok`, `--bad` and the fonts `--font-ui`, `--font-mono`, `--font-voice`. The theme follows the system unless the user picked one with the Theme button in the sidebar.

```
~/.zroagent/modules/module-list/
  module.py
  web/index.html
```

`module.py`:

```python
import json, sys

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "module-list", "pages": [{"title": "Modules", "path": "index.html"}]}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
```

`web/index.html`:

```html
<!doctype html>
<meta charset="utf-8">
<ul id="list"></ul>
<script>
  fetch("/api/modules")
    .then((r) => r.json())
    .then((data) => {
      const list = document.getElementById("list");
      for (const module of data.modules) {
        const item = document.createElement("li");
        item.textContent = module.name;
        list.append(item);
      }
    });
</script>
```

Rules:

1. Files are served read-only at `/modules/<module-name>/<path>`. `<module-name>` is the `name` you return from `init`. If it has anything other than letters, digits, `.`, `-`, `_`, the pages are **not served** and a warning is logged.
2. Paths resolve inside `web/` only. `..` and symlinks out of it are refused; unknown files are `404`. Responses are `no-cache`, so a refresh shows edits.
3. The sidebar lists every module page above the "new chat" button. Clicking one replaces the transcript with an iframe on `/modules/<module>/<path>`; picking a chat or "new chat" returns to the transcript.
4. Use relative URLs for your own assets (`app.js`, not `/app.js`) and `/api/...` for the app's API.
5. **Security:** the page runs in the app's own origin with the same access as the app. It can call the whole API, including starting turns that run shell commands. Treat a module with pages as fully trusted code; install only modules you trust.
6. `GET /api/modules` returns `{modules, tools}`; each entry of `modules` has `name` and `pages` (`{title, path, url}`).

### 5.8 Let a page save a setting (`rpc`)

A page cannot write files. It asks its module through `rpc`; the module owns the state. The bundled `mcp` module does exactly this to edit its `servers.json`: the page loads and saves the server list with `rpc`, the module validates and writes the file.

`module.py` (working directory is the module folder; the page is declared in `init` as in 5.7):

```python
import json, sys

FILE = "settings.json"

def load():
    try:
        with open(FILE) as f:
            return json.load(f)
    except FileNotFoundError:
        return {"greeting": "hello"}

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "settings-demo", "pages": [{"title": "Settings", "path": "index.html"}]}
    elif message["type"] == "rpc":
        payload = message["payload"]
        if payload.get("action") == "load":
            reply = {"result": load()}
        elif payload.get("action") == "save" and isinstance(payload.get("greeting"), str):
            with open(FILE, "w") as f:
                json.dump({"greeting": payload["greeting"]}, f)
            reply = {"result": {"saved": True}}
        else:
            reply = {"error": "unknown action or bad greeting"}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
```

`web/index.html`:

```html
<!doctype html>
<meta charset="utf-8">
<input id="greeting"> <button id="save">Save</button> <span id="note"></span>
<script>
  const call = async (payload) => {
    const response = await fetch("/api/modules/settings-demo/rpc", {
      method: "POST",
      headers: {"Content-Type": "application/json"},
      body: JSON.stringify(payload),
    });
    if (!response.ok) throw new Error(await response.text());
    return response.json();
  };
  const note = document.getElementById("note");
  call({action: "load"}).then((s) => (document.getElementById("greeting").value = s.greeting));
  document.getElementById("save").onclick = () =>
    call({action: "save", greeting: document.getElementById("greeting").value})
      .then(() => (note.textContent = "Saved"))
      .catch((e) => (note.textContent = e.message));
</script>
```

Rules:

1. The URL uses the module `name` from `init`: `/api/modules/<name>/rpc`, method `POST`, JSON body. The body is passed to you as `payload` untouched.
2. Reply `{"result": ...}` or `{"error": "..."}`, never both and never neither. `result` must not be `null`.
3. **Validate the payload.** Any page in the app can call any module's `rpc`.
4. Edits to files the model uses (tools, `servers.json`-style config) are only seen by the model after **Settings → Modules → Reload**. Say so on the page if it matters.
5. **Security:** pages and `rpc` have the same trust level as the module. The page runs in the app's origin, and `rpc` is guarded by the same same-origin check as the rest of the API.

### 5.9 Use the chat's context and the app's API (Python)

Read `context.workspace` and `context.session_id` in a tool, and call the app's own API through `ZRO_API_URL` (`http://127.0.0.1:<port>`).

```python
import json, os, sys, urllib.request

TOOL = {"name": "where_am_i", "description": "Say which chat and folder this call runs in, and how many messages the chat has.",
        "parameters": {"type": "object", "properties": {}}}

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "where-am-i", "tools": [TOOL], "hooks": ["turn_cancelled"]}
    elif message["type"] == "tool":
        context = message.get("context") or {}
        url = "%s/api/messages?session_id=%s" % (os.environ["ZRO_API_URL"], context.get("session_id", ""))
        try:
            with urllib.request.urlopen(url, timeout=5) as response:
                count = len(json.load(response)["messages"])
        except Exception as error:
            reply = {"error": "API call failed: %s" % error}
        else:
            reply = {"result": "chat %s, folder %s, %d messages" % (context.get("session_id"), context.get("workspace"), count)}
    elif message["type"] == "event" and message["event"] == "turn_cancelled":
        print("cancelled: " + message["payload"]["session_id"], file=sys.stderr)  # stderr, never stdout
        reply = {"action": "allow"}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
```

Rules:

1. `workspace` is `null` for a chat without a folder. Handle it.
2. `ZRO_API_URL` is set for every module process. A plain HTTP client works: it sends no `Origin` header and a local `Host`. Do not send a foreign `Origin` or `Host`, or the app answers 403.
3. The API is the same one a module page uses, so the trust level is the same: it can start turns that run shell commands. Call only what you need.
4. A tool call is limited by the module's timeout and one call runs at a time: keep API calls short. Do not make a chat's tool wait for a turn in another chat unless you declare a long `"timeout"`.
5. Start a chat with `POST $ZRO_API_URL/api/session`, JSON body, all fields optional:
   - `instructions`: replaces the agent's instructions for that chat only (1 to 20,000 characters, else 400).
   - `tools`: `{"allow":[names]}` or `{"deny":[names]}`, exactly one key. Covers built-ins, module tools, `tool_search` / `use_tool` and which deferred tools can be found.
   - `hidden`: `true` leaves the chat out of `GET /api/sessions` unless `?all=1`.
   - `parent`: an existing session id (else 400); the new chat sees it as `context.parent`. Use `context.session_id` of the calling chat.
   The answer is `{"session_id":"…"}`. These settings are stored with the chat and survive restarts.
6. `GET /api/sessions?parent=<id>` lists the chats started by one chat (hidden or not). Hidden chats can still be used by id: `GET /api/messages?session_id=…`, `POST /api/chat`, `DELETE /api/sessions/<id>`. Deleting a parent deletes nothing else.
7. To follow a child's turn: `PATCH /api/sessions/<id>` with `{"workspace": "/abs/folder"}` sets its folder, `POST /api/chat` with `{"session_id","message"}` starts a turn, `GET /api/chat/stream?session_id=…&from=<n>` streams its events (SSE; 204 when no turn runs; the `done` event ends it), and `POST /api/chat/cancel?session_id=…` stops it. Subscribe to `turn_cancelled` (section 4.4) to stop children when the user stops the parent. The bundled `subagent` module (`modules/subagent/`, `modules.md` §8) is a complete example of all this.

## 6. Test it before installing

Feed lines in by hand. You should get exactly one JSON line back per input line:

```bash
printf '%s\n' '{"type":"init"}' \
  '{"type":"tool","name":"roll","args":{"sides":6}}' \
  | python3 module.py
```

For `rpc`, pipe an `rpc` line the same way: `'{"type":"rpc","payload":{"action":"load"}}'` must print one line with `result` or `error`.

For a hook module:

```bash
printf '%s\n' '{"type":"init"}' \
  '{"type":"event","event":"before_tool_call","payload":{"tool":"bash","args":"{\"command\":\"git push --force\"}"}}' \
  | node module.js
```

Then install it and check:

1. Copy the folder to `~/.zroagent/modules/`.
2. **Settings → Modules → Reload.** The module appears with its tools and hooks. If it doesn't, read `~/.zroagent/daemon.log`; skipped modules are logged with the reason.
3. Ask the model to use the tool, or trigger the hook, and watch the chat.

## 7. Checklist before you say it works

- [ ] The folder contains `module.lua`, `module.py`, `module.js`, `module.ts` or an executable `module`.
- [ ] A Lua module appears after Reload and its tool answers; the points below about stdout and replies are for process modules.
- [ ] Piping `{"type":"init"}` prints exactly one valid JSON line and exits only when stdin closes.
- [ ] Every code path prints exactly one line, flushed.
- [ ] Nothing but JSON replies is written to stdout; logs go to stderr.
- [ ] Every tool has a clear `description` and, if it takes arguments, a `parameters` schema.
- [ ] A bad input returns `{"error": …}` or `{"action":"allow"}`, never a stack trace or silence.
- [ ] Hooks subscribed in `init` (including `turn_cancelled`) are all handled; unknown events and message types reply `allow`.
- [ ] If the page calls `rpc`, every action replies `result` or `error`, and the payload is validated.
- [ ] Anything slow (network) finishes in well under 10 seconds, or the module declares `"timeout"` in `init` (max 300) and has its own shorter deadline inside it. Startup work in `init` must finish within 30 seconds.
- [ ] It appears under Settings → Modules after Reload.
- [ ] Code that reads `context` copes with it being absent (`init`, `rpc`) and with `workspace` being `null`.
- [ ] If tools are deferred, each one validates its own `args`; if pages are declared, the module `name` is URL-safe and `web/<path>` exists.

## 8. Limits to respect

- Process modules are **not sandboxed** (Lua ones are, except through `zro.exec`). They run with your user's permissions, so write them as carefully as any program you would run yourself, and only install modules you trust.
- A module that dies stays dead until the next Reload; calls to it return a tool error.
- There is no built-in per-module settings UI. Read configuration from environment variables or a file inside your module folder (the working directory); to edit it from a page, use `rpc` (section 5.8).
- One process per process module, started once. Keep state in memory if you need it, but don't rely on it surviving a Reload.
