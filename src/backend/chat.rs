use crate::backend::agent::{Agent, AgentSettings, MainAgent};
use crate::backend::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use async_stream::stream;
use futures::StreamExt;
use rig_core::{
    completion::{Message, message::UserContent},
    providers::openai::OpenAIConfig,
    wasm_compat::WasmBoxedStream,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub message_count: usize,
    pub workspace: Option<String>,
}

pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub messages: Vec<ChatMessage>,
    config: OpenAIConfig,
    model_name: String,
    agent: Box<dyn Agent>,
    settings: AgentSettings,
    workspace: Option<Workspace>,
    path: PathBuf,
}

impl ChatSession {
    fn new(
        id: String,
        title: String,
        messages: Vec<ChatMessage>,
        model_name: String,
        config: OpenAIConfig,
        settings: AgentSettings,
        workspace: Option<Workspace>,
        path: PathBuf,
    ) -> Self {
        let agent = Box::new(MainAgent::new(
            config.clone().client().chat(&model_name),
            &settings,
            workspace.as_ref(),
        ));
        Self {
            id,
            title,
            messages,
            config,
            model_name,
            agent,
            settings,
            workspace,
            path,
        }
    }

    pub async fn send_message(
        &mut self,
        content: &str,
        model_name: Option<&str>,
    ) -> Result<String> {
        self.select_model(model_name);
        // 120s so a hung provider fails instead of holding the session lock forever.
        let response =
            tokio::time::timeout(std::time::Duration::from_secs(120), self.complete(content))
                .await
                .map_err(|_| anyhow!("Model request timed out after 120s"))??;
        // A successful turn is persisted; failed turns stay in memory until the next one.
        self.save()?;
        Ok(response)
    }

    /// Streams the reply. The caller saves the turn with `finish_stream` once it ends.
    pub async fn send_message_stream(
        &mut self,
        content: &str,
        model_name: Option<&str>,
    ) -> Result<WasmBoxedStream<'static, Result<String, String>>> {
        self.select_model(model_name);
        self.agent.respond_stream(&self.history(content)).await
    }

    /// Records the user turn and the complete reply, then persists them.
    pub fn finish_stream(&mut self, content: &str, reply: &str) -> Result<()> {
        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "user".to_string(),
            content: content.to_string(),
        });
        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            content: reply.to_string(),
        });
        self.save()
    }

    fn history(&self, content: &str) -> Vec<Message> {
        self.messages
            .iter()
            .map(|m| match m.role.as_str() {
                "assistant" => Message::assistant(m.content.clone()),
                _ => Message::from(UserContent::text(m.content.clone())),
            })
            .chain(std::iter::once(Message::from(UserContent::text(content))))
            .collect()
    }

    fn select_model(&mut self, model_name: Option<&str>) {
        if let Some(name) = model_name.filter(|name| !name.is_empty()) {
            if name != self.model_name {
                self.agent = Box::new(MainAgent::new(
                    self.config.clone().client().chat(name),
                    &self.settings,
                    self.workspace.as_ref(),
                ));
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

        let history: Vec<Message> = self
            .messages
            .iter()
            .map(|m| match m.role.as_str() {
                "user" => Message::from(UserContent::text(m.content.clone())),
                "assistant" => Message::assistant(m.content.clone()),
                _ => Message::from(UserContent::text(m.content.clone())),
            })
            .collect();

        tracing::debug!(agent_id = %self.agent.metadata().id, "Running chat agent");
        let response_text = self.agent.respond(&history).await?;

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

    // Applies current provider and agent config to the next turn; history is kept.
    fn apply_settings(&mut self, config: &OpenAIConfig, settings: &AgentSettings) {
        self.config = config.clone();
        self.settings = settings.clone();
        self.agent = Box::new(MainAgent::new(
            self.config.clone().client().chat(&self.model_name),
            &self.settings,
            self.workspace.as_ref(),
        ));
    }

    fn set_workspace(&mut self, workspace: Option<Workspace>) {
        self.workspace = workspace;
        self.agent = Box::new(MainAgent::new(
            self.config.clone().client().chat(&self.model_name),
            &self.settings,
            self.workspace.as_ref(),
        ));
    }

    fn save(&self) -> Result<()> {
        write_json_atomic(
            &self.path,
            &StoredSession {
                id: &self.id,
                title: &self.title,
                model: &self.model_name,
                workspace: self.workspace.as_ref().and_then(|w| w.root().to_str()),
                messages: &self.messages,
            },
        )
    }
}

#[derive(Serialize)]
struct StoredSession<'a> {
    id: &'a str,
    title: &'a str,
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<&'a str>,
    messages: &'a [ChatMessage],
}

#[derive(Deserialize)]
struct LoadedSession {
    id: String,
    #[serde(default = "default_title")]
    title: String,
    model: String,
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    messages: Vec<ChatMessage>,
}

fn default_title() -> String {
    "New chat".to_string()
}

fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("session path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub struct ChatManager {
    sessions: RwLock<HashMap<String, Arc<Mutex<ChatSession>>>>,
    dir: PathBuf,
}

impl ChatManager {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            dir,
        }
    }

    fn session_path(&self, id: &str) -> PathBuf {
        // Ids reach the file system, so reject anything that is not one of our UUIDs.
        if id.len() != 36 || !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return self.dir.join("invalid").with_extension("json");
        }
        self.dir.join(format!("{id}.json"))
    }

    pub async fn create_session(
        &self,
        api_key: &str,
        model: &str,
        provider_url: &str,
        settings: &AgentSettings,
        workspace: Option<&Workspace>,
    ) -> Result<String> {
        let id = Uuid::new_v4().to_string();
        let session = ChatSession::new(
            id.clone(),
            default_title(),
            Vec::new(),
            model.to_string(),
            OpenAIConfig::new(api_key).with_base_url(provider_url),
            settings.clone(),
            workspace.cloned(),
            self.session_path(&id),
        );
        session.save()?;
        self.sessions
            .write()
            .await
            .insert(id.clone(), Arc::new(Mutex::new(session)));
        Ok(id)
    }

    async fn session(&self, id: &str) -> Result<Arc<Mutex<ChatSession>>> {
        anyhow::ensure!(
            self.session_path(id).file_stem().and_then(|s| s.to_str()) == Some(id),
            "Session not found"
        );
        if let Some(session) = self.sessions.read().await.get(id).cloned() {
            return Ok(session);
        }

        // Load from disk on first use; the provider config in it is refreshed on the next turn.
        let path = self.session_path(id);
        let stored: LoadedSession = serde_json::from_slice(&std::fs::read(&path)?)?;
        anyhow::ensure!(stored.id == id, "session file does not match its name");
        let config = OpenAIConfig::new("").with_base_url("https://api.openai.com/v1");
        // A workspace that has since been deleted or moved is dropped rather than failing the load.
        let workspace = stored
            .workspace
            .as_deref()
            .and_then(|path| Workspace::open(path).ok());
        let session = ChatSession::new(
            stored.id,
            stored.title,
            stored.messages,
            stored.model,
            config,
            AgentSettings::default(),
            workspace,
            path,
        );
        let handle = Arc::new(Mutex::new(session));
        let stored = self
            .sessions
            .write()
            .await
            .entry(id.to_string())
            .or_insert_with(|| handle.clone())
            .clone();
        Ok(stored)
    }

    pub async fn send_message(
        &self,
        session_id: &str,
        content: &str,
        model_name: Option<&str>,
        config: &OpenAIConfig,
        settings: &AgentSettings,
    ) -> Result<String> {
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        // Sessions loaded from disk start with placeholder provider config; refresh it every turn.
        session.apply_settings(config, settings);
        session.send_message(content, model_name).await
    }

    /// Starts a streamed reply. The returned stream holds the session lock until it
    /// ends, then records and saves the turn there.
    pub async fn send_message_stream(
        &self,
        session_id: &str,
        content: &str,
        model_name: Option<&str>,
        config: &OpenAIConfig,
        settings: &AgentSettings,
    ) -> Result<WasmBoxedStream<'static, Result<String, String>>> {
        let session = self.session(session_id).await?;
        let deltas = {
            let mut session = session.lock().await;
            session.apply_settings(config, settings);
            session.send_message_stream(content, model_name).await?
        };
        let content = content.to_string();
        let mut reply = String::new();
        let items = stream! {
            let mut deltas = deltas;
            while let Some(delta) = deltas.next().await {
                match delta {
                    Ok(fragment) => {
                        reply.push_str(&fragment);
                        yield Ok(fragment);
                    }
                    Err(error) => {
                        yield Err(error);
                        return;
                    }
                }
            }
            let saved = session.lock().await.finish_stream(&content, &reply);
            if let Err(error) = saved {
                yield Err(error.to_string());
            }
        };
        Ok(Box::pin(items))
    }

    pub async fn get_messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let session = self.session(session_id).await?;
        Ok(session.lock().await.get_messages().to_vec())
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        let cached: HashMap<String, SessionSummary> = self
            .sessions
            .read()
            .await
            .iter()
            .filter_map(|(id, handle)| {
                handle.try_lock().ok().map(|session| {
                    (
                        id.clone(),
                        SessionSummary {
                            id: id.clone(),
                            title: session.title.clone(),
                            message_count: session.messages.len(),
                            workspace: session
                                .workspace
                                .as_ref()
                                .and_then(|w| w.root().to_str().map(str::to_string)),
                        },
                    )
                })
            })
            .collect();

        let mut summaries = Vec::new();
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            let summary = match cached.get(&id) {
                // Skip the disk read for sessions that are mid-turn.
                Some(summary) => summary.clone(),
                None => match std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<LoadedSession>(&bytes).ok())
                {
                    Some(stored) => SessionSummary {
                        id: id.clone(),
                        title: stored.title,
                        message_count: stored.messages.len(),
                        workspace: stored.workspace,
                    },
                    None => continue,
                },
            };
            summaries.push(summary);
        }
        summaries.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
        Ok(summaries)
    }

    pub async fn rename_session(&self, session_id: &str, title: &str) -> Result<()> {
        let title = title.trim();
        anyhow::ensure!(
            !title.is_empty() && title.chars().count() <= 100,
            "title is required and must be at most 100 characters"
        );
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        session.title = title.to_string();
        session.save()
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        if self
            .session_path(session_id)
            .file_stem()
            .and_then(|s| s.to_str())
            != Some(session_id)
        {
            bail!("Session not found");
        }
        match std::fs::remove_file(self.session_path(session_id)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("Session not found")
            }
            Err(error) => return Err(error.into()),
        }
        self.sessions.write().await.remove(session_id);
        Ok(())
    }

    pub async fn set_workspace(&self, session_id: &str, workspace: Option<&str>) -> Result<()> {
        let opened = match workspace.map(str::trim).filter(|path| !path.is_empty()) {
            Some(path) => Some(Workspace::open(path)?),
            None => None,
        };
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        session.set_workspace(opened);
        session.save()
    }

    pub async fn apply_agent_settings(&self, config: &OpenAIConfig, settings: &AgentSettings) {
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            session.lock().await.apply_settings(config, settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSettings, ChatManager, ChatSession};

    fn manager() -> (tempfile::TempDir, ChatManager) {
        let dir = tempfile::tempdir().unwrap();
        let manager = ChatManager::new(dir.path().to_path_buf());
        (dir, manager)
    }

    #[test]
    fn selected_model_replaces_the_session_model() {
        let mut session = ChatSession::new(
            "id".into(),
            "title".into(),
            Vec::new(),
            "default".into(),
            rig_core::providers::openai::OpenAIConfig::new("test-key")
                .with_base_url("http://localhost/v1"),
            AgentSettings::default(),
            None,
            "unused.json".into(),
        );

        session.select_model(Some("chosen"));
        assert_eq!(session.model_name, "chosen");

        session.select_model(None);
        assert_eq!(session.model_name, "chosen");
    }

    #[test]
    fn apply_settings_refreshes_provider_and_agent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let mut session = ChatSession::new(
            "id".into(),
            "title".into(),
            Vec::new(),
            "default".into(),
            // Placeholder config, as when a session is loaded from disk.
            rig_core::providers::openai::OpenAIConfig::new("")
                .with_base_url("https://api.openai.com/v1"),
            AgentSettings::default(),
            None,
            path,
        );
        let settings = AgentSettings {
            name: "Rig".into(),
            instructions: "reply with PONG".into(),
            ..AgentSettings::default()
        };
        let provider = rig_core::providers::openai::OpenAIConfig::new("key")
            .with_base_url("http://localhost/v1");

        session.apply_settings(&provider, &settings);

        assert_eq!(session.agent.metadata().name, "Rig");
        assert_eq!(session.settings, settings);
        assert_eq!(session.model_name, "default");
    }

    #[tokio::test]
    async fn workspace_is_saved_and_reloaded_with_the_session() {
        let (dir, manager) = manager();
        let workspace_dir = tempfile::tempdir().unwrap();
        let id = manager
            .create_session(
                "test-key",
                "default",
                "http://localhost/v1",
                &AgentSettings::default(),
                None,
            )
            .await
            .unwrap();

        manager
            .set_workspace(&id, Some(workspace_dir.path().to_str().unwrap()))
            .await
            .unwrap();
        assert!(
            manager
                .set_workspace(&id, Some("/definitely/not/here"))
                .await
                .is_err()
        );

        let root = std::fs::canonicalize(workspace_dir.path()).unwrap();
        let sessions = manager.list_sessions().await.unwrap();
        assert_eq!(
            sessions[0].workspace.as_deref(),
            Some(root.to_str().unwrap())
        );

        let reopened = ChatManager::new(dir.path().to_path_buf());
        let sessions = reopened.list_sessions().await.unwrap();
        assert_eq!(
            sessions[0].workspace.as_deref(),
            Some(root.to_str().unwrap())
        );

        // Clearing the workspace forgets it.
        reopened.set_workspace(&id, Some("   ")).await.unwrap();
        assert!(
            reopened.list_sessions().await.unwrap()[0]
                .workspace
                .is_none()
        );
    }

    #[tokio::test]
    async fn sessions_persist_rename_and_delete_across_restarts() {
        let (dir, manager) = manager();
        let id = manager
            .create_session(
                "test-key",
                "default",
                "http://localhost/v1",
                &AgentSettings::default(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(manager.list_sessions().await.unwrap().len(), 1);

        manager.rename_session(&id, "Planning").await.unwrap();
        manager.rename_session(&id, "   ").await.unwrap_err();
        assert!(manager.delete_session("missing").await.is_err());
        assert!(manager.delete_session("../../config").await.is_err());
        assert!(manager.rename_session("../../config", "x").await.is_err());

        // A fresh manager reads the same directory, as after a daemon restart.
        // Force the next read through the file, as a daemon restart would.
        std::fs::write(
            dir.path().join(format!("{id}.json")),
            serde_json::json!({
                "id": id,
                "title": "Planning",
                "model": "default",
                "messages": [
                    {"id": "m1", "role": "user", "content": "hello"},
                    {"id": "m2", "role": "assistant", "content": "hi"}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let reopened = ChatManager::new(dir.path().to_path_buf());
        let sessions = reopened.list_sessions().await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id);
        assert_eq!(sessions[0].title, "Planning");
        assert_eq!(sessions[0].message_count, 2);
        let messages = reopened.get_messages(&id).await.unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].content, "hi");

        reopened.delete_session(&id).await.unwrap();
        assert!(reopened.list_sessions().await.unwrap().is_empty());
        assert!(!dir.path().join(format!("{id}.json")).exists());
    }

    #[tokio::test]
    async fn listing_sessions_is_not_blocked_by_a_busy_session() {
        let dir = tempfile::tempdir().unwrap();
        let manager = ChatManager::new(dir.path().to_path_buf());
        let id = manager
            .create_session(
                "test-key",
                "default",
                "http://localhost/v1",
                &AgentSettings::default(),
                None,
            )
            .await
            .unwrap();
        let session = manager.sessions.read().await.get(&id).cloned().unwrap();
        let _session_guard = session.lock().await;

        let sessions =
            tokio::time::timeout(std::time::Duration::from_secs(1), manager.list_sessions())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id);
    }
}
