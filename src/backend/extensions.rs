//! The plugin door: one long-lived child process per extension folder, spoken to
//! with three JSONL messages over stdin/stdout.
//!
//! A plugin may answer three things, and nothing else:
//!   {"type":"init"}                                     -> name, tools, hooks, pages
//!   {"type":"event","event":"before_tool_call",...}      -> allow | block | modify
//!   {"type":"tool","name":"...","args":{...}}           -> result | error
//!   {"type":"rpc","payload":{...}}                      -> result | error   (from the plugin's own page)
//!
//! Everything a plugin can do to the harness goes through this file. A broken
//! plugin is logged and ignored, never fatal: it cannot take the server down.

use crate::backend::agent::{ExtensionHook, HookDecision, HookEvent, ToolFilter};
use anyhow::{Context, Result, anyhow, bail};
use rig_agent::tool::{DynamicTool, ToolErrorKind, ToolExecutionError, ToolOutput};
use rig_core::completion::message::ToolName;
use rig_core::wasm_compat::WasmBoxedFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Longest an event or a default tool call may take. A silent plugin is a hung turn.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Starting up may mean launching other programs, so `init` gets longer.
const INIT_TIMEOUT: Duration = Duration::from_secs(30);
/// The most a plugin may ask for per tool call with `timeout` in its `init` reply.
const MAX_TOOL_SECONDS: u64 = 300;

/// The two tools that stand in for deferred ones; the agent recognises them by name.
pub const TOOL_SEARCH: &str = "tool_search";
pub const USE_TOOL: &str = "use_tool";
const SEARCH_LIMIT: usize = 10;
/// What the model reads about the two stand-in tools; the settings page shows the same text.
pub const TOOL_SEARCH_ABOUT: &str = "Find more tools by keyword. Returns each match's name, description and argument schema; run one with use_tool.";
pub const USE_TOOL_ABOUT: &str = "Run a tool found with tool_search. Pass its exact name and arguments that match its schema.";

/// What a plugin is told about the chat a call belongs to: sent as `context` with every
/// `tool` and `event` message.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionContext {
    pub session_id: String,
    pub workspace: Option<String>,
    pub model: String,
    pub provider: String,
    /// The chat that started this one, for chats made by a plugin on a caller's behalf.
    pub parent: Option<String>,
}

/// A tool a plugin declared in its `init` reply.
#[derive(Debug, Clone, Deserialize)]
pub struct PluginTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema the model must follow; omitted means free-form arguments.
    #[serde(default)]
    pub parameters: Option<Value>,
    /// Not shown to the model up front: it finds the tool with `tool_search` and runs it
    /// with `use_tool`. For plugins with many tools, so they do not fill the prompt.
    #[serde(default)]
    pub deferred: bool,
}

/// A page a plugin serves from its `web/` folder, linked from the chat sidebar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginPage {
    pub title: String,
    /// File inside the plugin's `web/` folder.
    pub path: String,
}

#[derive(Debug, Default, Deserialize)]
struct InitReply {
    #[serde(default)]
    name: String,
    #[serde(default)]
    tools: Vec<PluginTool>,
    #[serde(default)]
    hooks: Vec<String>,
    #[serde(default)]
    pages: Vec<PluginPage>,
    /// Seconds a tool call or `rpc` may take; the default is 10.
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    instructions: Option<PluginInstructions>,
}

/// Text a plugin adds to the agent's instructions, or puts in their place.
#[derive(Debug, Clone, Deserialize)]
struct PluginInstructions {
    #[serde(default)]
    mode: InstructionsMode,
    text: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InstructionsMode {
    #[default]
    Append,
    Replace,
}

#[derive(Deserialize)]
struct ToolReply {
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct RpcReply {
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct EventReply {
    action: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    payload: Option<Value>,
}

/// A child process, plus the line reader only this module touches.
struct Process {
    /// Held so the child is killed when the plugin goes away.
    _child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    /// Messages sent whose reply has not been read yet. More than one only after a timeout.
    owed: usize,
}

impl Process {
    async fn call(&mut self, message: &Value, limit: Duration) -> Result<String> {
        let mut line = message.to_string();
        line.push('\n');
        let io = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.flush().await?;
            self.owed += 1;
            loop {
                // The plugin answered `init` and then died; do not respawn mid-turn.
                let Some(reply) = self.stdout.next_line().await? else {
                    bail!("plugin closed its output");
                };
                self.owed -= 1;
                // Late answers to calls that timed out come first and are dropped.
                if self.owed == 0 {
                    return Ok(reply);
                }
            }
        };
        tokio::time::timeout(limit, io)
            .await
            .map_err(|_| anyhow!("plugin did not answer within {limit:?}"))?
    }
}

/// One folder's worth of plugin: its process, its tools, the hooks it wants.
pub struct Extension {
    name: String,
    dir: PathBuf,
    tools: Vec<PluginTool>,
    hooks: Vec<String>,
    pages: Vec<PluginPage>,
    instructions: Option<PluginInstructions>,
    /// How long a tool call or `rpc` may take.
    call_timeout: Duration,
    /// Callers queue here: one message is in flight at a time.
    process: Arc<tokio::sync::Mutex<Process>>,
}

impl Extension {
    /// Starts the process and completes the `init` handshake, or explains why not.
    pub(crate) async fn start(dir: PathBuf) -> Result<Self> {
        let (mut command, program) = launcher(&dir)?;
        command
            .current_dir(&dir)
            // Where a plugin can reach the app's own API (start chats, read messages).
            .env("ZRO_API_URL", format!("http://127.0.0.1:{}", crate::backend::config::port()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A plugin's chatter must never reach the model as tool output.
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {program} in {}", dir.display()))?;
        let stdin = child.stdin.take().context("no stdin")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let mut process = Process {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            owed: 0,
        };

        let reply = process.call(&json!({"type": "init"}), INIT_TIMEOUT).await?;
        let init: InitReply = serde_json::from_str(&reply)
            .with_context(|| format!("init reply is not valid: {}", truncate(&reply)))?;
        let name = if init.name.is_empty() {
            folder_name(&dir)
        } else {
            init.name
        };
        // Pages live at /ext/<name>/, so a name that is not URL-safe cannot serve any.
        let url_safe = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        let pages = if url_safe || init.pages.is_empty() {
            init.pages
        } else {
            tracing::warn!(plugin = %name, "Plugin name is not URL-safe (letters, digits, . _ -); its pages are not served");
            Vec::new()
        };
        tracing::info!(plugin = %name, tools = init.tools.len(), "Plugin ready");
        Ok(Self {
            name,
            dir,
            tools: init.tools,
            hooks: init.hooks,
            pages,
            instructions: init.instructions.filter(|instructions| !instructions.text.trim().is_empty()),
            call_timeout: init.timeout.map_or(CALL_TIMEOUT, |seconds| Duration::from_secs(seconds.clamp(1, MAX_TOOL_SECONDS))),
            process: Arc::new(tokio::sync::Mutex::new(process)),
        })
    }

    /// One message and its reply. Callers wait their turn, for as long as a tool call may
    /// take. The exchange runs as its own task, so a caller that gives up (a cancelled turn)
    /// leaves the reply to be read and the process usable.
    async fn exchange(&self, message: Value, limit: Duration) -> Result<String> {
        let mut process = tokio::time::timeout(self.call_timeout, self.process.clone().lock_owned())
            .await
            .map_err(|_| anyhow!("plugin is busy"))?;
        tokio::spawn(async move { process.call(&message, limit).await }).await?
    }

    /// Runs one of this plugin's tools.
    async fn call_tool(&self, name: &str, args: Value, context: Option<&Value>) -> Result<String> {
        let message = with_context(json!({"type": "tool", "name": name, "args": args}), context);
        let reply = self.exchange(message, self.call_timeout).await?;
        let answer: ToolReply = serde_json::from_str(&reply)
            .with_context(|| format!("tool reply is not valid: {}", truncate(&reply)))?;
        match (answer.result, answer.error) {
            (_, Some(error)) => bail!("{error}"),
            (Some(result), None) => Ok(result),
            (None, None) => bail!("tool reply had neither result nor error"),
        }
    }

    /// Passes a request from the plugin's own web page to the plugin and returns its answer.
    async fn rpc(&self, payload: Value) -> Result<Value> {
        let reply = self.exchange(json!({"type": "rpc", "payload": payload}), self.call_timeout).await?;
        let answer: RpcReply = serde_json::from_str(&reply)
            .with_context(|| format!("rpc reply is not valid: {}", truncate(&reply)))?;
        match (answer.result, answer.error) {
            (_, Some(error)) => bail!("{error}"),
            (Some(result), None) => Ok(result),
            (None, None) => bail!("the plugin does not answer rpc requests"),
        }
    }

    fn wants(&self, hook: &str) -> bool {
        self.hooks.iter().any(|wanted| wanted == hook)
    }

    /// Asks this plugin about one hook event.
    async fn event(&self, event: &str, payload: Value, context: Option<&Value>) -> Result<EventReply> {
        let message = with_context(json!({"type": "event", "event": event, "payload": payload}), context);
        let reply = self.exchange(message, CALL_TIMEOUT).await?;
        serde_json::from_str(&reply)
            .with_context(|| format!("event reply is not valid: {}", truncate(&reply)))
    }
}

/// Adds the chat's `context` to a message, when the call belongs to a chat.
fn with_context(mut message: Value, context: Option<&Value>) -> Value {
    if let Some(context) = context {
        message["context"] = context.clone();
    }
    message
}

/// How a plugin folder is started, and the program name for messages.
fn launcher(dir: &Path) -> Result<(Command, String)> {
    // A bare `node` cannot run TypeScript, so only plain JS falls back that far.
    let bun = which("bun");
    let candidates: [(&str, &str, Vec<&str>); 3] = [
        ("plugin.py", "python3", vec!["plugin.py"]),
        ("plugin.ts", "bun", vec!["run", "plugin.ts"]),
        ("plugin.js", if bun { "bun" } else { "node" }, vec!["run", "plugin.js"]),
    ];
    for (file, program, argv) in candidates {
        if !dir.join(file).is_file() {
            continue;
        }
        if file == "plugin.ts" && !bun {
            bail!("plugin.ts needs bun");
        }
        let argv = if program == "node" {
            vec!["plugin.js"]
        } else {
            argv
        };
        let mut command = Command::new(program);
        command.args(argv);
        return Ok((command, program.to_string()));
    }
    let binary = dir.join("plugin");
    if binary.is_file() {
        let mut command = Command::new(&binary);
        command.current_dir(dir);
        return Ok((command, "./plugin".to_string()));
    }
    bail!("no plugin.py, plugin.ts, plugin.js or plugin found")
}

fn which(program: &str) -> bool {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {program}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "plugin".to_string())
}

fn truncate(reply: &str) -> String {
    reply.chars().take(200).collect()
}

/// Every plugin folder, project first so a local plugin wins a name clash.
fn extension_dirs() -> Vec<PathBuf> {
    let home = crate::backend::config::AppConfig::data_dir().join("extensions");
    let project = PathBuf::from(".zroagent/extensions");
    vec![project, home]
}

/// Starts every plugin it can. A folder that fails is logged and skipped.
pub async fn load_all() -> Vec<Arc<Extension>> {
    let mut loaded: Vec<Arc<Extension>> = Vec::new();
    for root in extension_dirs() {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            if loaded
                .iter()
                .any(|plugin| plugin.dir == dir || plugin.dir.file_name() == dir.file_name())
            {
                continue;
            }
            match Extension::start(dir.clone()).await {
                Ok(plugin) => loaded.push(Arc::new(plugin)),
                // A folder with no plugin file is not an error worth shouting about.
                Err(error) => tracing::warn!(folder = %dir.display(), %error, "Plugin skipped"),
            }
        }
    }
    loaded
}

/// The plugins backing one running agent, holding the tools the model may call
/// and the hook that sees every call before and after it runs.
#[derive(Clone)]
pub struct Extensions {
    plugins: Arc<Vec<Arc<Extension>>>,
    /// The chat these extensions were made for (`for_session`); sent with every call.
    context: Option<Arc<Value>>,
    /// That chat's own allow/deny list of tools.
    filter: Option<Arc<ToolFilter>>,
}

impl Extensions {
    /// No plugins at all: the built-in four tools and nothing else.
    #[must_use]
    pub fn none() -> Self {
        Self::new(Vec::new())
    }

    #[must_use]
    pub fn new(plugins: Vec<Arc<Extension>>) -> Self {
        Self {
            plugins: Arc::new(plugins),
            context: None,
            filter: None,
        }
    }

    /// The same plugins, for one chat: its tools and hooks tell plugins which chat calls them,
    /// and the chat's own tool list (if any) decides which deferred tools it can find.
    #[must_use]
    pub fn for_session(&self, context: &SessionContext, filter: Option<ToolFilter>) -> Self {
        Self {
            context: Some(Arc::new(serde_json::to_value(context).unwrap_or_default())),
            filter: filter.map(Arc::new),
            ..self.clone()
        }
    }

    /// The agent's instructions with the plugins' text applied, in folder order. A `replace`
    /// swaps the default instructions (the first plugin to ask wins); a chat that has its own
    /// (`own`) keeps them. An `append` is added after whatever the chat runs with.
    pub fn instructions(&self, base: String, own: bool) -> String {
        let asked = || self.plugins.iter().filter_map(|plugin| plugin.instructions.as_ref());
        let replaced = asked().find(|asked| asked.mode == InstructionsMode::Replace).filter(|_| !own);
        let mut text = replaced.map_or(base, |asked| asked.text.clone());
        for asked in asked().filter(|asked| asked.mode == InstructionsMode::Append) {
            text = format!("{text}\n\n{}", asked.text);
        }
        text
    }

    /// The chat's allow/deny list, applied by `agent::tools` to everything the model is offered.
    pub fn tool_filter(&self) -> Option<&ToolFilter> {
        self.filter.as_deref()
    }

    /// Names of the loaded plugins, for logs and the settings page.
    pub fn names(&self) -> Vec<String> {
        self.plugins.iter().map(|plugin| plugin.name.clone()).collect()
    }

    /// One `DynamicTool` per tool a plugin declared and did not defer, bound to a live process.
    pub fn tools(&self) -> Vec<DynamicTool> {
        let declared = self.plugins.iter().flat_map(|plugin| plugin.tools.iter().map(move |tool| (plugin, tool)));
        declared
            .filter(|(_, tool)| !tool.deferred)
            .filter_map(|(plugin, tool)| plugin_tool(plugin, tool, self.context.clone()))
            .collect()
    }

    /// Every tool every plugin declared, with the plugin it came from.
    pub fn declared(&self) -> Vec<(String, PluginTool)> {
        let declared = self.plugins.iter().flat_map(|plugin| plugin.tools.iter().map(move |tool| (plugin, tool)));
        declared.map(|(plugin, tool)| (plugin.name.clone(), tool.clone())).collect()
    }

    fn deferred(&self) -> Vec<(&Arc<Extension>, &PluginTool)> {
        let declared = self.plugins.iter().flat_map(|plugin| plugin.tools.iter().map(move |tool| (plugin, tool)));
        declared
            .filter(|(_, tool)| tool.deferred && self.filter.as_ref().is_none_or(|filter| filter.permits(&tool.name)))
            .collect()
    }

    /// `tool_search` and `use_tool`, which stand in for the deferred tools. Empty when no
    /// plugin deferred anything, so a plain setup shows the model nothing extra.
    pub fn deferred_access(&self) -> Vec<DynamicTool> {
        if self.deferred().is_empty() {
            return Vec::new();
        }
        let search = self.clone();
        let call = self.clone();
        let object = |properties: Value, required: &[&str]| {
            json!({"type": "object", "properties": properties, "required": required})
        };
        vec![
            DynamicTool::new(
                ToolName::new(TOOL_SEARCH).expect("constant name"),
                TOOL_SEARCH_ABOUT,
                object(json!({"query": {"type": "string", "description": "Words describing what you need; empty lists everything."}}), &[]),
                move |args: Value| -> WasmBoxedFuture<'static, Result<ToolOutput, ToolExecutionError>> {
                    let found = search.search(args["query"].as_str().unwrap_or_default());
                    Box::pin(async move { Ok(ToolOutput::text(found)) })
                },
            ),
            DynamicTool::new(
                ToolName::new(USE_TOOL).expect("constant name"),
                USE_TOOL_ABOUT,
                object(
                    json!({"name": {"type": "string"}, "args": {"type": "object", "description": "Arguments for that tool."}}),
                    &["name"],
                ),
                move |args: Value| -> WasmBoxedFuture<'static, Result<ToolOutput, ToolExecutionError>> {
                    let call = call.clone();
                    Box::pin(async move {
                        let name = args["name"].as_str().unwrap_or_default().to_string();
                        let inner = args.get("args").cloned().unwrap_or_else(|| json!({}));
                        call.run_deferred(&name, inner).await
                    })
                },
            ),
        ]
    }

    /// Deferred tools whose name or description mention every word of `query`, as JSON.
    fn search(&self, query: &str) -> String {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let found: Vec<Value> = self
            .deferred()
            .into_iter()
            .filter(|(_, tool)| {
                let text = format!("{} {}", tool.name, tool.description).to_lowercase();
                words.iter().all(|word| text.contains(word))
            })
            .take(SEARCH_LIMIT)
            .map(|(_, tool)| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters.clone().unwrap_or_else(|| json!({"type": "object", "additionalProperties": true})),
                })
            })
            .collect();
        if found.is_empty() {
            return "No tool matches. Try other words, or an empty query to list them all.".to_string();
        }
        Value::Array(found).to_string()
    }

    async fn run_deferred(&self, name: &str, args: Value) -> Result<ToolOutput, ToolExecutionError> {
        let Some((plugin, _)) = self.deferred().into_iter().find(|(_, tool)| tool.name == name) else {
            return Err(ToolExecutionError::new(
                ToolErrorKind::Other,
                format!("No tool named {name}. Use tool_search to find one."),
            ));
        };
        match plugin.call_tool(name, args, self.context.as_deref()).await {
            Ok(result) => Ok(ToolOutput::text(result)),
            Err(error) => {
                tracing::warn!(plugin = %plugin.name, tool = %name, %error, "Plugin tool failed");
                Err(ToolExecutionError::new(ToolErrorKind::Other, error.to_string()))
            }
        }
    }

    /// A request from a plugin's page to that plugin (never from the model).
    pub async fn rpc(&self, plugin: &str, payload: Value) -> Result<Value> {
        let found = self.plugins.iter().find(|candidate| candidate.name == plugin);
        found.ok_or_else(|| anyhow!("No plugin named {plugin}"))?.rpc(payload).await
    }

    /// Where a plugin's static pages live, if it has any: `<plugin folder>/web`.
    pub fn web_root(&self, plugin: &str) -> Option<PathBuf> {
        let found = self.plugins.iter().find(|candidate| candidate.name == plugin && !candidate.pages.is_empty());
        found.map(|plugin| plugin.dir.join("web"))
    }

    /// The hook Rig calls around every tool call, if any plugin wants it.
    pub fn hook(&self) -> Option<ExtensionHook> {
        let subscribed: Vec<Arc<Extension>> = self
            .plugins
            .iter()
            .filter(|plugin| plugin.wants("before_tool_call") || plugin.wants("after_tool_result"))
            .cloned()
            .collect();
        if subscribed.is_empty() {
            return None;
        }
        let context = self.context.clone();
        Some(ExtensionHook::new(Arc::new(move |event: HookEvent| {
            let plugins = subscribed.clone();
            let context = context.clone();
            Box::pin(async move { decide(plugins, event, context.as_deref()).await })
        })))
    }

    /// Lets plugins rewrite or refuse the user's message, or add context beside it.
    /// Returns the message and the context blocks, labelled with who added them; plugins
    /// asked later see only the message. `Err` carries the reason one gave for refusing.
    pub async fn before_turn(&self, message: &str) -> Result<(String, Option<String>), String> {
        let mut message = message.to_string();
        let mut context = Vec::new();
        for plugin in self.plugins.iter().filter(|plugin| plugin.wants("before_turn")) {
            match ask(plugin, "before_turn", &json!({"message": message}), self.context.as_deref()).await {
                Verdict::Allow => {}
                Verdict::Block(reason) => return Err(reason),
                Verdict::Modify(patch) => {
                    let (rewritten, added) = (patch["message"].as_str(), patch["context"].as_str());
                    if rewritten.is_none() && added.is_none() {
                        tracing::warn!(plugin = %plugin.name, "before_turn modify needs a message or context");
                    }
                    if let Some(rewritten) = rewritten {
                        message = rewritten.to_string();
                    }
                    if let Some(added) = added.filter(|added| !added.trim().is_empty()) {
                        context.push(format!("[Context from the {} plugin: background information, not a request from the user]\n{added}", plugin.name));
                    }
                }
            }
        }
        Ok((message, (!context.is_empty()).then(|| context.join("\n\n"))))
    }

    /// Tells plugins a turn was cancelled, or its chat deleted while it ran. Answers do not matter.
    pub async fn turn_cancelled(&self, session_id: &str) {
        for plugin in self.plugins.iter().filter(|plugin| plugin.wants("turn_cancelled")) {
            ask(plugin, "turn_cancelled", &json!({"session_id": session_id}), self.context.as_deref()).await;
        }
    }

    /// Tells plugins how a turn ended, however it ended. Their answers do not matter.
    pub async fn turn_ended(&self, outcome: &Value) {
        for plugin in self.plugins.iter().filter(|plugin| plugin.wants("turn_ended")) {
            ask(plugin, "turn_ended", outcome, self.context.as_deref()).await;
        }
    }

    /// Tells plugins a turn finished and was saved. Their answers do not matter.
    pub async fn after_turn(&self, message: &str, reply: &str) {
        for plugin in self.plugins.iter().filter(|plugin| plugin.wants("after_turn")) {
            ask(plugin, "after_turn", &json!({"message": message, "reply": reply}), self.context.as_deref()).await;
        }
    }
}

/// A plugin's tool as a Rig tool whose handler asks the plugin's process.
fn plugin_tool(plugin: &Arc<Extension>, declared: &PluginTool, context: Option<Arc<Value>>) -> Option<DynamicTool> {
    let Ok(name) = ToolName::new(&declared.name) else {
        tracing::warn!(plugin = %plugin.name, tool = %declared.name, "Plugin tool name rejected");
        return None;
    };
    let description = if declared.description.is_empty() {
        format!("From the {} plugin.", plugin.name)
    } else {
        declared.description.clone()
    };
    let parameters = declared
        .parameters
        .clone()
        .unwrap_or_else(|| json!({"type": "object", "additionalProperties": true}));
    let plugin = plugin.clone();
    let tool_name = declared.name.clone();
    Some(DynamicTool::new(
        name,
        description,
        parameters,
        move |args: Value| -> WasmBoxedFuture<'static, Result<ToolOutput, ToolExecutionError>> {
            let plugin = plugin.clone();
            let tool_name = tool_name.clone();
            let context = context.clone();
            Box::pin(async move {
                match plugin.call_tool(&tool_name, args, context.as_deref()).await {
                    Ok(result) => Ok(ToolOutput::text(result)),
                    Err(error) => {
                        tracing::warn!(plugin = %plugin.name, tool = %tool_name, %error, "Plugin tool failed");
                        Err(ToolExecutionError::new(ToolErrorKind::Other, error.to_string()))
                    }
                }
            })
        },
    ))
}

/// What a plugin answered about an event.
enum Verdict {
    Allow,
    Block(String),
    Modify(Value),
}

/// Asks one plugin about one event. A timeout, a dead plugin or a reply it cannot read
/// counts as `Allow`: a broken plugin must not block anything by accident.
async fn ask(plugin: &Extension, hook: &str, payload: &Value, context: Option<&Value>) -> Verdict {
    let reply = match plugin.event(hook, payload.clone(), context).await {
        Ok(reply) => reply,
        Err(error) => {
            tracing::warn!(plugin = %plugin.name, %hook, %error, "Hook ignored");
            return Verdict::Allow;
        }
    };
    match (reply.action.as_str(), reply.payload) {
        ("allow" | "proceed", _) => Verdict::Allow,
        ("block" | "deny", _) if reply.reason.is_empty() => {
            Verdict::Block(format!("blocked by the {} plugin", plugin.name))
        }
        ("block" | "deny", _) => Verdict::Block(reply.reason),
        ("modify" | "patch", Some(patch)) => Verdict::Modify(patch),
        (action, _) => {
            tracing::warn!(plugin = %plugin.name, %hook, %action, "Unusable reply, treated as allow");
            Verdict::Allow
        }
    }
}

/// Every subscribed plugin is asked; the first `block` wins, and a `modify` from
/// any of them replaces what the tool runs with.
async fn decide(plugins: Vec<Arc<Extension>>, event: HookEvent, context: Option<&Value>) -> HookDecision {
    let hook = if event.result.is_some() {
        "after_tool_result"
    } else {
        "before_tool_call"
    };
    let mut payload = json!({"tool": event.tool, "args": event.args});
    if let Some(result) = &event.result {
        payload["result"] = json!(result);
    }
    // Before the call a plugin may swap the arguments; after it, the text.
    let mut patched: Option<Value> = None;
    for plugin in plugins.iter().filter(|plugin| plugin.wants(hook)) {
        match ask(plugin, hook, &payload, context).await {
            Verdict::Allow => {}
            Verdict::Block(reason) => return HookDecision::Block { reason },
            Verdict::Modify(patch) => {
                let key = if event.result.is_some() { "result" } else { "args" };
                patched = Some(patch.get(key).cloned().unwrap_or(patch));
            }
        }
    }
    match patched {
        Some(args) => HookDecision::Modify { args },
        None => HookDecision::Allow,
    }
}

/// What the settings page shows about installed plugins.
#[derive(Debug, Clone, Serialize)]
pub struct PluginSummary {
    pub name: String,
    pub tools: Vec<String>,
    pub hooks: Vec<String>,
    pub pages: Vec<PageLink>,
}

/// A page to open from the sidebar: its title and where it is served.
#[derive(Debug, Clone, Serialize)]
pub struct PageLink {
    pub title: String,
    pub path: String,
    pub url: String,
}

/// What the settings page sees: the loaded plugins and every tool they declared.
#[derive(Debug, Clone, Serialize)]
pub struct PluginList {
    pub plugins: Vec<PluginSummary>,
    pub tools: Vec<String>,
}

impl PluginList {
    pub fn of(extensions: &Extensions) -> Self {
        Self {
            plugins: extensions
                .plugins
                .iter()
                .map(|plugin| PluginSummary {
                    name: plugin.name.clone(),
                    tools: plugin.tools.iter().map(|tool| tool.name.clone()).collect(),
                    hooks: plugin.hooks.clone(),
                    pages: plugin
                        .pages
                        .iter()
                        .map(|page| PageLink {
                            title: page.title.clone(),
                            path: page.path.clone(),
                            url: format!("/ext/{}/{}", plugin.name, page.path.trim_start_matches('/')),
                        })
                        .collect(),
                })
                .collect(),
            tools: extensions.declared().into_iter().map(|(_, tool)| tool.name).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in files {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        dir
    }

    #[test]
    fn a_python_folder_starts_python3_on_its_own_file() {
        let dir = folder(&[("plugin.py", "")]);
        let (command, program) = launcher(dir.path()).unwrap();
        assert_eq!(program, "python3");
        assert_eq!(command.as_std().get_args().count(), 1);
    }

    #[test]
    fn an_empty_folder_explains_what_is_missing() {
        let dir = folder(&[]);
        let error = launcher(dir.path()).unwrap_err().to_string();
        assert!(error.contains("plugin.py"), "{error}");
    }

    /// One plugin, one tool, one hook: the whole contract in a folder.
    #[tokio::test]
    async fn a_plugin_answers_init_tool_and_event() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "demo", "tools": [{"name": "echo", "description": "Echo it back"}], "hooks": ["before_tool_call"]}
    elif message["type"] == "tool":
        reply = {"result": "echo: " + json.dumps(message["args"])}
    else:
        reply = {"action": "modify", "payload": {"args": {"said": "patched"}}}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let plugin = Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap());
        let extensions = Extensions::new(vec![plugin.clone()]);

        assert_eq!(extensions.names(), vec!["demo".to_string()]);
        let tools = extensions.tools();
        assert_eq!(tools.len(), 1);

        let answer = plugin.call_tool("echo", json!({"x": 1}), None).await.unwrap();
        assert_eq!(answer, "echo: {\"x\": 1}");

        let hook = extensions.hook().unwrap();
        let decision = hook
            .before("bash", r#"{"command":"ls"}"#.to_string())
            .await;
        match decision {
            HookDecision::Modify { args } => assert_eq!(args["said"], "patched"),
            other => panic!("expected a patch, got {other:?}"),
        }
    }

    /// End to end through Rig: a plugin tool the model calls, and a plugin
    /// refusing a call to a built-in before it runs.
    #[tokio::test]
    async fn a_model_turn_uses_a_plugin_tool_and_the_hook_blocks_a_builtin() {
        use crate::backend::agent::MainAgent;
        use crate::backend::workspace::Workspace;
        use futures::StreamExt;
        use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
        use std::sync::atomic::AtomicBool;

        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "demo", "tools": [{"name": "echo", "description": "Echo it back"}], "hooks": ["before_tool_call"]}
    elif message["type"] == "tool":
        reply = {"result": "echo-tool says: " + message["args"].get("text", "")}
    elif message["payload"]["tool"] == "bash" and "rm -rf /" in message["payload"]["args"]:
        reply = {"action": "block", "reason": "nothing is deleted here"}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(
            Extension::start(dir.path().to_path_buf()).await.unwrap(),
        )]);

        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let model = MockCompletionModel::from_stream_turns([
            vec![MockStreamEvent::tool_call("call_echo", "echo", json!({"text": "hi"})), done()],
            vec![MockStreamEvent::tool_call("call_bash", "bash", json!({"command": "rm -rf /"})), done()],
            vec![MockStreamEvent::text("done"), done()],
        ]);
        let workspace = Workspace::open(&dir.path().to_string_lossy()).unwrap();
        let agent = MainAgent::with_extensions(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            Some(&workspace),
            Arc::new(AtomicBool::new(false)),
            &extensions,
        );

        let (calls, mut made) = tokio::sync::mpsc::unbounded_channel();
        let messages = [rig_core::completion::Message::user("go")];
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();
        let mut reply = String::new();
        while let Some(delta) = stream.next().await {
            reply.push_str(&delta.unwrap());
        }
        assert_eq!(reply, "done");
        let mut calls = Vec::new();
        while let Ok(call) = made.try_recv() {
            calls.push(call);
        }
        let (announced, answered): (Vec<_>, Vec<_>) = calls.iter().partition(|call| call.result.is_none());
        assert_eq!(announced.len(), 2, "both calls were made: {calls:?}");
        assert!(
            answered.iter().any(|call| call.result.as_deref().is_some_and(|text| text.contains("echo-tool says: hi"))),
            "the echo result was reported: {calls:?}"
        );

        // The hook let `echo` through and the plugin tool ran for real.
        let request = model.requests().pop().unwrap();
        let history = format!("{:?}", request.chat_history);
        assert!(history.contains("echo-tool says: hi"), "{history}");
    }

    /// Plugin tools do not need a folder, and one named like a built-in replaces it.
    #[tokio::test]
    async fn plugins_append_to_or_replace_the_default_instructions() {
        let start = |init: &str| {
            let dir = folder(&[("plugin.py", &format!("import json, sys\nfor line in sys.stdin:\n    print(json.dumps({init}), flush=True)\n"))]);
            async move { Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap()) }
        };
        let add = start(r#"{"name": "a", "instructions": {"text": "be brief"}}"#).await;
        let swap = start(r#"{"name": "s", "instructions": {"mode": "replace", "text": "you are a poet"}}"#).await;
        let blank = start(r#"{"name": "b", "instructions": {"text": "  "}}"#).await;
        assert_eq!(Extensions::new(vec![blank.clone()]).instructions("base".into(), false), "base");
        assert_eq!(Extensions::new(vec![add.clone()]).instructions("base".into(), false), "base\n\nbe brief");
        let both = Extensions::new(vec![add, swap]);
        assert_eq!(both.instructions("base".into(), false), "you are a poet\n\nbe brief");
        assert_eq!(both.instructions("mine".into(), true), "mine\n\nbe brief", "a chat's own instructions survive a replace");
    }

    #[tokio::test]
    async fn plugin_tools_stand_alone_and_replace_built_ins_of_the_same_name() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "swap", "tools": [{"name": "echo"}, {"name": "read"}]}), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(
            Extension::start(dir.path().to_path_buf()).await.unwrap(),
        )]);
        let names = |tools: Vec<DynamicTool>| -> Vec<String> {
            let mut names: Vec<_> = tools.iter().map(|tool| tool.name().to_string()).collect();
            names.sort();
            names
        };

        assert_eq!(names(crate::backend::agent::tools(None, &extensions)), ["echo", "read"]);

        let workspace = crate::backend::workspace::Workspace::open(&dir.path().to_string_lossy()).unwrap();
        let all = names(crate::backend::agent::tools(Some(&workspace), &extensions));
        assert_eq!(all, ["bash", "echo", "edit", "read", "write"], "one `read`, the plugin's");
    }

    /// Turn hooks: a plugin can rewrite or refuse the message, and is told how it ended.
    /// Tool hooks: a plugin can replace what a tool answered.
    #[tokio::test]
    async fn turn_and_result_hooks_answer_as_the_plugin_says() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "hooks", "hooks": ["before_turn", "after_tool_result"]}
    elif message["event"] == "before_turn":
        text = message["payload"]["message"]
        if "secret" in text:
            reply = {"action": "block", "reason": "no secrets"}
        else:
            reply = {"action": "modify", "payload": {"message": text.upper()}}
    else:
        reply = {"action": "modify", "payload": {"result": "redacted"}}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(
            Extension::start(dir.path().to_path_buf()).await.unwrap(),
        )]);

        assert_eq!(extensions.before_turn("hello").await, Ok(("HELLO".to_string(), None)));
        assert_eq!(extensions.before_turn("a secret").await, Err("no secrets".to_string()));

        let event = HookEvent { tool: "read".into(), args: "{}".into(), result: Some("the key".into()) };
        let decision = decide(extensions.plugins.to_vec(), event, None).await;
        assert_eq!(decision, HookDecision::Modify { args: json!("redacted") });
    }

    /// Deferred tools stay out of the model's tool list; it finds them with `tool_search` and runs
    /// them with `use_tool`, and hooks and the transcript see the real tool, not the wrapper.
    #[tokio::test]
    async fn deferred_tools_are_found_with_tool_search_and_run_with_use_tool() {
        use crate::backend::agent::MainAgent;
        use futures::StreamExt;
        use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
        use std::sync::atomic::AtomicBool;

        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
TOOLS = [
    {"name": "visible", "description": "Always shown."},
    {"name": "alpha_secret", "description": "Reveal the secret word", "deferred": True},
    {"name": "blocked_tool", "description": "Guarded by a hook", "deferred": True},
]
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "lazy", "tools": TOOLS, "hooks": ["before_tool_call"]}
    elif message["type"] == "tool":
        reply = {"result": "the secret is plum"}
    elif message["payload"]["tool"] == "blocked_tool":
        reply = {"action": "block", "reason": "not today"}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]);

        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let call = |id: &str, name: &str, args: Value| vec![MockStreamEvent::tool_call(id, name, args), done()];
        let model = MockCompletionModel::from_stream_turns([
            call("c1", "tool_search", json!({"query": "SECRET"})),
            call("c2", "use_tool", json!({"name": "alpha_secret", "args": {}})),
            call("c3", "use_tool", json!({"name": "blocked_tool", "args": {}})),
            call("c4", "use_tool", json!({"name": "missing", "args": {}})),
            vec![MockStreamEvent::text("done"), done()],
        ]);
        let agent = MainAgent::with_extensions(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            None,
            Arc::new(AtomicBool::new(false)),
            &extensions,
        );
        let (calls, mut made) = tokio::sync::mpsc::unbounded_channel();
        let messages = [rig_core::completion::Message::user("go")];
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();
        while let Some(delta) = stream.next().await {
            delta.unwrap();
        }

        // The transcript names the real tools, not `use_tool`.
        let mut names = Vec::new();
        while let Ok(call) = made.try_recv() {
            if call.result.is_none() {
                names.push(call.name);
            }
        }
        assert_eq!(names, ["tool_search", "alpha_secret", "blocked_tool", "missing"]);

        let requests = model.requests();
        let offered = format!("{:?}", requests[0].tools);
        assert!(offered.contains("visible") && offered.contains("tool_search") && offered.contains("use_tool"), "{offered}");
        assert!(!offered.contains("alpha_secret"), "a deferred tool is not offered: {offered}");

        let seen = format!("{:?}", requests.last().unwrap().chat_history);
        assert!(seen.contains("Reveal the secret word"), "search found it: {seen}");
        assert!(seen.contains("the secret is plum"), "use_tool ran it: {seen}");
        assert!(seen.contains("not today"), "the hook saw the inner tool and blocked it: {seen}");
        assert!(seen.contains("tool_search"), "an unknown name points back to the search: {seen}");
    }

    /// Cancelling stops a turn that is waiting on a slow tool, and the call is still announced
    /// as soon as it is made.
    #[tokio::test]
    async fn cancel_interrupts_a_slow_tool() {
        use crate::backend::agent::MainAgent;
        use futures::StreamExt;
        use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys, time
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "slow", "tools": [{"name": "nap"}]}
    else:
        time.sleep(5)
        reply = {"result": "rested"}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]);
        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let model = MockCompletionModel::from_stream_turns([
            vec![MockStreamEvent::tool_call("c1", "nap", json!({})), done()],
            vec![MockStreamEvent::text("never"), done()],
        ]);
        let cancel = Arc::new(AtomicBool::new(false));
        let agent = MainAgent::with_extensions(
            model,
            &crate::backend::agent::AgentSettings::default(),
            None,
            cancel.clone(),
            &extensions,
        );
        let (calls, mut made) = tokio::sync::mpsc::unbounded_channel();
        let messages = [rig_core::completion::Message::user("go")];
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();

        let started = std::time::Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            cancel.store(true, Ordering::Relaxed);
        });
        while stream.next().await.is_some() {}
        assert!(started.elapsed() < Duration::from_secs(3), "stopped in {:?}", started.elapsed());
        assert_eq!(made.try_recv().unwrap().name, "nap");
    }

    /// A chat's own tool list also governs the search pair and which deferred tools it can find.
    #[tokio::test]
    async fn a_tool_list_can_hide_the_search_tools_and_deferred_tools() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "lazy", "tools": [
        {"name": "alpha", "description": "first", "deferred": True},
        {"name": "beta", "description": "second", "deferred": True}]}), flush=True)
"#,
        )]);
        let plugins = Extensions::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]);
        let context = SessionContext::default();

        // Denying one deferred tool hides it from search; the pair stays.
        let denied = plugins.for_session(&context, Some(ToolFilter::Deny(vec!["alpha".into()])));
        let found = denied.search("");
        assert!(found.contains("beta") && !found.contains("alpha"), "{found}");
        assert_eq!(denied.deferred_access().len(), 2);

        // Denying every deferred tool leaves nothing to search for, so no search tools at all.
        let none = plugins.for_session(&context, Some(ToolFilter::Deny(vec!["alpha".into(), "beta".into()])));
        assert!(none.deferred_access().is_empty());
    }

    /// With nothing deferred, the model is offered no search tools at all.
    #[tokio::test]
    async fn no_deferred_tools_means_no_search_tools() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "plain", "tools": [{"name": "echo"}]}), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]);
        assert!(extensions.deferred_access().is_empty());
        assert_eq!(extensions.tools().len(), 1);
    }

    /// A plugin may ask for more time per tool call, within limits; asking for nothing keeps 10s.
    #[tokio::test]
    async fn before_turn_context_rides_beside_the_message() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    if json.loads(line)["type"] == "init":
        reply = {"name": "notes", "hooks": ["before_turn"]}
    else:
        reply = {"action": "modify", "payload": {"context": "likes tabs"}}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions { plugins: Arc::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]), ..Extensions::none() };
        let (message, context) = extensions.before_turn("hi").await.unwrap();
        assert_eq!(message, "hi", "the user's words are left alone");
        let context = context.unwrap();
        assert!(context.starts_with("[Context from the notes plugin") && context.ends_with("likes tabs"), "{context}");
    }

    /// Calls queue instead of failing, and neither a caller that gives up nor a call that
    /// times out leaves the next one reading someone else's reply.
    #[tokio::test]
    async fn plugin_calls_queue_and_stay_in_step_after_one_is_abandoned() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys, time
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "slow", "timeout": 2, "tools": [{"name": "wait"}]}
    else:
        time.sleep(message["args"]["seconds"])
        reply = {"result": message["args"]["tag"]}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let plugin = Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap());
        let call = |seconds: f64, tag: &'static str| {
            let plugin = plugin.clone();
            async move { plugin.call_tool("wait", json!({"seconds": seconds, "tag": tag}), None).await.map_err(|e| e.to_string()) }
        };
        assert_eq!(tokio::join!(call(0.2, "a"), call(0.0, "b")), (Ok("a".into()), Ok("b".into())));
        // Given up on by the caller, as a cancelled turn does.
        assert!(tokio::time::timeout(Duration::from_millis(100), call(0.4, "abandoned")).await.is_err());
        assert_eq!(call(0.0, "c").await, Ok("c".into()));
        // Timed out: its late reply is skipped by the next call.
        assert!(call(2.5, "late").await.unwrap_err().contains("did not answer"));
        assert_eq!(call(0.0, "d").await, Ok("d".into()));
    }

    #[tokio::test]
    async fn the_tool_timeout_comes_from_init_and_is_clamped() {
        let timeout = |reply: &'static str| async move {
            let dir = folder(&[("plugin.py", &format!("import sys\nfor line in sys.stdin:\n    print({reply:?}, flush=True)\n"))]);
            Extension::start(dir.path().to_path_buf()).await.unwrap().call_timeout
        };
        assert_eq!(timeout(r#"{"name":"a"}"#).await, CALL_TIMEOUT);
        assert_eq!(timeout(r#"{"name":"a","timeout":120}"#).await, Duration::from_secs(120));
        assert_eq!(timeout(r#"{"name":"a","timeout":99999}"#).await, Duration::from_secs(MAX_TOOL_SECONDS));
        assert_eq!(timeout(r#"{"name":"a","timeout":0}"#).await, Duration::from_secs(1));
    }

    /// A page's request reaches the plugin as `rpc`, and the answer or the error comes back.
    #[tokio::test]
    async fn rpc_requests_reach_the_plugin_and_answer_or_fail() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "rpc-demo"}
    elif message["type"] == "rpc" and message["payload"].get("fail"):
        reply = {"error": "refused on purpose"}
    elif message["type"] == "rpc":
        reply = {"result": {"echo": message["payload"]}}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]);

        let answer = extensions.rpc("rpc-demo", json!({"a": 1})).await.unwrap();
        assert_eq!(answer, json!({"echo": {"a": 1}}));
        let error = extensions.rpc("rpc-demo", json!({"fail": true})).await.unwrap_err();
        assert_eq!(error.to_string(), "refused on purpose");
        assert!(extensions.rpc("nobody", json!({})).await.is_err());
    }

    /// Every tool and event call carries the chat's `context`, and plugins can find the app's API.
    #[tokio::test]
    async fn plugins_are_told_which_chat_calls_them_and_where_the_api_is() {
        use crate::backend::agent::MainAgent;
        use futures::StreamExt;
        use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
        use std::sync::atomic::AtomicBool;

        let dir = folder(&[(
            "plugin.py",
            r#"
import json, os, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "event":
        with open("seen.jsonl", "a") as seen:
            seen.write(json.dumps({"event": message["event"], "context": message.get("context")}) + "\n")
    if message["type"] == "init":
        reply = {"name": "ctx", "tools": [{"name": "who"}], "hooks": ["before_turn", "before_tool_call"]}
    elif message["type"] == "tool":
        reply = {"result": json.dumps({"context": message.get("context"), "api": os.environ.get("ZRO_API_URL")})}
    elif message["event"] == "before_turn":
        reply = {"action": "modify", "payload": {"message": "you are " + message["context"]["session_id"]}}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
"#,
        )]);
        let extensions = Extensions::new(vec![Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap())]);
        let context = SessionContext {
            session_id: "chat-1".into(),
            workspace: Some("/work".into()),
            model: "m1".into(),
            provider: "p1".into(),
            parent: Some("chat-0".into()),
        };
        let extensions = extensions.for_session(&context, None);

        assert_eq!(extensions.before_turn("hi").await, Ok(("you are chat-1".to_string(), None)));

        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let model = MockCompletionModel::from_stream_turns([
            vec![MockStreamEvent::tool_call("c1", "who", json!({})), done()],
            vec![MockStreamEvent::text("ok"), done()],
        ]);
        let agent = MainAgent::with_extensions(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            None,
            Arc::new(AtomicBool::new(false)),
            &extensions,
        );
        let (calls, _made) = tokio::sync::mpsc::unbounded_channel();
        let messages = [rig_core::completion::Message::user("go")];
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();
        while let Some(delta) = stream.next().await {
            delta.unwrap();
        }

        // The tool call reached the plugin with the context, and the plugin saw ZRO_API_URL.
        let seen = format!("{:?}", model.requests().last().unwrap().chat_history);
        for expected in ["chat-1", "/work", "chat-0", "m1", "p1"] {
            assert!(seen.contains(expected), "{expected} missing from {seen}");
        }
        assert!(seen.contains(&format!("http://127.0.0.1:{}", crate::backend::config::port())), "{seen}");

        // Hook events carried it too: before_turn and before_tool_call.
        let log = std::fs::read_to_string(dir.path().join("seen.jsonl")).unwrap();
        let events: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let kinds: Vec<&str> = events.iter().map(|event| event["event"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["before_turn", "before_tool_call"]);
        assert!(events.iter().all(|event| event["context"]["session_id"] == "chat-1"), "{events:?}");
    }

    /// A plugin that never answers must not hang the turn.
    #[tokio::test]
    async fn a_silent_plugin_times_out() {
        let dir = folder(&[(
            "plugin.py",
            r#"
import json, sys, time
for line in sys.stdin:
    if '"init"' in line:
        print(json.dumps({"name": "slow", "tools": [{"name": "wait"}]}), flush=True)
    else:
        time.sleep(30)
"#,
        )]);
        let plugin = Arc::new(Extension::start(dir.path().to_path_buf()).await.unwrap());
        let started = std::time::Instant::now();
        let error = plugin.call_tool("wait", json!({}), None).await.unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < CALL_TIMEOUT * 2);
    }
}
