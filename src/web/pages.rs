use axum::response::Html;

// Built by `npm run build` in frontend/: one HTML file with CSS and JS inlined.
pub(super) async fn chat_page() -> Html<&'static str> {
    Html(include_str!("page/index.html"))
}
