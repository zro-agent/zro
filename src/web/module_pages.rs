//! Static pages that modules serve from their own `web/` folder, at `/modules/<module>/<file>`.
//! The page runs in the app's own origin, so it is exactly as trusted as the module.

use super::AppState;
use axum::{
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};

pub async fn file(State(state): State<AppState>, Path((module, path)): Path<(String, String)>) -> Response {
    let Some(root) = state.chat_manager.modules().await.web_root(&module) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Both sides are canonical, so `..` and a symlink pointing out of `web/` both fail the prefix test.
    let found = tokio::fs::canonicalize(&root).await.ok().zip(tokio::fs::canonicalize(root.join(&path)).await.ok());
    let Some(file) = found.filter(|(root, file)| file.starts_with(root) && file.is_file()).map(|(_, file)| file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, mime_guess::from_path(&file).first_or_octet_stream().to_string())], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
