//! The four tools, the cancel hook and the page's rpc.

use crate::api::Api;
use crate::runs::{Run, Runs, Status, follow};
use crate::store::{self, Config, Persona};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub struct App {
    pub api: Api,
    pub runs: Runs,
}

pub fn init_reply() -> Value {
    let id = json!({"type": "object", "properties": {"id": {"type": "string", "description": "The subagent id returned by subagent_start."}}, "required": ["id"]});
    let mut result_params = id.clone();
    result_params["properties"]["wait_seconds"] = json!({"type": "number", "description": "Wait up to this many seconds (max 100) for the subagent to finish. Default 0."});
    json!({
        "name": "subagent",
        "timeout": 120,
        "hooks": ["turn_cancelled"],
        "pages": [{"title": "Subagents", "path": "index.html"}],
        "tools": [
            {"name": "subagent_start", "deferred": false,
             "description": "Delegate a task to a hidden child chat (a subagent) that works on its own. Returns its id at once; fetch the answer later with subagent_result. Several subagents can work in parallel.",
             "parameters": {"type": "object", "properties": {
                "task": {"type": "string", "description": "A complete, self-contained description of the task: the subagent sees nothing of this chat."},
                "persona": {"type": "string", "description": "Name of a configured persona (its instructions, tools and model). Optional."},
                "model": {"type": "string", "description": "Model for the subagent. Optional."},
                "folder": {"type": "string", "description": "Absolute folder the subagent works in. Defaults to this chat's folder."}
             }, "required": ["task"]}},
            {"name": "subagent_result", "deferred": false,
             "description": "Get the final answer of a subagent, or report that it is still running. Use wait_seconds to wait for it.",
             "parameters": result_params},
            {"name": "subagent_cancel", "deferred": false,
             "description": "Stop a running subagent.", "parameters": id},
            {"name": "subagent_list", "deferred": false,
             "description": "List the subagents started from this chat with their status.",
             "parameters": {"type": "object", "properties": {}}},
        ],
    })
}

pub async fn tool(app: &App, name: &str, args: &Value, ctx: &Value) -> Result<String, String> {
    let caller = ctx["session_id"].as_str().unwrap_or_default();
    match name {
        "subagent_start" => start(app, args, ctx).await,
        "subagent_result" => result(app, str_arg(args, "id")?, args["wait_seconds"].as_f64().unwrap_or(0.0)).await,
        "subagent_cancel" => cancel(app, str_arg(args, "id")?).await,
        "subagent_list" => Ok(list(&app.runs, caller)),
        other => Err(format!("unknown tool {other:?}")),
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("missing argument {key:?}"))
}

fn opt_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().filter(|s| !s.trim().is_empty())
}

/// The caller's depth: 0 for a normal chat, a run's own depth for a subagent, at least 1
/// for any chat that has a parent.
fn caller_depth(runs: &Runs, ctx: &Value) -> u32 {
    let caller = ctx["session_id"].as_str().unwrap_or_default();
    match runs.get(caller) {
        Some(run) => run.depth,
        None if ctx["parent"].is_string() => 1,
        None => 0,
    }
}

async fn start(app: &App, args: &Value, ctx: &Value) -> Result<String, String> {
    let task = str_arg(args, "task")?;
    let caller = ctx["session_id"].as_str().filter(|s| !s.is_empty()).ok_or("the call carries no chat id")?;
    let config = store::load_config();
    let depth = caller_depth(&app.runs, ctx) + 1;
    if depth > config.max_depth {
        return Err(format!("subagent depth limit reached (max_depth is {}): a subagent cannot start more subagents", config.max_depth));
    }
    let running = app.runs.running_children(caller).len();
    if running >= config.max_concurrent as usize {
        return Err(format!("{running} subagents are already running (max_concurrent is {}); wait for one to finish", config.max_concurrent));
    }

    let persona = match opt_arg(args, "persona") {
        None => None,
        Some(name) => {
            let personas = store::load_personas()?;
            match personas.iter().find(|p| p.name == name) {
                Some(p) => Some(p.clone()),
                None => {
                    let names: Vec<&str> = personas.iter().map(|p| p.name.as_str()).collect();
                    return Err(if names.is_empty() {
                        format!("unknown persona {name:?}: no personas are configured")
                    } else {
                        format!("unknown persona {name:?}; available: {}", names.join(", "))
                    });
                }
            }
        }
    };
    let mut body = json!({"hidden": true, "parent": caller});
    if let Some(p) = &persona {
        body["instructions"] = json!(p.instructions);
        body["tools"] = p.tools.clone().unwrap_or(Value::Null);
        body["provider"] = json!(p.provider);
        body["model"] = json!(p.model);
    }
    if let Some(model) = opt_arg(args, "model") {
        body["model"] = json!(model);
    }
    if let Some(map) = body.as_object_mut() {
        map.retain(|_, v| !v.is_null());
    }

    let id = app.api.create_session(&body).await?;
    let folder = opt_arg(args, "folder").or(ctx["workspace"].as_str().filter(|s| !s.is_empty()));
    let launched = async {
        if let Some(folder) = folder {
            app.api.set_workspace(&id, folder).await?;
        }
        app.api.chat(&id, task).await
    }
    .await;
    if let Err(e) = launched {
        if let Err(d) = app.api.delete(&id).await {
            eprintln!("zro-subagent: cannot delete {id}: {d}");
        }
        return Err(e);
    }
    app.runs.add(Run::new(id.clone(), task.to_string(), persona.map(|p| p.name), caller.to_string(), depth));
    tokio::spawn(follow(app.api.clone(), app.runs.clone(), id.clone()));
    Ok(format!("Started subagent with id: {id}\nFetch its answer with subagent_result."))
}

async fn result(app: &App, id: &str, wait_seconds: f64) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs_f64(wait_seconds.clamp(0.0, 100.0));
    let run = loop {
        let run = app.runs.get(id).ok_or_else(|| format!("unknown subagent {id:?}"))?;
        if run.status != Status::Running || Instant::now() >= deadline {
            break run;
        }
        tokio::time::sleep(Duration::from_millis(500).min(deadline - Instant::now())).await;
    };
    match run.status {
        Status::Running => Ok(format!("The subagent is still running ({}s elapsed).", run.elapsed_secs())),
        Status::Cancelled => Ok("The subagent was cancelled.".into()),
        Status::Failed => Ok(format!("The subagent failed: {}", run.error.as_deref().unwrap_or("unknown error"))),
        Status::Done => {
            let (messages, _) = app.api.messages(id).await?;
            let answer = messages.iter().rev().find(|m| m["role"] == "assistant").and_then(|m| m["content"].as_str());
            Ok(match answer {
                Some(text) if !text.trim().is_empty() => text.to_string(),
                _ => "The subagent finished without an answer.".into(),
            })
        }
    }
}

async fn cancel(app: &App, id: &str) -> Result<String, String> {
    let run = app.runs.get(id).ok_or_else(|| format!("unknown subagent {id:?}"))?;
    if run.status != Status::Running {
        return Ok(format!("The subagent already ended ({}).", run.status.name()));
    }
    app.runs.finish(id, Status::Cancelled, None);
    app.api.cancel(id).await?;
    Ok(format!("Cancelled subagent {id}."))
}

fn list(runs: &Runs, caller: &str) -> String {
    let lines: Vec<String> = runs
        .all()
        .iter()
        .filter(|r| r.parent == caller)
        .map(|r| {
            let task: String = r.task.split_whitespace().collect::<Vec<_>>().join(" ");
            let task = if task.chars().count() > 80 { format!("{}...", task.chars().take(80).collect::<String>()) } else { task };
            format!("{} | {} | {} | {}s | {task}", r.id, r.status.name(), r.persona.as_deref().unwrap_or("-"), r.elapsed_secs())
        })
        .collect();
    if lines.is_empty() { "No subagents.".into() } else { lines.join("\n") }
}

/// The user stopped a chat's turn: its children stop too.
pub async fn turn_cancelled(app: &App, payload: &Value) {
    let Some(parent) = payload["session_id"].as_str() else { return };
    for id in app.runs.running_children(parent) {
        app.runs.finish(&id, Status::Cancelled, None);
        if let Err(e) = app.api.cancel(&id).await {
            eprintln!("zro-subagent: {e}");
        }
    }
}

/// Requests from the plugin's own page.
pub async fn rpc(app: &App, payload: &Value) -> Result<Value, String> {
    match payload["action"].as_str() {
        Some("status") => status(app),
        Some("save_personas") => {
            let personas: Vec<Persona> =
                serde_json::from_value(payload["personas"].clone()).map_err(|e| format!("bad personas: {e}"))?;
            store::validate(&personas)?;
            store::save_personas(&personas)?;
            status(app)
        }
        Some("save_config") => {
            let num = |key: &str, range: std::ops::RangeInclusive<u64>| {
                payload[key].as_u64().filter(|n| range.contains(n)).map(|n| n as u32).ok_or_else(|| {
                    format!("{key} must be a number from {} to {}", range.start(), range.end())
                })
            };
            let config = Config { max_depth: num("max_depth", 1..=3)?, max_concurrent: num("max_concurrent", 1..=16)? };
            store::save_config(config)?;
            status(app)
        }
        Some("clear_finished") => {
            let mut failed = Vec::new();
            for run in app.runs.all().iter().filter(|r| r.status != Status::Running) {
                match app.api.delete(&run.id).await {
                    Ok(()) => app.runs.remove(&run.id),
                    Err(e) => failed.push(e),
                }
            }
            if failed.is_empty() { status(app) } else { Err(failed.join("; ")) }
        }
        other => Err(format!("unknown action {other:?}")),
    }
}

fn status(app: &App) -> Result<Value, String> {
    let runs: Vec<Value> = app.runs.all().iter().rev().map(Run::to_json).collect();
    Ok(json!({"runs": runs, "personas": store::load_personas()?, "config": store::load_config()}))
}
