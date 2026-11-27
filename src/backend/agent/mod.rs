use anyhow::{Result, anyhow};
use async_stream::stream;
use futures::{StreamExt, future::BoxFuture};
use rig_agent::agent::{
    MultiTurnStreamItem, StreamingResult,
    hook::{AgentHook, DispatchAction, DispatchEvent, HookContext, OutcomeAction, OutcomeEvent},
};
use rig_agent::{
    Agent as RigAgent, AgentBuilder,
    tool::{ToolErrorKind, ToolOutput},
};
use rig_core::{
    DynModel,
    completion::Message,
    effect::{Answered, EffectKind},
    error::{ErrorKind, ErrorReport},
    message::ToolCall,
    operation::Completion,
    streaming::{Item, StreamEvent},
    wasm_compat::{WasmBoxedStream, WasmCompatSend},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
};

use crate::backend::{extensions::Extensions, workspace::Workspace};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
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
            match (decide)(HookEvent {
                tool: name.clone(),
                args: args.clone(),
                result: None,
            })
            .await
            {
                HookDecision::Allow => DispatchAction::Proceed,
                HookDecision::Block { reason } => {
                    tracing::info!(tool = %name, %reason, "Plugin blocked a tool call");
                    DispatchAction::Deny(ErrorReport::new(
                        ErrorKind::Tool(ToolErrorKind::PermissionDenied),
                        reason,
                    ))
                }
                // A patch keeps the tool's name; only its arguments change.
                HookDecision::Modify { args } => {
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
                name,
                args,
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
            let Some((name, args, seen, original)) = answered else {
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
                        .with_output(ToolOutput::text(args["result"].as_str().unwrap_or_default())),
                })),
            }
        }
    }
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
    pub name: String,
    pub args: String,
}

const DEFAULT_MAIN_PREAMBLE: &str =
    "You are the main agent for zro. Help the user with their requests and answer clearly.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSettings {
    pub name: String,
    pub description: String,
    pub instructions: String,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            name: "Main agent".into(),
            description: "General-purpose agent for the user's chat.".into(),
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

pub trait Agent: Send + Sync {
    fn metadata(&self) -> &AgentMetadata;
    /// Runs the turn and hands back the calls the model made along the way.
    fn respond<'a>(
        &'a self,
        messages: &'a [Message],
    ) -> BoxFuture<'a, Result<(String, Vec<ToolCallRecord>)>>;
    /// Same run as `respond`, but text arrives as it is written; calls land in `calls`.
    fn respond_stream<'a>(
        &'a self,
        messages: &'a [Message],
        calls: Sender<ToolCallRecord>,
    ) -> BoxFuture<'a, Result<WasmBoxedStream<'static, Result<String, String>>>>;
}

pub struct MainAgent {
    metadata: AgentMetadata,
    runtime: RigAgent,
    cancel: Arc<AtomicBool>,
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
        let metadata = AgentMetadata {
            id: "main-agent".into(),
            name: settings.name.clone(),
            description: settings.description.clone(),
        };
        let mut builder = AgentBuilder::new(model.clone())
            .additional_params(serde_json::json!({"stream": false}));
        if let Some(workspace) = workspace {
            for tool in crate::backend::tools::ToolSet::new_with(workspace, extensions).tools() {
                builder = builder.dynamic_tool(tool);
            }
        }
        if let Some(hook) = extensions.hook() {
            builder = builder.add_hook(hook);
        }
        let runtime = builder
            .name(metadata.name.clone())
            .description(metadata.description.clone())
            .preamble(match workspace {
                Some(workspace) => format!("{}\n\n{}", settings.instructions, workspace.context()),
                None => settings.instructions.clone(),
            })
            .build();

        Self {
            metadata,
            runtime,
            cancel,
        }
    }
}

impl Agent for MainAgent {
    fn metadata(&self) -> &AgentMetadata {
        &self.metadata
    }

    fn respond_stream<'a>(
        &'a self,
        messages: &'a [Message],
        calls: Sender<ToolCallRecord>,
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
            let items = stream! {
                while let Some(item) = stream.next().await {
                    // Dropping the stream is the only way to stop a run mid-flight.
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    match item {
                        Ok(MultiTurnStreamItem::StreamAssistantItem(
                            Item::Event(StreamEvent::Text { text, .. }),
                        )) => yield Ok(text),
                        // Rig runs these calls itself; recording them keeps the next turn honest.
                        Ok(MultiTurnStreamItem::ToolCall { tool_call }) => {
                            // The reader may be gone; a lost record is not a failed turn.
                            calls.send(record(&tool_call)).ok();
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

    fn respond<'a>(
        &'a self,
        messages: &'a [Message],
    ) -> BoxFuture<'a, Result<(String, Vec<ToolCallRecord>)>> {
        Box::pin(async move {
            let (prompt, history) = messages
                .split_last()
                .ok_or_else(|| anyhow!("agent input must include a prompt"))?;
            let response = self
                .runtime
                .prompt(prompt.clone())
                // One turn is the model reply; more are needed when it calls tools.
                .max_turns(64)
                .history(history.iter().cloned())
                .await?;
            let calls = response.messages().iter().flat_map(tool_calls).collect();
            Ok((response.output(), calls))
        })
    }
}

/// The calls a run message holds, if it holds any.
fn tool_calls(message: &Message) -> Vec<ToolCallRecord> {
    match message {
        Message::Assistant(message) => message
            .content
            .iter()
            .filter_map(|part| match part {
                rig_core::completion::message::AssistantContent::ToolCall(call) => {
                    Some(record(call))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn record(call: &ToolCall) -> ToolCallRecord {
    ToolCallRecord {
        name: call.function.name.to_string(),
        args: serde_json::Value::Object(call.function.arguments.clone()).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Agent, AgentSettings, MainAgent, validate_agent_settings};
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

        assert_eq!(agent.metadata().id, "main-agent");
        let (calls, made) = std::sync::mpsc::channel();
        let mut stream = agent.respond_stream(&messages, calls).await.unwrap();
        let mut deltas = String::new();
        while let Some(delta) = stream.next().await {
            deltas.push_str(&delta.unwrap());
        }
        assert_eq!(deltas, "answer");
        assert!(
            made.try_iter().collect::<Vec<_>>().is_empty(),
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
}
