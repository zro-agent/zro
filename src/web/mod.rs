mod api;
mod pages;

use crate::backend::{chat::ChatManager, config::AppConfig};
use axum::{
    Router,
    response::Redirect,
    routing::{get, patch, post},
};
use std::sync::Arc;
use tokio::sync::RwLock;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeFile;

#[derive(Clone)]
pub struct AppState {
    pub chat_manager: Arc<ChatManager>,
    pub config: Arc<RwLock<AppConfig>>,
}

pub fn create_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", get(pages::chat_page))
        .route("/settings", get(|| async { Redirect::to("/#settings") }))
        .route_service(
            "/vendor/marked.min.js",
            ServeFile::new("src/web/assets/marked.min.js"),
        )
        .route("/api/chat", post(api::chat_handler))
        .route("/api/chat/stream", get(api::chat_stream_handler))
        .route("/api/session", post(api::create_session))
        .route("/api/sessions", get(api::list_sessions))
        .route(
            "/api/sessions/:id",
            patch(api::update_session).delete(api::delete_session),
        )
        .route("/api/messages", get(api::get_messages))
        .route("/api/config", get(api::get_config))
        .route("/api/config", post(api::update_config))
        .route("/api/agents", get(api::get_agents).put(api::update_agents))
        .route(
            "/api/agent",
            get(api::get_agent_settings).put(api::update_agent_settings),
        )
        .route(
            "/api/models",
            post(api::list_models).get(api::list_models_saved),
        )
        .layer(cors)
        .with_state(state)
}
