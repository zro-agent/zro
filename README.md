# zrocore

A small, self-hosted AI agent you chat with in the browser. It reads, writes and edits files and runs shell commands in a folder you choose. Everything else is a plugin.

**Bare minimum by design.** The core is four tools, one chat UI and one database file. Anything more is an extension you add, in any language, in about twenty lines.

## Why

- **One folder, per chat.** Pick a workspace for each chat. The agent can't leave it.
- **Any OpenAI-compatible model.** Point it at OpenAI, a local server, or a router.
- **Chats survive everything.** Refresh the page, open a second tab, drop the connection: the reply keeps running on the server and you rejoin it.
- **Extend it without touching the core.** A plugin is a folder with one script that speaks JSON lines. Add tools, block dangerous commands, rewrite prompts, log what happened.
- **Yours.** One binary, data in `~/.zrocore/`, nothing leaves your machine except calls to your model.

## Run it

```bash
cargo build --release
./target/release/zrocore
```

Open `http://127.0.0.1:20099`, go to **Settings → Providers**, enter your endpoint, key and model, add a folder under **Workspace**, and start chatting. Choose **hide** in the terminal menu to keep it running in the background.

Set `PORT` to use a different port.

## Extend it

Drop a folder into `~/.zrocore/extensions/` (or `./.zrocore/extensions/` for one project), then **Settings → Plugins → Reload**.

```
my-plugin/
  plugin.py        # or plugin.js, plugin.ts, or an executable named plugin
```

See [`examples/`](examples) for a tool and a guard, and [**Building extensions**](docs/building-extensions.md) for the full guide.

**Bundled: MCP.** `cargo build` also makes `zro-mcp`, an MCP client plugin that zrocore installs on start. It runs no servers until you add some (sidebar entry **MCP**); their tools appear to the model as deferred tools. An MCP server is a program that runs with your permissions, so add only ones you trust.

## Safety

The agent runs shell commands, so the server only answers requests from this machine (or your Tailscale name) and refuses other websites. It has no login of its own. Don't expose the port to a network you don't trust; `./tailscale.sh` shares it over your tailnet only.

## Docs

- [Building extensions](docs/building-extensions.md): write a plugin, step by step
- [Extension protocol](docs/extensions.md): the exact contract
- [Architecture](docs/architecture.md): how the pieces fit
- [Core requirements](docs/core.md): what the core promises
