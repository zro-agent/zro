//! The running MCP servers: spawning them, listing their tools, calling them.

use crate::{config::ServerConfig, oauth::FileStore};
use futures::future::join_all;
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        auth::{AuthClient, AuthorizationManager, AuthorizationRequest, CredentialStore, OAuthState},
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::{process::Command, time::timeout};

/// Overall start-up budget: the host drops a module that takes 30s to answer `init`.
const START_DEADLINE: Duration = Duration::from_secs(25);
/// Per tool call; the host itself gives up after the `timeout` we announce (120s).
const CALL_DEADLINE: Duration = Duration::from_secs(110);

pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// A started server. Dropping it kills the child process.
struct Live {
    client: RunningService<RoleClient, ()>,
    tools: Vec<Tool>,
}

/// Where a remote server stands with OAuth. Local servers are always `None`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Auth {
    None,
    /// The server answered 401 and there are no usable credentials: the user must sign in.
    Needed,
    SignedIn,
}

impl Auth {
    fn name(self) -> &'static str {
        match self {
            Auth::None => "none",
            Auth::Needed => "needed",
            Auth::SignedIn => "signed_in",
        }
    }
}

pub struct Server {
    pub config: ServerConfig,
    state: Result<Live, String>,
    auth: Auth,
}

/// A sign-in the user has started in a browser tab, waiting for the redirect back.
struct Pending {
    server: String,
    state: OAuthState,
}

/// Sign-ins waiting for their redirect; the oldest is dropped past this many.
const MAX_PENDING: usize = 8;

/// All configured servers, started or failed.
#[derive(Default)]
pub struct Hub {
    servers: Vec<Server>,
    /// Keyed by the `state` value of the authorization URL.
    pending: HashMap<String, Pending>,
}

impl Hub {
    /// Starts every server concurrently. Each one gets the full deadline in parallel, so a
    /// slow or broken server cannot delay the others.
    pub async fn start(configs: Vec<ServerConfig>) -> Hub {
        let servers = join_all(configs.into_iter().map(|config| async {
            let (state, auth) = match timeout(START_DEADLINE, connect(&config)).await {
                Ok(result) => result,
                Err(_) => (Err(format!("no answer within {}s", START_DEADLINE.as_secs())), Auth::None),
            };
            if let Err(e) = &state {
                eprintln!("zro-mcp: server {} failed: {e}", config.name);
            }
            Server { config, state, auth }
        }))
        .await;
        Hub { servers, pending: HashMap::new() }
    }

    /// Starts a sign-in for a remote server: returns the URL to open in a browser. The server
    /// comes back to `redirect_uri` with a code, which `finish_sign_in` exchanges.
    pub async fn start_sign_in(&mut self, name: &str, redirect_uri: &str) -> Result<String, String> {
        let url = self
            .servers
            .iter()
            .find(|s| s.config.name == name)
            .and_then(|s| s.config.url.clone())
            .ok_or_else(|| format!("{name:?} is not a remote server"))?;
        let mut manager = AuthorizationManager::new(url.as_str()).await.map_err(|e| e.to_string())?;
        manager.set_credential_store(FileStore::new(name));
        let mut state = OAuthState::Unauthorized(manager);
        // A client that is not on this machine is a web client; the spec asks servers to treat
        // loopback redirects as native.
        let local = redirect_uri.contains("://localhost") || redirect_uri.contains("://127.0.0.1") || redirect_uri.contains("://[::1]");
        let request = AuthorizationRequest::new(redirect_uri)
            .with_client_name("zro")
            .with_initial_scope_selection()
            .with_application_type(if local { "native" } else { "web" });
        state.start_authorization(request).await.map_err(|e| format!("cannot start sign-in: {e}"))?;
        let auth_url = state.get_authorization_url().await.map_err(|e| e.to_string())?;
        let key = url::Url::parse(&auth_url)
            .ok()
            .and_then(|u| u.query_pairs().find(|(k, _)| k == "state").map(|(_, v)| v.into_owned()))
            .ok_or("the authorization URL has no state")?;
        if self.pending.len() >= MAX_PENDING {
            self.pending.clear();
        }
        self.pending.insert(key, Pending { server: name.to_string(), state });
        Ok(auth_url)
    }

    /// Completes a sign-in from the redirect: trades the code for tokens, which are saved.
    /// Returns the server's name. The state value must be one `start_sign_in` made.
    pub async fn finish_sign_in(&mut self, code: &str, state: &str, issuer: Option<&str>) -> Result<String, String> {
        let mut pending = self.pending.remove(state).ok_or("this sign-in is unknown or has expired: start it again")?;
        pending
            .state
            .handle_callback_with_issuer(code, state, issuer)
            .await
            .map_err(|e| format!("sign-in failed: {e}"))?;
        Ok(pending.server)
    }

    /// Forgets a server's saved tokens.
    pub async fn sign_out(&self, name: &str) -> Result<(), String> {
        if !self.servers.iter().any(|s| s.config.name == name && s.config.url.is_some()) {
            return Err(format!("{name:?} is not a remote server"));
        }
        FileStore::new(name).clear().await.map_err(|e| e.to_string())
    }

    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    /// Calls `tool` on `server`; returns the text of the result, or the error text.
    pub async fn call(&self, server: &str, tool: &str, args: &Value) -> Result<String, String> {
        let server = self
            .servers
            .iter()
            .find(|s| s.config.name == server)
            .ok_or_else(|| format!("unknown server {server:?}"))?;
        let live = server.state.as_ref().map_err(|e| format!("server {:?} is not running: {e}", server.config.name))?;
        if !live.tools.iter().any(|t| t.name == tool) {
            return Err(format!("server {:?} has no tool {tool:?}", server.config.name));
        }
        let mut params = CallToolRequestParams::new(tool.to_string());
        match args {
            Value::Object(map) => params = params.with_arguments(map.clone()),
            Value::Null => {}
            _ => return Err("tool arguments must be a JSON object".into()),
        }
        let result = timeout(CALL_DEADLINE, live.client.call_tool(params))
            .await
            .map_err(|_| format!("tool call timed out after {}s", CALL_DEADLINE.as_secs()))?
            .map_err(|e| e.to_string())?;
        // Read the result as plain JSON: only `content` and `isError` matter here.
        let result = serde_json::to_value(result).map_err(|e| e.to_string())?;
        let text = content_text(&result);
        if result["isError"] == true { Err(text) } else { Ok(text) }
    }
}

impl Server {
    pub fn error(&self) -> Option<&str> {
        self.state.as_ref().err().map(String::as_str)
    }

    pub fn tools(&self) -> &[Tool] {
        self.state.as_ref().map_or(&[], |l| &l.tools)
    }

    /// The `status` shape the module page reads.
    pub fn status(&self) -> Value {
        let c = &self.config;
        json!({
            "name": c.name, "command": c.command, "url": c.url, "args": c.args, "env": c.env,
            "auth": self.auth.name(),
            "status": if self.auth == Auth::Needed { "needs_sign_in" } else if self.error().is_some() { "failed" } else { "running" },
            "error": self.error(),
            "tools": self.tools().iter()
                .map(|t| json!({"name": t.name, "description": t.description}))
                .collect::<Vec<_>>(),
        })
    }
}

/// Connects to a server; also says where a remote one stands with OAuth.
async fn connect(config: &ServerConfig) -> (Result<Live, String>, Auth) {
    match config.url.as_deref() {
        None => (connect_local(config).await, Auth::None),
        Some(url) => connect_remote(&config.name, url).await,
    }
}

/// Runs the MCP handshake over any transport and lists the tools.
macro_rules! handshake {
    ($transport:expr) => {{
        match ().serve($transport).await {
            Err(e) => Err(format!("handshake failed: {e}")),
            Ok(client) => match client.list_all_tools().await {
                Err(e) => Err(format!("tools/list failed: {e}")),
                Ok(tools) => Ok(Live { tools: tools_of(tools), client }),
            },
        }
    }};
}

async fn connect_local(config: &ServerConfig) -> Result<Live, String> {
    let mut command = Command::new(&config.command);
    command.args(&config.args).envs(&config.env).kill_on_drop(true);
    let transport = TokioChildProcess::new(command).map_err(|e| format!("cannot start: {e}"))?;
    handshake!(transport)
}

/// With saved tokens, every request carries them (and refreshes them when they run out).
/// Without, the server is tried as it is, and a 401 means the user has to sign in.
async fn connect_remote(name: &str, url: &str) -> (Result<Live, String>, Auth) {
    let store = FileStore::new(name);
    if store.signed_in() {
        let signed = async {
            let mut manager = AuthorizationManager::new(url).await.map_err(|e| e.to_string())?;
            manager.set_credential_store(store);
            if !manager.initialize_from_store().await.map_err(|e| e.to_string())? {
                return Ok(None);
            }
            Ok::<_, String>(Some(manager))
        }
        .await;
        match signed {
            Ok(Some(manager)) => {
                let transport = StreamableHttpClientTransport::with_client(
                    AuthClient::new(reqwest::Client::default(), manager),
                    StreamableHttpClientTransportConfig::with_uri(url),
                );
                return match handshake!(transport) {
                    Ok(live) => (Ok(live), Auth::SignedIn),
                    // The tokens are no longer accepted: ask for a new sign-in.
                    Err(e) if rejected(&e) => (Err(e), Auth::Needed),
                    Err(e) => (Err(e), Auth::SignedIn),
                };
            }
            Ok(None) => {}
            Err(e) => return (Err(e), Auth::SignedIn),
        }
    }
    match handshake!(StreamableHttpClientTransport::from_uri(url)) {
        Ok(live) => (Ok(live), Auth::None),
        Err(e) if needs_sign_in(url).await => (Err(e), Auth::Needed),
        Err(e) => (Err(e), Auth::None),
    }
}

fn rejected(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("401") || error.contains("auth")
}

/// True when a bare `initialize` request is answered with 401.
async fn needs_sign_in(url: &str) -> bool {
    let probe = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "zro", "version": "0"}}});
    static HTTP: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(reqwest::Client::new);
    let sent = HTTP
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .timeout(Duration::from_secs(10))
        .json(&probe)
        .send()
        .await;
    sent.is_ok_and(|r| r.status() == reqwest::StatusCode::UNAUTHORIZED)
}

fn tools_of(tools: Vec<rmcp::model::Tool>) -> Vec<Tool> {
    tools
        .into_iter()
        .map(|t| Tool {
            name: t.name.to_string(),
            description: t.description.as_deref().unwrap_or_default().to_string(),
            schema: Value::Object(Map::clone(&t.input_schema)),
        })
        .collect()
}

/// Joins the text parts of an MCP result with newlines; other parts become `[type]`.
fn content_text(result: &Value) -> String {
    let parts = result["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    parts
        .iter()
        .map(|p| match (p["type"].as_str(), p["text"].as_str()) {
            (Some("text"), Some(text)) => text.to_string(),
            (Some(kind), _) => format!("[{kind}]"),
            _ => "[unknown]".to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_text_and_marks_other_parts() {
        let r = json!({"content":[
            {"type":"text","text":"a"}, {"type":"image","data":"x","mimeType":"image/png"}, {"type":"text","text":"b"}]});
        assert_eq!(content_text(&r), "a\n[image]\nb");
        assert_eq!(content_text(&json!({})), "");
    }
}
