use rig_core::{
    completion::{CompletionRequest, Message, message::UserContent},
    driver::Model,
    providers::openai::OpenAIConfig,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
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
    config: OpenAIConfig,
    model_name: String,
    model: ChatModel,
}

impl ChatSession {
    pub fn new(api_key: &str, model_name: &str, provider_url: &str) -> Result<Self> {
        let config = OpenAIConfig::new(api_key)
            .with_base_url(provider_url);
        let model = config.clone().client().chat(model_name);
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            messages: Vec::new(),
            config,
            model_name: model_name.to_string(),
            model,
        })
    }

    pub async fn send_message(&mut self, content: &str, model_name: Option<&str>) -> Result<String> {
        self.select_model(model_name);
        // 120s so a hung provider fails instead of holding the session lock forever.
        tokio::time::timeout(std::time::Duration::from_secs(120), self.complete(content)).await
            .map_err(|_| anyhow::anyhow!("Model request timed out after 120s"))?
    }

    fn select_model(&mut self, model_name: Option<&str>) {
        if let Some(name) = model_name.filter(|name| !name.is_empty()) {
            if name != self.model_name {
                self.model = self.config.clone().client().chat(name);
                self.model_name = name.to_string();
            }
        }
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
            .preamble("You are a helpful AI assistant.")
            .additional_params(serde_json::json!({"stream": false}));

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
    sessions: RwLock<std::collections::HashMap<String, Arc<Mutex<ChatSession>>>>,
}

impl ChatManager {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(std::collections::HashMap::new()),
        }
    }

    pub async fn create_session(&self, api_key: &str, model: &str, provider_url: &str) -> Result<String> {
        let session = ChatSession::new(api_key, model, provider_url)?;
        let id = session.id.clone();
        self.sessions.write().await.insert(id.clone(), Arc::new(Mutex::new(session)));
        Ok(id)
    }

    pub async fn send_message(
        &self,
        session_id: &str,
        content: &str,
        model_name: Option<&str>,
    ) -> Result<String> {
        let session = self.sessions.read().await.get(session_id).cloned()
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        session.lock().await.send_message(content, model_name).await
    }

    pub async fn get_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let session = self.sessions.read().await.get(session_id).cloned()
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        let messages = session.lock().await.get_messages().to_vec();
        Ok(messages)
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

#[cfg(test)]
mod tests {
    use super::ChatSession;

    #[test]
    fn selected_model_replaces_the_session_model() {
        let mut session = ChatSession::new("test-key", "default", "http://localhost/v1").unwrap();

        session.select_model(Some("chosen"));
        assert_eq!(session.model_name, "chosen");

        session.select_model(None);
        assert_eq!(session.model_name, "chosen");
    }

    #[tokio::test]
    async fn listing_sessions_is_not_blocked_by_a_busy_session() {
        let manager = super::ChatManager::new();
        let id = manager.create_session("test-key", "default", "http://localhost/v1").await.unwrap();
        let session = manager.sessions.read().await.get(&id).cloned().unwrap();
        let _session_guard = session.lock().await;

        let ids = tokio::time::timeout(std::time::Duration::from_secs(1), manager.list_sessions())
            .await
            .unwrap();
        assert_eq!(ids, vec![id]);
    }
}
