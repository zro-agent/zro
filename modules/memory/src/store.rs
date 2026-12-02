//! The facts: one JSON line each, appended and never rewritten. A newer fact names the one
//! it replaces, so history stays readable.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// The most text one recall hands the model, about a thousand tokens.
const RECALL_CHARS: usize = 4_000;
const MAX_FACT_CHARS: usize = 500;
/// Words too common to say what a message is about.
const COMMON: [&str; 28] = [
    "the", "and", "for", "are", "was", "with", "that", "this", "you", "your", "can", "how", "what", "why", "when", "where", "does",
    "have", "has", "use", "from", "not", "but", "please", "should", "would", "will", "about",
];

/// Keeps a read and the append that depends on it together.
static WRITING: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fact {
    pub id: String,
    pub subject: String,
    pub text: String,
    /// Seconds since 1970.
    pub created: u64,
    /// The id of the fact this one replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
}

/// Where a chat's facts live: in its folder, or beside the module for a chat without one.
pub fn file(workspace: Option<&str>) -> PathBuf {
    match workspace.filter(|path| !path.is_empty()) {
        Some(folder) => Path::new(folder).join(".zro").join("memory.jsonl"),
        None => PathBuf::from("memory.jsonl"),
    }
}

/// The facts still in force, oldest first. A line someone broke by hand is skipped.
pub fn current(file: &Path) -> Vec<Fact> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let facts: Vec<Fact> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let replaced: HashSet<String> = facts.iter().filter_map(|fact| fact.supersedes.clone()).collect();
    // An empty fact is a forgotten one: it replaces something and says nothing.
    facts.into_iter().filter(|fact| !replaced.contains(&fact.id) && !fact.text.is_empty()).collect()
}

/// Saves a fact. The same subject replaces what was known about it; the same words again
/// change nothing. Returns whether anything was written.
pub fn remember(file: &Path, subject: &str, text: &str) -> Result<bool, String> {
    let (subject, text) = (subject.trim(), text.trim());
    if subject.is_empty() || text.is_empty() {
        return Err("a fact needs a subject and text".into());
    }
    if subject.chars().count() + text.chars().count() > MAX_FACT_CHARS {
        return Err(format!("a fact is at most {MAX_FACT_CHARS} characters"));
    }
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let known = current(file).into_iter().find(|fact| fact.subject.to_lowercase() == subject.to_lowercase());
    if known.as_ref().is_some_and(|fact| fact.text == text) {
        return Ok(false);
    }
    append(file, subject, text, known.map(|fact| fact.id))?;
    Ok(true)
}

/// Takes a fact out of force. Its lines stay in the file as history.
pub fn forget(file: &Path, id: &str) -> Result<(), String> {
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let fact = current(file).into_iter().find(|fact| fact.id == id).ok_or("that fact is no longer there")?;
    append(file, &fact.subject, "", Some(fact.id))
}

fn append(file: &Path, subject: &str, text: &str, supersedes: Option<String>) -> Result<(), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let fact = Fact {
        id: format!("{:x}", now.as_nanos()),
        subject: subject.into(),
        text: text.into(),
        created: now.as_secs(),
        supersedes,
    };
    let write = || -> std::io::Result<()> {
        if let Some(parent) = file.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let line = serde_json::to_string(&fact)?;
        writeln!(std::fs::OpenOptions::new().create(true).append(true).open(file)?, "{line}")
    };
    write().map_err(|e| format!("cannot save to {}: {e}", file.display()))
}

/// The words that carry meaning, lowercased, with a plural `s` dropped.
fn words(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() >= 3 && !COMMON.contains(word))
        .map(|word| word.strip_suffix('s').filter(|stem| stem.len() >= 3).unwrap_or(word).to_string())
        .collect()
}

/// The facts sharing words with `query`, best first, within the recall budget.
// shortcut: keyword matching misses paraphrases; add embeddings when known facts stop turning up.
pub fn search(file: &Path, query: &str, limit: usize) -> Vec<Fact> {
    let asked = words(query);
    let mut scored: Vec<(usize, Fact)> = current(file)
        .into_iter()
        .map(|fact| {
            // A word in the subject counts double: it is what the fact is about.
            let score = asked.intersection(&words(&fact.subject)).count() * 2 + asked.intersection(&words(&fact.text)).count();
            (score, fact)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.created.cmp(&a.1.created)));
    let mut used = 0;
    scored
        .into_iter()
        .map(|(_, fact)| fact)
        .take(limit)
        .take_while(|fact| {
            used += fact.subject.len() + fact.text.len();
            used <= RECALL_CHARS
        })
        .collect()
}

pub fn listed(facts: &[Fact]) -> String {
    facts.iter().map(|fact| format!("- {}: {}", fact.subject, fact.text)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zro-memory-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        file(Some(dir.to_str().unwrap()))
    }

    #[test]
    fn a_new_fact_on_a_subject_replaces_the_old_and_keeps_its_history() {
        let file = temporary("replace");
        assert!(remember(&file, "database", "uses SQLite").unwrap());
        assert!(!remember(&file, "Database", "uses SQLite").unwrap(), "nothing new");
        assert!(remember(&file, "Database", "uses Postgres").unwrap());
        assert_eq!(listed(&current(&file)), "- Database: uses Postgres");
        assert_eq!(std::fs::read_to_string(&file).unwrap().lines().count(), 2);
        assert!(remember(&file, " ", "x").is_err());
    }

    #[test]
    fn a_forgotten_fact_is_gone_until_learned_again() {
        let file = temporary("forget");
        remember(&file, "editor", "uses helix").unwrap();
        let id = current(&file)[0].id.clone();
        forget(&file, &id).unwrap();
        assert!(current(&file).is_empty());
        assert!(forget(&file, &id).is_err());
        assert!(remember(&file, "editor", "uses helix").unwrap());
        assert_eq!(current(&file).len(), 1);
    }

    #[test]
    fn search_finds_by_shared_words_and_ignores_common_ones() {
        let file = temporary("search");
        remember(&file, "indentation", "the user prefers tabs").unwrap();
        remember(&file, "database", "the project uses Postgres").unwrap();
        assert_eq!(listed(&search(&file, "which tab width for indentation?", 5)), "- indentation: the user prefers tabs");
        assert!(search(&file, "what is the", 5).is_empty());
    }
}
