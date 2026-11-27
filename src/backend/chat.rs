use crate::backend::agent::{Agent, AgentSettings, MainAgent, ToolCallRecord};
use crate::backend::extensions::Extensions;
use crate::backend::provider::ProviderConfig;
use crate::backend::store::{Store, StoredSession};
use crate::backend::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use async_stream::stream;
use futures::StreamExt;
use rig_core::{
    completion::{
        Message,
        message::{AssistantContent, UserContent},
    },
    wasm_compat::WasmBoxedStream,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

/// A recorded tool call sits in the transcript as its own row, so reloads keep it.
pub const TOOL_ROLE: &str = "tool";

/// Marks a stream delta that carries a tool call instead of reply text.
pub const TOOL_DELTA: &str = "\u{0}tool";

/// Everything the model has called so far in this turn.
fn take_calls(calls: &std::sync::Mutex<std::sync::mpsc::Receiver<ToolCallRecord>>) -> Vec<ToolCallRecord> {
    calls
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .try_iter()
        .collect()
}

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
    workspace: Option<Workspace>,
    store: Arc<Store>,
    // Set by a cancel request; the running stream checks it between fragments.
    cancel: Arc<std::sync::atomic::AtomicBool>,
    /// Calls the model made in the turn being saved, as (question, name, args).
    pending_tools: Vec<(String, String, String)>,
}

impl ChatSession {
    fn new(
        id: String,
        title: String,
        messages: Vec<ChatMessage>,
        model_name: String,
        provider: ProviderConfig,
        settings: AgentSettings,
        workspace: Option<Workspace>,
        store: Arc<Store>,
    ) -> Self {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let agent = Box::new(MainAgent::with_extensions(
            provider.model(&model_name),
            &settings,
            workspace.as_ref(),
            cancel.clone(),
            &Extensions::none(),
        ));
        Self {
            id,
            title,
            messages,
            provider,
            model_name,
            agent,
            settings,
            workspace,
            store,
            cancel,
            pending_tools: Vec::new(),
        }
    }

    pub async fn send_message(
        &mut self,
        content: &str,
        model_name: Option<&str>,
        extensions: &Extensions,
    ) -> Result<String> {
        self.select_model(model_name, extensions);
        // 120s so a hung provider fails instead of holding the session lock forever.
        let response =
            tokio::time::timeout(std::time::Duration::from_secs(120), self.complete(content))
                .await
                .map_err(|_| anyhow!("Model request timed out after 120s"))??;
        // A successful turn is persisted; failed turns stay in memory until the next one.
        self.save()?;
        Ok(response)
    }

    /// Streams the reply. The caller saves the turn with `finish_stream` once it ends,
    /// and reads the calls the model made from the returned receiver.
    /// The user message is persisted immediately so a refresh mid-stream shows the question.
    pub async fn send_message_stream(
        &mut self,
        content: &str,
        model_name: Option<&str>,
        extensions: &Extensions,
    ) -> Result<(
        WasmBoxedStream<'static, Result<String, String>>,
        std::sync::mpsc::Receiver<ToolCallRecord>,
    )> {
        self.select_model(model_name, extensions);
        self.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // Persist the user message now so it survives a page refresh mid-stream.
        self.store.append_user_message(&self.id, content)?;
        self.push("user", content);
        let (calls, made) = std::sync::mpsc::channel();
        let deltas = self
            .agent
            .respond_stream(&self.history(content), calls)
            .await?;
        Ok((deltas, made))
    }

    /// Records the assistant reply and tool calls. The user message was already persisted
    /// by `send_message_stream`, so we only append the rest.
    pub fn finish_stream(&mut self, _content: &str, reply: &str, cancelled: bool) -> Result<()> {
        let reply = if cancelled { "" } else { reply };
        let calls = std::mem::take(&mut self.pending_tools);
        self.store.append_assistant_reply(&self.id, reply, &calls)?;
        if cancelled {
            return Ok(());
        }
        // Calls come before the answer: the page shows them as its header line.
        for (_, name, args) in &calls {
            self.push(TOOL_ROLE, &format!("{name} {args}"));
        }
        self.push("assistant", reply);
        Ok(())
    }

    fn push(&mut self, role: &str, content: &str) {
        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: role.to_string(),
            content: content.to_string(),
        });
    }

    /// Past turns, then this question. Recorded calls are written onto the reply they
    /// belong to, so the model knows what it already ran instead of repeating it.
    fn history(&self, content: &str) -> Vec<Message> {
        let mut history = Vec::with_capacity(self.messages.len() + 1);
        // Calls are stored before their answer, so they wait here until it arrives.
        let mut ran: Vec<String> = Vec::new();
        for message in &self.messages {
            match message.role.as_str() {
                "user" => history.push(Message::from(UserContent::text(message.content.clone()))),
                TOOL_ROLE => ran.push(format!("[ran {}]", message.content)),
                _ => {
                    let mut answer = Message::assistant(message.content.clone());
                    if let Message::Assistant(turn) = &mut answer {
                        turn.content
                            .extend(ran.drain(..).map(AssistantContent::text));
                    }
                    history.push(answer);
                }
            }
        }
        history.push(Message::from(UserContent::text(content.to_string())));
        history
    }

    fn select_model(&mut self, model_name: Option<&str>, extensions: &Extensions) {
        if let Some(name) = model_name.filter(|name| !name.is_empty()) {
            if name != self.model_name {
                self.model_name = name.to_string();
                self.rebuild(extensions);
            }
        }
    }

    /// Builds a fresh agent from the current model, settings, folder and plugins.
    /// History lives in `messages`, so nothing is lost by rebuilding.
    fn rebuild(&mut self, extensions: &Extensions) {
        self.agent = Box::new(MainAgent::with_extensions(
            self.provider.model(&self.model_name),
            &self.settings,
            self.workspace.as_ref(),
            self.cancel.clone(),
            extensions,
        ));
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
        let (response_text, calls) = self.agent.respond(&history).await?;
        self.record_calls(content, &calls);

        self.messages.push(ChatMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            content: response_text.clone(),
        });

        Ok(response_text)
    }

    /// Parks this turn's calls until the reply is saved, so they land in one transaction.
    fn record_calls(&mut self, content: &str, calls: &[ToolCallRecord]) {
        self.pending_tools = calls
            .iter()
            .map(|call| (content.to_string(), call.name.clone(), call.args.clone()))
            .collect();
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
        extensions: &Extensions,
    ) {
        self.workspace = workspace.cloned();
        self.provider = provider.clone();
        self.settings = settings.clone();
        self.rebuild(extensions);
    }

    fn set_workspace(&mut self, workspace: Option<Workspace>, extensions: &Extensions) {
        self.workspace = workspace;
        self.rebuild(extensions);
    }

    fn save(&self) -> Result<()> {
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
    /// The plugins every agent is built with, swapped by `/reload`.
    extensions: RwLock<Extensions>,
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
            extensions: RwLock::new(Extensions::none()),
        })
    }

    /// Starts the plugins found in both extension folders.
    pub async fn load_extensions(&self) {
        let plugins = crate::backend::extensions::load_all().await;
        self.set_extensions(plugins).await;
    }

    /// Swaps in new plugins and rebuilds every idle chat's agent. History stays put.
    pub async fn set_extensions(&self, plugins: Vec<Arc<crate::backend::extensions::Extension>>) {
        *self.extensions.write().await = Extensions::new(plugins);
        self.rebuild_agents().await;
    }

    pub async fn extensions(&self) -> Extensions {
        self.extensions.read().await.clone()
    }

    /// Rebuilds every idle agent from the current folder and plugin list.
    pub async fn rebuild_agents(&self) {
        let extensions = self.extensions.read().await.clone();
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            // A chat mid-turn keeps its agent until that turn ends.
            if let Ok(mut session) = session.try_lock() {
                session.rebuild(&extensions);
            }
        }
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
        let extensions = self.extensions.read().await.clone();
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            // A chat in the middle of a turn picks the folder up on its next one.
            if let Ok(mut session) = session.try_lock() {
                session.set_workspace(workspace.cloned(), &extensions);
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
            workspace.clone(),
            self.store.clone(),
        );
        self.store.insert_session(&StoredSession {
            id: id.clone(),
            title: default_title(),
            model: model.to_string(),
            workspace: workspace.and_then(|w| w.root().to_str().map(str::to_string)),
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
    ) -> Result<String> {
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        // Sessions loaded from disk start with placeholder provider config; refresh it every turn.
        let extensions = self.extensions().await;
        session.apply_settings(
            provider,
            settings,
            self.default_workspace().await.as_ref(),
            &extensions,
        );
        session.send_message(content, model_name, &extensions).await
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
        let session = self.session(session_id).await?;
        let (deltas, calls, cancel) = {
            let mut locked = session.lock().await;
            let extensions = self.extensions().await;
            locked.apply_settings(
                provider,
                settings,
                self.default_workspace().await.as_ref(),
                &extensions,
            );
            let (deltas, calls) = locked
                .send_message_stream(content, model_name, &extensions)
                .await?;
            (deltas, calls, locked.cancel.clone())
        };
        let content = content.to_string();
        let mut reply = String::new();
        // A sync channel is not Send-safe across awaits; a Mutex makes it so.
        let calls = std::sync::Mutex::new(calls);
        let items = stream! {
            let mut deltas = deltas;
            loop {
                // Tool calls are announced as they arrive, before the answer text.
                let calls_now: Vec<ToolCallRecord> = take_calls(&calls);
                for call in calls_now {
                    let line = serde_json::to_string(&call).unwrap_or_default();
                    yield Ok(format!("{TOOL_DELTA}{line}"));
                }
                // 120s per delta so a hung model fails instead of holding the connection forever.
                let delta = match tokio::time::timeout(
                    std::time::Duration::from_secs(120),
                    deltas.next(),
                )
                .await
                {
                    Ok(Some(delta)) => delta,
                    Ok(None) => break,
                    Err(_) => {
                        let err = "Model timed out after 120s with no output".to_string();
                        drop(deltas);
                        for call in take_calls(&calls) {
                            let line = serde_json::to_string(&call).unwrap_or_default();
                            yield Ok(format!("{TOOL_DELTA}{line}"));
                        }
                        let mut locked = session.lock().await;
                        locked.pending_tools = take_calls(&calls)
                            .into_iter()
                            .map(|call| (content.clone(), call.name, call.args))
                            .collect();
                        let _ = locked.finish_stream(&content, &reply, false);
                        yield Err(err);
                        return;
                    }
                };
                match delta {
                    Ok(fragment) => {
                        reply.push_str(&fragment);
                        yield Ok(fragment);
                    }
                    Err(error) => {
                        // Whatever arrived before the failure is still worth keeping.
                        drop(deltas);
                        for call in take_calls(&calls) {
                            let line = serde_json::to_string(&call).unwrap_or_default();
                            yield Ok(format!("{TOOL_DELTA}{line}"));
                        }
                        let mut locked = session.lock().await;
                        locked.pending_tools = take_calls(&calls)
                            .into_iter()
                            .map(|call| (content.clone(), call.name, call.args))
                            .collect();
                        let _ = locked.finish_stream(&content, &reply, false);
                        yield Err(error);
                        return;
                    }
                }
            }
            for call in take_calls(&calls) {
                let line = serde_json::to_string(&call).unwrap_or_default();
                yield Ok(format!("{TOOL_DELTA}{line}"));
            }
            let cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
            let mut locked = session.lock().await;
            locked.pending_tools = take_calls(&calls)
                .into_iter()
                .map(|call| (content.clone(), call.name, call.args))
                .collect();
            let saved = locked.finish_stream(&content, &reply, cancelled);
            if let Err(error) = saved {
                yield Err(error.to_string());
            }
        };
        Ok(Box::pin(items))
    }

    /// Every row, tool calls included: the page shows those as quiet notes.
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
                            message_count: session
                                .messages
                                .iter()
                                .filter(|message| message.role != TOOL_ROLE)
                                .count(),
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
                        .map(|messages| {
                            messages
                                .iter()
                                .filter(|message| message.role != TOOL_ROLE)
                                .count()
                        })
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

    #[cfg(test)]
    pub async fn set_workspace(&self, session_id: &str, workspace: Option<&str>) -> Result<()> {
        let opened = match workspace.map(str::trim).filter(|path| !path.is_empty()) {
            Some(path) => Some(Workspace::open(path)?),
            None => None,
        };
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        session.set_workspace(opened, &Extensions::none());
        session.save()
    }

    pub async fn apply_agent_settings(&self, provider: &ProviderConfig, settings: &AgentSettings) {
        let workspace = self.default_workspace().await;
        let extensions = self.extensions().await;
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            session.lock().await.apply_settings(
                provider,
                settings,
                workspace.as_ref(),
                &extensions,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSettings, ChatManager, ChatSession, TOOL_ROLE};
    use crate::backend::provider::ProviderConfig;
    use crate::backend::extensions::Extensions;
    use crate::backend::store::StoredSession;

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
    fn a_turn_that_ran_tools_keeps_them_in_history_and_in_the_store() {
        let store = store();
        store
            .insert_session(&StoredSession {
                id: "s1".into(),
                title: "t".into(),
                model: "default".into(),
                workspace: None,
            })
            .unwrap();
        let mut session = ChatSession::new(
            "s1".into(),
            "t".into(),
            Vec::new(),
            "default".into(),
            ProviderConfig::default(),
            AgentSettings::default(),
            None,
            store.clone(),
        );

        // Simulate what send_message_stream does: persist user message first.
        store.append_user_message("s1", "list the files").unwrap();
        session.push("user", "list the files");

        session.pending_tools = vec![(
            "list the files".into(),
            "bash".into(),
            r#"{"cmd":"ls"}"#.into(),
        )];
        session
            .finish_stream("list the files", "three files", false)
            .unwrap();

        // The model is reminded of what it ran, every turn after that one.
        let history = session.history("and now?");
        let replay = format!("{:?}", history[1]);
        assert!(replay.contains("bash"), "{replay}");
        assert!(replay.contains("three files"), "{replay}");

        // The row is stored before the answer, so a reload shows it as the answer's header.
        let stored = store.messages("s1").unwrap();
        assert_eq!(stored.len(), 3, "user, tool, assistant");
        assert_eq!(stored[1].role, TOOL_ROLE);
        assert_eq!(stored[2].role, "assistant");
        assert_eq!(session.get_messages().len(), 3);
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
            None,
            store(),
        );

        session.select_model(Some("chosen"), &Extensions::none());
        assert_eq!(session.model_name, "chosen");

        session.select_model(None, &Extensions::none());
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

        session.apply_settings(&provider, &settings, None, &Extensions::none());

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
}
