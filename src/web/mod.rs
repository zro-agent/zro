mod api;

use crate::backend::{chat::ChatManager, config::AppConfig};
use axum::{
    Router,
    http::{HeaderValue, header::CACHE_CONTROL},
    middleware,
    response::{IntoResponse, Redirect},
    routing::{get, patch, post},
};
use std::sync::Arc;
use tokio::sync::RwLock;
use tower_http::{
    cors::{Any, CorsLayer},
    services::{ServeDir, ServeFile},
};

#[derive(Clone)]
pub struct AppState {
    pub chat_manager: Arc<ChatManager>,
    pub config: Arc<RwLock<AppConfig>>,
    pub store: Arc<crate::backend::store::Store>,
}

pub fn create_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route_service("/", ServeFile::new("src/web/page/index.html"))
        .route("/settings", get(|| async { Redirect::to("/#settings") }))
        .route("/api/chat", post(api::chat_handler))
        .route("/api/chat/stream", get(api::chat_stream_handler))
        .route("/api/chat/cancel", post(api::chat_cancel_handler))
        .route("/api/session", post(api::create_session))
        .route("/api/sessions", get(api::list_sessions))
        .route(
            "/api/sessions/:id",
            patch(api::update_session).delete(api::delete_session),
        )
        .route("/api/messages", get(api::get_messages))
        .route("/api/config", get(api::get_config))
        .route("/api/config", post(api::update_config))
        .route("/api/workspace", get(api::list_workspace))
        .route("/api/tools", get(api::get_tools))
        .route("/api/extensions", get(api::get_extensions).post(api::reload_extensions))
        .route(
            "/api/agent",
            get(api::get_agent_settings).put(api::update_agent_settings),
        )
        .route(
            "/api/models",
            post(api::list_models).get(api::list_models_saved),
        )
        // Plain files: no build step, no bundler.
        .nest_service("/assets", ServeDir::new("src/web/page"))
        // No bundler: a stale copy would hide a CSS or fragment change, so always revalidate.
        .layer(middleware::map_response(no_cache))
        .layer(cors)
        .with_state(state)
}

/// Tells the browser to revalidate page and asset responses every load.
async fn no_cache(response: axum::response::Response) -> axum::response::Response {
    let mut response = response.into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::chat::ChatManager;
    use tower::ServiceExt;

    #[tokio::test]
    async fn assets_and_page_are_never_cached_stale() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let app = create_router(AppState {
            chat_manager: std::sync::Arc::new(ChatManager::new(store.clone()).unwrap()),
            config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::backend::config::AppConfig::default(),
            )),
            store,
        });
        for path in ["/", "/assets/styles/app.css"] {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::get(path)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "{path}");
            assert_eq!(
                response
                    .headers()
                    .get(CACHE_CONTROL)
                    .map(|v| v.to_str().unwrap()),
                Some("no-cache"),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn sessions_endpoint_lists_imported_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(
            sessions.join("a.json"),
            r#"{"id":"22c3f853-7c0b-4d6e-895b-6dd9a1dee5c5","title":"Old","model":"m",
                "messages":[{"id":"m1","role":"user","content":"hello"}]}"#,
        )
        .unwrap();

        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let app = create_router(AppState {
            chat_manager: std::sync::Arc::new(ChatManager::new(store.clone()).unwrap()),
            config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::backend::config::AppConfig::default(),
            )),
            store,
        });
        let response = app
            .oneshot(
                axum::http::Request::get("/api/sessions")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let bytes = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(body.contains("\"title\":\"Old\""), "{body}");
        assert!(body.contains("\"message_count\":1"), "{body}");
    }
}
