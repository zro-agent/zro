use super::AppState;
use crate::backend::workspace::Workspace;
use crate::backend::{
    agent::{AgentProfile, AgentSettings, validate_agent_profiles, validate_agent_settings},
    chat::ChatMessage,
};
use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::StatusCode,
};
use rig_core::providers::openai::OpenAIConfig;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct ChatRequest {
    pub session_id: Option<String>,
    pub message: String,
    pub api_key: Option<String>,
    pub model: Option<String>,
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
}

#[derive(Serialize)]
pub struct ConfigResponse {
    pub openai_api_key: String,
    pub openai_model: String,
    pub provider_url: String,
}

pub(super) async fn get_config(State(state): State<AppState>) -> Json<ConfigResponse> {
    let config = state.config.read().await;
    Json(ConfigResponse {
        openai_api_key: config.openai_api_key.clone(),
        openai_model: config.openai_model.clone(),
        provider_url: config.provider_url.clone(),
    })
}

pub(super) async fn update_config(
    State(state): State<AppState>,
    Json(req): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;

    if let Some(key) = req.openai_api_key.filter(|k| !k.is_empty()) {
        config.openai_api_key = key;
    }
    if let Some(model) = req.openai_model {
        config.openai_model = model;
    }
    if let Some(url) = req.provider_url {
        config.provider_url = url;
    }

    config
        .save()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(ConfigResponse {
        openai_api_key: config.openai_api_key.clone(),
        openai_model: config.openai_model.clone(),
        provider_url: config.provider_url.clone(),
    }))
}

#[derive(Deserialize)]
pub(super) struct AgentProfilesUpdateRequest {
    agents: Vec<AgentProfile>,
}

pub(super) async fn get_agents(State(state): State<AppState>) -> Json<Vec<AgentProfile>> {
    Json(state.config.read().await.agents.clone())
}

pub(super) async fn update_agents(
    State(state): State<AppState>,
    Json(req): Json<AgentProfilesUpdateRequest>,
) -> Result<Json<Vec<AgentProfile>>, (StatusCode, String)> {
    validate_agent_profiles(&req.agents).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut config = state.config.write().await;
    let mut updated = config.clone();
    updated.agents = req.agents;
    updated
        .save()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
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
        updated
            .save()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        *config = updated;
        config.main_agent.clone()
    };
    // Running chats pick the new agent up on their next turn.
    let provider = OpenAIConfig::new(state.config.read().await.openai_api_key.clone());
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
    let saved = state.config.read().await.clone();
    let api_key = req
        .api_key
        .filter(|k| !k.is_empty())
        .unwrap_or(saved.openai_api_key);
    let provider_url = req
        .provider_url
        .filter(|u| !u.is_empty())
        .unwrap_or(saved.provider_url);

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
    let saved = state.config.read().await.clone();
    let api_key = req.api_key.unwrap_or(saved.openai_api_key);
    let model = req.model.unwrap_or(saved.openai_model);
    let provider_url = saved.provider_url;
    let settings = saved.main_agent.clone();
    // An invalid remembered folder starts the chat without a workspace instead of failing creation.
    let workspace = saved
        .workspace
        .as_deref()
        .and_then(|path| Workspace::open(path).ok());

    let session_id = state
        .chat_manager
        .create_session(
            &api_key,
            &model,
            &provider_url,
            &settings,
            workspace.as_ref(),
        )
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(CreateSessionResponse { session_id }))
}

#[derive(Deserialize)]
pub(super) struct CreateSessionRequest {
    api_key: Option<String>,
    model: Option<String>,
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
        state
            .chat_manager
            .set_workspace(&session_id, Some(workspace.as_str()))
            .await
            .map_err(not_found)?;
        let mut config = state.config.write().await;
        config.workspace = req
            .workspace
            .as_ref()
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty());
        if let Err(error) = config.save() {
            tracing::warn!(%error, "could not remember the workspace");
        }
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
            let saved = state.config.read().await.clone();
            let api_key = req.api_key.unwrap_or(saved.openai_api_key);
            let model = req.model.unwrap_or(saved.openai_model);
            let provider_url = saved.provider_url;
            let settings = saved.main_agent.clone();
            let workspace = saved
                .workspace
                .as_deref()
                .and_then(|path| Workspace::open(path).ok());
            state
                .chat_manager
                .create_session(
                    &api_key,
                    &model,
                    &provider_url,
                    &settings,
                    workspace.as_ref(),
                )
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        }
    };

    let (api_key, provider_url, settings) = {
        let config = state.config.read().await;
        (
            config.openai_api_key.clone(),
            config.provider_url.clone(),
            config.main_agent.clone(),
        )
    };
    let provider = OpenAIConfig::new(api_key).with_base_url(provider_url);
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
