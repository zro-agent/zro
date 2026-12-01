use anyhow::{Result, anyhow, bail};
use async_stream::stream;
use futures::{StreamExt, future::BoxFuture};
use rig_agent::agent::{
    MultiTurnStreamItem, StreamingResult,
    hook::{AgentHook, DispatchAction, DispatchEvent, HookContext, OutcomeAction, OutcomeEvent},
};
use rig_agent::{
    Agent as RigAgent, AgentBuilder,
    tool::{DynamicTool, RegisteredTool, ToolErrorKind, ToolOutput},
};
use rig_core::{
    DynModel,
    completion::Message,
    effect::{Answered, EffectKind},
    error::{ErrorKind, ErrorReport},
    message::ToolCall,
    operation::Completion,
    streaming::{Item, StreamEvent},
    tool::ToolContext,
    wasm_compat::{WasmBoxedStream, WasmCompatSend},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::mpsc::UnboundedSender;

use crate::backend::{
    extensions::{Extensions, USE_TOOL},
    tools::ToolSet,
    workspace::Workspace,
};

/// Which tools one chat may use: only the listed ones, or everything but them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolFilter {
    Allow(Vec<String>),
    Deny(Vec<String>),
}

impl ToolFilter {
    pub fn permits(&self, tool: &str) -> bool {
        match self {
            Self::Allow(names) => names.iter().any(|name| name == tool),
            Self::Deny(names) => !names.iter().any(|name| name == tool),
        }
    }
}

/// What a hook may answer about one tool call: let it run, refuse it, or run it
/// with other arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum HookDecision {
    Allow,
    Block { reason: String },
    Modify { args: Value },
}

/// One hook event, as the plugin layer sees it. The same struct covers both
/// moments; `result` is set only after a tool has answered.
#[derive(Debug, Clone)]
pub struct HookEvent {
    pub tool: String,
    pub args: String,
    pub result: Option<String>,
}

/// The hook Rig calls around every tool call. Built by the plugin layer and
/// handed in as a closure, so this file never learns what a plugin is.
pub struct ExtensionHook {
    decide: Arc<dyn Fn(HookEvent) -> BoxFuture<'static, HookDecision> + Send + Sync>,
}

impl ExtensionHook {
    pub fn new(
        decide: Arc<dyn Fn(HookEvent) -> BoxFuture<'static, HookDecision> + Send + Sync>,
    ) -> Self {
        Self { decide }
    }

    /// Asks the plugins before a tool runs, the way Rig will.
    #[cfg(test)]
    pub async fn before(&self, tool: &str, args: String) -> HookDecision {
        (self.decide)(HookEvent {
            tool: tool.to_string(),
            args,
            result: None,
        })
        .await
    }
}

impl AgentHook for ExtensionHook {
    fn on_dispatch(
        &self,
        _context: &HookContext,
        event: DispatchEvent<'_>,
    ) -> impl Future<Output = DispatchAction> + WasmCompatSend {
        // Only tool calls are a plugin's business; completions go straight through.
        let call = tool_call(event.kind);
        let decide = self.decide.clone();
        async move {
            let Some((name, args)) = call else {
                return DispatchAction::Proceed;
            };
            // A `use_tool` call is shown to plugins as the tool it runs.
            let inner = unwrap_use_tool(&name, &args);
            let (seen, seen_args) = match &inner {
                Some((tool, tool_args)) => (tool.clone(), tool_args.to_string()),
                None => (name.clone(), args.clone()),
            };
            match (decide)(HookEvent {
                tool: seen.clone(),
                args: seen_args,
                result: None,
            })
            .await
            {
                HookDecision::Allow => DispatchAction::Proceed,
                HookDecision::Block { reason } => {
                    tracing::info!(tool = %seen, %reason, "Plugin blocked a tool call");
                    DispatchAction::Deny(ErrorReport::new(
                        ErrorKind::Tool(ToolErrorKind::PermissionDenied),
                        reason,
                    ))
                }
                // A patch keeps the tool's name; only its arguments change.
                HookDecision::Modify { args } => {
                    let args = if inner.is_some() { serde_json::json!({"name": seen, "args": args}) } else { args };
                    DispatchAction::Patch(EffectKind::ToolCall { name, args: args.to_string() })
                }
            }
        }
    }

    fn on_outcome(
        &self,
        _context: &HookContext,
        event: OutcomeEvent<'_>,
    ) -> impl Future<Output = OutcomeAction> + WasmCompatSend {
        let call = tool_call(event.kind);
        // Only a tool that actually answered can have its answer replaced.
        let answered = match (event.outcome, call) {
            (Ok(Answered::ToolResult { result }), Some((name, args))) => Some((
                // Plugins see the tool a `use_tool` call ran, not the wrapper.
                unwrap_use_tool(&name, &args).map_or((name, args), |(tool, tool_args)| (tool, tool_args.to_string())),
                result
                    .output()
                    .as_content()
                    .iter()
                    .map(|part| part.to_text("[image]"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                result.clone(),
            )),
            _ => None,
        };
        let decide = self.decide.clone();
        async move {
            let Some(((name, args), seen, original)) = answered else {
                return OutcomeAction::Proceed;
            };
            match (decide)(HookEvent {
                tool: name,
                args,
                result: Some(seen),
            })
            .await
            {
                HookDecision::Allow | HookDecision::Block { .. } => OutcomeAction::Proceed,
                // `modify` after the fact replaces the text the model reads.
                HookDecision::Modify { args } => OutcomeAction::Replace(Ok(Answered::ToolResult {
                    result: original
                        .with_output(ToolOutput::text(args.as_str().unwrap_or_default())),
                })),
            }
        }
    }
}

/// The tool a `use_tool` call runs and its arguments, or `None` for any other call.
fn unwrap_use_tool(name: &str, args: &str) -> Option<(String, Value)> {
    if name != USE_TOOL {
        return None;
    }
    let wrapper: Value = serde_json::from_str(args).ok()?;
    let tool = wrapper["name"].as_str()?.to_string();
    Some((tool, wrapper.get("args").cloned().unwrap_or_else(|| serde_json::json!({}))))
}

/// The tool name and raw arguments of a tool-call effect, or `None`.
fn tool_call(kind: &EffectKind) -> Option<(String, String)> {
    match kind {
        EffectKind::ToolCall { name, args } => Some((name.clone(), args.clone())),
        _ => None,
    }
}

/// One call the model asked for in a finished turn, recorded after the reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolCallRecord {
    /// The call's id; its result carries the same one.
    pub id: String,
    pub name: String,
    pub args: String,
    /// `None` when the call is announced; `Some` on the record that reports what it returned.
    pub result: Option<String>,
}

/// Longest tool result the chat keeps and shows; the model still got all of it.
const RESULT_LIMIT: usize = 4000;

/// The text of a tool result, cut to `RESULT_LIMIT` characters.
fn result_text(result: &rig_core::message::ToolResult) -> String {
    use rig_core::message::ToolResultContent::{Image, Json, Text};
    let text = result
        .content
        .iter()
        .map(|part| match part {
            Text(text) => text.text.clone(),
            Json { value } => value.to_string(),
            Image(_) => "[image]".to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    match text.char_indices().nth(RESULT_LIMIT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

const DEFAULT_MAIN_PREAMBLE: &str = "\
You are zro, an agent that gets things done by reading, writing and editing files and running commands in the user's workspace folder.

- Look before you change anything.
- Make the smallest change that solves the task.
- Say plainly what you did and what you could not check.
- Ask when a request is unclear or would destroy something.
- To build a plugin, read public/docs/building-extensions.md in the zrocore project.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSettings {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            name: "zro".into(),
            description: "Helps with files and commands in the chosen workspace.".into(),
            instructions: DEFAULT_MAIN_PREAMBLE.into(),
        }
    }
}

pub fn validate_agent_settings(settings: &AgentSettings) -> Result<()> {
    anyhow::ensure!(
        !settings.name.trim().is_empty() && settings.name.chars().count() <= 80,
        "agent name is required and must be at most 80 characters"
    );
    anyhow::ensure!(
        !settings.description.trim().is_empty() && settings.description.chars().count() <= 500,
        "agent description is required and must be at most 500 characters"
    );
    anyhow::ensure!(
        !settings.instructions.trim().is_empty() && settings.instructions.chars().count() <= 20_000,
        "agent instructions are required and must be at most 20,000 characters"
    );
    Ok(())
}

pub struct MainAgent {
    runtime: RigAgent,
    cancel: Arc<AtomicBool>,
    /// Tokens the model's context held after the last run, as the provider counted them; 0 if it did not.
    used: Arc<AtomicU64>,
}

impl MainAgent {
    /// Same agent, plus whatever the plugins offer: their tools and their hook.
    pub fn with_extensions(
        model: impl Into<DynModel<Completion>>,
        settings: &AgentSettings,
        workspace: Option<&Workspace>,
        cancel: Arc<AtomicBool>,
        extensions: &Extensions,
    ) -> Self {
        let model = model.into();
        let mut builder = AgentBuilder::new(model.clone())
            .additional_params(serde_json::json!({"stream": false}));
        for tool in tools(workspace, extensions) {
            builder = builder.dynamic_tool(tool);
        }
        if let Some(hook) = extensions.hook() {
            builder = builder.add_hook(hook);
        }
        let runtime = builder
            .name(settings.name.clone())
            .description(settings.description.clone())
            .preamble(match workspace {
                Some(workspace) => format!("{}\n\n{}", settings.instructions, workspace.context()),
                None => settings.instructions.clone(),
            })
            .build();

        Self { runtime, cancel, used: Arc::default() }
    }

    /// Tokens the context held after the last run (the last request's prompt plus its reply).
    pub fn used_tokens(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// Runs the turn, text arriving as it is written; the calls the model makes land in `calls`.
    pub fn respond_stream<'a>(
        &'a self,
        messages: &'a [Message],
        calls: UnboundedSender<ToolCallRecord>,
    ) -> BoxFuture<'a, Result<WasmBoxedStream<'static, Result<String, String>>>> {
        Box::pin(async move {
            let (prompt, history) = messages
                .split_last()
                .ok_or_else(|| anyhow!("agent input must include a prompt"))?;
            // The runtime streams too, so tool calls still run between model turns.
            let mut stream: StreamingResult = self
                .runtime
                .prompt(prompt.clone())
                .max_turns(64)
                .history(history.iter().cloned())
                .stream();
            let cancel = self.cancel.clone();
            let used = self.used.clone();
            used.store(0, Ordering::Relaxed);
            let items = stream! {
                loop {
                    // Dropping the stream is the only way to stop a run mid-flight. Waiting on
                    // the flag as well as the next item stops a long tool call, not just text.
                    let item = tokio::select! {
                        item = stream.next() => item,
                        () = cancelled(&cancel) => return,
                    };
                    let Some(item) = item else { break };
                    match item {
                        Ok(MultiTurnStreamItem::StreamAssistantItem(
                            Item::Event(StreamEvent::Text { text, .. }),
                        )) => yield Ok(text),
                        // Rig runs these calls itself; recording them keeps the next turn honest.
                        Ok(MultiTurnStreamItem::ToolCall { tool_call }) => {
                            // The reader may be gone; a lost record is not a failed turn.
                            calls.send(record(&tool_call)).ok();
                        }
                        // What the call returned, under the same id as the call.
                        Ok(MultiTurnStreamItem::ToolResult { tool_result }) => {
                            calls.send(ToolCallRecord {
                                id: tool_result.call.to_string(),
                                name: tool_result.name.to_string(),
                                args: String::new(),
                                result: Some(result_text(&tool_result)),
                            }).ok();
                        }
                        Ok(MultiTurnStreamItem::FinalResponse(response)) => {
                            // The last request carries the whole context; the run's total would count it once per call.
                            if let Some(usage) = response.completion_calls.last().map(|call| &call.usage) {
                                used.store(usage.input_tokens.unwrap_or(0) + usage.output_tokens.unwrap_or(0), Ordering::Relaxed);
                            }
                        }
                        Ok(_) => continue,
                        Err(error) => {
                            yield Err(error.to_string());
                            return;
                        }
                    }
                }
            };
            Ok(Box::pin(items) as WasmBoxedStream<'static, _>)
        })
    }

}

/// Resolves once a cancel request has been made, checking a few times a second.
async fn cancelled(flag: &AtomicBool) {
    while !flag.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Built-in tools when there is a folder to work in, plus the plugins' tools. A plugin
/// tool replaces a built-in of the same name, so any tool can be swapped out.
pub(crate) fn tools(workspace: Option<&Workspace>, extensions: &Extensions) -> Vec<DynamicTool> {
    let mut tools = workspace.map(|workspace| ToolSet::new(workspace).tools()).unwrap_or_default();
    let plugin_tools = extensions.tools();
    tools.retain(|tool| !plugin_tools.iter().any(|plugin| plugin.name() == tool.name()));
    tools.extend(plugin_tools);
    tools.extend(extensions.deferred_access());
    // A chat's own allow/deny list applies to everything above, `tool_search` and `use_tool` too.
    if let Some(filter) = extensions.tool_filter() {
        tools.retain(|tool| filter.permits(&tool.name().to_string()));
    }
    tools
}

/// Runs one tool outside a model turn, for a plugin's script. The chat's tool list and the
/// plugins' hooks apply as they do to the model's own calls; a deferred tool is run the way
/// the model runs it, through `use_tool`.
pub(crate) async fn run_tool(workspace: Option<&Workspace>, extensions: &Extensions, name: &str, mut args: Value) -> Result<String> {
    let hook = extensions.hook();
    if let Some(hook) = &hook {
        match (hook.decide)(HookEvent { tool: name.to_string(), args: args.to_string(), result: None }).await {
            HookDecision::Allow => {}
            HookDecision::Block { reason } => bail!("{reason}"),
            HookDecision::Modify { args: patched } => args = patched,
        }
    }
    let offered = tools(workspace, extensions);
    let by_name = |wanted: &str| offered.iter().find(|tool| tool.name().to_string() == wanted).cloned();
    let (tool, args) = match by_name(name) {
        Some(tool) => (tool, args),
        None => match by_name(USE_TOOL) {
            Some(tool) => (tool, serde_json::json!({"name": name, "args": args})),
            None => bail!("No tool named {name}"),
        },
    };
    let result = RegisteredTool::from_dynamic(tool).execute(args.to_string(), &mut ToolContext::default()).await;
    if let Some(error) = result.error() {
        bail!("{error}");
    }
    let mut text = result.output().as_content().iter().map(|part| part.to_text("[image]")).collect::<Vec<_>>().join("\n");
    if let Some(hook) = &hook
        && let HookDecision::Modify { args } =
            (hook.decide)(HookEvent { tool: name.to_string(), args: String::new(), result: Some(text.clone()) }).await
    {
        text = args.as_str().unwrap_or_default().to_string();
    }
    Ok(text)
}

/// What the chat shows for a call: a `use_tool` wrapper is recorded as the tool it ran.
fn record(call: &ToolCall) -> ToolCallRecord {
    let id = call.id.to_string();
    let name = call.function.name.to_string();
    let args = Value::Object(call.function.arguments.clone()).to_string();
    match unwrap_use_tool(&name, &args) {
        Some((tool, tool_args)) => ToolCallRecord { id, name: tool, args: tool_args.to_string(), result: None },
        None => ToolCallRecord { id, name, args, result: None },
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSettings, MainAgent, validate_agent_settings};
    use crate::backend::extensions::Extensions;
    use futures::StreamExt;
    use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
    use rig_core::completion::Message;

    #[test]
    fn agent_settings_require_each_field() {
        let settings = AgentSettings::default();
        assert!(validate_agent_settings(&settings).is_ok());
        assert!(
            validate_agent_settings(&AgentSettings {
                instructions: "   ".into(),
                ..settings
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn main_agent_streams_text_and_forwards_history() {
        let model = MockCompletionModel::from_stream_turns([[
            MockStreamEvent::text("answer"),
            MockStreamEvent::final_response(rig_core::completion::Usage::default()),
        ]]);
        let agent = MainAgent::with_extensions(
            model.clone(),
            &AgentSettings::default(),
            None,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            &Extensions::none(),
        );
        let messages = [
            Message::user("old question"),
            Message::assistant("old answer"),
            Message::user("current question"),
        ];

        let (calls, mut made) = tokio::sync::mpsc::unbounded_channel();
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();
        let mut deltas = String::new();
        while let Some(delta) = stream.next().await {
            deltas.push_str(&delta.unwrap());
        }
        assert_eq!(deltas, "answer");
        assert!(
            made.try_recv().is_err(),
            "no tools were called"
        );

        let request = model.requests().pop().unwrap();
        assert!(
            request
                .chat_history
                .iter()
                .any(|message| **message == Message::user("old question"))
        );
        assert!(
            request
                .chat_history
                .last()
                .is_some_and(|message| **message == Message::user("current question"))
        );
    }

    #[test]
    fn a_tool_filter_allows_only_the_listed_or_denies_only_the_listed() {
        let allow = super::ToolFilter::Allow(vec!["read".into()]);
        assert!(allow.permits("read") && !allow.permits("bash"));
        let deny = super::ToolFilter::Deny(vec!["bash".into()]);
        assert!(!deny.permits("bash") && deny.permits("read"));
        // The wire shape callers send.
        let parsed: super::ToolFilter = serde_json::from_str(r#"{"deny":["bash","write"]}"#).unwrap();
        assert_eq!(parsed, super::ToolFilter::Deny(vec!["bash".into(), "write".into()]));
        assert!(serde_json::from_str::<super::ToolFilter>(r#"{"allow":[],"deny":[]}"#).is_err());
    }

    #[test]
    fn a_chats_tool_list_limits_what_the_model_is_offered() {
        use crate::backend::extensions::SessionContext;
        let dir = tempfile::tempdir().unwrap();
        let workspace = crate::backend::workspace::Workspace::open(dir.path().to_str().unwrap()).unwrap();
        let names = |filter: Option<super::ToolFilter>| {
            let extensions = Extensions::none().for_session(&SessionContext::default(), filter);
            let mut names: Vec<String> =
                super::tools(Some(&workspace), &extensions).iter().map(|tool| tool.name().to_string()).collect();
            names.sort();
            names
        };
        assert_eq!(names(None), ["bash", "edit", "read", "write"]);
        assert_eq!(names(Some(super::ToolFilter::Allow(vec!["read".into(), "edit".into()]))), ["edit", "read"]);
        assert_eq!(names(Some(super::ToolFilter::Deny(vec!["bash".into(), "write".into()]))), ["edit", "read"]);
    }
}
