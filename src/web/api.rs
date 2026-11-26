use super::AppState;
use crate::backend::config::AppConfig;
use crate::backend::workspace::Workspace;
use crate::backend::{
    agent::{AgentProfile, AgentSettings, validate_agent_profiles, validate_agent_settings},
    chat::ChatMessage,
};
use async_stream::stream;
use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::StatusCode,
    response::sse::{Event, Sse},
};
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
    pub agent_id: Option<String>,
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
    pub workspace: Option<String>,
}

#[derive(Serialize)]
pub struct ConfigResponse {
    pub openai_api_key: String,
    pub openai_model: String,
    pub provider_url: String,
    pub workspace: Option<String>,
}

impl ConfigResponse {
    fn masked(config: &AppConfig) -> Self {
        Self {
            // The key is stored in plain text, so a browser page never gets to read it back.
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

    if let Some(provider) = config.provider_mut() {
        if let Some(key) = req.openai_api_key.filter(|k| !k.is_empty()) {
            provider.api_key = key;
        }
        if let Some(url) = req.provider_url {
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

#[derive(Deserialize)]
pub(super) struct AgentProfilesUpdateRequest {
    agents: Vec<AgentProfile>,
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

/// Every agent a chat may run: the ones configured in the app, plus those a folder
/// under `extensions/` adds. Extension agents are read-only in the settings UI.
fn all_agents(config: &AppConfig) -> Vec<AgentProfile> {
    let mut agents = config.agents.clone();
    agents.extend(crate::backend::extension::load_agents(
        &crate::backend::config::AppConfig::data_dir().join("extensions"),
    ));
    agents
}

pub(super) async fn get_agents(State(state): State<AppState>) -> Json<Vec<AgentProfile>> {
    let config = state.config.read().await;
    Json(all_agents(&config))
}

pub(super) async fn update_agents(
    State(state): State<AppState>,
    Json(req): Json<AgentProfilesUpdateRequest>,
) -> Result<Json<Vec<AgentProfile>>, (StatusCode, String)> {
    validate_agent_profiles(&req.agents).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut config = state.config.write().await;
    let mut updated = config.clone();
    updated.agents = req.agents;
    updated.save(state.store.as_ref()).map_err(internal)?;
    *config = updated;

    Ok(Json(config.agents.clone()))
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

#[derive(Deserialize)]
pub(super) struct ModelQuery {
    api_key: Option<String>,
    provider_url: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ModelListResponse {
    models: Vec<String>,
    error: Option<String>,
}

pub(super) async fn list_models_saved(State(state): State<AppState>) -> Json<ModelListResponse> {
    list_models(
        State(state),
        Json(ModelQuery {
            api_key: None,
            provider_url: None,
        }),
    )
    .await
}

pub(super) async fn list_models(
    State(state): State<AppState>,
    Json(req): Json<ModelQuery>,
) -> Json<ModelListResponse> {
    // Unsaved values from the settings form win over the stored config.
    let mut provider = state
        .config
        .read()
        .await
        .provider()
        .cloned()
        .unwrap_or_default();
    if let Some(key) = req.api_key.filter(|k| !k.is_empty()) {
        provider.api_key = key;
    }
    if let Some(url) = req.provider_url.filter(|u| !u.is_empty()) {
        provider.base_url = url;
    }
    let api_key = provider.api_key;
    let provider_url = provider.base_url;

    if api_key.is_empty() {
        return Json(ModelListResponse {
            models: vec![],
            error: Some("API key not configured".to_string()),
        });
    }

    let config = OpenAIConfig::new(api_key).with_base_url(provider_url);
    let provider = config.client();

    match provider.list_models().await {
        Ok(model_list) => {
            let models: Vec<String> = model_list.data.iter().map(|m| m.id.clone()).collect();
            Json(ModelListResponse {
                models,
                error: None,
            })
        }
        Err(e) => Json(ModelListResponse {
            models: vec![],
            error: Some(e.to_string()),
        }),
    }
}

pub(super) async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, (StatusCode, String)> {
    let session_id = new_session(&state, req.api_key, req.model, req.agent_id).await?;
    Ok(Json(CreateSessionResponse { session_id }))
}

async fn new_session(
    state: &AppState,
    requested_key: Option<String>,
    requested_model: Option<String>,
    requested_agent: Option<String>,
) -> Result<String, (StatusCode, String)> {
    let saved = state.config.read().await.clone();
    let mut provider = saved.provider().cloned().unwrap_or_default();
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

    if let Some(agent_id) = requested_agent.filter(|id| !id.is_empty()) {
        state
            .chat_manager
            .set_agent(&session_id, &agent_id)
            .await
            .map_err(bad_request)?;
    }

    Ok(session_id)
}

#[derive(Deserialize)]
pub(super) struct CreateSessionRequest {
    api_key: Option<String>,
    model: Option<String>,
    /// Which agent answers in the new chat; empty means the main agent.
    agent_id: Option<String>,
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
    agent_id: Option<String>,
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

    if let Some(agent_id) = &req.agent_id {
        state
            .chat_manager
            .set_agent(&session_id, agent_id)
            .await
            .map_err(bad_request)?;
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
                req.agent_id.clone(),
            )
            .await?
        }
    };

    let (provider, settings, profiles) = {
        let config = state.config.read().await;
        (
            config.provider().cloned().unwrap_or_default(),
            config.main_agent.clone(),
            all_agents(&config),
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
            &profiles,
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
    agent_id: Option<String>,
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
        None => new_session(&state, None, query.model.clone(), query.agent_id.clone()).await?,
    };

    let (provider, settings, profiles) = {
        let config = state.config.read().await;
        (
            config.provider().cloned().unwrap_or_default(),
            config.main_agent.clone(),
            all_agents(&config),
        )
    };
    // Deltas are produced by a task, so the response starts before the model answers.
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task_session_id = session_id.clone();
    tokio::spawn(async move {
        let result = state
            .chat_manager
            .send_message_stream_for(
                &task_session_id,
                &query.message,
                query.model.as_deref(),
                &provider,
                &settings,
                &profiles,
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
                Ok(text) => text
                    .split_inclusive('\n')
                    .map(|line| {
                        Event::default()
                            .event("delta")
                            .data(line.trim_end_matches('\n'))
                    })
                    .collect(),
                Err(error) => vec![Event::default().event("error").data(error)],
            };
            for event in batch {
                yield Ok(event);
            }
        }
        yield Ok(Event::default().event("done").data(""));
    };
    Ok(Sse::new(events))
}
