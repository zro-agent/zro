//! zro-skills: written how-tos the agent loads when a task calls for one.
//!
//! A skill is a folder holding `SKILL.md`, in `~/.zroagent/skills/` or in a chat folder's
//! `.zro/skills/`. Each turn the model is told the names; it reads one with `use_skill`, and
//! the person runs one by starting a message with `/name`. Skills are read afresh every
//! time, so adding one needs no reload.
//!
//! zrocore speaks JSON lines to this process (one reply line per message).

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The composer's own command; a skill cannot take its name.
const RESERVED: &str = "compact";
const MAX_SKILL_BYTES: usize = 50 * 1024;
const MAX_DESCRIPTION_CHARS: usize = 200;

struct Skill {
    description: String,
    body: String,
    folder: PathBuf,
}

/// `name` and `description` from the front matter, and the text after it.
fn parse(text: &str) -> (Option<&str>, Option<&str>, &str) {
    let Some((front, body)) = text.strip_prefix("---").and_then(|rest| rest.split_once("\n---")) else {
        return (None, None, text);
    };
    let field = |key: &str| {
        let value = front.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
        Some(value.trim().trim_matches(['"', '\''])).filter(|value| !value.is_empty())
    };
    (field("name"), field("description"), body.trim_start_matches(['-', '\r', '\n']))
}

/// Every skill under these folders by name; a later folder wins over an earlier one.
fn find(roots: &[PathBuf]) -> BTreeMap<String, Skill> {
    let mut skills = BTreeMap::new();
    for folder in roots.iter().flat_map(|root| std::fs::read_dir(root).into_iter().flatten().flatten()).map(|entry| entry.path()) {
        let Ok(text) = std::fs::read_to_string(folder.join("SKILL.md")) else {
            continue;
        };
        let (name, description, body) = parse(&text);
        let Some(name) = name.map(str::to_string).or_else(|| folder.file_name()?.to_str().map(str::to_string)) else {
            continue;
        };
        // The name is typed after `/`, so it is one plain word.
        if name == RESERVED || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
            eprintln!("skills: `{name}` is not a usable name; skipped {}", folder.display());
            continue;
        }
        let first_line = || body.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#'));
        let description = description.or_else(first_line).unwrap_or_default().chars().take(MAX_DESCRIPTION_CHARS).collect();
        let mut end = body.len().min(MAX_SKILL_BYTES);
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        skills.insert(name, Skill { description, body: body[..end].to_string(), folder });
    }
    skills
}

/// The person's own skills, then the chat folder's.
fn roots(context: &Value) -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let mut roots = vec![Path::new(&home).join(".zroagent").join("skills")];
    if let Some(folder) = context["workspace"].as_str().filter(|folder| !folder.is_empty()) {
        roots.push(Path::new(folder).join(".zro").join("skills"));
    }
    roots
}

fn loaded(name: &str, skill: &Skill) -> String {
    format!("The skill `{name}` (its files are in {}):\n\n{}", skill.folder.display(), skill.body)
}

fn handle(message: &Value, skills: impl Fn() -> BTreeMap<String, Skill>) -> Value {
    let allow = json!({"action": "allow"});
    match message["type"].as_str() {
        Some("init") => json!({
            "name": "skills",
            "hooks": ["before_turn", "commands"],
            "tools": [{
                "name": "use_skill",
                "description": "Load a skill's instructions by name. Do this before a task one of the listed skills covers.",
                "parameters": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
            }],
        }),
        Some("tool") => {
            let name = message["args"]["name"].as_str().unwrap_or_default();
            match skills().get(name) {
                Some(skill) => json!({"result": loaded(name, skill)}),
                None => json!({"error": format!("no skill named {name}")}),
            }
        }
        Some("event") if message["event"] == "commands" => {
            let commands: Vec<Value> =
                skills().iter().map(|(name, skill)| json!({"name": name, "description": skill.description})).collect();
            json!({"action": "modify", "payload": {"commands": commands}})
        }
        // A child chat (another module's work) is left alone.
        Some("event") if message["event"] == "before_turn" && !message["context"]["parent"].is_string() => {
            let skills = skills();
            let typed = message["payload"]["message"].as_str().unwrap_or_default();
            let invoked = typed.strip_prefix('/').map(|rest| rest.split_once(char::is_whitespace).unwrap_or((rest, "")));
            if let Some((name, rest)) = invoked {
                if let Some(skill) = skills.get(name) {
                    // The person asked for it, so it takes the place of what they typed.
                    let text = format!("Follow this skill. {}\n\nMy request: {}", loaded(name, skill), rest.trim());
                    return json!({"action": "modify", "payload": {"message": text}});
                }
            }
            if skills.is_empty() {
                return allow;
            }
            let listed: Vec<String> = skills.iter().map(|(name, skill)| format!("- {name}: {}", skill.description)).collect();
            let text = format!("Skills you can load with use_skill:\n{}", listed.join("\n"));
            json!({"action": "modify", "payload": {"context": text}})
        }
        _ => allow,
    }
}

fn main() {
    let mut stdout = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&message, || find(&roots(&message["context"]))),
            Err(e) => json!({"error": format!("bad JSON: {e}")}),
        };
        if writeln!(stdout, "{reply}").and_then(|()| stdout.flush()).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_are_found_listed_loaded_and_run_by_slash() {
        let root = std::env::temp_dir().join(format!("zro-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (folder, text) in [
            ("mine/review", "---\nname: review\ndescription: \"Check a diff\"\n---\nRead the diff.\n"),
            ("mine/plain", "# Title\n\nShip it carefully.\n"),
            ("project/other-folder", "---\nname: review\n---\nThe project's way.\n"),
            ("project/compact", "reserved"),
            ("project/two words", "bad name"),
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("SKILL.md"), text).unwrap();
        }
        let skills = || find(&[root.join("mine"), root.join("project")]);
        assert_eq!(skills().keys().collect::<Vec<_>>(), ["plain", "review"]);
        assert_eq!(skills()["plain"].description, "Ship it carefully.");
        assert_eq!(skills()["review"].description, "The project's way.", "the project's wins");

        let turn = |message: &str| handle(&json!({"type": "event", "event": "before_turn", "payload": {"message": message}, "context": {}}), skills);
        let run = turn("/review the last commit")["payload"]["message"].as_str().unwrap().to_string();
        assert!(run.contains("The project's way.") && run.ends_with("My request: the last commit"), "{run}");
        assert!(turn("hello")["payload"]["context"].as_str().unwrap().contains("- plain: Ship it carefully."));
        assert!(turn("/unknown")["payload"]["message"].is_null(), "an unknown command is left as typed");
        assert!(handle(&json!({"type": "tool", "args": {"name": "nope"}}), skills)["error"].is_string());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
