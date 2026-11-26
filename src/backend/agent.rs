use anyhow::{Result, anyhow};
use futures::future::BoxFuture;
use rig_agent::{Agent as RigAgent, AgentBuilder};
use rig_core::{DynModel, completion::Message, operation::Completion};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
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
                && profile.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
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
            !profile.instructions.trim().is_empty() && profile.instructions.chars().count() <= 20_000,
            "agent instructions are required and must be at most 20,000 characters"
        );
    }
    Ok(())
}

pub trait Agent: Send + Sync {
    fn metadata(&self) -> &AgentMetadata;
    fn respond<'a>(&'a self, messages: &'a [Message]) -> BoxFuture<'a, Result<String>>;
}

pub struct MainAgent {
    metadata: AgentMetadata,
    runtime: RigAgent,
}

impl MainAgent {
    pub fn new(model: impl Into<DynModel<Completion>>) -> Self {
        let metadata = AgentMetadata {
            id: "main-agent".into(),
            name: "Main agent".into(),
            description: "General-purpose agent for the user's chat.".into(),
        };
        let runtime = AgentBuilder::new(model)
            .name(metadata.name.clone())
            .description(metadata.description.clone())
            .preamble(
                "You are the main agent for zro. Help the user with their requests and answer clearly.",
            )
            .additional_params(serde_json::json!({"stream": false}))
            .build();

        Self { metadata, runtime }
    }
}

impl Agent for MainAgent {
    fn metadata(&self) -> &AgentMetadata {
        &self.metadata
    }

    fn respond<'a>(&'a self, messages: &'a [Message]) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let (prompt, history) = messages
                .split_last()
                .ok_or_else(|| anyhow!("agent input must include a prompt"))?;
            let response = self
                .runtime
                .prompt(prompt.clone())
                .history(history.iter().cloned())
                .await?;
            Ok(response.output())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Agent, AgentProfile, MainAgent, validate_agent_profiles};
    use rig_agent::test_utils::MockCompletionModel;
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

    #[tokio::test]
    async fn main_agent_uses_rig_runtime_and_preserves_history() {
        let model = MockCompletionModel::text("answer");
        let agent = MainAgent::new(model.clone());
        let messages = [
            Message::user("old question"),
            Message::assistant("old answer"),
            Message::user("current question"),
        ];

        assert_eq!(agent.metadata().id, "main-agent");
        assert_eq!(agent.respond(&messages).await.unwrap(), "answer");

        let request = model.requests().pop().unwrap();
        assert_eq!(
            request.additional_params,
            Some(serde_json::json!({"stream": false}))
        );
        assert!(request
            .chat_history
            .iter()
            .any(|message| **message == Message::user("old question")));
        assert!(request
            .chat_history
            .iter()
            .any(|message| **message == Message::assistant("old answer")));
        assert!(request
            .chat_history
            .iter()
            .any(|message| **message == Message::user("current question")));
    }
}
