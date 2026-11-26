use axum::{
    extract::{State, Query},
    http::StatusCode,
    response::Html,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::RwLock;
use tower_http::cors::{Any, CorsLayer};
use crate::chat::{ChatManager, ChatMessage};
use crate::config::AppConfig;
use rig_core::providers::openai::OpenAIConfig;

#[derive(Clone)]
pub struct AppState {
    pub chat_manager: Arc<ChatManager>,
    pub config: Arc<RwLock<AppConfig>>,
}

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

pub fn create_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", get(chat_page))
        .route("/settings", get(settings_page))
        .route("/api/chat", post(chat_handler))
        .route("/api/session", post(create_session))
        .route("/api/sessions", get(list_sessions))
        .route("/api/messages", get(get_messages))
        .route("/api/config", get(get_config))
        .route("/api/config", post(update_config))
        .route("/api/models", post(list_models).get(list_models_saved))
        .layer(cors)
        .with_state(state)
}

async fn chat_page() -> Html<&'static str> {
    Html(CHAT_HTML)
}

async fn settings_page() -> Html<&'static str> {
    Html(SETTINGS_HTML)
}

async fn get_config(State(state): State<AppState>) -> Json<ConfigResponse> {
    let config = state.config.read().await;
    Json(ConfigResponse {
        openai_api_key: config.openai_api_key.clone(),
        openai_model: config.openai_model.clone(),
        provider_url: config.provider_url.clone(),
    })
}

async fn update_config(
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

    config.save().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(ConfigResponse {
        openai_api_key: config.openai_api_key.clone(),
        openai_model: config.openai_model.clone(),
        provider_url: config.provider_url.clone(),
    }))
}

#[derive(Deserialize)]
struct ModelQuery {
    api_key: Option<String>,
    provider_url: Option<String>,
}

#[derive(Serialize)]
struct ModelListResponse {
    models: Vec<String>,
    error: Option<String>,
}

async fn list_models_saved(State(state): State<AppState>) -> Json<ModelListResponse> {
    list_models(State(state), Json(ModelQuery { api_key: None, provider_url: None })).await
}

async fn list_models(
    State(state): State<AppState>,
    Json(req): Json<ModelQuery>,
) -> Json<ModelListResponse> {
    // Unsaved values from the settings form win over the stored config.
    let saved = state.config.read().await.clone();
    let api_key = req.api_key.filter(|k| !k.is_empty()).unwrap_or(saved.openai_api_key);
    let provider_url = req.provider_url.filter(|u| !u.is_empty()).unwrap_or(saved.provider_url);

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

async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Result<Json<CreateSessionResponse>, (StatusCode, String)> {
    let saved = state.config.read().await.clone();
    let api_key = req.api_key.unwrap_or(saved.openai_api_key);
    let model = req.model.unwrap_or(saved.openai_model);
    let provider_url = saved.provider_url;

    let session_id = state.chat_manager.create_session(&api_key, &model, &provider_url).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(CreateSessionResponse { session_id }))
}

#[derive(Deserialize)]
struct CreateSessionRequest {
    api_key: Option<String>,
    model: Option<String>,
}

#[derive(Serialize)]
struct CreateSessionResponse {
    session_id: String,
}

async fn list_sessions(
    State(state): State<AppState>,
) -> Json<Vec<String>> {
    Json(state.chat_manager.list_sessions().await)
}

async fn get_messages(
    State(state): State<AppState>,
    Query(query): Query<SessionQuery>,
) -> Result<Json<Vec<ChatMessage>>, (StatusCode, String)> {
    let session_id = query.session_id.ok_or((StatusCode::BAD_REQUEST, "session_id required".to_string()))?;
    let messages = state.chat_manager.get_messages(&session_id).await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(messages))
}

async fn chat_handler(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ChatResponse>, (StatusCode, String)> {
    let session_id = match req.session_id {
        Some(id) => id,
        None => {
            let saved = state.config.read().await.clone();
            let api_key = req.api_key.unwrap_or(saved.openai_api_key);
            let model = req.model.unwrap_or(saved.openai_model);
            let provider_url = saved.provider_url;
            state.chat_manager.create_session(&api_key, &model, &provider_url).await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        }
    };

    let response = state.chat_manager.send_message(&session_id, &req.message).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let messages = state.chat_manager.get_messages(&session_id).await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(ChatResponse {
        session_id,
        response,
        messages,
    }))
}

const CHAT_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>zro-rig Chat</title>
    <style>
        * { box-sizing: border-box; margin: 0; padding: 0; }
        body { font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; background: #f5f5f5; height: 100vh; display: flex; flex-direction: column; }
        header { background: #1a1a2e; color: white; padding: 1rem 2rem; display: flex; justify-content: space-between; align-items: center; box-shadow: 0 2px 10px rgba(0,0,0,0.1); }
        header h1 { font-size: 1.5rem; font-weight: 600; }
        .status { display: flex; align-items: center; gap: 0.5rem; font-size: 0.875rem; }
        .status-dot { width: 8px; height: 8px; border-radius: 50%; background: #10b981; }
        .status-dot.disconnected { background: #ef4444; }
        main { flex: 1; display: flex; flex-direction: column; max-width: 800px; width: 100%; margin: 0 auto; padding: 1rem; }
        #messages { flex: 1; overflow-y: auto; padding: 1rem; display: flex; flex-direction: column; gap: 1rem; }
        .message { display: flex; gap: 0.75rem; max-width: 85%; animation: fadeIn 0.3s ease; }
        @keyframes fadeIn { from { opacity: 0; transform: translateY(10px); } to { opacity: 1; transform: translateY(0); } }
        .message.user { align-self: flex-end; flex-direction: row-reverse; }
        .message.assistant { align-self: flex-start; }
        .avatar { width: 32px; height: 32px; border-radius: 50%; display: flex; align-items: center; justify-content: center; font-size: 0.875rem; font-weight: 600; flex-shrink: 0; }
        .message.user .avatar { background: #1a1a2e; color: white; }
        .message.assistant .avatar { background: #10b981; color: white; }
        .bubble { padding: 0.75rem 1rem; border-radius: 1rem; line-height: 1.5; white-space: pre-wrap; word-wrap: break-word; }
        .message.user .bubble { background: #1a1a2e; color: white; border-bottom-right-radius: 0.25rem; }
        .message.assistant .bubble { background: white; color: #1a1a2e; border: 1px solid #e5e7eb; border-bottom-left-radius: 0.25rem; box-shadow: 0 1px 3px rgba(0,0,0,0.05); }
        .input-area { padding: 1rem; background: white; border-top: 1px solid #e5e7eb; }
        .input-wrapper { display: flex; gap: 0.5rem; max-width: 800px; margin: 0 auto; }
        #message-input { flex: 1; padding: 0.75rem 1rem; border: 1px solid #d1d5db; border-radius: 0.5rem; font-size: 1rem; outline: none; transition: border-color 0.2s, box-shadow 0.2s; }
        #message-input:focus { border-color: #1a1a2e; box-shadow: 0 0 0 3px rgba(26,26,46,0.1); }
        #send-btn { padding: 0.75rem 1.5rem; background: #1a1a2e; color: white; border: none; border-radius: 0.5rem; font-size: 1rem; font-weight: 500; cursor: pointer; transition: background 0.2s; }
        #send-btn:hover { background: #0f0f1a; }
        #send-btn:disabled { background: #9ca3af; cursor: not-allowed; }
        .session-info { padding: 0.5rem 1rem; background: white; border-bottom: 1px solid #e5e7eb; font-size: 0.75rem; color: #6b7280; max-width: 800px; margin: 0 auto; }
        .loading { display: inline-block; width: 16px; height: 16px; border: 2px solid #f3f3f3; border-top: 2px solid #1a1a2e; border-radius: 50%; animation: spin 1s linear infinite; margin-left: 0.5rem; vertical-align: middle; }
        @keyframes spin { to { transform: rotate(360deg); } }
        .empty-state { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; color: #9ca3af; text-align: center; padding: 2rem; }
        .empty-state svg { width: 64px; height: 64px; margin-bottom: 1rem; opacity: 0.5; }
        .nav-link { color: #10b981; text-decoration: none; font-size: 0.875rem; margin-left: 1rem; }
        .nav-link:hover { text-decoration: underline; }
    </style>
</head>
<body>
    <header>
        <h1>zro-rig Chat</h1>
        <div class="status">
            <span class="status-dot" id="status-dot"></span>
            <span id="status-text">Connecting...</span>
            <a href="/settings" class="nav-link">Settings</a>
        </div>
    </header>
    <div class="session-info" id="session-info">Session: <span id="session-id">-</span></div>
    <main>
        <div id="messages">
            <div class="empty-state" id="empty-state">
                <svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" stroke="currentColor">
                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5" d="M8 12h.01M12 12h.01M16 12h.01M21 12c0 4.418-4.03 8-9 8a9.863 9.863 0 01-4.255-.949L3 20l1.395-3.72C3.512 15.042 3 13.574 3 12c0-4.418 4.03-8 9-8s9 3.582 9 8z" />
                </svg>
                <p>Start a conversation below</p>
            </div>
        </div>
        <div class="input-area">
            <div class="input-wrapper">
                <input type="text" id="message-input" placeholder="Type a message..." autocomplete="off">
                <button id="send-btn">Send</button>
            </div>
        </div>
    </main>
    <script>
        let sessionId = null;
        let isLoading = false;

        const messagesEl = document.getElementById('messages');
        const inputEl = document.getElementById('message-input');
        const sendBtn = document.getElementById('send-btn');
        const statusDot = document.getElementById('status-dot');
        const statusText = document.getElementById('status-text');
        const sessionIdEl = document.getElementById('session-id');
        const emptyState = document.getElementById('empty-state');

        async function initSession() {
            try {
                const res = await fetch('/api/session', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({})
                });
                const data = await res.json();
                sessionId = data.session_id;
                sessionIdEl.textContent = sessionId.slice(0, 8) + '...';
                updateStatus(true);
            } catch (e) {
                updateStatus(false);
                console.error('Failed to create session:', e);
            }
        }

        function updateStatus(connected) {
            statusDot.classList.toggle('disconnected', !connected);
            statusText.textContent = connected ? 'Connected' : 'Disconnected';
            sendBtn.disabled = !connected || isLoading;
        }

        function addMessage(role, content) {
            emptyState.style.display = 'none';
            const msgDiv = document.createElement('div');
            msgDiv.className = `message ${role}`;
            msgDiv.innerHTML = `
                <div class="avatar">${role === 'user' ? 'You' : 'AI'}</div>
                <div class="bubble">${escapeHtml(content)}</div>
            `;
            messagesEl.appendChild(msgDiv);
            messagesEl.scrollTop = messagesEl.scrollHeight;
        }

        function showLoading() {
            const loadingDiv = document.createElement('div');
            loadingDiv.className = 'message assistant loading-msg';
            loadingDiv.innerHTML = `
                <div class="avatar">AI</div>
                <div class="bubble"><span class="loading"></span></div>
            `;
            messagesEl.appendChild(loadingDiv);
            messagesEl.scrollTop = messagesEl.scrollHeight;
            return loadingDiv;
        }

        function removeLoading(loadingDiv) {
            loadingDiv.remove();
        }

        function escapeHtml(text) {
            const div = document.createElement('div');
            div.textContent = text;
            return div.innerHTML;
        }

        async function sendMessage() {
            const content = inputEl.value.trim();
            if (!content || isLoading || !sessionId) return;

            isLoading = true;
            sendBtn.disabled = true;
            inputEl.value = '';

            addMessage('user', content);
            const loadingDiv = showLoading();

            try {
                const res = await fetch('/api/chat', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ session_id: sessionId, message: content })
                });
                const data = await res.json();
                removeLoading(loadingDiv);
                if (data.response) {
                    addMessage('assistant', data.response);
                }
            } catch (e) {
                removeLoading(loadingDiv);
                addMessage('assistant', 'Error: Failed to get response');
                console.error('Chat error:', e);
            } finally {
                isLoading = false;
                sendBtn.disabled = false;
                inputEl.focus();
            }
        }

        sendBtn.addEventListener('click', sendMessage);
        inputEl.addEventListener('keydown', (e) => {
            if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault();
                sendMessage();
            }
        });

        initSession();
        inputEl.focus();
    </script>
</body>
</html>"#;

const SETTINGS_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>zro-rig Settings</title>
    <style>
        * { box-sizing: border-box; margin: 0; padding: 0; }
        body { font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif; background: #f5f5f5; min-height: 100vh; display: flex; flex-direction: column; }
        header { background: #1a1a2e; color: white; padding: 1rem 2rem; display: flex; justify-content: space-between; align-items: center; box-shadow: 0 2px 10px rgba(0,0,0,0.1); }
        header h1 { font-size: 1.5rem; font-weight: 600; }
        .nav-link { color: #10b981; text-decoration: none; font-size: 0.875rem; }
        .nav-link:hover { text-decoration: underline; }
        main { flex: 1; max-width: 600px; width: 100%; margin: 0 auto; padding: 2rem 1rem; }
        .settings-card { background: white; border-radius: 0.75rem; box-shadow: 0 1px 3px rgba(0,0,0,0.1); padding: 2rem; }
        .settings-card h2 { font-size: 1.25rem; font-weight: 600; color: #1a1a2e; margin-bottom: 1.5rem; padding-bottom: 0.75rem; border-bottom: 1px solid #e5e7eb; }
        .form-group { margin-bottom: 1.5rem; }
        .form-group label { display: block; font-size: 0.875rem; font-weight: 500; color: #374151; margin-bottom: 0.5rem; }
        .form-group input[type="text"],
        .form-group input[type="password"] {
            width: 100%; padding: 0.625rem 0.875rem; border: 1px solid #d1d5db; border-radius: 0.5rem; font-size: 1rem; transition: border-color 0.2s, box-shadow 0.2s;
        }
        .form-group input:focus { outline: none; border-color: #1a1a2e; box-shadow: 0 0 0 3px rgba(26,26,46,0.1); }
        .form-group .help-text { font-size: 0.75rem; color: #9ca3af; margin-top: 0.375rem; }
        .btn { padding: 0.75rem 1.5rem; border: none; border-radius: 0.5rem; font-size: 1rem; font-weight: 500; cursor: pointer; transition: background 0.2s; }
        .btn-primary { background: #1a1a2e; color: white; }
        .btn-primary:hover { background: #0f0f1a; }
        .btn-secondary { background: #e5e7eb; color: #374151; }
        .btn-secondary:hover { background: #d1d5db; }
        .btn-group { display: flex; gap: 0.75rem; margin-top: 2rem; }
        .toast { position: fixed; bottom: 2rem; right: 2rem; padding: 1rem 1.5rem; border-radius: 0.5rem; color: white; font-weight: 500; box-shadow: 0 4px 12px rgba(0,0,0,0.15); transform: translateY(100px); opacity: 0; transition: all 0.3s ease; z-index: 1000; }
        .toast.show { transform: translateY(0); opacity: 1; }
        .toast.success { background: #10b981; }
        .toast.error { background: #ef4444; }
        .section { margin-bottom: 2rem; }
        .section:last-child { margin-bottom: 0; }
        .api-key-wrapper { position: relative; }
        .api-key-wrapper input { padding-right: 3rem; }
        .toggle-visibility { position: absolute; right: 0.75rem; top: 50%; transform: translateY(-50%); background: none; border: none; color: #6b7280; cursor: pointer; font-size: 0.875rem; }
        .toggle-visibility:hover { color: #1a1a2e; }
    </style>
</head>
<body>
    <header>
        <h1>zro-rig Settings</h1>
        <a href="/" class="nav-link">← Back to Chat</a>
    </header>
    <main>
        <div class="settings-card">
            <div class="section">
                <h2>OpenAI Configuration</h2>
                <div class="form-group">
                    <label for="api-key">API Key</label>
                    <div class="api-key-wrapper">
                        <input type="password" id="api-key" placeholder="sk-..." autocomplete="off">
                        <button type="button" class="toggle-visibility" onclick="toggleApiKey()">Show</button>
                    </div>
                    <p class="help-text">Your OpenAI API key. Stored locally in ~/.zro-rig/config.json</p>
                </div>
                <div class="form-group">
                    <label for="model">Model</label>
                    <select id="model" style="width: 100%; padding: 0.625rem 0.875rem; border: 1px solid #d1d5db; border-radius: 0.5rem; font-size: 1rem;">
                        <option value="gpt-4o-mini">gpt-4o-mini</option>
                        <option value="gpt-4o">gpt-4o</option>
                        <option value="gpt-4-turbo">gpt-4-turbo</option>
                        <option value="gpt-3.5-turbo">gpt-3.5-turbo</option>
                    </select>
                    <p class="help-text">OpenAI model to use for chat completions. Click "Fetch Models" to load available models from the provider.</p>
                </div>
                <div class="form-group">
                    <button type="button" class="btn btn-secondary" onclick="fetchModels()" style="width: auto;">Fetch Models</button>
                </div>
                <div class="form-group">
                    <label for="provider-url">Provider URL</label>
                    <input type="text" id="provider-url" placeholder="https://api.openai.com/v1">
                    <p class="help-text">Custom OpenAI-compatible API endpoint (e.g., for local LLMs, proxies, etc.).</p>
                </div>
            </div>

            <div class="btn-group">
                <button class="btn btn-primary" onclick="saveConfig()">Save Settings</button>
                <button class="btn btn-secondary" onclick="loadConfig()">Reload</button>
            </div>
        </div>
    </main>
    <div class="toast" id="toast"></div>
    <script>
        const toast = document.getElementById('toast');

        function showToast(message, type = 'success') {
            toast.textContent = message;
            toast.className = `toast ${type} show`;
            setTimeout(() => toast.classList.remove('show'), 3000);
        }

        function toggleApiKey() {
            const input = document.getElementById('api-key');
            const btn = document.querySelector('.toggle-visibility');
            if (input.type === 'password') {
                input.type = 'text';
                btn.textContent = 'Hide';
            } else {
                input.type = 'password';
                btn.textContent = 'Show';
            }
        }

        async function fetchModels() {
            const apiKey = document.getElementById('api-key').value;
            const providerUrl = document.getElementById('provider-url').value;
            const modelSelect = document.getElementById('model');
            
            if (!apiKey) {
                showToast('Please enter API key first', 'error');
                return;
            }
            
            modelSelect.disabled = true;
            modelSelect.innerHTML = '<option value="">Loading...</option>';
            
            try {
                const res = await fetch('/api/models', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify({ api_key: apiKey, provider_url: providerUrl })
                });
                const data = await res.json();
                
                if (data.error) {
                    showToast('Error: ' + data.error, 'error');
                    modelSelect.innerHTML = '<option value="gpt-4o-mini">gpt-4o-mini</option>';
                } else if (data.models.length > 0) {
                    modelSelect.innerHTML = data.models.map(m => `<option value="${m}">${m}</option>`).join('');
                    showToast(`Loaded ${data.models.length} models`);
                } else {
                    showToast('No models found', 'error');
                    modelSelect.innerHTML = '<option value="gpt-4o-mini">gpt-4o-mini</option>';
                }
            } catch (e) {
                showToast('Failed to fetch models', 'error');
                console.error(e);
                modelSelect.innerHTML = '<option value="gpt-4o-mini">gpt-4o-mini</option>';
            } finally {
                modelSelect.disabled = false;
            }
        }

        async function loadConfig() {
            try {
                const res = await fetch('/api/config');
                const config = await res.json();
                document.getElementById('api-key').value = config.openai_api_key || '';
                document.getElementById('model').value = config.openai_model || 'gpt-4o-mini';
                document.getElementById('provider-url').value = config.provider_url || 'https://api.openai.com/v1';
            } catch (e) {
                showToast('Failed to load config', 'error');
                console.error(e);
            }
        }

        async function saveConfig() {
            const config = {
                openai_api_key: document.getElementById('api-key').value,
                openai_model: document.getElementById('model').value,
                provider_url: document.getElementById('provider-url').value,
            };

            try {
                const res = await fetch('/api/config', {
                    method: 'POST',
                    headers: { 'Content-Type': 'application/json' },
                    body: JSON.stringify(config)
                });
                if (res.ok) {
                    showToast('Settings saved!');
                    loadConfig();
                } else {
                    const err = await res.json();
                    showToast('Error: ' + (err.message || 'Unknown error'), 'error');
                }
            } catch (e) {
                showToast('Failed to save config', 'error');
                console.error(e);
            }
        }

        loadConfig();
    </script>
</body>
</html>"#;