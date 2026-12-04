<div align="center">

<img src="src/web/page/icons/zro.svg" width="112" alt="zro" />

# zro

**An AI agent with nothing to spare.**<br/>
One chat, one database file, no tools of its own. Everything is a module.

<sub>self-hosted · one binary · any OpenAI-compatible model · data stays in `~/.zroagent/`</sub>

</div>

<br/>

```text
 you ──▶ browser chat ──▶ zro ──▶ your model
                           │
              ┌────────────┼────────────┐
              ▼            ▼            ▼
        read · write    bash        modules
        · edit        (120 s cap)   (any language)
              └────────────┬────────────┘
                           ▼
                  one folder, per chat
```

## Try it

```bash
cargo run --release
```

Open <http://127.0.0.1:20099>, then:

1. **Settings → Providers**: endpoint, key, model.
2. **Settings → Workspace**: add a folder.
3. Chat. Set `PORT` to move off 20099, and pick **hide** in the terminal menu to keep it running in the background.

## What you get

| | |
|---|---|
| **A fence, not a promise** | Each chat works in one folder and cannot leave it. Paths are canonicalised, so `..` and symlink escapes are refused. |
| **Chats that outlive the tab** | The reply runs on the server. Refresh, open a second tab, drop the connection: you rejoin the same stream. |
| **Your model, your rules** | OpenAI, Ollama, llama.cpp, Azure, a router, or a ChatGPT / Copilot sign-in. |
| **Small on purpose** | The core ships no tools. The file and shell tools are a Lua module you can read and change. |

## Extend it in twenty lines

A module is a folder with one script that speaks JSON lines. This one adds a tool:

```python
# ~/.zroagent/modules/hello/module.py
import json, sys

for line in sys.stdin:
    msg = json.loads(line)
    if msg["type"] == "init":
        reply = {"name": "hello", "tools": [{"name": "greet", "description": "Say hello to someone."}]}
    else:
        reply = {"result": f"Hello, {msg['args'].get('name', 'world')}!"}
    print(json.dumps(reply), flush=True)
```

**Settings → Modules → Reload**, and the model can call `greet`.

A module can also:

- **add tools**, or **replace** a `basic` one by giving a tool the same name
- **guard** every call: block `bash`, rewrite arguments, redact results
- **shape the prompt**: rewrite a message, or append to or replace the agent's instructions
- **serve pages** in the sidebar, and **run tools** in a chat through the app's own API

[**Building modules**](public/docs/building-modules.md) has copy-paste examples for each.

## Bundled

All of them build with `cargo build` and install themselves on start. They are ordinary modules, so the core never links their code.

- **Basic** (`modules/basic`): `read`, `bash`, `edit` and `write`, written in Lua and run by zro itself, so nothing needs installing. Edit a file in `~/.zroagent/modules/basic/` and the next call uses it; your edits survive upgrades, and **Settings → Modules** restores the shipped copy.
- **Skills** (`modules/skills`): written how-tos. Put a `SKILL.md` in `~/.zroagent/skills/<name>/`, or `.zro/skills/<name>/` in a project. The agent loads one when a task calls for it, or you type `/<name>`. `/compact` in the same menu shrinks the chat.
- **MCP** (`modules/mcp`): connect MCP servers, local commands or remote URLs with OAuth sign-in. Their tools show up to the model as deferred tools, found on demand.
- **Subagents** (`modules/subagent`): `subagent_start`, `subagent_result`, `subagent_cancel`, `subagent_list`. Each subagent is a hidden child chat that works in parallel, with depth and parallelism limits and optional personas.
- **Memory** (`modules/memory`): facts that last across chats, kept per folder in `.zro/memory.jsonl`. It adds the matching ones to each turn and learns new ones after it (its page lists, edits and forgets them), which costs **one extra model call per turn**; `{"capture": false}` in `~/.zroagent/modules/memory/config.json` turns learning off.
- **Improve** (`modules/improve`): logs how turns went and, when you ask on its page, proposes standing rules for a folder. It can also propose a change to a Lua tool, shown as a diff. Only what you approve takes effect.

> An MCP server or a subagent runs with your permissions. Add only what you trust.

## Safe to leave running

The agent runs shell commands, so zro answers only requests from this machine (or your Tailscale name) and refuses other websites. It has no login of its own.

> Don't expose the port to a network you don't trust. `./tailscale.sh` shares it over your tailnet only.

## Docs

| | |
|---|---|
| [Architecture](public/docs/architecture.md) | how the pieces fit, with diagrams |
| [Core requirements](public/docs/core.md) | what the core promises |
| [Module protocol](public/docs/modules.md) | the exact module contract |
| [Building modules](public/docs/building-modules.md) | write a module, step by step |
