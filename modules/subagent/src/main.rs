//! zro-subagent: a zrocore plugin that lets the agent delegate work to hidden child chats.
//!
//! zrocore speaks JSON lines to this process (one reply line per message). The children are
//! ordinary chats created through the app's own HTTP API (`ZRO_API_URL`). Logs go to stderr only.

mod api;
mod runs;
mod store;
mod tools;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tools::App;

#[tokio::main]
async fn main() {
    let app = App { api: api::Api::from_env(), runs: runs::Runs::default() };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    // Messages are handled one at a time, as the host never sends two at once.
    while let Ok(Some(line)) = lines.next_line().await {
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&app, &message).await,
            Err(e) => json!({"error": format!("bad JSON: {e}")}),
        };
        let out = format!("{reply}\n");
        if stdout.write_all(out.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
            break;
        }
    }
}

async fn handle(app: &App, message: &Value) -> Value {
    match message["type"].as_str() {
        Some("init") => {
            store::load_config(); // creates config.json with the defaults
            store::ensure_personas();
            tools::init_reply()
        }
        Some("tool") => {
            let name = message["name"].as_str().unwrap_or_default();
            reply(tools::tool(app, name, &message["args"], &message["context"]).await)
        }
        Some("rpc") => reply(tools::rpc(app, &message["payload"]).await),
        Some("event") => {
            if message["event"] == "turn_cancelled" {
                tools::turn_cancelled(app, &message["payload"]).await;
            }
            json!({"action": "allow"})
        }
        _ => json!({"action": "allow"}),
    }
}

fn reply(r: Result<impl Into<Value>, String>) -> Value {
    match r {
        Ok(v) => json!({"result": v.into()}),
        Err(e) => json!({"error": e}),
    }
}
