//! `config.json` (limits) and `personas.json` (named instructions), both in the working directory.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, path::Path};

const CONFIG: &str = "config.json";
const PERSONAS: &str = "personas.json";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Config {
    pub max_depth: u32,
    pub max_concurrent: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config { max_depth: 1, max_concurrent: 4 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Persona {
    pub name: String,
    pub instructions: String,
    /// `{"allow": [...]}` or `{"deny": [...]}`, passed to the app as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// Reads the config. A missing file is created with the defaults; an invalid one is ignored.
pub fn load_config() -> Config {
    if !Path::new(CONFIG).exists() {
        let config = Config::default();
        if let Err(e) = save_config(config) {
            eprintln!("zro-subagent: {e}");
        }
        return config;
    }
    let config = fs::read_to_string(CONFIG).ok().and_then(|t| serde_json::from_str::<Config>(&t).ok());
    config.filter(|c| c.max_depth >= 1 && c.max_concurrent >= 1).unwrap_or_else(|| {
        eprintln!("zro-subagent: bad {CONFIG}, using the defaults");
        Config::default()
    })
}

pub fn save_config(config: Config) -> Result<(), String> {
    write_atomic(CONFIG, &serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?)
}

/// The persona a new install starts with: reads and searches, never changes anything.
fn default_personas() -> Vec<Persona> {
    vec![Persona {
        name: "researcher".into(),
        instructions: "You are a researcher. Find the answer to the task by reading files and running read-only commands such as ls, grep and git log. Never edit, write, move or delete anything. Finish with a short, concrete report: what you found, where (file paths and line numbers), and what you could not check.".into(),
        tools: Some(serde_json::json!({"deny": ["edit", "write"]})),
        model: None,
        provider: None,
    }]
}

/// Creates `personas.json` with the default persona the first time only: a file that exists,
/// even an empty list the user saved, is theirs.
pub fn ensure_personas() {
    if Path::new(PERSONAS).exists() {
        return;
    }
    if let Err(e) = save_personas(&default_personas()) {
        eprintln!("zro-subagent: {e}");
    }
}

/// No file means no personas; an unreadable one is reported.
pub fn load_personas() -> Result<Vec<Persona>, String> {
    if !Path::new(PERSONAS).exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(PERSONAS).map_err(|e| format!("cannot read {PERSONAS}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("bad {PERSONAS}: {e}"))
}

pub fn save_personas(personas: &[Persona]) -> Result<(), String> {
    write_atomic(PERSONAS, &serde_json::to_string_pretty(personas).map_err(|e| e.to_string())?)
}

/// Writes a temp file in the same folder, then renames it over the old one.
fn write_atomic(file: &str, text: &str) -> Result<(), String> {
    let tmp = format!("{file}.tmp");
    fs::write(&tmp, text).map_err(|e| format!("cannot write {tmp}: {e}"))?;
    fs::rename(&tmp, file).map_err(|e| format!("cannot replace {file}: {e}"))
}

/// Checks a list the page wants to save.
pub fn validate(personas: &[Persona]) -> Result<(), String> {
    let mut seen = Vec::new();
    for p in personas {
        let name = &p.name;
        let ok = (1..=40).contains(&name.len())
            && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !ok {
            return Err(format!("bad persona name {name:?}: use 1-40 lowercase letters, digits, - or _"));
        }
        if seen.contains(&name) {
            return Err(format!("duplicate persona name {name:?}"));
        }
        seen.push(name);
        if p.instructions.trim().is_empty() {
            return Err(format!("persona {name:?} needs instructions"));
        }
        if p.instructions.chars().count() > 20000 {
            return Err(format!("persona {name:?}: instructions are longer than 20000 characters"));
        }
        if let Some(tools) = &p.tools {
            let list = tools.as_object().filter(|o| o.len() == 1).and_then(|o| o.get("allow").or(o.get("deny")));
            let strings = list.and_then(Value::as_array).is_some_and(|a| a.iter().all(Value::is_string));
            if !strings {
                return Err(format!("persona {name:?}: tools must be {{\"allow\": [names]}} or {{\"deny\": [names]}}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn persona(name: &str, tools: Option<Value>) -> Persona {
        Persona { name: name.into(), instructions: "do it".into(), tools, model: None, provider: None }
    }

    #[test]
    fn the_default_persona_is_valid() {
        assert!(validate(&default_personas()).is_ok());
    }

    #[test]
    fn accepts_good_personas() {
        let list = [persona("research_1", Some(json!({"allow": ["read"]}))), persona("b-2", None)];
        assert!(validate(&list).is_ok());
    }

    #[test]
    fn rejects_bad_names_duplicates_and_tools() {
        assert!(validate(&[persona("Bad Name", None)]).is_err());
        assert!(validate(&[persona("", None)]).is_err());
        assert!(validate(&[persona("a", None), persona("a", None)]).is_err());
        assert!(validate(&[persona("a", Some(json!({"allow": [1]})))]).is_err());
        assert!(validate(&[persona("a", Some(json!({"allow": [], "deny": []})))]).is_err());
        let mut empty = persona("a", None);
        empty.instructions = "  ".into();
        assert!(validate(&[empty]).is_err());
    }
}
