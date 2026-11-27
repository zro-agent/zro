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
        .route("/api/providers", post(api::create_provider))
        .route(
            "/api/providers/:id",
            axum::routing::put(api::update_provider).delete(api::delete_provider),
        )
        .route(
            "/api/providers/:id/default",
            post(api::set_default_provider),
        )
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

    #[tokio::test]
    async fn providers_can_be_added_selected_and_removed_over_http() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let config = std::sync::Arc::new(tokio::sync::RwLock::new(
            crate::backend::config::AppConfig::default(),
        ));
        let app = create_router(AppState {
            chat_manager: std::sync::Arc::new(ChatManager::new(store.clone()).unwrap()),
            config: config.clone(),
            store,
        });

        // Add an Anthropic entry, which also names the model it brings.
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::post("/api/providers")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"id":"claude","kind":"anthropic",
                            "base_url":"https://api.anthropic.com/v1",
                            "api_key":"sk-ant-secret","model":"claude-sonnet-4-6"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body = body_text(response).await;
        assert!(body.contains("\"id\":\"claude\""), "{body}");
        // Keys never come back in full.
        assert!(!body.contains("sk-ant-secret"), "{body}");
        assert!(config.read().await.provider_by_id("claude").is_some());
        assert_eq!(config.read().await.model, "claude-sonnet-4-6");

        // A duplicate id is a 400, not a silent overwrite.
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::post("/api/providers")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"id":"claude","base_url":"https://x/v1"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 400);

        // An unknown kind is rejected before any turn runs.
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::post("/api/providers")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"id":"bad","kind":"carrier-pigeon","base_url":"https://x/v1"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 400);

        // Making it the default is by id, so list order stops mattering.
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::post("/api/providers/claude/default")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(config.read().await.provider().unwrap().id, "claude");

        // An update that posts the masked key back does not clobber the secret.
        let masked = config.read().await.provider_by_id("claude").unwrap().api_key.clone();
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::put("/api/providers/claude")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({
                            "id": "ignored",
                            "base_url": "https://proxy.example/v1",
                            "api_key": masked,
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let read_back = config.read().await;
        let claude = read_back.provider_by_id("claude").unwrap();
        assert_eq!(claude.base_url, "https://proxy.example/v1");
        assert_eq!(claude.api_key, "sk-ant-secret");
        // The id in the path wins, so a body cannot rename a stored provider.
        assert!(read_back.provider_by_id("ignored").is_none());
        drop(read_back);

        // Deleting it falls back to the survivor.
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::delete("/api/providers/claude")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(config.read().await.provider().unwrap().id, "default");

        // The last provider cannot be deleted; an unknown id is a 404.
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::delete("/api/providers/default")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
        let response = app
            .oneshot(
                axum::http::Request::delete("/api/providers/absent")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 404);
    }

    #[tokio::test]
    async fn an_unknown_provider_id_still_answers_with_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let app = create_router(AppState {
            chat_manager: std::sync::Arc::new(ChatManager::new(store.clone()).unwrap()),
            config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::backend::config::AppConfig::default(),
            )),
            store,
        });
        // The page may hold a stale id after a delete; the turn must not 500.
        let response = app
            .oneshot(
                axum::http::Request::post("/api/session")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"provider_id":"deleted","model":"m"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
    }

    async fn body_text(response: axum::response::Response) -> String {
        let bytes = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }
}
