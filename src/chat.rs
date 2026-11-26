use rig_core::{
    completion::{CompletionRequest, Message, message::UserContent},
    driver::Model,
    providers::openai::OpenAIConfig,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::RwLock;
use uuid::Uuid;

type ChatModel = Model<rig_core::providers::openai::wire::Chat>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct ChatSession {
    pub id: String,
    pub messages: Vec<ChatMessage>,
    model: ChatModel,
}

impl ChatSession {
    pub fn new(api_key: &str, model_name: &str, provider_url: &str) -> Result<Self> {
        let config = OpenAIConfig::new(api_key)
            .with_base_url(provider_url);
        let provider = config.client();
        let model = provider.chat(model_name);
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            messages: Vec::new(),
            model,
        })
    }

    pub async fn send_message(&mut self, content: &str) -> Result<String> {
        // 120s so a hung provider fails instead of holding the session lock forever.
        tokio::time::timeout(std::time::Duration::from_secs(120), self.complete(content)).await
            .map_err(|_| anyhow::anyhow!("Model request timed out after 120s"))?
    }

    async fn complete(&mut self, content: &str) -> Result<String> {
        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "user".to_string(),
            content: content.to_string(),
        });

        let history: Vec<Message> = self.messages.iter().map(|m| {
            match m.role.as_str() {
                "user" => Message::from(UserContent::text(m.content.clone())),
                "assistant" => Message::assistant(m.content.clone()),
                _ => Message::from(UserContent::text(m.content.clone())),
            }
        }).collect();

        let request = CompletionRequest::from(history)
            .preamble("You are a helpful AI assistant.");

        let response = self.model.call(request).await?;

        let response_text = response.choice.first()
            .and_then(|c| c.as_text())
            .unwrap_or_default()
            .to_string();

        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            content: response_text.clone(),
        });

        Ok(response_text)
    }

    pub fn get_messages(&self) -> &[ChatMessage] {
        &self.messages
    }
}

pub struct ChatManager {
    sessions: Arc<RwLock<std::collections::HashMap<String, ChatSession>>>,
}

impl ChatManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(std::collections::HashMap::new())),
        }
    }

    pub async fn create_session(&self, api_key: &str, model: &str, provider_url: &str) -> Result<String> {
        let session = ChatSession::new(api_key, model, provider_url)?;
        let id = session.id.clone();
        self.sessions.write().await.insert(id.clone(), session);
        Ok(id)
    }

    pub async fn send_message(&self, session_id: &str, content: &str) -> Result<String> {
        let mut sessions = self.sessions.write().await;
        let session = sessions.get_mut(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        session.send_message(content).await
    }

    pub async fn get_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let sessions = self.sessions.read().await;
        let session = sessions.get(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        Ok(session.get_messages().to_vec())
    }

    pub async fn list_sessions(&self) -> Vec<String> {
        let sessions = self.sessions.read().await;
        sessions.keys().cloned().collect()
    }
}

impl Default for ChatManager {
    fn default() -> Self {
        Self::new()
    }
}