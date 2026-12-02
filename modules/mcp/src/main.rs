//! zro-mcp: a zrocore module that is an MCP client.
//!
//! zrocore speaks JSON lines to this process (one reply line per message); this process
//! speaks MCP over stdio to the servers listed in `servers.json` and exposes their tools to
//! zrocore as deferred tools named `server.tool`. Logs go to stderr only.

mod config;
mod hub;
mod oauth;

use config::ServerConfig;
use hub::Hub;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::main]
async fn main() {
    let mut hub = Hub::default();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    // Messages are handled one at a time, as the host never sends two at once.
    while let Ok(Some(line)) = lines.next_line().await {
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&mut hub, &message).await,
            Err(e) => json!({"error": format!("bad JSON: {e}")}),
        };
        let out = format!("{reply}\n");
        if stdout.write_all(out.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
            break;
        }
    }
    // stdin closed: dropping the hub kills the child servers.
}

async fn handle(hub: &mut Hub, message: &Value) -> Value {
    match message["type"].as_str() {
        Some("init") => match config::load() {
            Ok(configs) => {
                *hub = Hub::start(configs).await;
                init_reply(hub)
            }
            Err(e) => {
                eprintln!("zro-mcp: {e}");
                init_reply(&Hub::default())
            }
        },
        Some("tool") => {
            let name = message["name"].as_str().unwrap_or_default();
            let Some((server, tool)) = config::split_tool_name(name) else {
                return json!({"error": format!("bad tool name {name:?}, expected server.tool")});
            };
            match hub.call(server, tool, &message["args"]).await {
                Ok(text) => json!({"result": text}),
                Err(e) => json!({"error": e}),
            }
        }
        Some("rpc") => match rpc(hub, &message["payload"]).await {
            Ok(result) => json!({"result": result}),
            Err(e) => json!({"error": e}),
        },
        _ => json!({"action": "allow"}),
    }
}

fn init_reply(hub: &Hub) -> Value {
    let tools: Vec<Value> = hub
        .servers()
        .iter()
        .flat_map(|s| {
            s.tools().iter().map(move |t| {
                json!({
                    "name": format!("{}.{}", s.config.name, t.name),
                    "description": format!("[{}] {}", s.config.name, t.description),
                    "parameters": t.schema,
                    "deferred": true,
                })
            })
        })
        .collect();
    json!({
        "name": "mcp",
        "timeout": 120,
        "tools": tools,
        "hooks": [],
        "pages": [{"title": "MCP", "path": "index.html"}],
    })
}

/// Requests from the module's own page.
async fn rpc(hub: &mut Hub, payload: &Value) -> Result<Value, String> {
    match payload["action"].as_str() {
        Some("status") => Ok(status(hub)),
        Some("save") => {
            let configs: Vec<ServerConfig> = serde_json::from_value(payload["servers"].clone())
                .map_err(|e| format!("bad servers: {e}"))?;
            config::validate(&configs)?;
            config::save(&configs)?;
            // Drop the old servers (killing them) before starting the new set.
            *hub = Hub::default();
            *hub = Hub::start(configs).await;
            Ok(status(hub))
        }
        Some("oauth_start") => {
            let name = payload["name"].as_str().unwrap_or_default();
            let redirect = payload["redirect_uri"].as_str().unwrap_or_default();
            // Only this module's own callback page may receive the code.
            if !(redirect.starts_with("http://") || redirect.starts_with("https://")) || !redirect.ends_with("/modules/mcp/callback.html") {
                return Err("bad redirect_uri".into());
            }
            Ok(json!({"auth_url": hub.start_sign_in(name, redirect).await?}))
        }
        Some("oauth_callback") => {
            let code = payload["code"].as_str().unwrap_or_default();
            let state = payload["state"].as_str().unwrap_or_default();
            let name = hub.finish_sign_in(code, state, payload["iss"].as_str()).await?;
            Ok(json!({"name": name}))
        }
        Some("oauth_signout") => {
            hub.sign_out(payload["name"].as_str().unwrap_or_default()).await?;
            Ok(json!({}))
        }
        other => Err(format!("unknown action {other:?}")),
    }
}

fn status(hub: &Hub) -> Value {
    json!({"servers": hub.servers().iter().map(|s| s.status()).collect::<Vec<_>>()})
}
