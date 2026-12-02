//! zro-improve: a zrocore module that learns how to work better in a folder, with the person
//! deciding. It logs how turns went, proposes rules from that log when asked, and adds only
//! the approved ones to later turns.
//!
//! zrocore speaks JSON lines to this process (one reply line per message). Logs go to stderr.

mod analyse;
mod state;

use serde_json::{Value, json};
use state::{Fix, State, Status, Turn};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const FILE: &str = "state.json";

/// A review running or last run, for the page.
#[derive(Default)]
struct Review {
    running: bool,
    note: String,
}

#[derive(Clone)]
struct App {
    api: analyse::Api,
    /// Held across every read-then-write of `state.json`.
    review: Arc<Mutex<Review>>,
}

#[tokio::main]
async fn main() {
    let url = std::env::var("ZRO_API_URL").unwrap_or_else(|_| "http://127.0.0.1:20099".into());
    let app = App { api: analyse::Api::new(url), review: Arc::default() };
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Ok(Some(line)) = lines.next_line().await {
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&app, &message),
            Err(e) => json!({"error": format!("bad JSON: {e}")}),
        };
        let out = format!("{reply}\n");
        if stdout.write_all(out.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
            break;
        }
    }
}

fn handle(app: &App, message: &Value) -> Value {
    let context = &message["context"];
    // A child chat (a review of ours, or another module's work) is neither logged nor guided.
    let child = context["parent"].is_string();
    match message["type"].as_str() {
        Some("init") => json!({
            "name": "improve",
            "hooks": ["before_turn", "turn_ended"],
            "pages": [{"title": "Improve", "path": "index.html"}],
        }),
        Some("rpc") => match rpc(app, &message["payload"]) {
            Ok(result) => json!({"result": result}),
            Err(error) => json!({"error": error}),
        },
        Some("event") if message["event"] == "before_turn" && !child => {
            let state = State::load(Path::new(FILE)).unwrap_or_default();
            let rules = state.approved(context["workspace"].as_str().unwrap_or_default());
            if rules.is_empty() {
                return json!({"action": "allow"});
            }
            let listed: Vec<String> = rules.iter().map(|rule| format!("- {}", rule.text)).collect();
            let text = format!("Standing rules the user approved for this folder; follow them:\n{}", listed.join("\n"));
            json!({"action": "modify", "payload": {"context": text}})
        }
        Some("event") if message["event"] == "turn_ended" && !child => {
            let turn = Turn::from_event(context, &message["payload"]);
            if let Err(error) = update(app, |state| {
                state.log(turn);
                Ok(())
            }) {
                eprintln!("improve: turn not logged: {error}");
            }
            json!({"action": "allow"})
        }
        _ => json!({"action": "allow"}),
    }
}

/// Reads the state, changes it and writes it back, one at a time.
fn update(app: &App, change: impl FnOnce(&mut State) -> Result<(), String>) -> Result<(), String> {
    let _held = app.review.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = State::load(Path::new(FILE))?;
    change(&mut state)?;
    state.save(Path::new(FILE))
}

/// What the page asks: `list`, `decide`, `analyse`, `propose_fix`, `drop_fix` or `save_model`, for one folder ("" for chats without
/// one). Every action answers with the folder as it now is.
fn rpc(app: &App, payload: &Value) -> Result<Value, String> {
    let workspace = payload["workspace"].as_str().unwrap_or_default().to_string();
    match payload["action"].as_str().unwrap_or_default() {
        "list" => {}
        "decide" => {
            let id = payload["id"].as_u64().ok_or("which rule?")?;
            let status: Status = serde_json::from_value(payload["status"].clone()).map_err(|e| format!("bad status: {e}"))?;
            update(app, |state| state.decide(id, status, payload["text"].as_str()))?;
        }
        "analyse" => start_review(app, workspace.clone())?,
        "propose_fix" => {
            let text = |name: &str| payload[name].as_str().unwrap_or_default().to_string();
            start_fix(app, text("module"), text("file"))?;
        }
        // Applied or rejected on the page: either way it is no longer waiting.
        "drop_fix" => {
            let id = payload["id"].as_u64().ok_or("which proposal?")?;
            update(app, |state| {
                state.fixes.retain(|fix| fix.id != id);
                Ok(())
            })?;
        }
        "save_model" => update(app, |state| {
            state.model = payload["model"].as_str().unwrap_or_default().to_string();
            state.provider = payload["provider"].as_str().unwrap_or_default().to_string();
            Ok(())
        })?,
        other => return Err(format!("unknown action `{other}`")),
    }
    let state = State::load(Path::new(FILE))?;
    let rules: Vec<_> = state.rules.iter().filter(|rule| rule.workspace == workspace && rule.status != Status::Rejected).collect();
    let review = app.review.lock().unwrap_or_else(|e| e.into_inner());
    Ok(json!({
        "rules": rules,
        "turns": state.turns.iter().filter(|turn| turn.workspace == workspace).count(),
        "running": review.running,
        "note": review.note,
        "fixes": state.fixes,
        "model": state.model,
        "provider": state.provider,
    }))
}

/// Marks a review as running; only one at a time.
fn begin(app: &App) -> Result<(), String> {
    let mut review = app.review.lock().unwrap_or_else(|e| e.into_inner());
    if review.running {
        return Err("a review is already running".into());
    }
    *review = Review { running: true, note: String::new() };
    Ok(())
}

fn finish(app: &App, outcome: Result<String, String>) {
    let note = outcome.unwrap_or_else(|error| format!("Review failed: {error}"));
    *app.review.lock().unwrap_or_else(|e| e.into_inner()) = Review { running: false, note };
}

/// Starts a review and returns at once: it takes longer than the host waits.
fn start_review(app: &App, workspace: String) -> Result<(), String> {
    let state = State::load(Path::new(FILE))?;
    let chosen = (state.model, state.provider);
    let turns: Vec<Turn> = state.turns.into_iter().filter(|turn| turn.workspace == workspace).collect();
    let rules: Vec<_> = state.rules.into_iter().filter(|rule| rule.workspace == workspace).collect();
    if turns.is_empty() {
        return Err("there are no turns to review in this folder yet".into());
    }
    begin(app)?;
    let app = app.clone();
    tokio::spawn(async move {
        let outcome = app.api.review(&turns, &rules, &chosen).await.and_then(|proposals| {
            let mut added = 0;
            update(&app, |state| {
                added = proposals.iter().filter(|found| state.propose(&workspace, &found.rule, &found.why)).count();
                Ok(())
            })?;
            Ok(match added {
                0 => "Review done: no new rule to propose.".into(),
                added => format!("Review done: {added} new proposal(s)."),
            })
        });
        finish(&app, outcome);
    });
    Ok(())
}

/// The same for one script, from the turns of every folder, since tools are shared.
fn start_fix(app: &App, module: String, file: String) -> Result<(), String> {
    let state = State::load(Path::new(FILE))?;
    let (turns, chosen) = (state.turns, (state.model, state.provider));
    begin(app)?;
    let app = app.clone();
    tokio::spawn(async move {
        let outcome = async {
            let before = app.api.script(&module, &file).await?;
            let Some(found) = app.api.fix(&file, &before, &turns, &chosen).await? else {
                return Ok(format!("No change proposed for {file}."));
            };
            let fix = Fix { id: 0, module: module.clone(), file: file.clone(), before, after: found.content, why: found.why };
            update(&app, |state| {
                state.propose_fix(fix);
                Ok(())
            })?;
            Ok(format!("A change to {file} is waiting for you."))
        };
        let outcome = outcome.await;
        finish(&app, outcome);
    });
    Ok(())
}
