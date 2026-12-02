//! What the module keeps, in `state.json` in its own folder: a short log of recent turns and
//! the rules proposed from it. Nothing is written into the user's project.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Recent turns kept per folder.
const MAX_TURNS: usize = 30;
const MAX_CALLS: usize = 20;
pub const MAX_RULE_CHARS: usize = 300;
/// The most approved rules a folder's turns carry.
pub const MAX_APPROVED: usize = 15;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub workspace: String,
    pub session_id: String,
    pub model: String,
    pub provider: String,
    pub message: String,
    pub reply: String,
    pub status: String,
    pub error: String,
    /// One line per tool call: its name, arguments and how its output ended.
    pub calls: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Proposed,
    Approved,
    /// Kept so the same rule is not proposed again.
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: u64,
    pub workspace: String,
    pub text: String,
    /// What in the turns led to it.
    pub why: String,
    pub status: Status,
}

/// A proposed new version of a script, waiting for the person.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fix {
    pub id: u64,
    pub module: String,
    pub file: String,
    /// The script the proposal was written against.
    pub before: String,
    pub after: String,
    pub why: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub turns: Vec<Turn>,
    pub rules: Vec<Rule>,
    pub fixes: Vec<Fix>,
    /// What reviews run on; the reviewed chat's own model when empty.
    pub model: String,
    pub provider: String,
    next_id: u64,
}

fn head(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Errors sit at the end of command output.
fn tail(text: &str, max: usize) -> String {
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

impl Turn {
    /// From a `turn_ended` event, cut to what a review needs.
    pub fn from_event(context: &Value, payload: &Value) -> Self {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let calls = payload["calls"].as_array().into_iter().flatten().take(MAX_CALLS).map(|call| {
            format!("{} {} => {}", text(&call["name"]), head(&text(&call["args"]), 200), tail(&text(&call["result"]), 300))
        });
        Self {
            workspace: text(&context["workspace"]),
            session_id: text(&context["session_id"]),
            model: text(&context["model"]),
            provider: text(&context["provider"]),
            message: head(&text(&payload["message"]), 600),
            reply: head(&text(&payload["reply"]), 400),
            status: text(&payload["status"]),
            error: head(&text(&payload["error"]), 300),
            calls: calls.collect(),
        }
    }
}

impl State {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    /// Written beside and renamed over, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let temporary: PathBuf = path.with_extension("new");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&temporary, text)
            .and_then(|()| std::fs::rename(&temporary, path))
            .map_err(|e| format!("cannot save {}: {e}", path.display()))
    }

    pub fn log(&mut self, turn: Turn) {
        let workspace = turn.workspace.clone();
        self.turns.push(turn);
        let mut extra = self.turns.iter().filter(|turn| turn.workspace == workspace).count().saturating_sub(MAX_TURNS);
        self.turns.retain(|turn| {
            let drop = extra > 0 && turn.workspace == workspace;
            extra -= usize::from(drop);
            !drop
        });
    }

    /// Adds a proposal unless the folder already has that rule, in any state.
    pub fn propose(&mut self, workspace: &str, text: &str, why: &str) -> bool {
        let text = head(text.trim(), MAX_RULE_CHARS);
        let known = self.rules.iter().any(|rule| rule.workspace == workspace && rule.text.eq_ignore_ascii_case(&text));
        if text.is_empty() || known {
            return false;
        }
        self.next_id += 1;
        self.rules.push(Rule { id: self.next_id, workspace: workspace.into(), text, why: head(why.trim(), 500), status: Status::Proposed });
        true
    }

    /// Keeps one waiting proposal per script, the newest.
    pub fn propose_fix(&mut self, mut fix: Fix) {
        self.next_id += 1;
        fix.id = self.next_id;
        self.fixes.retain(|other| (&other.module, &other.file) != (&fix.module, &fix.file));
        self.fixes.push(fix);
    }

    /// The person's decision on a rule, possibly with their own wording.
    pub fn decide(&mut self, id: u64, status: Status, text: Option<&str>) -> Result<(), String> {
        let workspace = self.rules.iter().find(|rule| rule.id == id).ok_or("that rule is gone")?.workspace.clone();
        let others = self.approved(&workspace).iter().filter(|rule| rule.id != id).count();
        if status == Status::Approved && others >= MAX_APPROVED {
            return Err(format!("a folder holds at most {MAX_APPROVED} approved rules; remove one first"));
        }
        let rule = self.rules.iter_mut().find(|rule| rule.id == id).ok_or("that rule is gone")?;
        if let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) {
            rule.text = head(text, MAX_RULE_CHARS);
        }
        rule.status = status;
        Ok(())
    }

    pub fn approved(&self, workspace: &str) -> Vec<&Rule> {
        self.rules.iter().filter(|rule| rule.workspace == workspace && rule.status == Status::Approved).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn(workspace: &str, message: &str) -> Turn {
        Turn::from_event(&json!({"workspace": workspace}), &json!({"message": message, "status": "ok"}))
    }

    #[test]
    fn only_the_newest_turns_of_a_folder_are_kept() {
        let mut state = State::default();
        state.log(turn("other", "keep me"));
        for number in 0..MAX_TURNS + 3 {
            state.log(turn("here", &number.to_string()));
        }
        assert_eq!(state.turns.len(), MAX_TURNS + 1);
        assert_eq!(state.turns[0].message, "keep me");
        assert_eq!(state.turns[1].message, "3");
    }

    #[test]
    fn a_rule_takes_effect_only_once_approved_and_is_not_proposed_twice() {
        let mut state = State::default();
        assert!(state.propose("here", "Run the tests", "they failed"));
        assert!(state.approved("here").is_empty());
        let id = state.rules[0].id;
        state.decide(id, Status::Rejected, None).unwrap();
        assert!(!state.propose("here", "run the TESTS", "again"));
        state.decide(id, Status::Approved, Some("Run cargo test")).unwrap();
        assert_eq!(state.approved("here")[0].text, "Run cargo test");
        assert!(state.approved("other").is_empty());
        assert!(state.decide(99, Status::Approved, None).is_err());
    }

    #[test]
    fn a_tool_calls_line_keeps_the_end_of_its_output() {
        let long = format!("{}error: boom", "x".repeat(1000));
        let turn = Turn::from_event(&json!({}), &json!({"calls": [{"name": "bash", "args": "{}", "result": long}]}));
        assert!(turn.calls[0].starts_with("bash {} => ") && turn.calls[0].ends_with("error: boom"));
    }
}
