use axum::response::Html;

pub(super) async fn chat_page() -> Html<&'static str> {
    Html(include_str!("pages/chat.html"))
}

pub(super) async fn settings_page() -> Html<&'static str> {
    Html(include_str!("pages/settings.html"))
}
