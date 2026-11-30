# zrocore

<img src="src/web/page/icons/zro.svg" width="96" alt="zro icon" />

A small, self-hosted AI agent you chat with in the browser. It reads, writes and edits files and runs shell commands in a folder you choose. Everything else is a plugin.

**Bare minimum by design.** The core is four tools, one chat UI and one database file. Anything more is an extension you add, in any language, in about twenty lines.

## Why

- **One folder, per chat.** Pick a workspace for each chat. The agent can't leave it.
- **Any OpenAI-compatible model.** Point it at OpenAI, a local server, or a router.
- **Chats survive everything.** Refresh the page, open a second tab, drop the connection: the reply keeps running on the server and you rejoin it.
- **Extend it without touching the core.** A plugin is a folder with one script that speaks JSON lines. Add tools, block dangerous commands, rewrite prompts, log what happened.
- **Yours.** One binary, data in `~/.zroagent/`, nothing leaves your machine except calls to your model.

## Run it

```bash
cargo run --release
```

Open `http://127.0.0.1:20099`, go to **Settings → Providers**, enter your endpoint, key and model, add a folder under **Workspace**, and start chatting. Choose **hide** in the terminal menu to keep it running in the background.

Set `PORT` to use a different port.

## Extend it

Drop a folder into `~/.zroagent/extensions/` (or `./.zroagent/extensions/` for one project), then **Settings → Plugins → Reload**.

```
my-plugin/
  plugin.py        # or plugin.js, plugin.ts, or an executable named plugin
```

[**Building extensions**](public/docs/building-extensions.md) has complete, copy-paste examples: a tool, a guard, pages and more.

**Bundled: MCP.** `cargo build` (or `cargo run`) also compiles `modules/mcp`, an MCP client plugin crate whose program is embedded in zrocore and installed on start. It runs no servers until you add some, local commands or remote URLs with OAuth sign-in (sidebar entry **MCP**); their tools appear to the model as deferred tools. An MCP server is a program that runs with your permissions, so add only ones you trust.

**Bundled: Subagents.** `modules/subagent` is built and installed the same way. It gives the agent `subagent_start`, `subagent_result`, `subagent_cancel` and `subagent_list`: each subagent is a hidden child chat that works in parallel, with limits for depth and parallel runs and optional personas (sidebar entry **Subagents**). A subagent runs tools with your permissions, like the main agent.

## Safety

The agent runs shell commands, so the server only answers requests from this machine (or your Tailscale name) and refuses other websites. It has no login of its own. Don't expose the port to a network you don't trust; `./tailscale.sh` shares it over your tailnet only.

## Docs

- [Building extensions](public/docs/building-extensions.md): write a plugin, step by step
- [Extension protocol](public/docs/extensions.md): the exact contract
- [Architecture](public/docs/architecture.md): how the pieces fit
- [Core requirements](public/docs/core.md): what the core promises
