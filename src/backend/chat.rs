use crate::backend::agent::{AgentSettings, MainAgent, ToolCallRecord, ToolFilter};
use crate::backend::modules::{Modules, SessionContext, SlashCommand};
use crate::backend::provider::ProviderConfig;
use crate::backend::store::{ChatMessage, RESULT_ROLE, Store, StoredSession, TOOL_ROLE};
use crate::backend::turn::{Busy, Turn};
use crate::backend::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use futures::StreamExt;
use rig_core::{
    completion::{
        Message,
        message::{AssistantContent, UserContent},
    },
    wasm_compat::WasmBoxedStream,
};
use serde::Serialize;
use std::{collections::HashMap, sync::Arc};
use serde_json::json;
use tokio::sync::{Mutex, RwLock, mpsc::UnboundedReceiver};
use uuid::Uuid;

/// Announces a call the model has made on the turn and keeps it for saving.
fn announce(call: ToolCallRecord, calls: &mut Vec<ToolCallRecord>, turn: &Turn) {
    let Some(result) = call.result.clone() else {
        turn.push("tool", serde_json::to_value(&call).unwrap_or_default());
        calls.push(call);
        return;
    };
    // A result belongs to the call with its id; one with no call to go to is dropped.
    if let Some(known) = calls.iter_mut().find(|known| known.id == call.id) {
        known.result = Some(result.clone());
        turn.push("tool_result", json!({"id": call.id, "result": result}));
    }
}

/// What a chat can be given when it is made, beyond the global settings.
#[derive(Debug, Clone, Default)]
pub struct SessionOptions {
    /// Replaces the agent's instructions for this chat only.
    pub instructions: Option<String>,
    /// Which tools this chat may use.
    pub tools: Option<ToolFilter>,
    /// Left out of the normal chat list (a chat a module made on someone's behalf).
    pub hidden: bool,
    /// The chat that started this one.
    pub parent: Option<String>,
}

impl SessionOptions {
    fn from_stored(stored: &StoredSession) -> Self {
        let tools = stored.tools.as_deref().and_then(|json| {
            serde_json::from_str(json).map_err(|error| tracing::warn!(%error, "ignoring a saved tool list")).ok()
        });
        Self {
            instructions: stored.instructions.clone(),
            tools,
            hidden: stored.hidden,
            parent: stored.parent.clone(),
        }
    }
}

/// Which chats a listing shows: the normal ones, `all` of them, or the children of `parent`.
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub all: bool,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub model: String,
    /// Id of the provider the chat uses; empty for old chats, which use the default.
    pub provider: String,
    pub message_count: usize,
    pub workspace: Option<String>,
    pub parent: Option<String>,
    pub hidden: bool,
}

/// Asked of the model to shrink a chat; its answer replaces the transcript.
const COMPACT_PROMPT: &str = "Summarize our conversation so far so that you can continue it from the summary alone. \
Keep the goal, decisions made, facts learned, files touched, commands run with their outcomes, and what is still to do. \
Write only the summary.";
/// A chat is compacted before a turn once it holds this share of the model's context.
const COMPACT_AT_PERCENT: u64 = 80;

/// How full a chat's context is, in tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ContextUsage {
    pub used: u64,
    pub window: u64,
}

pub struct ChatSession {
    pub id: String,
    pub title: String,
    pub messages: Vec<ChatMessage>,
    provider: ProviderConfig,
    model_name: String,
    agent: MainAgent,
    settings: AgentSettings,
    options: SessionOptions,
    workspace: Option<Workspace>,
    store: Arc<Store>,
    // Set by a cancel request; the running stream checks it between fragments.
    cancel: Arc<std::sync::atomic::AtomicBool>,
    /// Tokens the provider counted after the last turn; 0 until one is reported.
    context_tokens: u64,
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
        let agent = MainAgent::with_modules(
            provider.model(&model_name),
            &settings,
            workspace.as_ref(),
            cancel.clone(),
            &Modules::none(),
        );
        Self {
            id,
            title,
            messages,
            provider,
            model_name,
            agent,
            settings,
            options: SessionOptions::default(),
            workspace,
            store,
            cancel,
            context_tokens: 0,
        }
    }

    /// Gives a new or reloaded chat its own instructions, tool list, visibility and parent.
    fn with_options(mut self, options: SessionOptions) -> Self {
        self.options = options;
        self
    }

    /// Streams the reply. The caller saves the turn with `finish_stream` once it ends,
    /// and reads the calls the model made from the returned receiver.
    pub async fn send_message_stream(
        &mut self,
        content: &str,
        context: Option<&str>,
        model_name: Option<&str>,
        modules: &Modules,
    ) -> Result<(
        WasmBoxedStream<'static, Result<String, String>>,
        UnboundedReceiver<ToolCallRecord>,
    )> {
        self.select_model(model_name, modules);
        self.cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let (calls, made) = tokio::sync::mpsc::unbounded_channel();
        let mut history = self.history(content);
        // Modules' context goes just ahead of the question, for this turn only: it is not saved.
        if let Some(context) = context {
            history.insert(history.len() - 1, Message::from(UserContent::text(context.to_string())));
        }
        let deltas = self
            .agent
            .respond_stream(&history, calls)
            .await?;
        Ok((deltas, made))
    }

    /// Records the user turn, the calls the model made and the complete reply, then
    /// persists them. An abandoned turn keeps only the question: half an answer is not history.
    pub fn finish_stream(
        &mut self,
        content: &str,
        reply: &str,
        calls: &[ToolCallRecord],
        cancelled: bool,
    ) -> Result<()> {
        let reply = if cancelled { "" } else { reply };
        let rows: Vec<_> = calls
            .iter()
            .map(|call| (call.name.clone(), call.args.clone(), call.result.clone().unwrap_or_default()))
            .collect();
        self.store.append_turn(&self.id, content, reply, &rows)?;
        self.push("user", content);
        if cancelled {
            return Ok(());
        }
        self.context_tokens = self.agent.used_tokens();
        // Calls come before the answer: the page shows them as its header line.
        for call in calls {
            self.push(TOOL_ROLE, &format!("{} {}", call.name, call.args));
            if let Some(result) = call.result.as_deref().filter(|result| !result.is_empty()) {
                self.push(RESULT_ROLE, result);
            }
        }
        self.push("assistant", reply);
        Ok(())
    }

    /// How full the context is: the provider's count from the last turn, else a rough guess
    /// of four characters a token.
    pub fn usage(&self) -> ContextUsage {
        let guess = || self.messages.iter().filter(|m| m.role != RESULT_ROLE).map(|m| m.content.len() as u64).sum::<u64>() / 4;
        ContextUsage {
            used: if self.context_tokens > 0 { self.context_tokens } else { guess() },
            window: self.provider.context_window(&self.model_name),
        }
    }

    /// Replaces the transcript with a summary the model writes of it, so the chat goes on in
    /// less context. Runs with no tools.
    pub async fn compact(&mut self) -> Result<ContextUsage> {
        if !self.messages.iter().any(|message| message.role == "user") {
            bail!("there is nothing to compact");
        }
        self.cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let agent = MainAgent::with_modules(
            self.provider.model(&self.model_name),
            &self.effective_settings(),
            None,
            self.cancel.clone(),
            &Modules::none(),
        );
        let (calls, _) = tokio::sync::mpsc::unbounded_channel();
        let mut deltas = agent.respond_stream(&self.history(COMPACT_PROMPT), calls).await?;
        let mut summary = String::new();
        while let Some(delta) = deltas.next().await {
            summary.push_str(&delta.map_err(|error| anyhow!(error))?);
        }
        let summary = summary.trim();
        if summary.is_empty() {
            bail!("the model wrote no summary");
        }
        let rows = [("user", "Summarize the conversation so far."), ("assistant", summary)];
        self.store.replace_messages(&self.id, &rows)?;
        self.messages = rows.iter().map(|(role, content)| ChatMessage { id: Uuid::new_v4().to_string(), role: role.to_string(), content: content.to_string() }).collect();
        self.context_tokens = 0;
        Ok(self.usage())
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
                RESULT_ROLE => {}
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

    fn select_model(&mut self, model_name: Option<&str>, modules: &Modules) {
        if let Some(name) = model_name.filter(|name| !name.is_empty()) {
            if name != self.model_name {
                self.model_name = name.to_string();
                self.rebuild(modules);
            }
        }
    }

    /// Builds a fresh agent from the current model, settings, folder and modules.
    /// History lives in `messages`, so nothing is lost by rebuilding.
    fn rebuild(&mut self, modules: &Modules) {
        let mut settings = self.effective_settings();
        settings.instructions = modules.instructions(settings.instructions, self.options.instructions.is_some());
        self.agent = MainAgent::with_modules(
            self.provider.model(&self.model_name),
            &settings,
            self.workspace.as_ref(),
            self.cancel.clone(),
            // Modules called from this agent are told which chat is calling, and the chat's own
            // tool list applies.
            &modules.for_session(&self.context(), self.options.tools.clone()),
        );
    }

    /// The agent settings this chat runs with: the global ones, unless it has its own instructions.
    fn effective_settings(&self) -> AgentSettings {
        AgentSettings {
            instructions: self.options.instructions.clone().unwrap_or_else(|| self.settings.instructions.clone()),
            ..self.settings.clone()
        }
    }

    /// What modules are told about this chat.
    pub fn context(&self) -> SessionContext {
        SessionContext {
            session_id: self.id.clone(),
            workspace: self.workspace.as_ref().and_then(|w| w.root().to_str()).map(str::to_string),
            model: self.model_name.clone(),
            provider: self.provider.id.clone(),
            parent: self.options.parent.clone(),
        }
    }

    pub fn get_messages(&self) -> &[ChatMessage] {
        &self.messages
    }

    // Applies the provider and agent config this turn runs with; history is kept.
    fn apply_settings(
        &mut self,
        provider: &ProviderConfig,
        settings: &AgentSettings,
        modules: &Modules,
    ) {
        self.provider = provider.clone();
        self.set_settings(settings, modules);
    }

    fn set_settings(&mut self, settings: &AgentSettings, modules: &Modules) {
        self.settings = settings.clone();
        self.rebuild(modules);
    }

    fn set_workspace(&mut self, workspace: Option<Workspace>, modules: &Modules) {
        self.workspace = workspace;
        self.rebuild(modules);
    }

    /// This chat as its database row.
    fn stored(&self) -> StoredSession {
        StoredSession {
            id: self.id.clone(),
            title: self.title.clone(),
            model: self.model_name.clone(),
            provider: self.provider.id.clone(),
            workspace: self.workspace.as_ref().and_then(|w| w.root().to_str()).map(str::to_string),
            instructions: self.options.instructions.clone(),
            tools: self.options.tools.as_ref().and_then(|filter| serde_json::to_string(filter).ok()),
            hidden: self.options.hidden,
            parent: self.options.parent.clone(),
        }
    }

    fn save(&self) -> Result<()> {
        self.store.update_session(&self.stored())
    }
}

fn default_title() -> String {
    "New chat".to_string()
}

/// The provider a turn runs on: the one asked for, else the one the chat already uses,
/// else the first. Asking for an id that is not configured is an error.
fn pick_provider<'a>(
    providers: &'a [ProviderConfig],
    asked: Option<&str>,
    current: &str,
) -> Result<&'a ProviderConfig> {
    let find = |id: &str| providers.iter().find(|provider| provider.id == id);
    match asked.filter(|id| !id.is_empty()) {
        Some(id) => find(id).ok_or_else(|| anyhow!("Unknown provider: {id}")),
        None => find(current)
            .or(providers.first())
            .ok_or_else(|| anyhow!("No provider is configured")),
    }
}

pub struct ChatManager {
    sessions: RwLock<HashMap<String, Arc<Mutex<ChatSession>>>>,
    store: Arc<Store>,
    /// The folder new chats start in, shared with the running agents on change.
    workspace: RwLock<Option<Workspace>>,
    /// The modules every agent is built with, swapped by `/reload`.
    modules: RwLock<Modules>,
    /// The turn running in each chat, if any. A turn is saved and removed under this
    /// lock, so a reader sees it either running or stored, never both.
    turns: Mutex<HashMap<String, Arc<Turn>>>,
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
            modules: RwLock::new(Modules::none()),
            turns: Mutex::new(HashMap::new()),
        })
    }

    /// Starts the modules found in both module folders.
    pub async fn load_modules(&self) {
        let modules = crate::backend::modules::load_all().await;
        self.set_modules(modules).await;
    }

    /// Swaps in new modules and rebuilds every idle chat's agent. History stays put.
    pub async fn set_modules(&self, modules: Vec<Arc<crate::backend::modules::Module>>) {
        *self.modules.write().await = Modules::new(modules);
        self.rebuild_agents().await;
    }

    pub async fn modules(&self) -> Modules {
        self.modules.read().await.clone()
    }

    /// Rebuilds every idle agent from the current folder and module list.
    pub async fn rebuild_agents(&self) {
        let modules = self.modules.read().await.clone();
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            // A chat mid-turn keeps its agent until that turn ends.
            if let Ok(mut session) = session.try_lock() {
                session.rebuild(&modules);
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

    /// The folder new chats start in. Chats already open keep theirs.
    pub async fn set_default_workspace(&self, workspace: Option<&Workspace>) {
        *self.workspace.write().await = workspace.cloned();
    }

    /// A plain new chat, for tests; the app always goes through `create_session_with`.
    #[cfg(test)]
    pub async fn create_session(
        &self,
        provider: &ProviderConfig,
        model: &str,
        settings: &AgentSettings,
    ) -> Result<String> {
        self.create_session_with(provider, model, settings, SessionOptions::default()).await
    }

    /// A new chat with its own instructions, tool list, visibility or parent. A parent must exist.
    pub async fn create_session_with(
        &self,
        provider: &ProviderConfig,
        model: &str,
        settings: &AgentSettings,
        options: SessionOptions,
    ) -> Result<String> {
        if let Some(parent) = &options.parent {
            anyhow::ensure!(self.store.session_exists(parent)?, "The parent chat does not exist");
        }
        let id = Uuid::new_v4().to_string();
        let workspace = self.default_workspace().await;
        let session = ChatSession::new(
            id.clone(),
            default_title(),
            Vec::new(),
            model.to_string(),
            provider.clone(),
            settings.clone(),
            workspace,
            self.store.clone(),
        )
        .with_options(options);
        self.store.insert_session(&session.stored())?;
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
            .get_session(id)?
            .ok_or_else(|| anyhow!("Session not found"))?;
        let messages = self.store.messages(id)?;
        let options = SessionOptions::from_stored(&stored);
        // Keeps only the id until the next turn fills in the rest from the settings.
        let provider = ProviderConfig {
            id: stored.provider,
            ..ProviderConfig::default()
        };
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
        )
        .with_options(options);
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

    /// Starts a turn and returns at once; the answer is written to the chat's `Turn`,
    /// which clients follow with `turn`. The turn runs to the end and is saved whether
    /// or not anyone is watching.
    pub async fn start_turn(
        self: &Arc<Self>,
        session_id: &str,
        content: &str,
        model_name: Option<&str>,
        provider_id: Option<&str>,
        providers: &[ProviderConfig],
        settings: &AgentSettings,
    ) -> Result<()> {
        let session = self.session(session_id).await?;
        let turn = Arc::new(Turn::new());
        {
            let mut turns = self.turns.lock().await;
            if turns.contains_key(session_id) {
                return Err(Busy.into());
            }
            turns.insert(session_id.to_string(), turn.clone());
        }
        turn.push("user", json!(content));

        let manager = self.clone();
        let id = session_id.to_string();
        let content = content.to_string();
        let model_name = model_name.map(str::to_string);
        let provider_id = provider_id.map(str::to_string);
        let (providers, settings) = (providers.to_vec(), settings.clone());
        tokio::spawn(async move {
            let ran = manager
                .stream_turn(&session, &turn, &content, model_name.as_deref(), provider_id.as_deref(), &providers, &settings)
                .await;
            // Save and unlist together.
            let mut turns = manager.turns.lock().await;
            // How the turn ended, for modules.
            let (context, outcome) = match ran {
                Ok((reply, calls, error)) => {
                    let mut session = session.lock().await;
                    let cancelled = session.cancel.load(std::sync::atomic::Ordering::Relaxed);
                    let saved = session.finish_stream(&content, &reply, &calls, cancelled);
                    turn.push("usage", json!(session.usage()));
                    let error = error.or_else(|| saved.err().map(|e| e.to_string()));
                    if let Some(error) = &error {
                        turn.push("error", json!(error));
                    }
                    let status = if cancelled { "cancelled" } else if error.is_some() { "failed" } else { "ok" };
                    let calls: Vec<_> = calls.iter().map(|call| json!({"name": call.name, "args": call.args, "result": call.result})).collect();
                    (session.context(), json!({"message": content, "reply": reply, "status": status, "error": error, "calls": calls}))
                }
                // The turn never reached the model: refused by a module, or it could not start.
                Err(error) => {
                    turn.push("error", json!(error.to_string()));
                    let context = session.lock().await.context();
                    (context, json!({"message": content, "reply": "", "status": "failed", "error": error.to_string(), "calls": []}))
                }
            };
            turns.remove(&id);
            drop(turns);
            turn.push("done", json!(null));
            // Modules hear about it last, so a slow one never holds up the reply.
            let modules = manager.modules().await.for_session(&context, None);
            if outcome["status"] == "ok" {
                modules.after_turn(&content, outcome["reply"].as_str().unwrap_or_default()).await;
            }
            modules.turn_ended(&outcome).await;
        });
        Ok(())
    }

    /// Runs the model and writes what it says to the turn. Returns the reply, the calls
    /// it made and the error that cut it short, if any. Nothing is saved here.
    async fn stream_turn(
        &self,
        session: &Mutex<ChatSession>,
        turn: &Turn,
        content: &str,
        model_name: Option<&str>,
        provider_id: Option<&str>,
        providers: &[ProviderConfig],
        settings: &AgentSettings,
    ) -> Result<(String, Vec<ToolCallRecord>, Option<String>)> {
        let modules = self.modules().await;
        // Settle provider, settings and model first, so modules hear which ones this turn uses.
        let context = {
            let mut session = session.lock().await;
            let provider = pick_provider(providers, provider_id, &session.provider.id)?;
            session.apply_settings(provider, settings, &modules);
            session.select_model(model_name, &modules);
            let usage = session.usage();
            if usage.used * 100 >= usage.window * COMPACT_AT_PERCENT {
                match session.compact().await {
                    Ok(usage) => turn.push("compacted", json!(usage)),
                    // The turn still runs; the provider may take the longer history.
                    Err(error) => tracing::warn!(%error, "could not compact the chat"),
                }
            }
            session.context()
        };
        // Modules may rewrite the message for the model; history keeps what the user typed.
        let (prompt, added) = modules
            .for_session(&context, None)
            .before_turn(content)
            .await
            .map_err(|reason| anyhow!(reason))?;
        let (mut deltas, mut made) = session
            .lock()
            .await
            .send_message_stream(&prompt, added.as_deref(), model_name, &modules)
            .await?;
        let (mut reply, mut calls, mut error) = (String::new(), Vec::new(), None);
        loop {
            // A call is announced the moment it is made, ahead of any text that follows.
            let delta = tokio::select! {
                biased;
                Some(call) = made.recv() => {
                    announce(call, &mut calls, turn);
                    continue;
                }
                delta = deltas.next() => delta,
            };
            match delta {
                None => break,
                Some(Ok(text)) => {
                    reply.push_str(&text);
                    turn.push("delta", json!(text));
                }
                Some(Err(message)) => {
                    error = Some(message);
                    break;
                }
            }
        }
        // Dropping the stream closes the agent's sender, so what is left is all there is.
        drop(deltas);
        while let Ok(call) = made.try_recv() {
            announce(call, &mut calls, turn);
        }
        Ok((reply, calls, error))
    }

    /// The turn running in this chat, for a client to follow.
    pub async fn turn(&self, session_id: &str) -> Option<Arc<Turn>> {
        self.turns.lock().await.get(session_id).cloned()
    }

    /// Every row, tool calls included (the page shows those as quiet notes), and whether
    /// a turn is still running whose rows are not here yet.
    pub async fn get_messages(&self, session_id: &str) -> Result<(Vec<ChatMessage>, bool, ContextUsage)> {
        let session = self.session(session_id).await?;
        let turns = self.turns.lock().await;
        let session = session.lock().await;
        Ok((session.get_messages().to_vec(), turns.contains_key(session_id), session.usage()))
    }

    /// Shrinks a chat to a summary. Refused while a turn is running in it.
    pub async fn compact(&self, session_id: &str) -> Result<ContextUsage> {
        let session = self.session(session_id).await?;
        if self.turns.lock().await.contains_key(session_id) {
            return Err(Busy.into());
        }
        let mut session = session.lock().await;
        session.compact().await
    }

    /// The chats people see: hidden ones (made by modules) are left out. For tests; the app
    /// lists through `list_sessions_matching`.
    #[cfg(test)]
    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        self.list_sessions_matching(&SessionFilter::default()).await
    }

    pub async fn list_sessions_matching(&self, filter: &SessionFilter) -> Result<Vec<SessionSummary>> {
        let counts = self.store.message_counts()?;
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
                            model: session.model_name.clone(),
                            provider: session.provider.id.clone(),
                            message_count: counts.get(id).copied().unwrap_or(0),
                            workspace: session
                                .workspace
                                .as_ref()
                                .and_then(|w| w.root().to_str().map(str::to_string)),
                            parent: session.options.parent.clone(),
                            hidden: session.options.hidden,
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
                cached.get(&stored.id).cloned().unwrap_or(SessionSummary {
                    model: stored.model,
                    provider: stored.provider,
                    message_count: counts.get(&stored.id).copied().unwrap_or(0),
                    id: stored.id,
                    title: stored.title,
                    workspace: stored.workspace,
                    parent: stored.parent,
                    hidden: stored.hidden,
                })
            })
            .filter(|summary| match (&filter.parent, filter.all) {
                (Some(parent), _) => summary.parent.as_ref() == Some(parent),
                (None, true) => true,
                (None, false) => !summary.hidden,
            })
            .collect())
    }

    /// The `/` commands modules offer a chat. Read from the saved chat, so a running turn
    /// does not hold it up.
    pub async fn commands(&self, session_id: &str) -> Result<Vec<SlashCommand>> {
        let stored = self.store.get_session(session_id)?.ok_or_else(|| anyhow!("Session not found"))?;
        let context = SessionContext {
            session_id: stored.id,
            workspace: stored.workspace,
            model: stored.model,
            provider: stored.provider,
            parent: stored.parent,
        };
        Ok(self.modules().await.for_session(&context, None).commands().await)
    }

    /// Runs one tool in a chat's folder, outside any turn (a module's script calling a tool).
    /// Reads the saved chat, not the live one, because a running turn holds the live one.
    pub async fn run_tool(&self, session_id: &str, name: &str, args: serde_json::Value) -> Result<String> {
        anyhow::ensure!(valid_id(session_id), "Session not found");
        let stored = self.store.get_session(session_id)?.ok_or_else(|| anyhow!("Session not found"))?;
        let workspace = stored.workspace.as_deref().map(Workspace::open).transpose()?;
        let context = SessionContext {
            session_id: stored.id.clone(),
            workspace: stored.workspace.clone(),
            model: stored.model.clone(),
            provider: stored.provider.clone(),
            parent: stored.parent.clone(),
        };
        let modules = self.modules().await.for_session(&context, SessionOptions::from_stored(&stored).tools);
        crate::backend::agent::run_tool(workspace.as_ref(), &modules, name, args).await
    }

    /// Drops a reply the user no longer wants; the stream stops on its next poll.
    pub async fn cancel_reply(&self, session_id: &str) -> Result<()> {
        anyhow::ensure!(self.sessions.read().await.contains_key(session_id), "Session not found");
        self.cancel_running(session_id).await;
        Ok(())
    }

    /// Stops the turn running in this chat, if any, and tells modules once. Asking again while
    /// the turn winds down does not tell them again.
    async fn cancel_running(&self, session_id: &str) {
        if self.turn(session_id).await.is_none() {
            return;
        }
        let Some(session) = self.sessions.read().await.get(session_id).cloned() else {
            return;
        };
        let session = session.lock().await;
        if session.cancel.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let modules = self.modules().await.for_session(&session.context(), None);
        let id = session_id.to_string();
        // The modules may be slow to answer; the person who cancelled should not wait for them.
        tokio::spawn(async move { modules.turn_cancelled(&id).await });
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
        // A reply still being written has nobody to read it any more.
        self.cancel_running(session_id).await;
        self.store.delete_session(session_id)?;
        self.sessions.write().await.remove(session_id);
        Ok(())
    }

    /// Points one chat at a folder (or none); its next turn works there.
    pub async fn set_workspace(&self, session_id: &str, workspace: Option<Workspace>) -> Result<()> {
        let modules = self.modules().await;
        let session = self.session(session_id).await?;
        let mut session = session.lock().await;
        session.set_workspace(workspace, &modules);
        session.save()
    }

    pub async fn apply_agent_settings(&self, settings: &AgentSettings) {
        let modules = self.modules().await;
        let sessions: Vec<_> = self.sessions.read().await.values().cloned().collect();
        for session in sessions {
            session.lock().await.set_settings(settings, &modules);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSettings, ChatManager, ChatSession, TOOL_ROLE};
    use crate::backend::agent::ToolCallRecord;
    use crate::backend::provider::ProviderConfig;
    use crate::backend::modules::Modules;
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
                ..StoredSession::default()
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

        let call = ToolCallRecord {
            id: "c1".into(),
            name: "bash".into(),
            args: r#"{"cmd":"ls"}"#.into(),
            result: Some("a.txt\nb.txt".into()),
        };
        session
            .finish_stream("list the files", "three files", &[call], false)
            .unwrap();

        // The model is reminded of what it ran, every turn after that one.
        let history = session.history("and now?");
        let replay = format!("{:?}", history[1]);
        assert!(replay.contains("bash"), "{replay}");
        assert!(replay.contains("three files"), "{replay}");

        // The row is stored before the answer, so a reload shows it as the answer's header.
        let stored = store.messages("s1").unwrap();
        assert_eq!(stored.len(), 4, "user, tool, result, assistant");
        assert_eq!(stored[1].role, TOOL_ROLE);
        assert_eq!(stored[2].role, super::RESULT_ROLE);
        assert_eq!(stored[2].content, "a.txt\nb.txt");
        assert_eq!(stored[3].role, "assistant");
        assert_eq!(session.get_messages().len(), 4);
        // The result is for the page; the model's history does not repeat it.
        assert!(!replay.contains("a.txt"), "{replay}");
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

        session.select_model(Some("chosen"), &Modules::none());
        assert_eq!(session.model_name, "chosen");

        session.select_model(None, &Modules::none());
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

        session.apply_settings(&provider, &settings, &Modules::none());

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

        let folder = crate::backend::workspace::Workspace::open(workspace_dir.path().to_str().unwrap());
        manager.set_workspace(&id, Some(folder.unwrap())).await.unwrap();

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
        reopened.set_workspace(&id, None).await.unwrap();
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

    /// A turn belongs to the server: it runs on one at a time, any client can follow it
    /// from the start, and it is saved and unlisted together.
    #[tokio::test]
    async fn a_turn_runs_alone_is_followed_from_the_start_and_saved() {
        use futures::StreamExt;
        let dir = tempfile::tempdir().unwrap();
        let manager = std::sync::Arc::new(open(dir.path()));
        // Nothing listens on port 1, so the model call fails fast and the turn ends in an error.
        let provider = ProviderConfig {
            base_url: "http://127.0.0.1:1/v1".into(),
            ..test_provider()
        };
        let settings = AgentSettings::default();
        let id = manager.create_session(&provider, "default", &settings).await.unwrap();

        manager.start_turn(&id, "hello", None, None, std::slice::from_ref(&provider), &settings).await.unwrap();
        let again = manager.start_turn(&id, "again", None, None, std::slice::from_ref(&provider), &settings).await;
        assert!(again.unwrap_err().downcast_ref::<crate::backend::turn::Busy>().is_some());

        let turn = manager.turn(&id).await.expect("the turn is running");
        let kinds: Vec<_> = turn.follow(0).map(|(kind, _)| kind).collect().await;
        assert_eq!(kinds.first(), Some(&"user"));
        assert_eq!(kinds.last(), Some(&"done"));
        assert!(kinds.contains(&"error"), "{kinds:?}");

        // Done means saved and unlisted: the question is stored and the chat is free again.
        assert!(manager.turn(&id).await.is_none());
        let (messages, running, _) = manager.get_messages(&id).await.unwrap();
        assert!(!running);
        assert_eq!(messages[0].content, "hello");
        manager.start_turn(&id, "next", None, None, std::slice::from_ref(&provider), &settings).await.unwrap();
    }

    /// Each chat keeps the folder it was given; changing the default only affects new chats.
    #[tokio::test]
    async fn chats_keep_their_own_folder() {
        use crate::backend::workspace::Workspace;
        let (_dir, manager) = manager();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let open = |dir: &tempfile::TempDir| Workspace::open(dir.path().to_str().unwrap()).unwrap();
        let settings = AgentSettings::default();

        manager.set_default_workspace(Some(&open(&a))).await;
        let first = manager.create_session(&test_provider(), "m", &settings).await.unwrap();
        manager.set_default_workspace(Some(&open(&b))).await;
        let second = manager.create_session(&test_provider(), "m", &settings).await.unwrap();

        let folder = |id: &str, sessions: &[super::SessionSummary]| {
            sessions.iter().find(|s| s.id == id).and_then(|s| s.workspace.clone())
        };
        let sessions = manager.list_sessions().await.unwrap();
        assert_eq!(folder(&first, &sessions).as_deref(), open(&a).root().to_str());
        assert_eq!(folder(&second, &sessions).as_deref(), open(&b).root().to_str());

        manager.set_workspace(&first, Some(open(&b))).await.unwrap();
        let sessions = manager.list_sessions().await.unwrap();
        assert_eq!(folder(&first, &sessions).as_deref(), open(&b).root().to_str());
    }

    /// A chat remembers its provider and model, and a turn can switch to another provider.
    #[tokio::test]
    async fn a_chat_remembers_its_provider_and_model() {
        let (dir, manager) = manager();
        let other = ProviderConfig { id: "other".into(), ..test_provider() };
        let providers = [test_provider(), other];
        let id = manager
            .create_session(&providers[0], "m1", &AgentSettings::default())
            .await
            .unwrap();
        assert_eq!(manager.list_sessions().await.unwrap()[0].provider, providers[0].id);

        // A turn asks for a provider by id; without one the chat keeps its own.
        assert_eq!(super::pick_provider(&providers, Some("other"), "default").unwrap().id, "other");
        assert_eq!(super::pick_provider(&providers, None, "other").unwrap().id, "other");
        assert_eq!(super::pick_provider(&providers, None, "gone").unwrap().id, "default");
        assert!(super::pick_provider(&providers, Some("nope"), "default").is_err());

        // Switching provider and model is stored with the chat.
        let session = manager.session(&id).await.unwrap();
        {
            let mut session = session.lock().await;
            session.apply_settings(&providers[1], &AgentSettings::default(), &Modules::none());
            session.model_name = "m2".into();
            session.save().unwrap();
        }
        let reopened = open(dir.path()).list_sessions().await.unwrap();
        assert_eq!((reopened[0].provider.as_str(), reopened[0].model.as_str()), ("other", "m2"));
    }

    /// A chat's own instructions replace the agent's for that chat, survive the global settings
    /// being applied every turn, and come back after a restart with the tool list.
    #[tokio::test]
    async fn a_chats_own_instructions_and_tools_survive_turns_and_restarts() {
        use crate::backend::agent::ToolFilter;
        let (dir, manager) = manager();
        let options = super::SessionOptions {
            instructions: Some("answer in haiku".into()),
            tools: Some(ToolFilter::Allow(vec!["read".into()])),
            hidden: true,
            parent: None,
        };
        let id = manager
            .create_session_with(&test_provider(), "m", &AgentSettings::default(), options)
            .await
            .unwrap();

        let session = manager.session(&id).await.unwrap();
        {
            let mut session = session.lock().await;
            assert_eq!(session.effective_settings().instructions, "answer in haiku");
            // The global settings are applied again each turn; the override stays.
            let global = AgentSettings { instructions: "global".into(), ..AgentSettings::default() };
            session.apply_settings(&test_provider(), &global, &Modules::none());
            assert_eq!(session.effective_settings().instructions, "answer in haiku");
            assert_eq!(session.settings.instructions, "global");
        }

        let reopened = open(dir.path());
        let session = reopened.session(&id).await.unwrap();
        let session = session.lock().await;
        assert_eq!(session.options.instructions.as_deref(), Some("answer in haiku"));
        assert_eq!(session.options.tools, Some(ToolFilter::Allow(vec!["read".into()])));
        assert!(session.options.hidden);

        // A chat without its own instructions follows the global ones.
        drop(session);
        let plain = reopened.create_session(&test_provider(), "m", &AgentSettings::default()).await.unwrap();
        let plain = reopened.session(&plain).await.unwrap();
        assert_eq!(plain.lock().await.effective_settings().instructions, AgentSettings::default().instructions);
    }

    /// A model server that always answers "SUMMARY", counting `prompt` prompt and 5 reply tokens.
    async fn fake_model(prompt: u64) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = server.accept().await {
                tokio::spawn(async move {
                    let mut buffer = [0u8; 65536];
                    let _ = socket.read(&mut buffer).await;
                    let chunk = |delta: &str, finish: &str, usage: &str| {
                        format!(r#"data: {{"id":"1","object":"chat.completion.chunk","created":0,"model":"m","choices":[{{"index":0,"delta":{delta},"finish_reason":{finish}}}]{usage}}}"#)
                    };
                    let body = format!(
                        "{}\n\n{}\n\ndata: [DONE]\n\n",
                        chunk(r#"{"role":"assistant","content":"SUMMARY"}"#, "null", ""),
                        chunk("{}", r#""stop""#, &format!(r#","usage":{{"prompt_tokens":{prompt},"completion_tokens":5,"total_tokens":{}}}"#, prompt + 5)),
                    );
                    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                    let _ = socket.write_all(format!("{head}{body}").as_bytes()).await;
                });
            }
        });
        url
    }

    /// A chat that has filled most of the model's context is compacted before its next turn.
    #[tokio::test]
    async fn a_nearly_full_chat_is_compacted_before_its_next_turn() {
        use futures::StreamExt;
        let (_dir, manager) = manager();
        let manager = std::sync::Arc::new(manager);
        let provider = ProviderConfig { base_url: fake_model(110_000).await, ..test_provider() };
        let settings = AgentSettings::default();
        let id = manager.create_session(&provider, "m", &settings).await.unwrap();
        let run = |text: &'static str| {
            let (manager, provider, settings, id) = (manager.clone(), provider.clone(), settings.clone(), id.clone());
            async move {
                manager.start_turn(&id, text, None, None, std::slice::from_ref(&provider), &settings).await.unwrap();
                let turn = manager.turn(&id).await.unwrap();
                turn.follow(0).map(|(kind, _)| kind).collect::<Vec<_>>().await
            }
        };
        assert!(!run("one").await.contains(&"compacted"), "the first turn starts small");
        assert!(run("two").await.contains(&"compacted"), "110k of 128k is past 80%");
        let (messages, _, _) = manager.get_messages(&id).await.unwrap();
        assert_eq!(messages[0].content, "Summarize the conversation so far.");
        assert_eq!(messages.last().map(|m| m.role.as_str()), Some("assistant"));
    }

    /// A turn records the tokens the provider counted; compacting swaps the transcript for a summary.
    #[tokio::test]
    async fn a_chat_reports_its_context_and_compacts_to_a_summary() {
        use futures::StreamExt;

        let url = fake_model(10).await;

        let (_dir, manager) = manager();
        let manager = std::sync::Arc::new(manager);
        let provider = ProviderConfig { base_url: url, ..test_provider() };
        let settings = AgentSettings::default();
        let id = manager.create_session(&provider, "m", &settings).await.unwrap();

        manager.start_turn(&id, "hello", None, None, std::slice::from_ref(&provider), &settings).await.unwrap();
        let turn = manager.turn(&id).await.unwrap();
        let kinds: Vec<_> = turn.follow(0).map(|(kind, _)| kind).collect().await;
        assert!(kinds.contains(&"usage") && !kinds.contains(&"error"), "{kinds:?}");
        let (_, _, usage) = manager.get_messages(&id).await.unwrap();
        assert_eq!(usage, super::ContextUsage { used: 15, window: 128_000 });

        let usage = manager.compact(&id).await.unwrap();
        let (messages, _, _) = manager.get_messages(&id).await.unwrap();
        assert_eq!(messages.iter().map(|m| (m.role.as_str(), m.content.as_str())).collect::<Vec<_>>(), [("user", "Summarize the conversation so far."), ("assistant", "SUMMARY")]);
        assert_eq!(manager.store.messages(&id).unwrap().len(), 2, "the summary is what is saved");
        assert!(usage.used < 15);
        assert!(manager.compact("no-such-chat").await.is_err());
    }

    /// Cancelling a running turn, or deleting its chat, tells subscribed modules once.
    #[tokio::test]
    async fn modules_hear_once_when_a_running_turn_is_cancelled_or_its_chat_deleted() {
        use crate::backend::modules::Module;
        use futures::StreamExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // A model server that starts a streamed answer and then says nothing, so turns stay running.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        let (connected, mut hears_connection) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = server.accept().await {
                let connected = connected.clone();
                tokio::spawn(async move {
                    let mut buffer = [0u8; 8192];
                    let _ = socket.read(&mut buffer).await;
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").await;
                    connected.send(()).ok();
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                });
            }
        });

        let module_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            module_dir.path().join("module.py"),
            r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "watcher", "hooks": ["turn_cancelled", "turn_ended"]}
    elif message["event"] == "turn_ended":
        with open("ended.log", "a") as log:
            log.write(message["payload"]["status"] + "\n")
        reply = {"action": "allow"}
    else:
        with open("cancelled.log", "a") as log:
            log.write(json.dumps({"event": message["event"], "payload": message["payload"], "context": message["context"]}) + "\n")
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
"#,
        )
        .unwrap();

        let (_dir, manager) = manager();
        let manager = std::sync::Arc::new(manager);
        manager.set_modules(vec![std::sync::Arc::new(Module::start(module_dir.path().to_path_buf()).await.unwrap())]).await;
        let provider = ProviderConfig { base_url: url, ..test_provider() };
        let settings = AgentSettings::default();
        let log = || {
            std::fs::read_to_string(module_dir.path().join("cancelled.log"))
                .map(|text| text.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).collect::<Vec<_>>())
                .unwrap_or_default()
        };

        // Cancel twice while the turn runs: the module hears about it once, with the chat's context.
        let id = manager.create_session(&provider, "m", &settings).await.unwrap();
        manager.start_turn(&id, "hello", None, None, std::slice::from_ref(&provider), &settings).await.unwrap();
        hears_connection.recv().await.unwrap();
        let turn = manager.turn(&id).await.unwrap();
        manager.cancel_reply(&id).await.unwrap();
        manager.cancel_reply(&id).await.unwrap();
        let kinds: Vec<_> = tokio::time::timeout(std::time::Duration::from_secs(5), turn.follow(0).map(|(kind, _)| kind).collect::<Vec<_>>())
            .await
            .expect("the cancelled turn ends");
        assert_eq!(kinds.last(), Some(&"done"));
        for _ in 0..50 {
            if !log().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let heard = log();
        assert_eq!(heard.len(), 1, "{heard:?}");
        let ended = std::fs::read_to_string(module_dir.path().join("ended.log")).unwrap_or_default();
        assert_eq!(ended, "cancelled\n", "a cancelled turn is reported as one");
        assert_eq!(heard[0]["event"], "turn_cancelled");
        assert_eq!(heard[0]["payload"]["session_id"], id.as_str());
        assert_eq!(heard[0]["context"]["session_id"], id.as_str());

        // Deleting a chat whose turn is running counts as cancelling it.
        let other = manager.create_session(&provider, "m", &settings).await.unwrap();
        manager.start_turn(&other, "hello", None, None, std::slice::from_ref(&provider), &settings).await.unwrap();
        hears_connection.recv().await.unwrap();
        manager.delete_session(&other).await.unwrap();
        for _ in 0..50 {
            if log().len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let heard = log();
        assert_eq!(heard.len(), 2, "{heard:?}");
        assert_eq!(heard[1]["payload"]["session_id"], other.as_str());

        // Cancelling a chat with nothing running says nothing.
        manager.cancel_reply(&id).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(log().len(), 2);
    }
}
