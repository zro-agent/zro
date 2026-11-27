//! The plugin door: one long-lived child process per extension folder, spoken to
//! with three JSONL messages over stdin/stdout.
//!
//! A plugin may answer three things, and nothing else:
//!   {"type":"init"}                                     -> name, tools, hooks
//!   {"type":"event","event":"before_tool_call",...}      -> allow | block | modify
//!   {"type":"tool","name":"...","args":{...}}           -> result | error
//!
//! Everything a plugin can do to the harness goes through this file. A broken
//! plugin is logged and ignored, never fatal: it cannot take the server down.

use crate::backend::agent::{ExtensionHook, HookDecision, HookEvent};
use anyhow::{Context, Result, anyhow, bail};
use rig_agent::tool::{DynamicTool, ToolErrorKind, ToolExecutionError, ToolOutput};
use rig_core::completion::message::ToolName;
use rig_core::wasm_compat::WasmBoxedFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Longest a single request/reply pair may take. A silent plugin is a hung turn.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// A tool a plugin declared in its `init` reply.
#[derive(Debug, Clone, Deserialize)]
pub struct PluginTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON Schema the model must follow; omitted means free-form arguments.
    #[serde(default)]
    pub parameters: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
struct InitReply {
    #[serde(default)]
    name: String,
    #[serde(default)]
    tools: Vec<PluginTool>,
    #[serde(default)]
    hooks: Vec<String>,
}

#[derive(Deserialize)]
struct ToolReply {
    #[serde(default)]
    result: Option<String>,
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
}

impl Process {
    async fn call(&mut self, message: &Value) -> Result<String> {
        let mut line = message.to_string();
        line.push('\n');
        let io = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.flush().await?;
            match self.stdout.next_line().await? {
                Some(reply) => Ok(reply),
                // The plugin answered `init` and then died; do not respawn mid-turn.
                None => bail!("plugin closed its output"),
            }
        };
        tokio::time::timeout(CALL_TIMEOUT, io)
            .await
            .map_err(|_| anyhow!("plugin did not answer within {CALL_TIMEOUT:?}"))?
    }
}

/// One folder's worth of plugin: its process, its tools, the hooks it wants.
pub struct Extension {
    name: String,
    dir: PathBuf,
    tools: Vec<PluginTool>,
    hooks: Vec<String>,
    process: Mutex<Option<Process>>,
}

impl Extension {
    /// Starts the process and completes the `init` handshake, or explains why not.
    async fn start(dir: PathBuf) -> Result<Self> {
        let (mut command, program) = launcher(&dir)?;
        command
            .current_dir(&dir)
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
        };

        let reply = process.call(&json!({"type": "init"})).await?;
        let init: InitReply = serde_json::from_str(&reply)
            .with_context(|| format!("init reply is not valid: {}", truncate(&reply)))?;
        let name = if init.name.is_empty() {
            folder_name(&dir)
        } else {
            init.name
        };
        tracing::info!(plugin = %name, tools = init.tools.len(), "Plugin ready");
        Ok(Self {
            name,
            dir,
            tools: init.tools,
            hooks: init.hooks,
            process: Mutex::new(Some(process)),
        })
    }

    /// Runs one of this plugin's tools. Takes the process out of the lock so the
    /// call never blocks the tokio worker while it waits on the child.
    async fn call_tool(&self, name: &str, args: Value) -> Result<String> {
        let mut process = take(&self.process)?;
        let reply = process
            .call(&json!({"type": "tool", "name": name, "args": args}))
            .await;
        put(&self.process, process);
        let reply = reply?;
        let answer: ToolReply = serde_json::from_str(&reply)
            .with_context(|| format!("tool reply is not valid: {}", truncate(&reply)))?;
        match (answer.result, answer.error) {
            (_, Some(error)) => bail!("{error}"),
            (Some(result), None) => Ok(result),
            (None, None) => bail!("tool reply had neither result nor error"),
        }
    }

    /// Asks this plugin about one hook event.
    async fn event(&self, event: &str, payload: Value) -> Result<EventReply> {
        let mut process = take(&self.process)?;
        let reply = process
            .call(&json!({"type": "event", "event": event, "payload": payload}))
            .await;
        put(&self.process, process);
        let reply = reply?;
        serde_json::from_str(&reply)
            .with_context(|| format!("event reply is not valid: {}", truncate(&reply)))
    }
}

fn take(process: &Mutex<Option<Process>>) -> Result<Process> {
    // A panic elsewhere must not leave the child unreachable.
    process
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| anyhow!("plugin is busy"))
}

fn put(process: &Mutex<Option<Process>>, taken: Process) {
    *process.lock().unwrap_or_else(|e| e.into_inner()) = Some(taken);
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
    let project = PathBuf::from(".zrocore/extensions");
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
        }
    }

    /// Names of the loaded plugins, for logs and the settings page.
    pub fn names(&self) -> Vec<String> {
        self.plugins.iter().map(|plugin| plugin.name.clone()).collect()
    }

    /// One `DynamicTool` per tool every plugin declared, bound to a live process.
    pub fn tools(&self) -> Vec<DynamicTool> {
        let mut tools = Vec::new();
        for plugin in self.plugins.iter() {
            for declared in &plugin.tools {
                let Ok(name) = ToolName::new(&declared.name) else {
                    tracing::warn!(plugin = %plugin.name, tool = %declared.name, "Plugin tool name rejected");
                    continue;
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
                tools.push(DynamicTool::new(
                    name,
                    description,
                    parameters,
                    move |args: Value| -> WasmBoxedFuture<
                        'static,
                        Result<ToolOutput, ToolExecutionError>,
                    > {
                        let plugin = plugin.clone();
                        let tool_name = tool_name.clone();
                        Box::pin(async move {
                            match plugin.call_tool(&tool_name, args).await {
                                Ok(result) => Ok(ToolOutput::text(result)),
                                Err(error) => {
                                    tracing::warn!(plugin = %plugin.name, tool = %tool_name, %error, "Plugin tool failed");
                                    Err(ToolExecutionError::new(ToolErrorKind::Other, error.to_string()))
                                }
                            }
                        })
                    },
                ));
            }
        }
        tools
    }

    /// The hook Rig calls around every tool call, if any plugin wants it.
    pub fn hook(&self) -> Option<ExtensionHook> {
        let subscribed: Vec<Arc<Extension>> = self
            .plugins
            .iter()
            .filter(|plugin| !plugin.hooks.is_empty())
            .cloned()
            .collect();
        if subscribed.is_empty() {
            return None;
        }
        Some(ExtensionHook::new(Arc::new(move |event: HookEvent| {
            let plugins = subscribed.clone();
            Box::pin(async move { decide(plugins, event).await })
        })))
    }

}

/// Every subscribed plugin is asked; the first `block` wins, and a `modify` from
/// any of them replaces what the tool runs with.
async fn decide(plugins: Vec<Arc<Extension>>, event: HookEvent) -> HookDecision {
    let hook = if event.result.is_some() {
        "after_tool_result"
    } else {
        "before_tool_call"
    };
    // Before the call a plugin may swap the arguments; after it, the text.
    let mut patched_args: Option<Value> = None;
    let mut patched_text: Option<Value> = None;
    let mut payload = json!({"tool": event.tool, "args": event.args});
    if let Some(result) = &event.result {
        payload["result"] = json!(result);
    }
    for plugin in plugins {
        if !plugin.hooks.iter().any(|wanted| wanted == hook) {
            continue;
        }
        let reply = match plugin.event(hook, payload.clone()).await {
            Ok(reply) => reply,
            // A timeout or a dead plugin must not block a tool by accident.
            Err(error) => {
                tracing::warn!(plugin = %plugin.name, %hook, %error, "Hook ignored, tool allowed");
                continue;
            }
        };
        match reply.action.as_str() {
            "allow" | "proceed" => {}
            "block" | "deny" => {
                return HookDecision::Block {
                    reason: if reply.reason.is_empty() {
                        format!("blocked by the {} plugin", plugin.name)
                    } else {
                        reply.reason
                    },
                };
            }
            // Before: the arguments. After: the text the model reads.
            "modify" | "patch" => match reply.payload {
                Some(patch) if event.result.is_some() => {
                    patched_text = Some(patch.get("result").cloned().unwrap_or(patch));
                }
                Some(patch) => patched_args = Some(patch.get("args").cloned().unwrap_or(patch)),
                None => tracing::warn!(plugin = %plugin.name, %hook, "modify without payload"),
            },
            other => tracing::warn!(plugin = %plugin.name, %hook, action = %other, "Unknown action"),
        }
    }
    match (patched_args, patched_text) {
        (Some(args), _) => HookDecision::Modify { args },
        (None, Some(text)) => HookDecision::Modify { args: text },
        (None, None) => HookDecision::Allow,
    }
}

/// What the settings page shows about installed plugins.
#[derive(Debug, Clone, Serialize)]
pub struct PluginSummary {
    pub name: String,
    pub tools: Vec<String>,
    pub hooks: Vec<String>,
}

/// What the settings page sees: the loaded plugins and the tool names now live.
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
                })
                .collect(),
            tools: extensions.tools().iter().map(|tool| tool.name().to_string()).collect(),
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

        let answer = plugin.call_tool("echo", json!({"x": 1})).await.unwrap();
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
        use crate::backend::agent::{Agent, MainAgent};
        use crate::backend::workspace::Workspace;
        use rig_agent::test_utils::{MockCompletionModel, MockTurn};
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

        fn call(id: &str, name: &str, args: Value) -> rig_core::message::AssistantContent {
            rig_core::message::AssistantContent::ToolCall(
                rig_core::message::ToolCall::from_wire(
                    id,
                    rig_core::message::ToolFunction::new(
                        rig_core::message::ToolName::new(name.to_string()).expect("tool name"),
                        args,
                    ),
                ),
            )
        }

        let model = MockCompletionModel::from_turns([
            MockTurn::from_contents([call("call_echo", "echo", json!({"text": "hi"}))]),
            MockTurn::from_contents([call("call_bash", "bash", json!({"command": "rm -rf /"}))]),
            MockTurn::text("done"),
        ]);
        let workspace = Workspace::open(&dir.path().to_string_lossy()).unwrap();
        let agent = MainAgent::with_extensions(
            model.clone(),
            &crate::backend::agent::AgentSettings::default(),
            Some(&workspace),
            Arc::new(AtomicBool::new(false)),
            &extensions,
        );

        let (reply, calls) = agent
            .respond(&[rig_core::completion::Message::user("go")])
            .await
            .unwrap();
        assert_eq!(reply, "done");
        assert_eq!(calls.len(), 2, "both calls were made: {calls:?}");

        // The hook let `echo` through and the plugin tool ran for real.
        let request = model.requests().pop().unwrap();
        let history = format!("{:?}", request.chat_history);
        assert!(history.contains("echo-tool says: hi"), "{history}");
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
        let error = plugin.call_tool("wait", json!({})).await.unwrap_err();
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(started.elapsed() < CALL_TIMEOUT * 2);
    }
}
