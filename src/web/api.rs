use super::AppState;
use crate::backend::config::AppConfig;
use crate::backend::provider::ProviderConfig;
use crate::backend::workspace::Workspace;
use crate::backend::{
    agent::{AgentSettings, validate_agent_settings},
    chat::ChatMessage,
};
use async_stream::stream;
use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
};
use std::time::Duration;
use futures::{Stream, StreamExt};
use rig_core::providers::openai::OpenAIConfig;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;

#[derive(Deserialize)]
pub struct ChatRequest {
    pub session_id: Option<String>,
    pub message: String,
    pub api_key: Option<String>,
    pub model: Option<String>,
    /// Which provider to use; defaults to the first one in the config.
    pub provider_id: Option<String>,
}

#[derive(Serialize)]
pub struct ChatResponse {
    pub session_id: String,
    pub response: String,
    pub messages: Vec<ChatMessage>,
}

#[derive(Deserialize)]
pub struct SessionQuery {
    pub session_id: Option<String>,
}

#[derive(Deserialize)]
pub struct ConfigUpdateRequest {
    pub openai_api_key: Option<String>,
    pub openai_model: Option<String>,
    pub provider_url: Option<String>,
    /// Which entry of `providers` the flat fields above apply to. Defaults to the default one.
    pub provider_id: Option<String>,
    pub workspace: Option<String>,
}

#[derive(Serialize)]
pub struct ConfigResponse {
    pub openai_api_key: String,
    pub openai_model: String,
    pub provider_url: String,
    /// The id new chats start on; the picker selects it.
    pub default_provider_id: String,
    /// The kinds `/api/providers` accepts as `kind`.
    pub provider_kinds: Vec<String>,
    /// Every configured provider, so the settings page can offer a picker.
    pub providers: Vec<ProviderSummary>,
    pub workspace: Option<String>,
}

#[derive(Serialize)]
pub struct ProviderSummary {
    pub id: String,
    pub kind: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl ProviderSummary {
    fn masked(provider: &ProviderConfig, model: &str) -> Self {
        Self {
            id: provider.id.clone(),
            kind: provider.kind.clone(),
            base_url: provider.base_url.clone(),
            // The key is stored in plain text, so a browser page never gets to read it back.
            api_key: mask_key(&provider.api_key),
            model: model.to_string(),
        }
    }
}

impl ConfigResponse {
    fn masked(config: &AppConfig) -> Self {
        Self {
            openai_api_key: mask_key(
                config
                    .provider()
                    .map(|provider| provider.api_key.as_str())
                    .unwrap_or_default(),
            ),
            openai_model: config.model.clone(),
            provider_url: config
                .provider()
                .map(|provider| provider.base_url.clone())
                .unwrap_or_default(),
            default_provider_id: config
                .provider()
                .map(|provider| provider.id.clone())
                .unwrap_or_default(),
            provider_kinds: crate::backend::provider::KINDS
                .iter()
                .map(|kind| (*kind).to_string())
                .collect(),
            providers: config
                .providers
                .iter()
                .map(|provider| ProviderSummary::masked(provider, &config.model))
                .collect(),
            workspace: config.workspace.clone(),
        }
    }
}

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    match chars.len() {
        0 => String::new(),
        len if len <= 8 => "*".repeat(len),
        len => format!(
            "{}…{}",
            chars[..4].iter().collect::<String>(),
            chars[len - 4..].iter().collect::<String>()
        ),
    }
}

pub(super) async fn get_config(State(state): State<AppState>) -> Json<ConfigResponse> {
    Json(ConfigResponse::masked(&*state.config.read().await))
}

pub(super) async fn update_config(
    State(state): State<AppState>,
    Json(req): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;

    // Edit the requested entry in place, or the default one when no id is given.
    let target = match req.provider_id.clone() {
        Some(id) => {
            if config.provider_by_id(&id).is_none() {
                return Err(bad_request(anyhow::anyhow!("no provider with id `{id}`")));
            }
            Some(id)
        }
        None => config.provider().map(|p| p.id.clone()),
    };
    if let Some(provider) = target.and_then(|id| config.provider_by_id_mut(&id)) {
        if let Some(key) = req.openai_api_key.filter(|k| !k.is_empty() && !is_masked(k)) {
            provider.api_key = key;
        }
        if let Some(url) = req.provider_url.filter(|u| !u.is_empty()) {
            provider.base_url = url;
        }
    }
    if let Some(model) = req.openai_model {
        config.model = model;
    }
    if let Some(workspace) = req.workspace {
        let folder = match workspace.trim() {
            "" => None,
            path => Some(Workspace::open(path).map_err(bad_request)?),
        };
        state
            .chat_manager
            .set_default_workspace(folder.as_ref())
            .await;
        config.workspace = folder.map(|w| w.root().to_string_lossy().to_string());
    }

    config.save(state.store.as_ref()).map_err(internal)?;

    Ok(Json(ConfigResponse::masked(&config)))
}

fn internal(error: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn bad_request(error: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, error.to_string())
}

fn not_found(message: String) -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, message)
}

/// A key echoed back from `GET /api/config` is masked; posting it unchanged must
/// not overwrite the stored secret with asterisks.
fn is_masked(key: &str) -> bool {
    key.contains('…') || key.chars().all(|c| c == '*')
}

#[derive(Deserialize)]
pub struct ProviderRequest {
    pub id: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    /// Empty or masked keeps the stored key, so the page can save a URL change alone.
    #[serde(default)]
    pub api_key: Option<String>,
    /// What a provider is created with; a new provider usually implies a model.
    #[serde(default)]
    pub model: Option<String>,
}

impl ProviderRequest {
    /// Merges the request over `existing`, so a partial body is a valid update.
    fn into_config(self, existing: Option<&ProviderConfig>) -> ProviderConfig {
        let fallback = existing.cloned().unwrap_or_default();
        let api_key = self
            .api_key
            .filter(|key| !key.is_empty() && !is_masked(key))
            .unwrap_or(fallback.api_key);
        ProviderConfig {
            // Ids are not editable: stored sessions point at them.
            id: existing.map_or(self.id, |provider| provider.id.clone()),
            kind: self.kind.unwrap_or(fallback.kind),
            base_url: self.base_url.unwrap_or(fallback.base_url),
            api_key,
        }
    }
}

/// Adds a provider. The id and kind are validated here, so a bad entry is a
/// 400 rather than a failure on the first turn.
pub(super) async fn create_provider(
    State(state): State<AppState>,
    Json(req): Json<ProviderRequest>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    // A new provider inherited from `Default` would silently point at OpenAI.
    if req.base_url.as_deref().is_none_or(|url| url.trim().is_empty()) {
        return Err((StatusCode::BAD_REQUEST, "a provider needs a base_url".into()));
    }
    let model = req.model.clone().filter(|model| !model.trim().is_empty());
    let provider = req.into_config(None);

    config.add_provider(provider).map_err(bad_request)?;
    // A model named with a new provider becomes the app's model, so the first
    // chat on it does not go out with a name the provider has never heard of.
    if let Some(model) = model {
        config.model = model;
    }
    config.save(state.store.as_ref()).map_err(internal)?;
    Ok(Json(ConfigResponse::masked(&config)))
}

pub(super) async fn update_provider(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(req): Json<ProviderRequest>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    let existing = config
        .provider_by_id(&id)
        .cloned()
        .ok_or_else(|| not_found(format!("no provider with id `{id}`")))?;
    let model = req.model.clone().filter(|model| !model.trim().is_empty());
    let provider = req.into_config(Some(&existing));
    config.update_provider(provider).map_err(bad_request)?;
    // The form shows one model per provider, so saving it also sets the default.
    if let Some(model) = model {
        config.model = model;
    }
    config.save(state.store.as_ref()).map_err(internal)?;
    Ok(Json(ConfigResponse::masked(&config)))
}

pub(super) async fn delete_provider(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    if config.provider_by_id(&id).is_none() {
        return Err(not_found(format!("no provider with id `{id}`")));
    }
    config.remove_provider(&id).map_err(bad_request)?;
    config.save(state.store.as_ref()).map_err(internal)?;
    Ok(Json(ConfigResponse::masked(&config)))
}

/// Which provider new chats use. Stored by id, so it survives reordering.
pub(super) async fn set_default_provider(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    config.set_default_provider(&id).map_err(|_| {
        not_found(format!("no provider with id `{id}`"))
    })?;
    config.save(state.store.as_ref()).map_err(internal)?;
    // Running chats pick the new default up on their next turn.
    state.chat_manager.rebuild_agents().await;
    Ok(Json(ConfigResponse::masked(&config)))
}

#[derive(Deserialize)]
pub(super) struct WorkspaceQuery {
    path: String,
}

#[derive(Serialize)]
pub(super) struct WorkspaceListing {
    path: String,
    entries: Vec<WorkspaceEntry>,
}

#[derive(Serialize)]
pub(super) struct WorkspaceEntry {
    name: String,
    directory: bool,
}

/// Lists one folder so the page can navigate to a workspace instead of typing a path.
pub(super) async fn list_workspace(
    Query(query): Query<WorkspaceQuery>,
) -> Result<Json<WorkspaceListing>, (StatusCode, String)> {
    let requested = if query.path.trim().is_empty() {
        "~".to_string()
    } else {
        query.path.trim().to_string()
    };
    let path = if requested == "~" {
        std::env::var("HOME").map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
    } else {
        requested
    };
    if !std::path::Path::new(&path).is_dir() {
        return Err((StatusCode::BAD_REQUEST, format!("{path} is not a folder")));
    }

    let mut entries = Vec::new();
    let listing = std::fs::read_dir(&path).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    for entry in listing {
        let entry = entry.map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        entries.push(WorkspaceEntry {
            name,
            directory: entry.file_type().is_ok_and(|kind| kind.is_dir()),
        });
    }
    entries.sort_by(|a, b| b.directory.cmp(&a.directory).then(a.name.cmp(&b.name)));

    Ok(Json(WorkspaceListing {
        path: std::fs::canonicalize(&path)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or(path),
        entries,
    }))
}

#[derive(Serialize)]
pub(super) struct ToolScope {
    name: String,
    description: String,
}

/// What the agents' four tools can reach, for the settings page to describe.
pub(super) async fn get_tools(State(state): State<AppState>) -> Json<Vec<ToolScope>> {
    let folder = state
        .chat_manager
        .default_workspace()
        .await
        .map(|w| w.root().to_string_lossy().to_string());
    let reach = folder.unwrap_or_else(|| "no folder chosen yet".to_string());
    let specs = state
        .chat_manager
        .default_workspace()
        .await
        .map(|workspace| crate::backend::tools::ToolSet::new(&workspace).specs())
        .unwrap_or_default();
    Json(
        specs
            .into_iter()
            .map(|spec| ToolScope {
                name: spec.name.to_string(),
                description: format!("{} Scope: {reach}.", spec.description),
            })
            .collect(),
    )
}

/// The plugins loaded right now, and the tool names they brought with them.
pub(super) async fn get_extensions(
    State(state): State<AppState>,
) -> Json<crate::backend::extensions::PluginList> {
    let extensions = state.chat_manager.extensions().await;
    Json(crate::backend::extensions::PluginList::of(&extensions))
}

/// `/reload`: starts the plugin folders again and rebuilds every idle agent.
/// History is untouched; a chat mid-turn keeps its agent until that turn ends.
pub(super) async fn reload_extensions(
    State(state): State<AppState>,
) -> Json<crate::backend::extensions::PluginList> {
    state.chat_manager.load_extensions().await;
    let extensions = state.chat_manager.extensions().await;
    tracing::info!(plugins = ?extensions.names(), "Extensions reloaded");
    Json(crate::backend::extensions::PluginList::of(&extensions))
}

pub(super) async fn get_agent_settings(State(state): State<AppState>) -> Json<AgentSettings> {
    Json(state.config.read().await.main_agent.clone())
}

pub(super) async fn update_agent_settings(
    State(state): State<AppState>,
    Json(req): Json<AgentSettings>,
) -> Result<Json<AgentSettings>, (StatusCode, String)> {
    validate_agent_settings(&req).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let saved = {
        let mut config = state.config.write().await;
        let mut updated = config.clone();
        updated.main_agent = req.clone();
        updated.save(state.store.as_ref()).map_err(internal)?;
        *config = updated;
        config.main_agent.clone()
    };
    // Running chats pick the new agent up on their next turn.
    let provider = state
        .config
        .read()
        .await
        .provider()
        .cloned()
        .unwrap_or_default();
    state
        .chat_manager
        .apply_agent_settings(&provider, &saved)
        .await;

    Ok(Json(saved))
}

#[derive(Deserialize, Default)]
pub(super) struct ModelQuery {
    api_key: Option<String>,
    provider_url: Option<String>,
    provider_id: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ModelEntry {
    model: String,
    provider_id: String,
}

#[derive(Serialize)]
pub(super) struct ModelListResponse {
    /// Every model from every provider, tagged with the endpoint that serves it.
    models: Vec<String>,
    entries: Vec<ModelEntry>,
    error: Option<String>,
}

/// Models to try, paired with the provider that answers for them.
fn model_targets(
    config: &crate::backend::config::AppConfig,
    query: &ModelQuery,
) -> Vec<crate::backend::provider::ProviderConfig> {
    // An unsaved key or URL from the settings form only makes sense against the
    // provider it was typed for, so it never widens to the aggregate list.
    if !query.api_key.as_deref().unwrap_or("").is_empty()
        || !query.provider_url.as_deref().unwrap_or("").is_empty()
    {
        let mut provider = config
            .provider_or_first(query.provider_id.as_deref())
            .cloned()
            .unwrap_or_default();
        if let Some(key) = query.api_key.clone().filter(|k| !k.is_empty()) {
            provider.api_key = key;
        }
        if let Some(url) = query.provider_url.clone().filter(|u| !u.is_empty()) {
            provider.base_url = url;
        }
        return vec![provider];
    }
    match query.provider_id.as_deref() {
        Some(id) => config
            .provider_by_id(id)
            .cloned()
            .or_else(|| config.provider().cloned())
            .into_iter()
            .collect(),
        None => config.providers.clone(),
    }
}

pub(super) async fn list_models_saved(
    State(state): State<AppState>,
    Query(query): Query<ModelQuery>,
) -> Json<ModelListResponse> {
    list_models(State(state), Json(query)).await
}

/// One merged list across every provider; a provider that fails is skipped so
/// one bad key cannot blank the whole picker.
pub(super) async fn list_models(
    State(state): State<AppState>,
    Json(req): Json<ModelQuery>,
) -> Json<ModelListResponse> {
    let targets = {
        let config = state.config.read().await;
        model_targets(&config, &req)
    };

    let mut entries = Vec::new();
    let mut errors = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for target in targets {
        if target.api_key.is_empty() && target.kind != crate::backend::provider::OLLAMA {
            errors.push(format!("{}: API key not configured", target.id));
            continue;
        }
        let config = OpenAIConfig::new(target.api_key.clone()).with_base_url(target.base_url.clone());
        match config.client().list_models().await {
            Ok(list) => {
                for model in list.data {
                    // The first provider to offer a name keeps it.
                    if seen.insert(model.id.clone()) {
                        entries.push(ModelEntry {
                            model: model.id,
                            provider_id: target.id.clone(),
                        });
                    }
                }
            }
            Err(e) => errors.push(format!("{}: {e}", target.id)),
        }
    }

    let error = (entries.is_empty() && !errors.is_empty()).then(|| errors.join("; "));
    let models = entries.iter().map(|e| e.model.clone()).collect();
    Json(ModelListResponse {
        models,
        entries,
        error,
    })
}

pub(super) async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, (StatusCode, String)> {
    let session_id = new_session(&state, req.api_key, req.model, req.provider_id).await?;
    Ok(Json(CreateSessionResponse { session_id }))
}

async fn new_session(
    state: &AppState,
    requested_key: Option<String>,
    requested_model: Option<String>,
    requested_provider: Option<String>,
) -> Result<String, (StatusCode, String)> {
    let saved = state.config.read().await.clone();
    let mut provider = saved
        .provider_or_first(requested_provider.as_deref())
        .cloned()
        .unwrap_or_default();
    // A key sent by the form is a one-off override; it is not written to the settings.
    if let Some(key) = requested_key.filter(|k| !k.is_empty()) {
        provider.api_key = key;
    }
    let model = requested_model.unwrap_or(saved.model);
    let settings = saved.main_agent.clone();

    let session_id = state
        .chat_manager
        .create_session(&provider, &model, &settings)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(session_id)
}

#[derive(Deserialize)]
pub(super) struct CreateSessionRequest {
    api_key: Option<String>,
    model: Option<String>,
    provider_id: Option<String>,
}

#[derive(Serialize)]
pub(super) struct CreateSessionResponse {
    session_id: String,
}

// Infallible on purpose: axum only counts a no-arg future as a valid handler
// (see axum Handler impls), so a fallible version here rejects the whole router.
pub(super) async fn list_sessions(
    State(state): State<AppState>,
) -> impl axum::response::IntoResponse {
    // An error here means an unreadable sessions directory; an empty list keeps the endpoint infallible.
    Json(state.chat_manager.list_sessions().await.unwrap_or_default())
}

#[derive(Deserialize)]
pub(super) struct UpdateSessionRequest {
    title: Option<String>,
    // An empty string clears the workspace.
    workspace: Option<String>,
    // An empty string switches the chat back to the main agent.
}

pub(super) async fn update_session(
    State(state): State<AppState>,
    UrlPath(session_id): UrlPath<String>,
    Json(req): Json<UpdateSessionRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let not_found = |e: anyhow::Error| {
        let missing = e.to_string().contains("Session not found");
        (
            if missing {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            },
            e.to_string(),
        )
    };

    if let Some(title) = &req.title {
        state
            .chat_manager
            .rename_session(&session_id, title)
            .await
            .map_err(not_found)?;
    }

    if let Some(workspace) = &req.workspace {
        let folder = match workspace.trim() {
            "" => None,
            path => Some(Workspace::open(path).map_err(bad_request)?),
        };
        // The folder is shared by every chat, so it is remembered in the settings.
        state
            .chat_manager
            .set_default_workspace(folder.as_ref())
            .await;
        let mut config = state.config.write().await;
        config.workspace = folder.map(|w| w.root().to_string_lossy().to_string());
        config.save(state.store.as_ref()).map_err(internal)?;
    }

    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn delete_session(
    State(state): State<AppState>,
    UrlPath(session_id): UrlPath<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    state
        .chat_manager
        .delete_session(&session_id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn get_messages(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> Result<Json<Vec<ChatMessage>>, (StatusCode, String)> {
    let session_id = query
        .session_id
        .ok_or((StatusCode::BAD_REQUEST, "session_id required".to_string()))?;
    let messages = state
        .chat_manager
        .get_messages(&session_id)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(messages))
}

pub(super) async fn chat_handler(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ChatResponse>, (StatusCode, String)> {
    let requested_model = req.model.clone();
    let session_id = match req.session_id.filter(|id| !id.is_empty()) {
        Some(id) => id,
        None => {
            new_session(
                &state,
                req.api_key,
                requested_model.clone(),
                req.provider_id.clone(),
            )
            .await?
        }
    };

    let (provider, settings) = {
        let config = state.config.read().await;
        (
            config
                .provider_or_first(req.provider_id.as_deref())
                .cloned()
                .unwrap_or_default(),
            config.main_agent.clone(),
        )
    };
    let response = state
        .chat_manager
        .send_message(
            &session_id,
            &req.message,
            requested_model.as_deref(),
            &provider,
            &settings,
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let messages = state
        .chat_manager
        .get_messages(&session_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(ChatResponse {
        session_id,
        response,
        messages,
    }))
}

#[derive(Deserialize)]
pub(super) struct ChatStreamQuery {
    session_id: Option<String>,
    message: String,
    model: Option<String>,
    provider_id: Option<String>,
}

/// A request that abandons its response as soon as the reply has started.
#[derive(Deserialize)]
pub(super) struct ChatCancelQuery {
    session_id: String,
}

pub(super) async fn chat_cancel_handler(
    State(state): State<AppState>,
    Query(query): Query<ChatCancelQuery>,
) -> StatusCode {
    match state.chat_manager.cancel_reply(&query.session_id).await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(error) => {
            tracing::warn!(%error, "chat cancel failed");
            StatusCode::NOT_FOUND
        }
    }
}

/// The same turn as `chat_handler`, sent as SSE: `delta` events carry text as it
/// arrives, then `done` or `error`.
pub(super) async fn chat_stream_handler(
    State(state): State<AppState>,
    Query(query): Query<ChatStreamQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, String)> {
    let session_id = match query.session_id.filter(|id| !id.is_empty()) {
        Some(id) => id,
        None => {
            new_session(
                &state,
                None,
                query.model.clone(),
                query.provider_id.clone(),
            )
            .await?
        }
    };

    let (provider, settings) = {
        let config = state.config.read().await;
        (
            config
                .provider_or_first(query.provider_id.as_deref())
                .cloned()
                .unwrap_or_default(),
            config.main_agent.clone(),
        )
    };
    // Deltas are produced by a task, so the response starts before the model answers.
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task_session_id = session_id.clone();
    tokio::spawn(async move {
        let result = state
            .chat_manager
            .send_message_stream(
                &task_session_id,
                &query.message,
                query.model.as_deref(),
                &provider,
                &settings,
            )
            .await;
        let mut deltas = match result {
            Ok(deltas) => deltas,
            Err(error) => {
                tracing::warn!(%error, "chat stream failed to start");
                let _ = sender.send(Err(error.to_string()));
                return;
            }
        };
        // Keeps running when the client disconnects, so the turn is still saved.
        while let Some(delta) = deltas.next().await {
            let _ = sender.send(delta);
        }
    });

    let events = stream! {
        yield Ok(Event::default().event("session").data(session_id));
        let mut receiver = receiver;
        while let Some(delta) = receiver.recv().await {
            // One event per line: axum allows a single data field per event.
            let batch: Vec<Event> = match delta {
                Ok(text) => match text.strip_prefix(crate::backend::chat::TOOL_DELTA) {
                    // A tool call rides the same stream, marked so the page can style it.
                    Some(call) => vec![Event::default().event("tool").data(call)],
                    None => text
                        .split_inclusive('\n')
                        .map(|line| {
                            Event::default()
                                .event("delta")
                                .data(line.trim_end_matches('\n'))
                        })
                        .collect(),
                },
                Err(error) => vec![Event::default().event("error").data(error)],
            };
            for event in batch {
                yield Ok(event);
            }
        }
        yield Ok(Event::default().event("done").data(""));
    };
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("")))
}

// TODO: Resume handler for page refresh / reconnect - requires ChatManager::subscribe_run
// and associated types (ChatResumeQuery, StreamEvent, sse_text). Currently dead code.
// pub(super) async fn chat_resume_handler(...) { ... }
