//! The module door: one long-lived child process per module folder, spoken to
//! with three JSONL messages over stdin/stdout.
//!
//! A module may answer three things, and nothing else:
//!   {"type":"init"}                                     -> name, tools, hooks, pages
//!   {"type":"event","event":"before_tool_call",...}      -> allow | block | modify
//!   {"type":"tool","name":"...","args":{...}}           -> result | error
//!   {"type":"rpc","payload":{...}}                      -> result | error   (from the module's own page)
//!
//! Everything a module can do to the harness goes through this file. A broken
//! module is logged and ignored, never fatal: it cannot take the server down.

use crate::backend::agent::{ModuleHook, HookDecision, HookEvent, ToolFilter};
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
use crate::backend::lua;

/// Longest an event or a default tool call may take. A silent module is a hung turn.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Starting up may mean launching other programs, so `init` gets longer.
const INIT_TIMEOUT: Duration = Duration::from_secs(30);
/// The most a module may ask for per tool call with `timeout` in its `init` reply.
const MAX_TOOL_SECONDS: u64 = 300;

/// The two tools that stand in for deferred ones; the agent recognises them by name.
pub const TOOL_SEARCH: &str = "tool_search";
pub const USE_TOOL: &str = "use_tool";
const SEARCH_LIMIT: usize = 10;
/// What the model reads about the two stand-in tools; the settings page shows the same text.
pub const TOOL_SEARCH_ABOUT: &str = "Find more tools by keyword. Returns each match's name, description and argument schema; run one with use_tool.";
pub const USE_TOOL_ABOUT: &str = "Run a tool found with tool_search. Pass its exact name and arguments that match its schema.";

/// What a module is told about the chat a call belongs to: sent as `context` with every
/// `tool` and `event` message.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionContext {
    pub session_id: String,
    pub workspace: Option<String>,
    pub model: String,
    pub provider: String,
    /// The chat that started this one, for chats made by a module on a caller's behalf.
    pub parent: Option<String>,
}

/// A tool a module declared in its `init` reply.
#[derive(Debug, Clone, Deserialize)]
pub struct ModuleTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema the model must follow; omitted means free-form arguments.
    #[serde(default)]
    pub parameters: Option<Value>,
    /// Not shown to the model up front: it finds the tool with `tool_search` and runs it
    /// with `use_tool`. For modules with many tools, so they do not fill the prompt.
    #[serde(default)]
    pub deferred: bool,
    /// Works on the chat's folder, so a chat without one is not offered it.
    #[serde(default)]
    pub workspace: bool,
}

/// The bundled module with the file and shell tools. Any other module's tool of the same
/// name takes its place.
pub const BASIC: &str = "basic";

/// A command the composer offers when the message starts with `/`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// A page a module serves from its `web/` folder, linked from the chat sidebar.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModulePage {
    pub title: String,
    /// File inside the module's `web/` folder.
    pub path: String,
}

#[derive(Debug, Default, Deserialize)]
struct InitReply {
    #[serde(default)]
    name: String,
    #[serde(default)]
    tools: Vec<ModuleTool>,
    #[serde(default)]
    hooks: Vec<String>,
    #[serde(default)]
    pages: Vec<ModulePage>,
    /// Seconds a tool call or `rpc` may take; the default is 10.
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    instructions: Option<ModuleInstructions>,
}

/// Text a module adds to the agent's instructions, or puts in their place.
#[derive(Debug, Clone, Deserialize)]
struct ModuleInstructions {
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
    /// Held so the child is killed when the module goes away.
    _child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    /// Messages sent whose reply has not been read yet. More than one only after a timeout.
    owed: usize,
}

impl Process {
    /// Starts the program a module folder holds.
    fn spawn(dir: &Path) -> Result<Self> {
        let (mut command, program) = launcher(dir)?;
        command
            .current_dir(dir)
            // Where a module can reach the app's own API (start chats, read messages).
            .env("ZRO_API_URL", format!("http://127.0.0.1:{}", crate::backend::config::port()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A module's chatter must never reach the model as tool output.
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {program} in {}", dir.display()))?;
        let stdin = child.stdin.take().context("no stdin")?;
        let stdout = child.stdout.take().context("no stdout")?;
        Ok(Process {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout).lines(),
            owed: 0,
        })
    }

    async fn call(&mut self, message: &Value, limit: Duration) -> Result<String> {
        let mut line = message.to_string();
        line.push('\n');
        let io = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.flush().await?;
            self.owed += 1;
            loop {
                // The module answered `init` and then died; do not respawn mid-turn.
                let Some(reply) = self.stdout.next_line().await? else {
                    bail!("module closed its output");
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
            .map_err(|_| anyhow!("module did not answer within {limit:?}"))?
    }
}

/// One folder's worth of module: its process, its tools, the hooks it wants.
pub struct Module {
    name: String,
    dir: PathBuf,
    tools: Vec<ModuleTool>,
    hooks: Vec<String>,
    pages: Vec<ModulePage>,
    instructions: Option<ModuleInstructions>,
    /// How long a tool call or `rpc` may take.
    call_timeout: Duration,
    backend: Backend,
}

/// What answers a module's messages.
enum Backend {
    /// A child process. Callers queue here: one message is in flight at a time.
    Process(Arc<tokio::sync::Mutex<Process>>),
    /// A fresh Lua interpreter per call, reading the scripts in the module's folder.
    Lua,
}

impl Module {
    /// Loads a Lua module, or starts a process and completes the `init` handshake, or
    /// explains why not.
    pub(crate) async fn start(dir: PathBuf) -> Result<Self> {
        let init = json!({"type": "init"});
        let (backend, reply) = if dir.join(lua::ENTRY).is_file() {
            (Backend::Lua, lua::call(&dir, init, INIT_TIMEOUT).await?)
        } else {
            let mut process = Process::spawn(&dir)?;
            let reply = process.call(&init, INIT_TIMEOUT).await?;
            (Backend::Process(Arc::new(tokio::sync::Mutex::new(process))), reply)
        };

        let init: InitReply = serde_json::from_str(&reply)
            .with_context(|| format!("init reply is not valid: {}", truncate(&reply)))?;
        let name = if init.name.is_empty() {
            folder_name(&dir)
        } else {
            init.name
        };
        // Pages live at /modules/<name>/, so a name that is not URL-safe cannot serve any.
        let url_safe = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        let pages = if url_safe || init.pages.is_empty() {
            init.pages
        } else {
            tracing::warn!(module = %name, "Module name is not URL-safe (letters, digits, . _ -); its pages are not served");
            Vec::new()
        };
        tracing::info!(module = %name, tools = init.tools.len(), "Module ready");
        Ok(Self {
            name,
            dir,
            tools: init.tools,
            hooks: init.hooks,
            pages,
            instructions: init.instructions.filter(|instructions| !instructions.text.trim().is_empty()),
            call_timeout: init.timeout.map_or(CALL_TIMEOUT, |seconds| Duration::from_secs(seconds.clamp(1, MAX_TOOL_SECONDS))),
            backend,
        })
    }

    /// One message and its reply. A process takes one at a time: callers wait their turn, for
    /// as long as a tool call may take, and the exchange runs as its own task, so a caller that
    /// gives up (a cancelled turn) leaves the reply to be read and the process usable. A Lua
    /// call has no process to share, and giving up stops it.
    async fn exchange(&self, message: Value, limit: Duration) -> Result<String> {
        let Backend::Process(process) = &self.backend else {
            return lua::call(&self.dir, message, limit).await;
        };
        let mut process = tokio::time::timeout(self.call_timeout, process.clone().lock_owned())
            .await
            .map_err(|_| anyhow!("module is busy"))?;
        tokio::spawn(async move { process.call(&message, limit).await }).await?
    }

    /// Runs one of this module's tools.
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

    /// Passes a request from the module's own web page to the module and returns its answer.
    async fn rpc(&self, payload: Value) -> Result<Value> {
        let reply = self.exchange(json!({"type": "rpc", "payload": payload}), self.call_timeout).await?;
        let answer: RpcReply = serde_json::from_str(&reply)
            .with_context(|| format!("rpc reply is not valid: {}", truncate(&reply)))?;
        match (answer.result, answer.error) {
            (_, Some(error)) => bail!("{error}"),
            (Some(result), None) => Ok(result),
            (None, None) => bail!("the module does not answer rpc requests"),
        }
    }

    fn wants(&self, hook: &str) -> bool {
        self.hooks.iter().any(|wanted| wanted == hook)
    }

    /// Asks this module about one hook event.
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

/// How a module folder is started, and the program name for messages.
fn launcher(dir: &Path) -> Result<(Command, String)> {
    // A bare `node` cannot run TypeScript, so only plain JS falls back that far.
    let bun = which("bun");
    let candidates: [(&str, &str, Vec<&str>); 3] = [
        ("module.py", "python3", vec!["module.py"]),
        ("module.ts", "bun", vec!["run", "module.ts"]),
        ("module.js", if bun { "bun" } else { "node" }, vec!["run", "module.js"]),
    ];
    for (file, program, argv) in candidates {
        if !dir.join(file).is_file() {
            continue;
        }
        if file == "module.ts" && !bun {
            bail!("module.ts needs bun");
        }
        let argv = if program == "node" {
            vec!["module.js"]
        } else {
            argv
        };
        let mut command = Command::new(program);
        command.args(argv);
        return Ok((command, program.to_string()));
    }
    let binary = dir.join("module");
    if binary.is_file() {
        let mut command = Command::new(&binary);
        command.current_dir(dir);
        return Ok((command, "./module".to_string()));
    }
    bail!("no module.lua, module.py, module.ts, module.js or module found")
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
        .unwrap_or_else(|| "module".to_string())
}

fn truncate(reply: &str) -> String {
    reply.chars().take(200).collect()
}

/// Every module folder, project first so a local module wins a name clash.
fn module_dirs() -> Vec<PathBuf> {
    let home = crate::backend::config::AppConfig::data_dir().join("modules");
    let project = PathBuf::from(".zroagent/modules");
    vec![project, home]
}

/// Starts every module it can. A folder that fails is logged and skipped.
pub async fn load_all() -> Vec<Arc<Module>> {
    let mut loaded: Vec<Arc<Module>> = Vec::new();
    for root in module_dirs() {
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
                .any(|module| module.dir == dir || module.dir.file_name() == dir.file_name())
            {
                continue;
            }
            match Module::start(dir.clone()).await {
                Ok(module) => loaded.push(Arc::new(module)),
                // A folder with no module file is not an error worth shouting about.
                Err(error) => tracing::warn!(folder = %dir.display(), %error, "Module skipped"),
            }
        }
    }
    loaded
}

/// The modules backing one running agent, holding the tools the model may call
/// and the hook that sees every call before and after it runs.
#[derive(Clone)]
pub struct Modules {
    modules: Arc<Vec<Arc<Module>>>,
    /// The chat these modules were made for (`for_session`); sent with every call.
    context: Option<Arc<Value>>,
    /// That chat's own allow/deny list of tools.
    filter: Option<Arc<ToolFilter>>,
}

impl Modules {
    /// No modules at all: an agent with no tools.
    #[must_use]
    pub fn none() -> Self {
        Self::new(Vec::new())
    }

    #[must_use]
    pub fn new(modules: Vec<Arc<Module>>) -> Self {
        Self {
            modules: Arc::new(modules),
            context: None,
            filter: None,
        }
    }

    /// The same modules, for one chat: its tools and hooks tell modules which chat calls them,
    /// and the chat's own tool list (if any) decides which deferred tools it can find.
    #[must_use]
    pub fn for_session(&self, context: &SessionContext, filter: Option<ToolFilter>) -> Self {
        Self {
            context: Some(Arc::new(serde_json::to_value(context).unwrap_or_default())),
            filter: filter.map(Arc::new),
            ..self.clone()
        }
    }

    /// The agent's instructions with the modules' text applied, in folder order. A `replace`
    /// swaps the default instructions (the first module to ask wins); a chat that has its own
    /// (`own`) keeps them. An `append` is added after whatever the chat runs with.
    pub fn instructions(&self, base: String, own: bool) -> String {
        let asked = || self.modules.iter().filter_map(|module| module.instructions.as_ref());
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

    /// Names of the loaded modules, for logs and the settings page.
    pub fn names(&self) -> Vec<String> {
        self.modules.iter().map(|module| module.name.clone()).collect()
    }

    /// Every tool in force: all that the modules declared, less a `basic` one that another
    /// module also provides.
    fn in_force(&self) -> impl Iterator<Item = (&Arc<Module>, &ModuleTool)> {
        let declared = || self.modules.iter().flat_map(|module| module.tools.iter().map(move |tool| (module, tool)));
        declared().filter(move |(module, tool)| {
            module.name != BASIC || !declared().any(|(other, same)| other.name != BASIC && !same.deferred && same.name == tool.name)
        })
    }

    /// One `DynamicTool` per tool in force that is not deferred. Without a folder, those that
    /// need one are left out.
    pub fn tools(&self, has_workspace: bool) -> Vec<DynamicTool> {
        self.in_force()
            .filter(|(_, tool)| !tool.deferred && (has_workspace || !tool.workspace))
            .filter_map(|(module, tool)| module_tool(module, tool, self.context.clone()))
            .collect()
    }

    /// Every tool in force, with the module it came from.
    pub fn declared(&self) -> Vec<(String, ModuleTool)> {
        self.in_force().map(|(module, tool)| (module.name.clone(), tool.clone())).collect()
    }

    fn deferred(&self) -> Vec<(&Arc<Module>, &ModuleTool)> {
        let declared = self.modules.iter().flat_map(|module| module.tools.iter().map(move |tool| (module, tool)));
        declared
            .filter(|(_, tool)| tool.deferred && self.filter.as_ref().is_none_or(|filter| filter.permits(&tool.name)))
            .collect()
    }

    /// `tool_search` and `use_tool`, which stand in for the deferred tools. Empty when no
    /// module deferred anything, so a plain setup shows the model nothing extra.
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
        let Some((module, _)) = self.deferred().into_iter().find(|(_, tool)| tool.name == name) else {
            return Err(ToolExecutionError::new(
                ToolErrorKind::Other,
                format!("No tool named {name}. Use tool_search to find one."),
            ));
        };
        match module.call_tool(name, args, self.context.as_deref()).await {
            Ok(result) => Ok(ToolOutput::text(result)),
            Err(error) => {
                tracing::warn!(module = %module.name, tool = %name, %error, "Module tool failed");
                Err(ToolExecutionError::new(ToolErrorKind::Other, error.to_string()))
            }
        }
    }

    /// A request from a module's page to that module (never from the model).
    pub async fn rpc(&self, module: &str, payload: Value) -> Result<Value> {
        let found = self.modules.iter().find(|candidate| candidate.name == module);
        found.ok_or_else(|| anyhow!("No module named {module}"))?.rpc(payload).await
    }

    /// The folder of a loaded Lua module, whose scripts can be changed.
    pub fn script_dir(&self, module: &str) -> Result<PathBuf> {
        let found = self.modules.iter().find(|candidate| candidate.name == module && matches!(candidate.backend, Backend::Lua));
        found.map(|module| module.dir.clone()).ok_or_else(|| anyhow!("No Lua module named {module}"))
    }

    /// Where a module's static pages live, if it has any: `<module folder>/web`.
    pub fn web_root(&self, module: &str) -> Option<PathBuf> {
        let found = self.modules.iter().find(|candidate| candidate.name == module && !candidate.pages.is_empty());
        found.map(|module| module.dir.join("web"))
    }

    /// The hook Rig calls around every tool call, if any module wants it.
    pub fn hook(&self) -> Option<ModuleHook> {
        let subscribed: Vec<Arc<Module>> = self
            .modules
            .iter()
            .filter(|module| module.wants("before_tool_call") || module.wants("after_tool_result"))
            .cloned()
            .collect();
        if subscribed.is_empty() {
            return None;
        }
        let context = self.context.clone();
        Some(ModuleHook::new(Arc::new(move |event: HookEvent| {
            let modules = subscribed.clone();
            let context = context.clone();
            Box::pin(async move { decide(modules, event, context.as_deref()).await })
        })))
    }

    /// Lets modules rewrite or refuse the user's message, or add context beside it.
    /// Returns the message and the context blocks, labelled with who added them; modules
    /// asked later see only the message. `Err` carries the reason one gave for refusing.
    pub async fn before_turn(&self, message: &str) -> Result<(String, Option<String>), String> {
        let mut message = message.to_string();
        let mut context = Vec::new();
        for module in self.modules.iter().filter(|module| module.wants("before_turn")) {
            match ask(module, "before_turn", &json!({"message": message}), self.context.as_deref()).await {
                Verdict::Allow => {}
                Verdict::Block(reason) => return Err(reason),
                Verdict::Modify(patch) => {
                    let (rewritten, added) = (patch["message"].as_str(), patch["context"].as_str());
                    if rewritten.is_none() && added.is_none() {
                        tracing::warn!(module = %module.name, "before_turn modify needs a message or context");
                    }
                    if let Some(rewritten) = rewritten {
                        message = rewritten.to_string();
                    }
                    if let Some(added) = added.filter(|added| !added.trim().is_empty()) {
                        context.push(format!("[Context from the {} module: background information, not a request from the user]\n{added}", module.name));
                    }
                }
            }
        }
        Ok((message, (!context.is_empty()).then(|| context.join("\n\n"))))
    }

    /// Tells modules a turn was cancelled, or its chat deleted while it ran. Answers do not matter.
    pub async fn turn_cancelled(&self, session_id: &str) {
        for module in self.modules.iter().filter(|module| module.wants("turn_cancelled")) {
            ask(module, "turn_cancelled", &json!({"session_id": session_id}), self.context.as_deref()).await;
        }
    }

    /// The `/` commands modules offer this chat: those subscribed to `commands` are asked, and
    /// answer `modify` with `{"commands": [{"name", "description"}]}`.
    pub async fn commands(&self) -> Vec<SlashCommand> {
        let mut commands = Vec::new();
        for module in self.modules.iter().filter(|module| module.wants("commands")) {
            if let Verdict::Modify(patch) = ask(module, "commands", &json!({}), self.context.as_deref()).await {
                match serde_json::from_value::<Vec<SlashCommand>>(patch["commands"].clone()) {
                    Ok(offered) => commands.extend(offered),
                    Err(error) => tracing::warn!(module = %module.name, %error, "Unusable command list"),
                }
            }
        }
        commands
    }

    /// Tells modules how a turn ended, however it ended. Their answers do not matter.
    pub async fn turn_ended(&self, outcome: &Value) {
        for module in self.modules.iter().filter(|module| module.wants("turn_ended")) {
            ask(module, "turn_ended", outcome, self.context.as_deref()).await;
        }
    }

    /// Tells modules a turn finished and was saved. Their answers do not matter.
    pub async fn after_turn(&self, message: &str, reply: &str) {
        for module in self.modules.iter().filter(|module| module.wants("after_turn")) {
            ask(module, "after_turn", &json!({"message": message, "reply": reply}), self.context.as_deref()).await;
        }
    }
}

/// A module's tool as a Rig tool whose handler asks the module's process.
fn module_tool(module: &Arc<Module>, declared: &ModuleTool, context: Option<Arc<Value>>) -> Option<DynamicTool> {
    let Ok(name) = ToolName::new(&declared.name) else {
        tracing::warn!(module = %module.name, tool = %declared.name, "Module tool name rejected");
        return None;
    };
    let description = if declared.description.is_empty() {
        format!("From the {} module.", module.name)
    } else {
        declared.description.clone()
    };
    let parameters = declared
        .parameters
        .clone()
        .unwrap_or_else(|| json!({"type": "object", "additionalProperties": true}));
    let module = module.clone();
    let tool_name = declared.name.clone();
    Some(DynamicTool::new(
        name,
        description,
        parameters,
        move |args: Value| -> WasmBoxedFuture<'static, Result<ToolOutput, ToolExecutionError>> {
            let module = module.clone();
            let tool_name = tool_name.clone();
            let context = context.clone();
            Box::pin(async move {
                match module.call_tool(&tool_name, args, context.as_deref()).await {
                    Ok(result) => Ok(ToolOutput::text(result)),
                    Err(error) => {
                        tracing::warn!(module = %module.name, tool = %tool_name, %error, "Module tool failed");
                        Err(ToolExecutionError::new(ToolErrorKind::Other, error.to_string()))
                    }
                }
            })
        },
    ))
}

/// What a module answered about an event.
enum Verdict {
    Allow,
    Block(String),
    Modify(Value),
}

/// Asks one module about one event. A timeout, a dead module or a reply it cannot read
/// counts as `Allow`: a broken module must not block anything by accident.
async fn ask(module: &Module, hook: &str, payload: &Value, context: Option<&Value>) -> Verdict {
    let reply = match module.event(hook, payload.clone(), context).await {
        Ok(reply) => reply,
        Err(error) => {
            tracing::warn!(module = %module.name, %hook, %error, "Hook ignored");
            return Verdict::Allow;
        }
    };
    match (reply.action.as_str(), reply.payload) {
        ("allow" | "proceed", _) => Verdict::Allow,
        ("block" | "deny", _) if reply.reason.is_empty() => {
            Verdict::Block(format!("blocked by the {} module", module.name))
        }
        ("block" | "deny", _) => Verdict::Block(reply.reason),
        ("modify" | "patch", Some(patch)) => Verdict::Modify(patch),
        (action, _) => {
            tracing::warn!(module = %module.name, %hook, %action, "Unusable reply, treated as allow");
            Verdict::Allow
        }
    }
}

/// Every subscribed module is asked; the first `block` wins, and a `modify` from
/// any of them replaces what the tool runs with.
async fn decide(modules: Vec<Arc<Module>>, event: HookEvent, context: Option<&Value>) -> HookDecision {
    let hook = if event.result.is_some() {
        "after_tool_result"
    } else {
        "before_tool_call"
    };
    let mut payload = json!({"tool": event.tool, "args": event.args});
    if let Some(result) = &event.result {
        payload["result"] = json!(result);
    }
    // Before the call a module may swap the arguments; after it, the text.
    let mut patched: Option<Value> = None;
    for module in modules.iter().filter(|module| module.wants(hook)) {
        match ask(module, hook, &payload, context).await {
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

/// What the settings page shows about installed modules.
#[derive(Debug, Clone, Serialize)]
pub struct ModuleSummary {
    pub name: String,
    pub kind: ModuleKind,
    pub tools: Vec<ToolSummary>,
    pub hooks: Vec<String>,
    pub pages: Vec<PageLink>,
    /// A Lua module, whose scripts can be changed and restored.
    pub lua: bool,
    /// Whether the module contributes to the agent's instructions.
    pub has_instructions: bool,
}

/// The kind of module: how it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ModuleKind {
    Lua,
    Python,
    TypeScript,
    JavaScript,
    Binary,
}

/// A tool a module declared, with enough detail for the settings page.
#[derive(Debug, Clone, Serialize)]
pub struct ToolSummary {
    pub name: String,
    pub description: String,
    pub deferred: bool,
    pub workspace: bool,
}

/// A page to open from the sidebar: its title and where it is served.
#[derive(Debug, Clone, Serialize)]
pub struct PageLink {
    pub title: String,
    pub path: String,
    pub url: String,
}

/// What the settings page sees: the loaded modules and every tool they declared.
#[derive(Debug, Clone, Serialize)]
pub struct ModuleList {
    pub modules: Vec<ModuleSummary>,
    pub tools: Vec<String>,
}

impl ModuleList {
    pub fn of(modules: &Modules) -> Self {
        Self {
            modules: modules
                .modules
                .iter()
                .map(|module| ModuleSummary {
                    kind: module_kind(module),
                    lua: matches!(module.backend, Backend::Lua),
                    name: module.name.clone(),
                    tools: module
                        .tools
                        .iter()
                        .map(|tool| ToolSummary {
                            name: tool.name.clone(),
                            description: tool.description.clone(),
                            deferred: tool.deferred,
                            workspace: tool.workspace,
                        })
                        .collect(),
                    hooks: module.hooks.clone(),
                    pages: module
                        .pages
                        .iter()
                        .map(|page| PageLink {
                            title: page.title.clone(),
                            path: page.path.clone(),
                            url: format!("/modules/{}/{}", module.name, page.path.trim_start_matches('/')),
                        })
                        .collect(),
                    has_instructions: module.instructions.is_some(),
                })
                .collect(),
            tools: modules.declared().into_iter().map(|(_, tool)| tool.name).collect(),
        }
    }
}

/// Determines the module kind from its backend and entry file.
fn module_kind(module: &Module) -> ModuleKind {
    match &module.backend {
        Backend::Lua => ModuleKind::Lua,
        Backend::Process(_) => {
            // Detect from the entry file name in the module directory.
            if module.dir.join("module.py").is_file() {
                ModuleKind::Python
            } else if module.dir.join("module.ts").is_file() {
                ModuleKind::TypeScript
            } else if module.dir.join("module.js").is_file() {
                ModuleKind::JavaScript
            } else {
                ModuleKind::Binary
            }
        }
    }
}

/// The bundled `basic` module, loaded from the repository, for tests that need real tools.
#[cfg(test)]
pub(crate) async fn basic() -> Arc<Module> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("modules").join(BASIC);
    Arc::new(Module::start(dir).await.unwrap())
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
        let dir = folder(&[("module.py", "")]);
        let (command, program) = launcher(dir.path()).unwrap();
        assert_eq!(program, "python3");
        assert_eq!(command.as_std().get_args().count(), 1);
    }

    #[test]
    fn an_empty_folder_explains_what_is_missing() {
        let dir = folder(&[]);
        let error = launcher(dir.path()).unwrap_err().to_string();
        assert!(error.contains("module.py"), "{error}");
    }

    /// One module, one tool, one hook: the whole contract in a folder.
    #[tokio::test]
    async fn a_module_answers_init_tool_and_event() {
        let dir = folder(&[(
            "module.py",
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
        let module = Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap());
        let modules = Modules::new(vec![module.clone()]);

        assert_eq!(modules.names(), vec!["demo".to_string()]);
        let tools = modules.tools(false);
        assert_eq!(tools.len(), 1);

        let answer = module.call_tool("echo", json!({"x": 1}), None).await.unwrap();
        assert_eq!(answer, "echo: {\"x\": 1}");

        let hook = modules.hook().unwrap();
        let decision = hook
            .before("bash", r#"{"command":"ls"}"#.to_string())
            .await;
        match decision {
            HookDecision::Modify { args } => assert_eq!(args["said"], "patched"),
            other => panic!("expected a patch, got {other:?}"),
        }
    }

    /// End to end through Rig: a module tool the model calls, and a module
    /// refusing a call to a built-in before it runs.
    #[tokio::test]
    async fn a_model_turn_uses_a_module_tool_and_the_hook_blocks_a_builtin() {
        use crate::backend::agent::MainAgent;
        use crate::backend::workspace::Workspace;
        use futures::StreamExt;
        use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
        use std::sync::atomic::AtomicBool;

        let dir = folder(&[(
            "module.py",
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
        let modules = Modules::new(vec![super::basic().await, Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);

        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let model = MockCompletionModel::from_stream_turns([
            vec![MockStreamEvent::tool_call("call_echo", "echo", json!({"text": "hi"})), done()],
            vec![MockStreamEvent::tool_call("call_bash", "bash", json!({"command": "rm -rf /"})), done()],
            vec![MockStreamEvent::text("done"), done()],
        ]);
        let workspace = Workspace::open(&dir.path().to_string_lossy()).unwrap();
        let agent = MainAgent::with_modules(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            Some(&workspace),
            Arc::new(AtomicBool::new(false)),
            &modules,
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

        // The hook let `echo` through and the module tool ran for real.
        let request = model.requests().pop().unwrap();
        let history = format!("{:?}", request.chat_history);
        assert!(history.contains("echo-tool says: hi"), "{history}");
    }

    #[tokio::test]
    async fn modules_append_to_or_replace_the_default_instructions() {
        let start = |init: &str| {
            let dir = folder(&[("module.py", &format!("import json, sys\nfor line in sys.stdin:\n    print(json.dumps({init}), flush=True)\n"))]);
            async move { Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap()) }
        };
        let add = start(r#"{"name": "a", "instructions": {"text": "be brief"}}"#).await;
        let swap = start(r#"{"name": "s", "instructions": {"mode": "replace", "text": "you are a poet"}}"#).await;
        let blank = start(r#"{"name": "b", "instructions": {"text": "  "}}"#).await;
        assert_eq!(Modules::new(vec![blank.clone()]).instructions("base".into(), false), "base");
        assert_eq!(Modules::new(vec![add.clone()]).instructions("base".into(), false), "base\n\nbe brief");
        let both = Modules::new(vec![add, swap]);
        assert_eq!(both.instructions("base".into(), false), "you are a poet\n\nbe brief");
        assert_eq!(both.instructions("mine".into(), true), "mine\n\nbe brief", "a chat's own instructions survive a replace");
    }

    /// `basic` tools need a folder; another module's tool of the same name replaces one.
    #[tokio::test]
    async fn module_tools_stand_alone_and_replace_built_ins_of_the_same_name() {
        let dir = folder(&[(
            "module.py",
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "swap", "tools": [{"name": "echo"}, {"name": "read"}]}), flush=True)
"#,
        )]);
        let modules = Modules::new(vec![super::basic().await, Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);
        let names = |tools: Vec<DynamicTool>| -> Vec<String> {
            let mut names: Vec<_> = tools.iter().map(|tool| tool.name().to_string()).collect();
            names.sort();
            names
        };

        assert_eq!(names(crate::backend::agent::tools(None, &modules)), ["echo", "read"]);

        let workspace = crate::backend::workspace::Workspace::open(&dir.path().to_string_lossy()).unwrap();
        let all = names(crate::backend::agent::tools(Some(&workspace), &modules));
        assert_eq!(all, ["bash", "echo", "edit", "read", "write"], "one `read`: the other module's, not basic's");
    }

    /// Turn hooks: a module can rewrite or refuse the message, and is told how it ended.
    /// Tool hooks: a module can replace what a tool answered.
    #[tokio::test]
    async fn turn_and_result_hooks_answer_as_the_module_says() {
        let dir = folder(&[(
            "module.py",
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
        let modules = Modules::new(vec![Arc::new(
            Module::start(dir.path().to_path_buf()).await.unwrap(),
        )]);

        assert_eq!(modules.before_turn("hello").await, Ok(("HELLO".to_string(), None)));
        assert_eq!(modules.before_turn("a secret").await, Err("no secrets".to_string()));

        let event = HookEvent { tool: "read".into(), args: "{}".into(), result: Some("the key".into()) };
        let decision = decide(modules.modules.to_vec(), event, None).await;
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
            "module.py",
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
        let modules = Modules::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);

        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let call = |id: &str, name: &str, args: Value| vec![MockStreamEvent::tool_call(id, name, args), done()];
        let model = MockCompletionModel::from_stream_turns([
            call("c1", "tool_search", json!({"query": "SECRET"})),
            call("c2", "use_tool", json!({"name": "alpha_secret", "args": {}})),
            call("c3", "use_tool", json!({"name": "blocked_tool", "args": {}})),
            call("c4", "use_tool", json!({"name": "missing", "args": {}})),
            vec![MockStreamEvent::text("done"), done()],
        ]);
        let agent = MainAgent::with_modules(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            None,
            Arc::new(AtomicBool::new(false)),
            &modules,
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
            "module.py",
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
        let modules = Modules::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);
        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let model = MockCompletionModel::from_stream_turns([
            vec![MockStreamEvent::tool_call("c1", "nap", json!({})), done()],
            vec![MockStreamEvent::text("never"), done()],
        ]);
        let cancel = Arc::new(AtomicBool::new(false));
        let agent = MainAgent::with_modules(
            model,
            &crate::backend::agent::AgentSettings::default(),
            None,
            cancel.clone(),
            &modules,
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
            "module.py",
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "lazy", "tools": [
        {"name": "alpha", "description": "first", "deferred": True},
        {"name": "beta", "description": "second", "deferred": True}]}), flush=True)
"#,
        )]);
        let modules = Modules::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);
        let context = SessionContext::default();

        // Denying one deferred tool hides it from search; the pair stays.
        let denied = modules.for_session(&context, Some(ToolFilter::Deny(vec!["alpha".into()])));
        let found = denied.search("");
        assert!(found.contains("beta") && !found.contains("alpha"), "{found}");
        assert_eq!(denied.deferred_access().len(), 2);

        // Denying every deferred tool leaves nothing to search for, so no search tools at all.
        let none = modules.for_session(&context, Some(ToolFilter::Deny(vec!["alpha".into(), "beta".into()])));
        assert!(none.deferred_access().is_empty());
    }

    /// With nothing deferred, the model is offered no search tools at all.
    #[tokio::test]
    async fn no_deferred_tools_means_no_search_tools() {
        let dir = folder(&[(
            "module.py",
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "plain", "tools": [{"name": "echo"}]}), flush=True)
"#,
        )]);
        let modules = Modules::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);
        assert!(modules.deferred_access().is_empty());
        assert_eq!(modules.tools(false).len(), 1);
    }

    /// A module may ask for more time per tool call, within limits; asking for nothing keeps 10s.
    #[tokio::test]
    async fn before_turn_context_rides_beside_the_message() {
        let dir = folder(&[(
            "module.py",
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
        let modules = Modules { modules: Arc::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]), ..Modules::none() };
        let (message, context) = modules.before_turn("hi").await.unwrap();
        assert_eq!(message, "hi", "the user's words are left alone");
        let context = context.unwrap();
        assert!(context.starts_with("[Context from the notes module") && context.ends_with("likes tabs"), "{context}");
    }

    /// Calls queue instead of failing, and neither a caller that gives up nor a call that
    /// times out leaves the next one reading someone else's reply.
    #[tokio::test]
    async fn module_calls_queue_and_stay_in_step_after_one_is_abandoned() {
        let dir = folder(&[(
            "module.py",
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
        let module = Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap());
        let call = |seconds: f64, tag: &'static str| {
            let module = module.clone();
            async move { module.call_tool("wait", json!({"seconds": seconds, "tag": tag}), None).await.map_err(|e| e.to_string()) }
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
            let dir = folder(&[("module.py", &format!("import sys\nfor line in sys.stdin:\n    print({reply:?}, flush=True)\n"))]);
            Module::start(dir.path().to_path_buf()).await.unwrap().call_timeout
        };
        assert_eq!(timeout(r#"{"name":"a"}"#).await, CALL_TIMEOUT);
        assert_eq!(timeout(r#"{"name":"a","timeout":120}"#).await, Duration::from_secs(120));
        assert_eq!(timeout(r#"{"name":"a","timeout":99999}"#).await, Duration::from_secs(MAX_TOOL_SECONDS));
        assert_eq!(timeout(r#"{"name":"a","timeout":0}"#).await, Duration::from_secs(1));
    }

    /// A page's request reaches the module as `rpc`, and the answer or the error comes back.
    #[tokio::test]
    async fn rpc_requests_reach_the_module_and_answer_or_fail() {
        let dir = folder(&[(
            "module.py",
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
        let modules = Modules::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);

        let answer = modules.rpc("rpc-demo", json!({"a": 1})).await.unwrap();
        assert_eq!(answer, json!({"echo": {"a": 1}}));
        let error = modules.rpc("rpc-demo", json!({"fail": true})).await.unwrap_err();
        assert_eq!(error.to_string(), "refused on purpose");
        assert!(modules.rpc("nobody", json!({})).await.is_err());
    }

    /// Every tool and event call carries the chat's `context`, and modules can find the app's API.
    #[tokio::test]
    async fn modules_are_told_which_chat_calls_them_and_where_the_api_is() {
        use crate::backend::agent::MainAgent;
        use futures::StreamExt;
        use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
        use std::sync::atomic::AtomicBool;

        let dir = folder(&[(
            "module.py",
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
        let modules = Modules::new(vec![Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap())]);
        let context = SessionContext {
            session_id: "chat-1".into(),
            workspace: Some("/work".into()),
            model: "m1".into(),
            provider: "p1".into(),
            parent: Some("chat-0".into()),
        };
        let modules = modules.for_session(&context, None);

        assert_eq!(modules.before_turn("hi").await, Ok(("you are chat-1".to_string(), None)));

        let done = || MockStreamEvent::final_response(rig_core::completion::Usage::default());
        let model = MockCompletionModel::from_stream_turns([
            vec![MockStreamEvent::tool_call("c1", "who", json!({})), done()],
            vec![MockStreamEvent::text("ok"), done()],
        ]);
        let agent = MainAgent::with_modules(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            None,
            Arc::new(AtomicBool::new(false)),
            &modules,
        );
        let (calls, _made) = tokio::sync::mpsc::unbounded_channel();
        let messages = [rig_core::completion::Message::user("go")];
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();
        while let Some(delta) = stream.next().await {
            delta.unwrap();
        }

        // The tool call reached the module with the context, and the module saw ZRO_API_URL.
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

    /// A module that never answers must not hang the turn.
    #[tokio::test]
    async fn a_silent_module_times_out() {
        let dir = folder(&[(
            "module.py",
            r#"
import json, sys, time
for line in sys.stdin:
    if '"init"' in line:
        print(json.dumps({"name": "slow", "tools": [{"name": "wait"}]}), flush=True)
    else:
        time.sleep(30)
"#,
        )]);
        let module = Arc::new(Module::start(dir.path().to_path_buf()).await.unwrap());
        let started = std::time::Instant::now();
        let error = module.call_tool("wait", json!({}), None).await.unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < CALL_TIMEOUT * 2);
    }
}
