mod store;

use axum::{Json, Router, http::StatusCode, routing::{get, post}};
use serde_json::{Value, json};
use tower_http::services::ServeDir;

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn get_settings() -> Json<Value> {
    Json(store::read_settings().await)
}

async fn put_settings(Json(body): Json<Value>) -> StatusCode {
    match store::write_settings(&body).await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(e) => {
            eprintln!("failed to write settings: {e}");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    }
}

// Pings the provider's /models endpoint with the given credentials.
async fn test_provider(Json(p): Json<Value>) -> Json<Value> {
    let base = p["baseUrl"].as_str().unwrap_or("").trim_end_matches('/');
    if base.is_empty() {
        return Json(json!({ "ok": false, "error": "base URL is empty" }));
    }
    let key = p["apiKey"].as_str().unwrap_or("");
    let mut req = reqwest::Client::new()
        .get(format!("{base}/models"))
        .timeout(std::time::Duration::from_secs(10));

    if p["type"].as_str() == Some("anthropic") {
        req = req
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01");
    } else if !key.is_empty() {
        req = req.bearer_auth(key);
    }

    let result = match req.send().await {
        Ok(r) if r.status().is_success() => json!({ "ok": true, "status": r.status().as_u16() }),
        Ok(r) => {
            let status = r.status().as_u16();
            let text = r.text().await.unwrap_or_default();
            json!({ "ok": false, "status": status, "error": text.chars().take(200).collect::<String>() })
        }
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    };
    Json(result)
}

// shortcut: echo placeholder, swap in a real model call when one exists
async fn chat(Json(body): Json<Value>) -> Json<Value> {
    let message = body["message"].as_str().unwrap_or("");
    Json(json!({ "reply": format!("(echo) {message}") }))
}

#[tokio::main]
async fn main() {
    store::init().expect("failed to initialize data dir");
    println!("data: {}", store::dir().display());

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/chat", post(chat))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/providers/test", post(test_provider))
        // everything else is served from frontend/
        .fallback_service(ServeDir::new("frontend"));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3080")
        .await
        .unwrap();
    println!("http://127.0.0.1:3080");
    axum::serve(listener, app).await.unwrap();
}
