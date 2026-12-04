mod api;
mod module_pages;
mod guard;
mod page;

use crate::backend::{chat::ChatManager, config::AppConfig};
use axum::{
    Router,
    http::{HeaderValue, header::CACHE_CONTROL},
    middleware,
    response::{IntoResponse, Redirect},
    routing::{get, patch, post, put},
};
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct AppState {
    pub chat_manager: Arc<ChatManager>,
    pub config: Arc<RwLock<AppConfig>>,
    pub store: Arc<crate::backend::store::Store>,
}

pub fn create_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(page::index))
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
        .route("/api/providers", get(api::get_providers).post(api::add_provider))
        .route(
            "/api/providers/:id",
            put(api::put_provider).delete(api::delete_provider),
        )
        .route("/api/provider-kinds", get(api::get_provider_kinds))
        .route(
            "/api/providers/:id/login",
            get(api::get_login).post(api::start_login).delete(api::logout),
        )
        .route("/api/providers/:id/default", post(api::default_provider))
        .route("/api/providers/:id/shown-models", put(api::put_shown_models))
        .route("/api/config", get(api::get_config))
        .route("/api/config", post(api::update_config))
        .route("/api/workspace", get(api::list_workspace))
        .route(
            "/api/workspaces",
            get(api::get_workspaces).post(api::add_workspace).delete(api::remove_workspace),
        )
        .route("/api/workspaces/default", put(api::set_default_workspace))
        .route("/api/tools", get(api::get_tools))
        .route("/api/sessions/:id/tools/:name", post(api::run_tool))
        .route("/api/sessions/:id/compact", post(api::compact_session))
        .route("/api/sessions/:id/commands", get(api::get_commands))
        .route("/api/modules/:name/rpc", post(api::module_rpc))
        .route("/api/modules/:name/scripts", get(api::get_scripts))
        .route("/api/modules/:name/scripts/:file", post(api::change_script))
        .route("/api/modules/:name/scripts/:file/restore", post(api::restore_script))
        .route("/api/modules", get(api::get_modules).post(api::reload_modules))
        .route("/api/agent/default", get(api::get_default_agent_settings))
        .route(
            "/api/agent",
            get(api::get_agent_settings).put(api::update_agent_settings),
        )
        .route(
            "/api/models",
            post(api::list_models).get(api::list_models_saved),
        )
        // Plain files: no build step, no bundler.
        .route("/assets/*path", get(page::asset))
        .route("/modules/:name/*path", get(module_pages::file))
        // No bundler: a stale copy would hide a CSS or fragment change, so always revalidate.
        .layer(middleware::map_response(no_cache))
        .layer(middleware::from_fn(guard::same_origin))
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
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    /// Spacing, type and corners come from the scale in theme.css, in the app and in the
    /// bundled modules' pages.
    #[test]
    fn styles_use_the_shared_scale() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = vec![root.join("src/web/page/styles/app.css"), root.join("src/web/page/styles/module.css")];
        for module in std::fs::read_dir(root.join("modules")).unwrap() {
            let web = module.unwrap().path().join("web");
            files.extend(std::fs::read_dir(web).into_iter().flatten().map(|file| file.unwrap().path()));
        }
        let scaled = |property: &str| {
            ["padding", "margin", "gap", "row-gap", "column-gap", "border-radius", "font", "font-size"].iter().any(|name| {
                property == *name || (matches!(*name, "padding" | "margin") && property.starts_with(&format!("{name}-")))
            })
        };
        let mut raw = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for declaration in text.split([';', '{', '}', '"']) {
                let Some((property, value)) = declaration.trim().split_once(':') else { continue };
                // A pixel or two is a nudge, not spacing.
                let pixels = value.split([' ', '/']).filter_map(|word| word.strip_suffix("px")?.parse::<i32>().ok());
                if scaled(property.trim()) && pixels.into_iter().any(|size| size.abs() > 2) {
                    raw.push(format!("{}: {}", file.display(), declaration.trim()));
                }
            }
        }
        assert!(raw.is_empty(), "use the tokens in theme.css:\n{}", raw.join("\n"));
    }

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
                        .header("host", "localhost:20099")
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
    async fn sessions_endpoint_lists_stored_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        store
            .insert_session(&crate::backend::store::StoredSession {
                id: "22c3f853-7c0b-4d6e-895b-6dd9a1dee5c5".into(),
                title: "Old".into(),
                model: "m".into(),
                ..Default::default()
            })
            .unwrap();
        store.replace_messages("22c3f853-7c0b-4d6e-895b-6dd9a1dee5c5", &[("user", "hello")]).unwrap();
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
                    .header("host", "localhost:20099")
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
    async fn other_sites_cannot_call_the_api() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let app = create_router(AppState {
            chat_manager: std::sync::Arc::new(ChatManager::new(store.clone()).unwrap()),
            config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::backend::config::AppConfig::default(),
            )),
            store,
        });
        let status = |host: &'static str, origin: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut request = axum::http::Request::get("/api/sessions").header("host", host);
                if let Some(origin) = origin {
                    request = request.header("origin", origin);
                }
                app.oneshot(request.body(axum::body::Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        };
        assert_eq!(status("localhost:20099", None).await, 200);
        assert_eq!(status("localhost:20099", Some("http://localhost:20099")).await, 200);
        // A page on another site, and a rebinding page that reached us under its own name.
        assert_eq!(status("localhost:20099", Some("https://evil.example")).await, 403);
        assert_eq!(status("evil.example", Some("http://evil.example")).await, 403);
    }

    fn test_app(dir: &std::path::Path) -> Router {
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir).unwrap());
        create_router(AppState {
            chat_manager: std::sync::Arc::new(ChatManager::new(store.clone()).unwrap()),
            config: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::backend::config::AppConfig::default(),
            )),
            store,
        })
    }

    /// One JSON request against the app, as the browser page would send it.
    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost:20099")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = http_body_util::BodyExt::collect(response.into_body()).await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// The folder list: add, make default, remove, and a chat picking its own.
    #[tokio::test]
    async fn workspaces_are_listed_defaulted_removed_and_picked_per_chat() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let app = test_app(dir.path());
        let path = |dir: &tempfile::TempDir| std::fs::canonicalize(dir.path()).unwrap().to_string_lossy().to_string();

        let (status, list) = call(&app, "POST", "/api/workspaces", json!({"path": path(&a)})).await;
        assert_eq!(status, 200);
        assert_eq!(list["default"], json!(path(&a)), "the first folder is the default");
        call(&app, "POST", "/api/workspaces", json!({"path": path(&b)})).await;
        let (status, _) = call(&app, "POST", "/api/workspaces", json!({"path": "/definitely/not/here"})).await;
        assert_eq!(status, 400);

        let (_, list) = call(&app, "PUT", "/api/workspaces/default", json!({"path": path(&b)})).await;
        assert_eq!(list["default"], json!(path(&b)));
        assert_eq!(list["workspaces"], json!([path(&a), path(&b)]));

        // A new chat starts in the default; the chat can then pick another folder.
        let (_, created) = call(&app, "POST", "/api/session", json!({})).await;
        let id = created["session_id"].as_str().unwrap().to_string();
        let folder = |sessions: &serde_json::Value| sessions[0]["workspace"].clone();
        let (_, sessions) = call(&app, "GET", "/api/sessions", json!(null)).await;
        assert_eq!(folder(&sessions), json!(path(&b)));
        let (status, _) = call(&app, "PATCH", &format!("/api/sessions/{id}"), json!({"workspace": path(&a)})).await;
        assert_eq!(status, 204);
        let (_, sessions) = call(&app, "GET", "/api/sessions", json!(null)).await;
        assert_eq!(folder(&sessions), json!(path(&a)));

        // Removing the default hands it to the next folder.
        let (_, list) = call(&app, "DELETE", &format!("/api/workspaces?path={}", path(&b)), json!(null)).await;
        assert_eq!(list["workspaces"], json!([path(&a)]));
        assert_eq!(list["default"], json!(path(&a)));
    }

    /// Providers: add one, keep its key secret, make it the default, start a chat on it.
    #[tokio::test]
    async fn providers_are_added_masked_defaulted_and_chosen_per_chat() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());

        let (status, list) = call(
            &app,
            "POST",
            "/api/providers",
            json!({"name": "My Local", "base_url": "http://localhost:8080/v1", "api_key": "sk-secret-123456"}),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(list.as_array().unwrap().len(), 2);
        assert_eq!((list[1]["id"].clone(), list[1]["name"].clone()), (json!("my-local"), json!("My Local")));
        assert_eq!(list[1]["default"], false);
        assert!(!list[1]["api_key"].as_str().unwrap().contains("secret"), "the key is masked");

        // Saving without a key keeps the old one; the name can change, the id does not.
        let (_, list) = call(
            &app,
            "PUT",
            "/api/providers/my-local",
            json!({"name": "Local GPU", "base_url": "http://localhost:9000/v1"}),
        )
        .await;
        assert_eq!((list[1]["id"].clone(), list[1]["name"].clone()), (json!("my-local"), json!("Local GPU")));
        assert_eq!(list[1]["api_key"], json!("sk-s…3456"));

        let (_, list) = call(&app, "POST", "/api/providers/my-local/default", json!(null)).await;
        assert_eq!((list[0]["id"].clone(), list[0]["default"].clone()), (json!("my-local"), json!(true)));

        // Which models the picker offers: a list, or `null` for all.
        let (_, list) = call(&app, "PUT", "/api/providers/my-local/shown-models", json!({"models": ["m1", "m2"]})).await;
        assert_eq!(list[0]["shown_models"], json!(["m1", "m2"]));
        let (_, list) = call(&app, "PUT", "/api/providers/my-local/shown-models", json!({"models": null})).await;
        assert_eq!(list[0]["shown_models"], json!(null));
        assert_eq!(call(&app, "PUT", "/api/providers/nope/shown-models", json!({"models": []})).await.0, StatusCode::BAD_REQUEST);

        // A chat can be started on a provider by id; an unknown one is refused.
        let (_, created) = call(&app, "POST", "/api/session", json!({"provider": "default"})).await;
        assert!(created["session_id"].is_string());
        let (status, _) = call(&app, "POST", "/api/session", json!({"provider": "nope"})).await;
        assert_eq!(status, 400);
        let (_, sessions) = call(&app, "GET", "/api/sessions", json!(null)).await;
        assert_eq!(sessions[0]["provider"], "default");

        let (status, _) = call(&app, "DELETE", "/api/providers/default", json!(null)).await;
        assert_eq!(status, 200);
        let (status, _) = call(&app, "DELETE", "/api/providers/my-local", json!(null)).await;
        assert_eq!(status, 400, "the last provider stays");
    }

    /// A module serves files from its own `web/` folder and nothing outside it.
    /// The kinds the settings page offers, and a provider checked against its kind.
    #[tokio::test]
    async fn provider_kinds_are_listed_and_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());

        let (status, kinds) = call(&app, "GET", "/api/provider-kinds", json!(null)).await;
        assert_eq!(status, 200);
        let kind = |id: &str| kinds.as_array().unwrap().iter().find(|k| k["id"] == id).unwrap().clone();
        assert_eq!(kind("openai-compatible")["base_url_required"], true);
        assert_eq!(kind("groq")["auth"], "api_key");
        assert_eq!(kind("groq")["base_url_default"], "https://api.groq.com/openai/v1");
        assert_eq!(kind("ollama")["auth"], "none");
        assert_eq!(kind("copilot")["auth"], "oauth");
        assert_eq!(kind("copilot")["can_list_models"], false);

        let add = |body: serde_json::Value| call(&app, "POST", "/api/providers", body);
        let (status, list) = add(json!({"name": "Fast", "kind": "groq", "api_key": "gsk-1234567890"})).await;
        assert_eq!(status, 200, "a kind with a default address needs none");
        assert_eq!((list[1]["kind"].clone(), list[1]["auth"].clone()), (json!("groq"), json!("api_key")));
        assert!(list[1].get("signed_in").is_none(), "only sign-in kinds say whether they are signed in");
        assert_eq!(add(json!({"name": "A", "kind": "azure"})).await.0, 400, "azure needs its endpoint");
        assert_eq!(add(json!({"name": "B", "kind": "ollama", "api_key": "k"})).await.0, 400, "no key for a local server");
        assert_eq!(add(json!({"name": "C", "kind": "nope"})).await.0, 400);
        assert_eq!(add(json!({"name": "D", "base_url": "http://x/v1"})).await.0, 200, "the kind defaults");

        // The kind cannot change on edit, even if one is sent.
        let (_, list) = call(&app, "PUT", "/api/providers/fast", json!({"name": "Fast 2", "kind": "ollama"})).await;
        assert_eq!((list[1]["kind"].clone(), list[1]["name"].clone()), (json!("groq"), json!("Fast 2")));

        // Kinds without a model endpoint answer with a message, not a failure.
        let (_, copilot) = add(json!({"name": "Zro Test Copilot", "kind": "copilot"})).await;
        let copilot = copilot.as_array().unwrap().iter().find(|p| p["kind"] == "copilot").unwrap().clone();
        assert_eq!((copilot["auth"].clone(), copilot["signed_in"].clone()), (json!("oauth"), json!(false)));
        let (status, models) = call(&app, "GET", &format!("/api/models?provider={}", copilot["id"].as_str().unwrap()), json!(null)).await;
        assert_eq!(status, 200);
        assert_eq!(models, json!({"models": [], "error": "copilot cannot list models; type the model name"}));
        let (_, models) = call(&app, "POST", "/api/models", json!({"provider": copilot["id"]})).await;
        assert_eq!(models["error"], "copilot cannot list models; type the model name");
    }

    /// Sign-in routes exist only for sign-in providers; with nobody signed in they say so
    /// and touch nothing.
    #[tokio::test]
    async fn sign_in_routes_belong_to_subscription_providers() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        call(&app, "POST", "/api/providers", json!({"name": "Zro Test ChatGPT", "kind": "chatgpt"})).await;
        let id = "zro-test-chatgpt";
        let login = format!("/api/providers/{id}/login");

        let (status, state) = call(&app, "GET", &login, json!(null)).await;
        assert_eq!((status, state), (StatusCode::OK, json!({"state": "signed_out"})));
        let (status, state) = call(&app, "DELETE", &login, json!(null)).await;
        assert_eq!((status, state), (StatusCode::OK, json!({"state": "signed_out"})));

        // An API-key provider has nothing to sign in to; an unknown one is unknown.
        for path in ["/api/providers/default/login", "/api/providers/nope/login"] {
            for method in ["GET", "POST", "DELETE"] {
                assert_eq!(call(&app, method, path, json!(null)).await.0, 400, "{method} {path}");
            }
        }
    }

    #[tokio::test]
    async fn module_pages_are_served_from_web_and_nothing_else() {
        use crate::backend::modules::Module;
        let dir = tempfile::tempdir().unwrap();
        let module = tempfile::tempdir().unwrap();
        let root = module.path();
        std::fs::create_dir_all(root.join("web/sub")).unwrap();
        std::fs::write(
            root.join("module.py"),
            r#"
import json, sys
for line in sys.stdin:
    print(json.dumps({"name": "pg", "pages": [{"title": "Page", "path": "index.html"}]}), flush=True)
"#,
        )
        .unwrap();
        std::fs::write(root.join("web/index.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(root.join("web/sub/a.txt"), "deep").unwrap();
        std::fs::write(root.join("secret.txt"), "private").unwrap();
        std::os::unix::fs::symlink(root.join("secret.txt"), root.join("web/link")).unwrap();

        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let manager = std::sync::Arc::new(ChatManager::new(store.clone()).unwrap());
        manager
            .set_modules(vec![std::sync::Arc::new(Module::start(root.to_path_buf()).await.unwrap())])
            .await;
        let app = create_router(AppState {
            chat_manager: manager,
            config: std::sync::Arc::new(tokio::sync::RwLock::new(crate::backend::config::AppConfig::default())),
            store,
        });
        let get = |uri: &'static str| {
            let app = app.clone();
            async move {
                let request = axum::http::Request::get(uri)
                    .header("host", "localhost:20099")
                    .body(axum::body::Body::empty())
                    .unwrap();
                let response = app.oneshot(request).await.unwrap();
                let (status, headers) = (response.status(), response.headers().clone());
                let body = http_body_util::BodyExt::collect(response.into_body()).await.unwrap().to_bytes();
                (status, headers, String::from_utf8_lossy(&body).to_string())
            }
        };

        let (status, headers, body) = get("/modules/pg/index.html").await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "<h1>hi</h1>"));
        assert_eq!(headers[axum::http::header::CONTENT_TYPE], "text/html");
        assert_eq!(headers[CACHE_CONTROL], "no-cache");
        assert_eq!(get("/modules/pg/sub/a.txt").await.2, "deep");

        // Outside `web/`, through a symlink, missing, or a module that has no pages: all 404.
        for uri in ["/modules/pg/..%2Fsecret.txt", "/modules/pg/%2e%2e/secret.txt", "/modules/pg/link", "/modules/pg/nope", "/modules/other/index.html"] {
            assert_eq!(get(uri).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
        // The page list reaches the browser with its URL.
        let (_, _, listing) = get("/api/modules").await;
        assert!(listing.contains("/modules/pg/index.html"), "{listing}");
    }

    /// A module's page can call its module; the answer is JSON and a refusal is a 400 with text.
    #[tokio::test]
    async fn a_module_page_can_call_its_module() {
        use crate::backend::modules::Module;
        let dir = tempfile::tempdir().unwrap();
        let module = tempfile::tempdir().unwrap();
        std::fs::write(
            module.path().join("module.py"),
            r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        reply = {"name": "rp"}
    elif message["payload"].get("fail"):
        reply = {"error": "nope"}
    else:
        reply = {"result": {"got": message["payload"]}}
    print(json.dumps(reply), flush=True)
"#,
        )
        .unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let manager = std::sync::Arc::new(ChatManager::new(store.clone()).unwrap());
        manager
            .set_modules(vec![std::sync::Arc::new(Module::start(module.path().to_path_buf()).await.unwrap())])
            .await;
        let app = create_router(AppState {
            chat_manager: manager,
            config: std::sync::Arc::new(tokio::sync::RwLock::new(crate::backend::config::AppConfig::default())),
            store,
        });

        let (status, body) = call(&app, "POST", "/api/modules/rp/rpc", json!({"action": "status"})).await;
        assert_eq!((status, body), (StatusCode::OK, json!({"got": {"action": "status"}})));
        assert_eq!(call(&app, "POST", "/api/modules/rp/rpc", json!({"fail": true})).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "POST", "/api/modules/nobody/rpc", json!({})).await.0, StatusCode::BAD_REQUEST);
    }

    /// A script can run a tool in a chat: built-in, deferred module tool, guarded by hooks, or refused.
    #[tokio::test]
    async fn a_tool_can_be_run_in_a_chat_from_outside_a_turn() {
        use crate::backend::modules::Module;
        let (dir, module, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(
            module.path().join("module.py"),
            r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m["type"] == "init":
        reply = {"name": "tr", "hooks": ["before_tool_call"], "tools": [{"name": "later", "deferred": True}]}
    elif m["type"] == "tool":
        reply = {"result": "ran " + json.dumps(m["args"])}
    elif m["payload"]["tool"] == "bash":
        reply = {"action": "block", "reason": "no shell"}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
"#,
        )
        .unwrap();
        let store = std::sync::Arc::new(crate::backend::store::Store::open(dir.path()).unwrap());
        let manager = std::sync::Arc::new(ChatManager::new(store.clone()).unwrap());
        manager
            .set_modules(vec![crate::backend::modules::basic().await, std::sync::Arc::new(Module::start(module.path().to_path_buf()).await.unwrap())])
            .await;
        let app = create_router(AppState {
            chat_manager: manager,
            config: std::sync::Arc::new(tokio::sync::RwLock::new(crate::backend::config::AppConfig::default())),
            store,
        });
        let root = std::fs::canonicalize(folder.path()).unwrap().to_string_lossy().to_string();
        call(&app, "POST", "/api/workspaces", json!({"path": root})).await;
        let (_, created) = call(&app, "POST", "/api/session", json!({})).await;
        let url = |tool: &str| format!("/api/sessions/{}/tools/{tool}", created["session_id"].as_str().unwrap());

        let (status, _) = call(&app, "POST", &url("write"), json!({"path": "a.txt", "content": "hi"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(std::fs::read_to_string(folder.path().join("a.txt")).unwrap(), "hi");
        let (_, read) = call(&app, "POST", &url("read"), json!({"path": "a.txt"})).await;
        assert!(read["result"].as_str().unwrap().contains("hi"), "{read}");
        let (_, later) = call(&app, "POST", &url("later"), json!({"x": 1})).await;
        assert_eq!(later["result"], json!("ran {\"x\": 1}"), "a deferred tool runs through use_tool");
        assert_eq!(call(&app, "POST", &url("bash"), json!({"command": "ls"})).await.0, StatusCode::BAD_REQUEST, "the hook blocks it");
        assert_eq!(call(&app, "POST", &url("nope"), json!({})).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "POST", "/api/sessions/missing/tools/read", json!({})).await.0, StatusCode::BAD_REQUEST);
    }

    /// With no modules, the only tools are the two that stand in for deferred ones.
    #[tokio::test]
    async fn the_app_ships_no_tools_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        let (_, tools) = call(&app, "GET", "/api/tools", json!(null)).await;
        let names: Vec<&str> = tools.as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["tool_search", "use_tool"]);
    }

    /// Probing a provider that is not saved yet asks its kind, not the default provider.
    #[tokio::test]
    async fn models_can_be_probed_by_kind_before_a_provider_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        // A kind that cannot list models says so; nothing is contacted.
        let (status, body) = call(&app, "POST", "/api/models", json!({"kind": "copilot"})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["error"].as_str().unwrap().contains("copilot cannot list models"), "{body}");
        // An unknown kind is an error in the reply, not a crash.
        let (_, body) = call(&app, "POST", "/api/models", json!({"kind": "nonesuch"})).await;
        assert!(body["error"].is_string(), "{body}");
    }

    /// A chat can be made with its own instructions and tools, hidden, under a parent; the normal
    /// list leaves hidden chats out unless asked.
    #[tokio::test]
    async fn a_chat_can_be_made_hidden_with_its_own_instructions_under_a_parent() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        let (_, parent) = call(&app, "POST", "/api/session", json!({})).await;
        let parent = parent["session_id"].as_str().unwrap().to_string();

        let (status, child) = call(
            &app,
            "POST",
            "/api/session",
            json!({"instructions": "be brief", "tools": {"deny": ["bash"]}, "hidden": true, "parent": parent}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let child = child["session_id"].as_str().unwrap().to_string();

        let ids = |sessions: &serde_json::Value| -> Vec<String> {
            sessions.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect()
        };
        let (_, normal) = call(&app, "GET", "/api/sessions", json!(null)).await;
        assert_eq!(ids(&normal), [parent.clone()], "hidden chats are left out");
        let (_, all) = call(&app, "GET", "/api/sessions?all=1", json!(null)).await;
        assert_eq!(ids(&all).len(), 2);
        let (_, children) = call(&app, "GET", &format!("/api/sessions?parent={parent}"), json!(null)).await;
        assert_eq!(ids(&children), [child.clone()]);
        assert_eq!((children[0]["hidden"].clone(), children[0]["parent"].clone()), (json!(true), json!(parent)));
        assert_eq!(normal[0]["hidden"], json!(false));

        // A parent that does not exist, empty instructions, or a malformed tool list are refused.
        let bad = |body: serde_json::Value| {
            let app = app.clone();
            async move { call(&app, "POST", "/api/session", body).await.0 }
        };
        assert_eq!(bad(json!({"parent": "00000000-0000-0000-0000-000000000000"})).await, StatusCode::BAD_REQUEST);
        assert_eq!(bad(json!({"instructions": "   "})).await, StatusCode::BAD_REQUEST);
        assert!(bad(json!({"tools": {"allow": [], "deny": []}})).await.is_client_error());

        // Deleting the parent deletes nothing else.
        assert_eq!(call(&app, "DELETE", &format!("/api/sessions/{parent}"), json!(null)).await.0, StatusCode::NO_CONTENT);
        let (_, all) = call(&app, "GET", "/api/sessions?all=1", json!(null)).await;
        assert_eq!(ids(&all), [child]);
    }
}
