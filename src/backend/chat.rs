use crate::backend::agent::{Agent, AgentSettings, MainAgent};
use crate::backend::provider::ProviderConfig;
use crate::backend::store::{Store, StoredSession};
use crate::backend::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use async_stream::stream;
use futures::StreamExt;
use rig_core::{
    completion::{Message, message::UserContent},
    wasm_compat::WasmBoxedStream,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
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
    provider: ProviderConfig,
    model_name: String,
    agent: Box<dyn Agent>,
    settings: AgentSettings,
    /// Empty means the main agent; otherwise the id of an agent profile.
    agent_id: String,
    workspace: Option<Workspace>,
    store: Arc<Store>,
    // Set by a cancel request; the running stream checks it between fragments.
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl ChatSession {
    fn new(
        id: String,
        title: String,
        messages: Vec<ChatMessage>,
        model_name: String,
        provider: ProviderConfig,
        settings: AgentSettings,
        agent_id: String,
        workspace: Option<Workspace>,
        store: Arc<Store>,
    ) -> Self {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let agent = Box::new(MainAgent::new(
            provider.model(&model_name),
            &settings,
            workspace.as_ref(),
            cancel.clone(),
        ));
        Self {
            id,
            title,
            messages,
            provider,
            model_name,
            agent,
            settings,
            agent_id,
            workspace,
            store,
            cancel,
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
        self.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.agent.respond_stream(&self.history(content)).await
    }

    /// Records the user turn and the complete reply, then persists them.
    /// An abandoned turn keeps only the question: half an answer is not history.
    pub fn finish_stream(&mut self, content: &str, reply: &str, cancelled: bool) -> Result<()> {
        let reply = if cancelled { "" } else { reply };
        self.store.append_turn(&self.id, content, reply)?;
        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "user".to_string(),
            content: content.to_string(),
        });
        if cancelled {
            return Ok(());
        }
        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            content: reply.to_string(),
        });
        Ok(())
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
                    self.provider.model(name),
                    &self.settings,
                    self.workspace.as_ref(),
                    self.cancel.clone(),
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

    // Applies current provider, folder and agent config to the next turn; history is kept.
    fn apply_settings(
        &mut self,
        provider: &ProviderConfig,
        settings: &AgentSettings,
        workspace: Option<&Workspace>,
    ) {
        self.workspace = workspace.cloned();
        self.provider = provider.clone();
        self.settings = settings.clone();
        self.agent = Box::new(MainAgent::new(
            self.provider.model(&self.model_name),
            &self.settings,
            self.workspace.as_ref(),
            self.cancel.clone(),
        ));
    }

    /// Switches this chat to an agent profile's instructions and model. Returns the model
    /// the next turn should use, or `None` when the main agent answers.
    fn apply_profile(
        &mut self,
        profiles: &[crate::backend::agent::AgentProfile],
        requested_model: Option<&str>,
    ) -> Option<String> {
        self.agent_id = profiles
            .iter()
            .find(|profile| profile.id == self.agent_id)
            .map(|profile| profile.id.clone())
            .unwrap_or_default();
        let Some(profile) = profiles.iter().find(|profile| profile.id == self.agent_id) else {
            return requested_model.map(str::to_string);
        };
        self.settings = AgentSettings {
            name: profile.name.clone(),
            description: profile.description.clone(),
            instructions: profile.instructions.clone(),
        };
        self.agent = Box::new(MainAgent::new(
            self.provider.model(&profile.model),
            &self.settings,
            self.workspace.as_ref(),
            self.cancel.clone(),
        ));
        self.model_name = profile.model.clone();
        Some(profile.model.clone())
    }

    fn set_workspace(&mut self, workspace: Option<Workspace>) {
        self.workspace = workspace;
        self.agent = Box::new(MainAgent::new(
            self.provider.model(&self.model_name),
            &self.settings,
            self.workspace.as_ref(),
            self.cancel.clone(),
        ));
    }

    fn save(&self) -> Result<()> {
        self.store.update_agent(&self.id, &self.agent_id)?;
        self.store.update_session(
            &self.id,
            &self.title,
            self.workspace.as_ref().and_then(|w| w.root().to_str()),
        )
    }
}

fn default_title() -> String {
    "New chat".to_string()
}

pub struct ChatManager {
    sessions: RwLock<HashMap<String, Arc<Mutex<ChatSession>>>>,
    store: Arc<Store>,
    /// The folder new chats start in, shared with the running agents on change.
    workspace: RwLock<Option<Workspace>>,
}

/// Ids reach SQL and URLs, so anything but one of our UUIDs is rejected up front.
fn valid_id(id: &str) -> bool {
    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl ChatManager {
    pub fn new(store: Arc<Store>) -> Result<Self> {
        Ok(Self {
            sessions: RwLock::new(HashMap::new()),
            store,
            workspace: RwLock::new(None),
        })
    }

    /// The shared folder, whenever a caller holds no other lock.
    /// Startup folder, picked before the server answers so no lock is ever contended.
    #[must_use]
    pub fn with_workspace(self, workspace: Option<Workspace>) -> Self {
        Self {
            workspace: RwLock::new(workspace),
            ..self
        }
    }

    pub async fn default_workspace(&self) -> Option<Workspace> {
        self.workspace.read().await.clone()
    }

    /// Switches every chat, open or new, to `workspace`; the next turn uses it.
    pub async fn set_default_workspace(&self, workspace: Option<&Workspace>) {
        *self.workspace.write().await = workspace.cloned();
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            // A chat in the middle of a turn picks the folder up on its next one.
            if let Ok(mut session) = session.try_lock() {
                session.set_workspace(workspace.cloned());
                session.save().ok();
            }
        }
    }

    pub async fn create_session(
        &self,
        provider: &ProviderConfig,
        model: &str,
        settings: &AgentSettings,
    ) -> Result<String> {
        let id = Uuid::new_v4().to_string();
        let workspace = self.default_workspace().await;
        let session = ChatSession::new(
            id.clone(),
            default_title(),
            Vec::new(),
            model.to_string(),
            provider.clone(),
            settings.clone(),
            String::new(),
            workspace.clone(),
            self.store.clone(),
        );
        self.store.insert_session(&StoredSession {
            id: id.clone(),
            title: default_title(),
            model: model.to_string(),
            workspace: workspace.and_then(|w| w.root().to_str().map(str::to_string)),
            agent_id: String::new(),
        })?;
        self.sessions
            .write()
            .await
            .insert(id.clone(), Arc::new(Mutex::new(session)));
        Ok(id)
    }

    async fn session(&self, id: &str) -> Result<Arc<Mutex<ChatSession>>> {
        anyhow::ensure!(valid_id(id), "Session not found");
        if let Some(session) = self.sessions.read().await.get(id).cloned() {
            return Ok(session);
        }

        // Load from the database on first use; the provider config is refreshed on the next turn.
        let stored = self
            .store
            .list_sessions()?
            .into_iter()
            .find(|session| session.id == id)
            .ok_or_else(|| anyhow!("Session not found"))?;
        let messages = self.store.messages(id)?;
        // Placeholder until the next turn refreshes it from the stored settings.
        let provider = ProviderConfig::default();
        // A workspace that has since been deleted or moved is dropped rather than failing the load.
        let workspace = stored
            .workspace
            .as_deref()
            .and_then(|path| Workspace::open(path).ok());
        let session = ChatSession::new(
            stored.id,
            stored.title,
            messages,
            stored.model,
            provider,
            AgentSettings::default(),
            stored.agent_id.clone(),
            workspace,
            self.store.clone(),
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
        provider: &ProviderConfig,
        settings: &AgentSettings,
        profiles: &[crate::backend::agent::AgentProfile],
    ) -> Result<String> {
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        // Sessions loaded from disk start with placeholder provider config; refresh it every turn.
        session.apply_settings(provider, settings, self.default_workspace().await.as_ref());
        let model = session.apply_profile(profiles, model_name);
        session.send_message(content, model.as_deref()).await
    }

    /// Starts a streamed reply. The returned stream holds the session lock until it
    /// ends, then records and saves the turn there.
    pub async fn send_message_stream(
        &self,
        session_id: &str,
        content: &str,
        model_name: Option<&str>,
        provider: &ProviderConfig,
        settings: &AgentSettings,
    ) -> Result<WasmBoxedStream<'static, Result<String, String>>> {
        self.send_message_stream_for(session_id, content, model_name, provider, settings, &[])
            .await
    }

    /// Streams with the instructions and model of the session's agent profile.
    pub async fn send_message_stream_for(
        &self,
        session_id: &str,
        content: &str,
        model_name: Option<&str>,
        provider: &ProviderConfig,
        settings: &AgentSettings,
        profiles: &[crate::backend::agent::AgentProfile],
    ) -> Result<WasmBoxedStream<'static, Result<String, String>>> {
        let session = self.session(session_id).await?;
        let (deltas, cancel) = {
            let mut locked = session.lock().await;
            locked.apply_settings(provider, settings, self.default_workspace().await.as_ref());
            let model = locked.apply_profile(profiles, model_name);
            let deltas = locked
                .send_message_stream(content, model.as_deref())
                .await?;
            (deltas, locked.cancel.clone())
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
                        // Whatever arrived before the failure is still worth keeping.
                        drop(deltas);
                        let saved = session
                            .lock()
                            .await
                            .finish_stream(&content, &reply, false);
                        if let Err(error) = saved {
                            tracing::warn!(%error, "turn could not be saved");
                        }
                        yield Err(error);
                        return;
                    }
                }
            }
            let cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
            let saved = session
                .lock()
                .await
                .finish_stream(&content, &reply, cancelled);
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

        Ok(self
            .store
            .list_sessions()?
            .into_iter()
            .map(|stored| {
                // Skip the message count query for sessions that are mid-turn.
                cached.get(&stored.id).cloned().unwrap_or(SessionSummary {
                    message_count: self
                        .store
                        .messages(&stored.id)
                        .map(|m| m.len())
                        .unwrap_or(0),
                    id: stored.id,
                    title: stored.title,
                    workspace: stored.workspace,
                })
            })
            .collect())
    }

    /// Drops a reply the user no longer wants; the stream stops on its next poll.
    pub async fn cancel_reply(&self, session_id: &str) -> Result<()> {
        let session = self
            .sessions
            .read()
            .await
            .get(session_id)
            .cloned()
            .ok_or_else(|| anyhow!("Session not found"))?;
        let session = session.lock().await;
        session
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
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
        anyhow::ensure!(valid_id(session_id), "Session not found");
        if !self.store.session_exists(session_id)? {
            bail!("Session not found");
        }
        self.store.delete_session(session_id)?;
        self.sessions.write().await.remove(session_id);
        Ok(())
    }

    /// Points a chat at an agent profile, or back at the main agent with an empty id.
    pub async fn set_agent(&self, session_id: &str, agent_id: &str) -> Result<()> {
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        session.agent_id = agent_id.trim().to_string();
        session.save()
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

    pub async fn apply_agent_settings(&self, provider: &ProviderConfig, settings: &AgentSettings) {
        let workspace = self.default_workspace().await;
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            session
                .lock()
                .await
                .apply_settings(provider, settings, workspace.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSettings, ChatManager, ChatSession};
    use crate::backend::provider::ProviderConfig;

    fn store() -> std::sync::Arc<super::Store> {
        let dir = tempfile::tempdir().unwrap();
        std::sync::Arc::new(super::Store::open(dir.path()).unwrap())
    }

    fn open(dir: &std::path::Path) -> ChatManager {
        ChatManager::new(store_at(dir)).unwrap()
    }

    fn store_at(dir: &std::path::Path) -> std::sync::Arc<super::Store> {
        std::sync::Arc::new(super::Store::open(dir).unwrap())
    }

    fn test_provider() -> ProviderConfig {
        ProviderConfig {
            api_key: "test-key".into(),
            base_url: "http://localhost/v1".into(),
            ..ProviderConfig::default()
        }
    }

    fn manager() -> (tempfile::TempDir, ChatManager) {
        let dir = tempfile::tempdir().unwrap();
        let manager = open(dir.path());
        (dir, manager)
    }

    #[test]
    fn selected_model_replaces_the_session_model() {
        let mut session = ChatSession::new(
            "id".into(),
            "title".into(),
            Vec::new(),
            "default".into(),
            ProviderConfig {
                api_key: "test-key".into(),
                ..ProviderConfig::default()
            },
            AgentSettings::default(),
            String::new(),
            None,
            store(),
        );

        session.select_model(Some("chosen"));
        assert_eq!(session.model_name, "chosen");

        session.select_model(None);
        assert_eq!(session.model_name, "chosen");
    }

    #[test]
    fn apply_settings_refreshes_provider_and_agent() {
        let mut session = ChatSession::new(
            "id".into(),
            "title".into(),
            Vec::new(),
            "default".into(),
            ProviderConfig::default(),
            AgentSettings::default(),
            String::new(),
            None,
            store(),
        );
        let settings = AgentSettings {
            name: "Rig".into(),
            instructions: "reply with PONG".into(),
            ..AgentSettings::default()
        };
        let provider = ProviderConfig {
            api_key: "key".into(),
            ..ProviderConfig::default()
        };

        session.apply_settings(&provider, &settings, None);

        assert_eq!(session.agent.metadata().name, "Rig");
        assert_eq!(session.settings, settings);
        assert_eq!(session.model_name, "default");
    }

    #[tokio::test]
    async fn a_new_chat_uses_the_shared_folder() {
        use crate::backend::workspace::Workspace;
        let dir = tempfile::tempdir().unwrap();
        let workspace_dir = tempfile::tempdir().unwrap();
        let opened = Workspace::open(workspace_dir.path().to_str().unwrap()).unwrap();
        let manager = ChatManager::new(store_at(dir.path()))
            .unwrap()
            .with_workspace(Some(opened));
        let id = manager
            .create_session(&test_provider(), "m", &AgentSettings::default())
            .await
            .unwrap();

        let summary = manager.list_sessions().await.unwrap().remove(0);
        assert_eq!(summary.id, id);
        assert_eq!(
            summary.workspace.as_deref(),
            workspace_dir.path().canonicalize().unwrap().to_str()
        );
    }

    #[tokio::test]
    async fn workspace_is_saved_and_reloaded_with_the_session() {
        let (dir, manager) = manager();
        let workspace_dir = tempfile::tempdir().unwrap();
        let id = manager
            .create_session(&test_provider(), "default", &AgentSettings::default())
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

        let reopened = open(dir.path());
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
            .create_session(&test_provider(), "default", &AgentSettings::default())
            .await
            .unwrap();
        assert_eq!(manager.list_sessions().await.unwrap().len(), 1);

        manager.rename_session(&id, "Planning").await.unwrap();
        manager.rename_session(&id, "   ").await.unwrap_err();
        assert!(manager.delete_session("missing").await.is_err());
        assert!(manager.delete_session("../../config").await.is_err());
        assert!(manager.rename_session("../../config", "x").await.is_err());

        // A fresh manager reads the same database, as after a daemon restart.
        let reopened = open(dir.path());
        let sessions = reopened.list_sessions().await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, id);
        assert_eq!(sessions[0].title, "Planning");
        assert_eq!(sessions[0].message_count, 0);

        reopened.delete_session(&id).await.unwrap();
        assert!(reopened.list_sessions().await.unwrap().is_empty());
        assert!(dir.path().join("data.db").exists());
    }

    #[tokio::test]
    async fn listing_sessions_is_not_blocked_by_a_busy_session() {
        let dir = tempfile::tempdir().unwrap();
        let manager = open(dir.path());
        let id = manager
            .create_session(&test_provider(), "default", &AgentSettings::default())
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

    #[test]
    fn a_profile_sets_the_instructions_and_model() {
        let mut session = ChatSession::new(
            "id".into(),
            "title".into(),
            Vec::new(),
            "default".into(),
            test_provider(),
            AgentSettings::default(),
            "reviewer".into(),
            None,
            store(),
        );
        let profile = crate::backend::agent::AgentProfile {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            description: "Reviews code".into(),
            model: "review-model".into(),
            instructions: "Only review.".into(),
        };

        let model = session.apply_profile(std::slice::from_ref(&profile), Some("asked"));

        assert_eq!(model.as_deref(), Some("review-model"));
        assert_eq!(session.model_name, "review-model");
        assert_eq!(session.settings.instructions, "Only review.");
        assert_eq!(session.agent.metadata().name, "Reviewer");
    }

    #[test]
    fn an_unknown_profile_falls_back_to_the_main_agent() {
        let mut session = ChatSession::new(
            "id".into(),
            "title".into(),
            Vec::new(),
            "default".into(),
            test_provider(),
            AgentSettings::default(),
            "gone".into(),
            None,
            store(),
        );

        let model = session.apply_profile(&[], Some("asked"));

        assert_eq!(model.as_deref(), Some("asked"));
        assert!(session.agent_id.is_empty());
    }
}
