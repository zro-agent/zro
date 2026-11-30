//! The subagent runs this process started, and the background tasks that follow them.

use crate::api::Api;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Running,
    Done,
    Failed,
    Cancelled,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone)]
pub struct Run {
    pub id: String,
    pub status: Status,
    pub task: String,
    pub persona: Option<String>,
    pub parent: String,
    pub depth: u32,
    pub error: Option<String>,
    started: Instant,
    started_at: u64,
    ended: Option<Instant>,
}

impl Run {
    pub fn new(id: String, task: String, persona: Option<String>, parent: String, depth: u32) -> Run {
        let started_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        Run { id, status: Status::Running, task, persona, parent, depth, error: None, started: Instant::now(), started_at, ended: None }
    }

    pub fn elapsed_secs(&self) -> u64 {
        self.ended.unwrap_or_else(Instant::now).duration_since(self.started).as_secs()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "status": self.status.name(), "task": self.task, "persona": self.persona,
            "parent": self.parent, "depth": self.depth, "started_at": self.started_at,
            "elapsed_secs": self.elapsed_secs(), "error": self.error,
        })
    }
}

/// Shared between the message loop and the follower tasks. Oldest run first.
#[derive(Clone, Default)]
pub struct Runs(Arc<Mutex<Vec<Run>>>);

impl Runs {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Run>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, id: &str) -> Option<Run> {
        self.lock().iter().find(|r| r.id == id).cloned()
    }

    pub fn all(&self) -> Vec<Run> {
        self.lock().clone()
    }

    pub fn add(&self, run: Run) {
        self.lock().push(run);
    }

    pub fn remove(&self, id: &str) {
        self.lock().retain(|r| r.id != id);
    }

    pub fn running_children(&self, parent: &str) -> Vec<String> {
        self.lock().iter().filter(|r| r.parent == parent && r.status == Status::Running).map(|r| r.id.clone()).collect()
    }

    /// Ends a run that is still running; a run that already ended keeps its status.
    pub fn finish(&self, id: &str, status: Status, error: Option<String>) {
        if let Some(r) = self.lock().iter_mut().find(|r| r.id == id && r.status == Status::Running) {
            r.status = status;
            r.error = error;
            r.ended = Some(Instant::now());
        }
    }
}

/// Follows a child's turn until it ends and records the outcome.
pub async fn follow(api: Api, runs: Runs, id: String) {
    let mut seen = 0usize;
    let mut error: Option<String> = None;
    let mut failures = 0;
    loop {
        if runs.get(&id).is_none_or(|r| r.status != Status::Running) {
            return; // cancelled or cleared meanwhile
        }
        match api.stream(&id, seen).await {
            // No turn is running: it ended before we looked (or never started).
            Ok(res) if res.status().as_u16() == 204 => match api.messages(&id).await {
                Ok((_, false)) => break,
                Ok(_) => {}
                Err(e) => {
                    failures += 1;
                    error = Some(e);
                }
            },
            Ok(res) if res.status().is_success() => {
                if read_events(res, &mut seen, &mut error).await {
                    break;
                }
            }
            Ok(res) => {
                failures += 1;
                error = Some(format!("stream failed: HTTP {}", res.status()));
            }
            Err(e) => {
                failures += 1;
                error = Some(e);
            }
        }
        if failures >= 5 {
            runs.finish(&id, Status::Failed, error);
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    match error {
        Some(e) => runs.finish(&id, Status::Failed, Some(e)),
        None => runs.finish(&id, Status::Done, None),
    }
}

/// Reads SSE events (blocks separated by a blank line). Returns true once `done` arrived;
/// false when the connection ended first, so the caller reconnects from `seen`.
async fn read_events(mut res: reqwest::Response, seen: &mut usize, error: &mut Option<String>) -> bool {
    let mut buf = String::new();
    while let Ok(Some(chunk)) = res.chunk().await {
        buf.push_str(&String::from_utf8_lossy(&chunk).replace('\r', ""));
        while let Some(end) = buf.find("\n\n") {
            let block: String = buf.drain(..end + 2).collect();
            let (mut kind, mut data) = (None, Vec::new());
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("event:") {
                    kind = Some(v.trim().to_string());
                } else if let Some(v) = line.strip_prefix("data:") {
                    data.push(v.trim_start().to_string());
                }
            }
            let Some(kind) = kind else { continue }; // keep-alive comment
            *seen += 1;
            match kind.as_str() {
                "error" => *error = Some(error_text(&data.join("\n"))),
                "done" => return true,
                _ => {}
            }
        }
    }
    false
}

/// An error event's data is JSON: a string, or an object with a message.
fn error_text(data: &str) -> String {
    match serde_json::from_str::<Value>(data) {
        Ok(Value::String(s)) => s,
        Ok(v) => ["message", "error"].iter().find_map(|k| v[k].as_str()).map_or_else(|| v.to_string(), str::to_string),
        Err(_) => data.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, parent: &str) -> Run {
        Run::new(id.into(), "task".into(), None, parent.into(), 1)
    }

    #[test]
    fn finish_only_changes_a_running_run() {
        let runs = Runs::default();
        runs.add(run("a", "p"));
        runs.finish("a", Status::Cancelled, None);
        runs.finish("a", Status::Done, None);
        assert_eq!(runs.get("a").unwrap().status, Status::Cancelled);
    }

    #[test]
    fn running_children_are_per_parent() {
        let runs = Runs::default();
        runs.add(run("a", "p"));
        runs.add(run("b", "p"));
        runs.add(run("c", "q"));
        runs.finish("b", Status::Done, None);
        assert_eq!(runs.running_children("p"), vec!["a".to_string()]);
        runs.remove("a");
        assert!(runs.get("a").is_none());
    }

    #[test]
    fn error_text_reads_the_common_shapes() {
        assert_eq!(error_text("\"boom\""), "boom");
        assert_eq!(error_text("{\"message\":\"bad\"}"), "bad");
        assert_eq!(error_text("plain"), "plain");
    }
}
