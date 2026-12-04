use super::AppState;
use crate::backend::auth::{self, LOGINS, LoginStatus};
use crate::backend::config::AppConfig;
use crate::backend::lua;
use crate::backend::modules::SlashCommand;
use crate::backend::provider::{self, Auth};
use crate::backend::workspace::Workspace;
use crate::backend::{
    agent::{AgentSettings, ToolFilter, validate_agent_settings},
    chat::{ContextUsage, SessionFilter, SessionOptions},
    modules::{TOOL_SEARCH, TOOL_SEARCH_ABOUT, USE_TOOL, USE_TOOL_ABOUT},
    store::ChatMessage,
    turn::Busy,
};
use axum::{
    Json,
    extract::{Path as UrlPath, Query, State},
    http::StatusCode,
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use futures::StreamExt;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct SessionQuery {
    pub session_id: Option<String>,
}

#[derive(Deserialize)]
pub struct ConfigUpdateRequest {
    pub model: Option<String>,
}

/// The settings that are not about providers or folders.
#[derive(Serialize)]
pub struct ConfigResponse {
    /// The model new chats start with.
    pub model: String,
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
    Json(ConfigResponse {
        model: state.config.read().await.model.clone(),
    })
}

pub(super) async fn update_config(
    State(state): State<AppState>,
    Json(req): Json<ConfigUpdateRequest>,
) -> Result<Json<ConfigResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    if let Some(model) = req.model {
        config.model = model;
    }
    config.save(state.store.as_ref()).map_err(internal)?;
    Ok(Json(ConfigResponse {
        model: config.model.clone(),
    }))
}

fn internal(error: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn bad_request(error: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, error.to_string())
}

fn not_found(error: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, error.to_string())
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
        std::env::var("HOME").map_err(bad_request)?
    } else {
        requested
    };
    if !std::path::Path::new(&path).is_dir() {
        return Err((StatusCode::BAD_REQUEST, format!("{path} is not a folder")));
    }

    let mut entries = Vec::new();
    let listing = std::fs::read_dir(&path).map_err(bad_request)?;
    for entry in listing {
        let entry = entry.map_err(bad_request)?;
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
    /// "built-in", or the name of the module that declared it.
    source: String,
    /// The model finds it with `tool_search` instead of seeing it up front.
    deferred: bool,
}

/// Every tool agents can use: the two that find deferred tools, then each module's.
pub(super) async fn get_tools(State(state): State<AppState>) -> Json<Vec<ToolScope>> {
    let module_tools = state.chat_manager.modules().await.declared();
    // These two stand in for deferred tools and only reach the model while a module has some.
    let search = [(TOOL_SEARCH, TOOL_SEARCH_ABOUT), (USE_TOOL, USE_TOOL_ABOUT)].map(|(name, about)| ToolScope {
        name: name.to_string(),
        description: about.to_string(),
        source: "built-in".to_string(),
        deferred: false,
    });
    let from_modules = module_tools.iter().map(|(module, tool)| ToolScope {
        name: tool.name.clone(),
        description: tool.description.clone(),
        source: module.clone(),
        deferred: tool.deferred,
    });
    Json(search.into_iter().chain(from_modules).collect())
}

/// The modules loaded right now, with their tools and pages.
pub(super) async fn get_modules(
    State(state): State<AppState>,
) -> Json<crate::backend::modules::ModuleList> {
    let modules = state.chat_manager.modules().await;
    Json(crate::backend::modules::ModuleList::of(&modules))
}

/// `/reload`: starts the module folders again and rebuilds every idle agent.
/// History is untouched; a chat mid-turn keeps its agent until that turn ends.
pub(super) async fn reload_modules(
    State(state): State<AppState>,
) -> Json<crate::backend::modules::ModuleList> {
    state.chat_manager.load_modules().await;
    let modules = state.chat_manager.modules().await;
    tracing::info!(modules = ?modules.names(), "Modules reloaded");
    Json(crate::backend::modules::ModuleList::of(&modules))
}

/// What the settings page resets to; the defaults live in Rust only.
pub(super) async fn get_default_agent_settings() -> Json<AgentSettings> {
    Json(AgentSettings::default())
}

pub(super) async fn get_agent_settings(State(state): State<AppState>) -> Json<AgentSettings> {
    Json(state.config.read().await.main_agent.clone())
}

pub(super) async fn update_agent_settings(
    State(state): State<AppState>,
    Json(req): Json<AgentSettings>,
) -> Result<Json<AgentSettings>, (StatusCode, String)> {
    validate_agent_settings(&req).map_err(bad_request)?;

    let saved = {
        let mut config = state.config.write().await;
        let mut updated = config.clone();
        updated.main_agent = req.clone();
        updated.save(state.store.as_ref()).map_err(internal)?;
        *config = updated;
        config.main_agent.clone()
    };
    // Running chats pick the new agent up on their next turn.
    state.chat_manager.apply_agent_settings(&saved).await;

    Ok(Json(saved))
}

#[derive(Deserialize)]
pub(super) struct ModelQuery {
    /// Provider to ask; the default when omitted.
    provider: Option<String>,
    /// For a provider that is not saved yet: the kind to ask, instead of the default provider.
    kind: Option<String>,
    /// Unsaved values from the settings form win over the saved provider.
    api_key: Option<String>,
    provider_url: Option<String>,
}

#[derive(Serialize)]
pub(super) struct ModelListResponse {
    models: Vec<String>,
    error: Option<String>,
}

pub(super) async fn list_models_saved(
    State(state): State<AppState>,
    Query(query): Query<ProviderParam>,
) -> Json<ModelListResponse> {
    fetch_models(&state, query.provider.as_deref(), None, None, None).await
}

#[derive(Deserialize)]
pub(super) struct ProviderParam {
    provider: Option<String>,
}

pub(super) async fn list_models(
    State(state): State<AppState>,
    Json(req): Json<ModelQuery>,
) -> Json<ModelListResponse> {
    fetch_models(&state, req.provider.as_deref(), req.kind, req.api_key, req.provider_url).await
}

async fn fetch_models(
    state: &AppState,
    provider_id: Option<&str>,
    kind: Option<String>,
    api_key: Option<String>,
    provider_url: Option<String>,
) -> Json<ModelListResponse> {
    let failed = |error: String| {
        Json(ModelListResponse {
            models: vec![],
            error: Some(error),
        })
    };
    let mut provider = match (provider_id, kind) {
        // A provider being added: nothing is saved, so ask the kind with the form's values.
        (None, Some(kind)) => provider::ProviderConfig { id: "new".into(), kind, base_url: String::new(), ..Default::default() },
        _ => match state.config.read().await.provider_named(provider_id) {
            Ok(provider) => provider.clone(),
            Err(error) => return failed(error.to_string()),
        },
    };
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        provider.api_key = key;
    }
    if let Some(url) = provider_url.filter(|url| !url.is_empty()) {
        provider.base_url = url;
    }
    match provider.list_models().await {
        Ok(models) => Json(ModelListResponse { models, error: None }),
        Err(error) => failed(error.to_string()),
    }
}

pub(super) async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, (StatusCode, String)> {
    let options = SessionOptions {
        instructions: req.instructions,
        tools: req.tools,
        hidden: req.hidden.unwrap_or(false),
        parent: req.parent,
    };
    if options.instructions.as_deref().is_some_and(|text| text.trim().is_empty() || text.chars().count() > 20_000) {
        return Err(bad_request(anyhow::anyhow!("instructions must be 1 to 20,000 characters")));
    }
    let session_id = new_session(&state, req.model, req.provider.as_deref(), options).await?;
    Ok(Json(CreateSessionResponse { session_id }))
}

async fn new_session(
    state: &AppState,
    requested_model: Option<String>,
    provider_id: Option<&str>,
    options: SessionOptions,
) -> Result<String, (StatusCode, String)> {
    let saved = state.config.read().await.clone();
    let provider = saved.provider_named(provider_id).map_err(bad_request)?;
    let model = requested_model.unwrap_or_else(|| saved.model.clone());
    state
        .chat_manager
        .create_session_with(provider, &model, &saved.main_agent, options)
        .await
        .map_err(|error| {
            // The only refusal a caller can cause is naming a parent that is not there.
            if error.to_string().contains("parent") { bad_request(error) } else { internal(error) }
        })
}

#[derive(Deserialize)]
pub(super) struct CreateSessionRequest {
    model: Option<String>,
    provider: Option<String>,
    /// Instructions for this chat only, replacing the agent's.
    instructions: Option<String>,
    /// `{"allow": [names]}` or `{"deny": [names]}`: the tools this chat may use.
    tools: Option<ToolFilter>,
    /// Keep the chat out of the normal list (for chats a module makes).
    hidden: Option<bool>,
    /// The chat that starts this one; it must exist.
    parent: Option<String>,
}

#[derive(Serialize)]
pub(super) struct CreateSessionResponse {
    session_id: String,
}

// Infallible on purpose: axum only counts a no-arg future as a valid handler
// (see axum Handler impls), so a fallible version here rejects the whole router.
pub(super) async fn list_sessions(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> impl axum::response::IntoResponse {
    let filter = SessionFilter {
        all: query.all.is_some_and(|value| value == "1" || value == "true"),
        parent: query.parent.filter(|parent| !parent.is_empty()),
    };
    // An error here means an unreadable sessions directory; an empty list keeps the endpoint infallible.
    Json(state.chat_manager.list_sessions_matching(&filter).await.unwrap_or_default())
}

#[derive(Deserialize)]
pub(super) struct ListQuery {
    /// `1` includes hidden chats.
    all: Option<String>,
    /// Only the chats started by this one (hidden or not).
    parent: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct UpdateSessionRequest {
    title: Option<String>,
    /// This chat's folder; an empty string means none.
    workspace: Option<String>,
}

pub(super) async fn update_session(
    State(state): State<AppState>,
    UrlPath(session_id): UrlPath<String>,
    Json(req): Json<UpdateSessionRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let by_cause = |e: anyhow::Error| {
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
            .map_err(by_cause)?;
    }

    if let Some(workspace) = &req.workspace {
        let folder = match workspace.trim() {
            "" => None,
            path => Some(Workspace::open(path).map_err(bad_request)?),
        };
        state
            .chat_manager
            .set_workspace(&session_id, folder.clone())
            .await
            .map_err(by_cause)?;
        // A folder picked for a chat is remembered, so it can be picked again.
        if let Some(folder) = folder {
            let mut config = state.config.write().await;
            config.add_workspace(folder.root().to_string_lossy().to_string());
            config.save(state.store.as_ref()).map_err(internal)?;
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
        .map_err(not_found)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct MessagesResponse {
    messages: Vec<ChatMessage>,
    /// A turn is still being written; follow it to see the rest.
    running: bool,
    context: ContextUsage,
}

pub(super) async fn get_messages(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> Result<Json<MessagesResponse>, (StatusCode, String)> {
    let session_id = query
        .session_id
        .ok_or((StatusCode::BAD_REQUEST, "session_id required".to_string()))?;
    let (messages, running, context) = state
        .chat_manager
        .get_messages(&session_id)
        .await
        .map_err(not_found)?;
    Ok(Json(MessagesResponse { messages, running, context }))
}

/// The `/` commands the modules offer this chat.
pub(super) async fn get_commands(
    State(state): State<AppState>,
    UrlPath(session_id): UrlPath<String>,
) -> Result<Json<Vec<SlashCommand>>, (StatusCode, String)> {
    state.chat_manager.commands(&session_id).await.map(Json).map_err(not_found)
}

/// Replaces the chat's transcript with a summary the model writes.
pub(super) async fn compact_session(
    State(state): State<AppState>,
    UrlPath(session_id): UrlPath<String>,
) -> Result<Json<ContextUsage>, (StatusCode, String)> {
    state.chat_manager.compact(&session_id).await.map(Json).map_err(bad_request)
}

#[derive(Deserialize)]
pub(super) struct ChatRequest {
    session_id: Option<String>,
    message: String,
    model: Option<String>,
    /// Provider id; the chat's own (or the default) when omitted.
    provider: Option<String>,
}

/// Starts a turn and answers at once. The reply is read from `chat_stream_handler`,
/// by this client or any other, and the turn finishes either way.
pub(super) async fn chat_handler(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<(StatusCode, Json<CreateSessionResponse>), (StatusCode, String)> {
    if req.message.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "message is required".to_string()));
    }
    let session_id = match req.session_id.filter(|id| !id.is_empty()) {
        Some(id) => id,
        None => new_session(&state, req.model.clone(), req.provider.as_deref(), SessionOptions::default()).await?,
    };
    let (providers, settings) = {
        let config = state.config.read().await;
        (config.providers.clone(), config.main_agent.clone())
    };
    state
        .chat_manager
        .start_turn(&session_id, &req.message, req.model.as_deref(), req.provider.as_deref(), &providers, &settings)
        .await
        .map_err(|error| {
            let status = if error.downcast_ref::<Busy>().is_some() {
                StatusCode::CONFLICT
            } else if error.to_string().contains("Session not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, error.to_string())
        })?;
    Ok((StatusCode::ACCEPTED, Json(CreateSessionResponse { session_id })))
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

#[derive(Deserialize)]
pub(super) struct FollowQuery {
    session_id: String,
    /// Events already seen, so a reconnect resumes instead of starting over.
    #[serde(default)]
    from: usize,
}

/// Follows the running turn of a chat as SSE: `user`, `tool` and `delta` events, then
/// `error` if it failed and `done`. Every `data` field is JSON. Joining late replays the
/// turn from the start; closing this connection does not stop the turn. No turn: 204.
pub(super) async fn chat_stream_handler(
    State(state): State<AppState>,
    Query(query): Query<FollowQuery>,
) -> Response {
    let Some(turn) = state.chat_manager.turn(&query.session_id).await else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let events = turn.follow(query.from).map(|(kind, data)| {
        Ok::<_, std::convert::Infallible>(Event::default().event(kind).data(data.to_string()))
    });
    // Keep-alive comments stop proxies from closing the stream while a tool runs quietly.
    Sse::new(events).keep_alive(KeepAlive::default()).into_response()
}

#[derive(Serialize)]
pub(super) struct WorkspacesResponse {
    workspaces: Vec<String>,
    /// Where new chats start.
    default: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct WorkspaceBody {
    path: String,
}

fn workspaces_of(config: &AppConfig) -> Json<WorkspacesResponse> {
    Json(WorkspacesResponse {
        workspaces: config.workspaces.clone(),
        default: config.workspace.clone(),
    })
}

/// Saves the list and points new chats at the default, so every change goes one way.
async fn commit_workspaces(
    state: &AppState,
    config: &AppConfig,
) -> Result<Json<WorkspacesResponse>, (StatusCode, String)> {
    config.save(state.store.as_ref()).map_err(internal)?;
    let default = config.workspace.as_deref().and_then(|path| Workspace::open(path).ok());
    state.chat_manager.set_default_workspace(default.as_ref()).await;
    Ok(workspaces_of(config))
}

fn open_folder(path: &str) -> Result<String, (StatusCode, String)> {
    let folder = Workspace::open(path.trim()).map_err(bad_request)?;
    Ok(folder.root().to_string_lossy().to_string())
}

pub(super) async fn get_workspaces(State(state): State<AppState>) -> Json<WorkspacesResponse> {
    workspaces_of(&*state.config.read().await)
}

pub(super) async fn add_workspace(
    State(state): State<AppState>,
    Json(body): Json<WorkspaceBody>,
) -> Result<Json<WorkspacesResponse>, (StatusCode, String)> {
    let path = open_folder(&body.path)?;
    let mut config = state.config.write().await;
    config.add_workspace(path);
    commit_workspaces(&state, &config).await
}

pub(super) async fn remove_workspace(
    State(state): State<AppState>,
    Query(query): Query<WorkspaceQuery>,
) -> Result<Json<WorkspacesResponse>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    config.remove_workspace(&query.path);
    commit_workspaces(&state, &config).await
}

pub(super) async fn set_default_workspace(
    State(state): State<AppState>,
    Json(body): Json<WorkspaceBody>,
) -> Result<Json<WorkspacesResponse>, (StatusCode, String)> {
    let path = open_folder(&body.path)?;
    let mut config = state.config.write().await;
    config.add_workspace(path.clone());
    config.workspace = Some(path);
    commit_workspaces(&state, &config).await
}

#[derive(Serialize)]
pub(super) struct ProviderView {
    id: String,
    /// What to show; the id for a provider that was written by hand.
    name: String,
    kind: String,
    /// How the kind signs in: `api_key`, `none` or `oauth` (`unknown` for a kind this build lacks).
    auth: &'static str,
    /// Whether a sign-in is stored; only for `oauth` kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    signed_in: Option<bool>,
    base_url: String,
    /// Masked: the key is stored in plain text, so a page never gets to read it back.
    api_key: String,
    /// New chats use the default provider.
    default: bool,
    /// The models the chat picker offers; `null` means every model the provider lists.
    shown_models: Option<Vec<String>>,
}

fn providers_of(config: &AppConfig) -> Json<Vec<ProviderView>> {
    Json(
        config
            .providers
            .iter()
            .enumerate()
            .map(|(at, provider)| ProviderView {
                auth: provider.kind().map_or("unknown", |kind| kind.auth.as_str()),
                signed_in: provider
                    .kind()
                    .ok()
                    .filter(|kind| kind.auth == Auth::OAuth)
                    .map(|kind| auth::is_signed_in(&provider.id, kind.vendor)),
                id: provider.id.clone(),
                name: if provider.name.is_empty() { provider.id.clone() } else { provider.name.clone() },
                kind: provider.kind.clone(),
                base_url: provider.base_url.clone(),
                api_key: mask_key(&provider.api_key),
                default: at == 0,
                shown_models: provider.shown_models.clone(),
            })
            .collect(),
    )
}

pub(super) async fn get_providers(State(state): State<AppState>) -> Json<Vec<ProviderView>> {
    providers_of(&*state.config.read().await)
}

#[derive(Deserialize)]
pub(super) struct ProviderBody {
    name: String,
    /// Only a new provider takes a kind (default `openai-compatible`); it never changes.
    kind: Option<String>,
    /// Optional for a kind with its own address.
    #[serde(default)]
    base_url: String,
    /// Missing or empty keeps the saved key.
    api_key: Option<String>,
}

/// Adds a provider; its id is made from the name.
pub(super) async fn add_provider(
    State(state): State<AppState>,
    Json(body): Json<ProviderBody>,
) -> Result<Json<Vec<ProviderView>>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    config
        .add_provider(
            body.kind.as_deref().unwrap_or(provider::OPENAI_COMPATIBLE),
            &body.name,
            &body.base_url,
            body.api_key.as_deref(),
        )
        .map_err(bad_request)?;
    save_providers(&state, &config)
}

pub(super) async fn put_provider(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<ProviderBody>,
) -> Result<Json<Vec<ProviderView>>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    config
        .update_provider(&id, &body.name, &body.base_url, body.api_key.as_deref())
        .map_err(bad_request)?;
    save_providers(&state, &config)
}

pub(super) async fn delete_provider(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Vec<ProviderView>>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    let removed = config.provider_named(Some(&id)).map_err(bad_request)?.clone();
    config.remove_provider(&id).map_err(bad_request)?;
    // A removed provider takes its sign-in with it.
    LOGINS.cancel(&id);
    if let Ok(kind) = removed.kind()
        && kind.auth == Auth::OAuth
    {
        auth::sign_out(&id, kind.vendor).await.map_err(internal)?;
    }
    save_providers(&state, &config)
}

pub(super) async fn default_provider(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Vec<ProviderView>>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    config.make_default_provider(&id).map_err(bad_request)?;
    save_providers(&state, &config)
}

fn save_providers(
    state: &AppState,
    config: &AppConfig,
) -> Result<Json<Vec<ProviderView>>, (StatusCode, String)> {
    config.save(state.store.as_ref()).map_err(internal)?;
    Ok(providers_of(config))
}

/// A module's page talks to its module here. The body is passed on untouched and the
/// module's answer comes back as JSON; a module error is shown to the page as text.
pub(super) async fn module_rpc(
    State(state): State<AppState>,
    UrlPath(module): UrlPath<String>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let modules = state.chat_manager.modules().await;
    match modules.rpc(&module, payload).await {
        Ok(result) => Ok(Json(result)),
        Err(error) => Err((StatusCode::BAD_REQUEST, error.to_string())),
    }
}

/// The scripts of a Lua module that can be changed, with what each can be restored to.
pub(super) async fn get_scripts(
    State(state): State<AppState>,
    UrlPath(module): UrlPath<String>,
) -> Result<Json<Vec<lua::Script>>, (StatusCode, String)> {
    let dir = state.chat_manager.modules().await.script_dir(&module).map_err(not_found)?;
    lua::scripts(&dir).map(Json).map_err(bad_request)
}

#[derive(Deserialize)]
pub(super) struct ScriptChange {
    content: String,
    /// Swap the file in when nothing fails; otherwise only report.
    #[serde(default)]
    apply: bool,
}

#[derive(Serialize)]
pub(super) struct ScriptOutcome {
    failures: Vec<String>,
    applied: bool,
}

/// Checks new content for a script, and applies it when asked and nothing fails. The check
/// runs the new code, so this is for a change a person has read.
pub(super) async fn change_script(
    State(state): State<AppState>,
    UrlPath((module, file)): UrlPath<(String, String)>,
    Json(change): Json<ScriptChange>,
) -> Result<Json<ScriptOutcome>, (StatusCode, String)> {
    let dir = state.chat_manager.modules().await.script_dir(&module).map_err(not_found)?;
    let failures = lua::check_change(&dir, &file, &change.content).await.map_err(bad_request)?;
    let applied = change.apply && failures.is_empty();
    if applied {
        lua::replace(&dir, &file, &change.content).map_err(bad_request)?;
        // Names and descriptions are read once, so load the module again.
        state.chat_manager.load_modules().await;
    }
    Ok(Json(ScriptOutcome { failures, applied }))
}

#[derive(Deserialize)]
pub(super) struct ScriptVersion {
    /// `pristine`, or an id from the script's `versions`.
    version: String,
}

pub(super) async fn restore_script(
    State(state): State<AppState>,
    UrlPath((module, file)): UrlPath<(String, String)>,
    Json(wanted): Json<ScriptVersion>,
) -> Result<StatusCode, (StatusCode, String)> {
    let dir = state.chat_manager.modules().await.script_dir(&module).map_err(not_found)?;
    lua::restore(&dir, &file, &wanted.version).map_err(bad_request)?;
    state.chat_manager.load_modules().await;
    Ok(StatusCode::NO_CONTENT)
}

/// A module's script runs one tool in a chat: the body is the tool's arguments, the answer
/// is `{"result": text}`, and a refusal or failure is `400` with the reason.
pub(super) async fn run_tool(
    State(state): State<AppState>,
    UrlPath((session_id, name)): UrlPath<(String, String)>,
    Json(args): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let result = state.chat_manager.run_tool(&session_id, &name, args).await.map_err(bad_request)?;
    Ok(Json(serde_json::json!({"result": result})))
}

#[derive(Deserialize)]
pub(super) struct ShownModelsBody {
    /// The models to offer; `null` offers every model the provider lists.
    models: Option<Vec<String>>,
}

pub(super) async fn put_shown_models(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<ShownModelsBody>,
) -> Result<Json<Vec<ProviderView>>, (StatusCode, String)> {
    let mut config = state.config.write().await;
    config.set_shown_models(&id, body.models).map_err(bad_request)?;
    save_providers(&state, &config)
}

/// The kinds of provider the settings page can offer.
pub(super) async fn get_provider_kinds() -> Json<Vec<provider::KindView>> {
    Json(provider::KINDS.iter().map(provider::Kind::view).collect())
}

/// The provider's sign-in kind, or why it has none.
async fn oauth_provider(
    state: &AppState,
    id: &str,
) -> Result<&'static provider::Kind, (StatusCode, String)> {
    let config = state.config.read().await;
    let kind = config.provider_named(Some(id)).map_err(bad_request)?.kind().map_err(bad_request)?;
    if kind.auth == Auth::OAuth {
        Ok(kind)
    } else {
        Err((StatusCode::BAD_REQUEST, format!("{} has no sign-in", kind.label)))
    }
}

/// Starts signing in (cancelling one under way) and answers with the code to enter as soon
/// as the provider has issued it; the sign-in carries on in the background.
pub(super) async fn start_login(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<LoginStatus>, (StatusCode, String)> {
    let kind = oauth_provider(&state, &id).await?;
    Ok(Json(LOGINS.sign_in(&id, kind.vendor).await))
}

pub(super) async fn get_login(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<LoginStatus>, (StatusCode, String)> {
    let kind = oauth_provider(&state, &id).await?;
    Ok(Json(LOGINS.report(&id, kind.vendor)))
}

/// Cancels a sign-in under way and deletes the stored one.
pub(super) async fn logout(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<LoginStatus>, (StatusCode, String)> {
    let kind = oauth_provider(&state, &id).await?;
    LOGINS.cancel(&id);
    auth::sign_out(&id, kind.vendor).await.map_err(internal)?;
    Ok(Json(LOGINS.report(&id, kind.vendor)))
}
