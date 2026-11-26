use anyhow::{Result, anyhow};
use async_stream::stream;
use futures::{StreamExt, future::BoxFuture};
use rig_agent::agent::{MultiTurnStreamItem, StreamingResult};
use rig_agent::{Agent as RigAgent, AgentBuilder};
use rig_core::{
    DynModel,
    completion::Message,
    operation::Completion,
    streaming::{Item, StreamEvent},
    wasm_compat::WasmBoxedStream,
};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::workspace::Workspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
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

// shortcut: profiles are stored only, connect them to the main agent when delegation is implemented.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub model: String,
    pub instructions: String,
}

pub fn validate_agent_profiles(profiles: &[AgentProfile]) -> Result<()> {
    use std::collections::HashSet;

    anyhow::ensure!(profiles.len() <= 32, "at most 32 agents are allowed");
    let mut ids = HashSet::new();
    for profile in profiles {
        anyhow::ensure!(
            !profile.id.is_empty()
                && profile.id.len() <= 64
                && profile
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
                && profile.id != "main-agent",
            "agent id is invalid or reserved"
        );
        anyhow::ensure!(ids.insert(&profile.id), "agent ids must be unique");
        anyhow::ensure!(
            !profile.name.trim().is_empty() && profile.name.chars().count() <= 80,
            "agent name is required and must be at most 80 characters"
        );
        anyhow::ensure!(
            !profile.description.trim().is_empty() && profile.description.chars().count() <= 500,
            "agent expertise is required and must be at most 500 characters"
        );
        anyhow::ensure!(
            !profile.model.trim().is_empty() && profile.model.chars().count() <= 200,
            "agent model is required and must be at most 200 characters"
        );
        anyhow::ensure!(
            !profile.instructions.trim().is_empty()
                && profile.instructions.chars().count() <= 20_000,
            "agent instructions are required and must be at most 20,000 characters"
        );
    }
    Ok(())
}

pub trait Agent: Send + Sync {
    fn metadata(&self) -> &AgentMetadata;
    fn respond<'a>(&'a self, messages: &'a [Message]) -> BoxFuture<'a, Result<String>>;
    /// Same run as `respond`, but text arrives as it is written.
    fn respond_stream<'a>(
        &'a self,
        messages: &'a [Message],
    ) -> BoxFuture<'a, Result<WasmBoxedStream<'static, Result<String, String>>>>;
}

pub struct MainAgent {
    metadata: AgentMetadata,
    runtime: RigAgent,
    cancel: Arc<AtomicBool>,
}

impl MainAgent {
    pub fn new(
        model: impl Into<DynModel<Completion>>,
        settings: &AgentSettings,
        workspace: Option<&Workspace>,
        cancel: Arc<AtomicBool>,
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
            for tool in crate::backend::tools::ToolSet::new(workspace).tools() {
                builder = builder.dynamic_tool(tool);
            }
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
    ) -> BoxFuture<'a, Result<WasmBoxedStream<'static, Result<String, String>>>> {
        Box::pin(async move {
            let (prompt, history) = messages
                .split_last()
                .ok_or_else(|| anyhow!("agent input must include a prompt"))?;
            // The runtime streams too, so tool calls still run between model turns.
            let mut stream: StreamingResult = self
                .runtime
                .prompt(prompt.clone())
                .max_turns(16)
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

    fn respond<'a>(&'a self, messages: &'a [Message]) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let (prompt, history) = messages
                .split_last()
                .ok_or_else(|| anyhow!("agent input must include a prompt"))?;
            let response = self
                .runtime
                .prompt(prompt.clone())
                // One turn is the model reply; more are needed when it calls tools.
                .max_turns(16)
                .history(history.iter().cloned())
                .await?;
            Ok(response.output())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Agent, AgentProfile, AgentSettings, MainAgent, validate_agent_profiles,
        validate_agent_settings,
    };
    use futures::StreamExt;
    use rig_agent::test_utils::{MockCompletionModel, MockStreamEvent};
    use rig_core::completion::Message;

    #[test]
    fn agent_profiles_require_unique_ids_and_valid_fields() {
        let profile = AgentProfile {
            id: "research".into(),
            name: "Research".into(),
            description: "Research topics".into(),
            model: "model-combo".into(),
            instructions: "Research carefully".into(),
        };
        assert!(validate_agent_profiles(std::slice::from_ref(&profile)).is_ok());
        assert!(validate_agent_profiles(&[profile.clone(), profile]).is_err());
    }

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
        let agent = MainAgent::new(
            model.clone(),
            &AgentSettings::default(),
            None,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let messages = [
            Message::user("old question"),
            Message::assistant("old answer"),
            Message::user("current question"),
        ];

        assert_eq!(agent.metadata().id, "main-agent");
        let mut stream = agent.respond_stream(&messages).await.unwrap();
        let mut deltas = String::new();
        while let Some(delta) = stream.next().await {
            deltas.push_str(&delta.unwrap());
        }
        assert_eq!(deltas, "answer");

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
