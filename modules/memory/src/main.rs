//! zro-memory: a zrocore plugin that remembers durable facts across chats.
//!
//! Before a turn it adds the facts matching the message as context; after a turn it learns
//! from the exchange in the background. zrocore speaks JSON lines to this process (one reply
//! line per message). Logs go to stderr only.

mod capture;
mod store;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Facts added to a turn without being asked for.
const INJECTED: usize = 5;

/// `config.json` in the plugin's folder.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Config {
    /// Set to false to stop learning from turns (each costs one extra model call).
    capture: Option<bool>,
    /// The model and provider that extract facts; the chat's own when empty.
    model: String,
    provider: String,
}

fn config() -> Config {
    let text = std::fs::read_to_string("config.json").unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

#[tokio::main]
async fn main() {
    let url = std::env::var("ZRO_API_URL").unwrap_or_else(|_| "http://127.0.0.1:20099".into());
    let api = capture::Api::new(url);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&api, &message),
            Err(e) => json!({"error": format!("bad JSON: {e}")}),
        };
        let out = format!("{reply}\n");
        if stdout.write_all(out.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
            break;
        }
    }
}

/// Answers at once: anything slow is spawned, because the host waits only ten seconds.
fn handle(api: &capture::Api, message: &Value) -> Value {
    let context = &message["context"];
    let file = store::file(context["workspace"].as_str());
    // A child chat (an extraction of ours, or delegated work) neither recalls nor teaches.
    let child = context["parent"].is_string();
    match message["type"].as_str() {
        Some("init") => init_reply(),
        Some("rpc") => match rpc(&message["payload"]) {
            Ok(result) => json!({"result": result}),
            Err(error) => json!({"error": error}),
        },
        Some("tool") => {
            let args = &message["args"];
            let text = |name: &str| args[name].as_str().unwrap_or_default();
            match message["name"].as_str() {
                Some("remember") => match store::remember(&file, text("subject"), text("text")) {
                    Ok(true) => json!({"result": "Remembered."}),
                    Ok(false) => json!({"result": "Already known."}),
                    Err(error) => json!({"error": error}),
                },
                Some("recall") => {
                    let found = store::search(&file, text("query"), 20);
                    json!({"result": if found.is_empty() { "Nothing remembered about that.".to_string() } else { store::listed(&found) }})
                }
                _ => json!({"error": "unknown tool"}),
            }
        }
        Some("event") if message["event"] == "before_turn" && !child => {
            let found = store::search(&file, message["payload"]["message"].as_str().unwrap_or_default(), INJECTED);
            if found.is_empty() {
                return json!({"action": "allow"});
            }
            let remembered = format!("Remembered from earlier chats; it may be out of date.\n{}", store::listed(&found));
            json!({"action": "modify", "payload": {"context": remembered}})
        }
        Some("event") if message["event"] == "after_turn" && !child => {
            learn(api, file, context, &message["payload"]);
            json!({"action": "allow"})
        }
        _ => json!({"action": "allow"}),
    }
}

/// What the page asks: `list`, `save`, `forget` or `save_config`, for one folder ("" for
/// chats without one). Every action answers with the list as it now is.
fn rpc(payload: &Value) -> Result<Value, String> {
    let text = |name: &str| payload[name].as_str().unwrap_or_default();
    let folder = payload["workspace"].as_str().filter(|folder| !folder.is_empty());
    if folder.is_some_and(|folder| !std::path::Path::new(folder).is_dir()) {
        return Err("that folder does not exist".into());
    }
    let file = store::file(folder);
    match text("action") {
        "list" => {}
        "save" => {
            store::remember(&file, text("subject"), text("text"))?;
        }
        "forget" => store::forget(&file, text("id"))?,
        "save_config" => {
            let config: Config = serde_json::from_value(payload["config"].clone()).map_err(|e| format!("bad config: {e}"))?;
            let written = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
            std::fs::write("config.json", written).map_err(|e| format!("cannot save config.json: {e}"))?;
        }
        other => return Err(format!("unknown action `{other}`")),
    }
    let mut facts = store::current(&file);
    facts.reverse();
    let config = config();
    Ok(json!({
        "facts": facts,
        "file": std::path::absolute(&file).unwrap_or(file).display().to_string(),
        "config": {"capture": config.capture.unwrap_or(true), "model": config.model, "provider": config.provider},
    }))
}

fn learn(api: &capture::Api, file: std::path::PathBuf, context: &Value, payload: &Value) {
    let config = config();
    let message = payload["message"].as_str().unwrap_or_default().to_string();
    // "thanks" and "continue" teach nothing and are not worth a model call.
    if config.capture == Some(false) || message.split_whitespace().count() < 3 {
        return;
    }
    let own = |set: String, chat: &str| if set.is_empty() { context[chat].clone() } else { json!(set) };
    let child = json!({
        "parent": context["session_id"],
        "model": own(config.model, "model"),
        "provider": own(config.provider, "provider"),
    });
    let reply = payload["reply"].as_str().unwrap_or_default().to_string();
    let api = api.clone();
    tokio::spawn(async move {
        if let Err(error) = capture::capture(&api, &file, child, &message, &reply).await {
            eprintln!("memory: nothing learned: {error}");
        }
    });
}

fn init_reply() -> Value {
    json!({
        "name": "memory",
        "hooks": ["before_turn", "after_turn"],
        "pages": [{"title": "Memory", "path": "index.html"}],
        "instructions": {"text": "You have a memory that lasts across chats. Relevant facts arrive as context; use recall to look for more, and remember when the user states a lasting preference or decision."},
        "tools": [
            {
                "name": "remember",
                "description": "Save one durable fact for later chats. The same subject replaces what was saved about it.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "subject": {"type": "string", "description": "Short topic, e.g. \"indentation\"."},
                        "text": {"type": "string", "description": "The fact, in one sentence."}
                    },
                    "required": ["subject", "text"]
                }
            },
            {
                "name": "recall",
                "description": "Search the facts saved in earlier chats by keywords.",
                "parameters": {
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"]
                }
            }
        ]
    })
}
