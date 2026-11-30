//! `servers.json`: the list of MCP servers the user configured, and its validation.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

const FILE: &str = "servers.json";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    /// A local server: this program is started and spoken to over stdio.
    #[serde(default)]
    pub command: String,
    /// A remote server: its streamable HTTP endpoint. Set this or `command`, not both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// May hold secrets: never log it.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
struct File {
    servers: Vec<ServerConfig>,
}

/// Reads `servers.json` from the working directory, creating an empty one if missing.
pub fn load() -> Result<Vec<ServerConfig>, String> {
    if !Path::new(FILE).exists() {
        save(&[])?;
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(FILE).map_err(|e| format!("cannot read {FILE}: {e}"))?;
    let file: File = serde_json::from_str(&text).map_err(|e| format!("bad {FILE}: {e}"))?;
    Ok(file.servers)
}

/// Writes atomically: a temp file in the same folder, then a rename over the old one.
pub fn save(servers: &[ServerConfig]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&File { servers: servers.to_vec() })
        .map_err(|e| e.to_string())?;
    let tmp = format!("{FILE}.tmp");
    fs::write(&tmp, text).map_err(|e| format!("cannot write {tmp}: {e}"))?;
    fs::rename(&tmp, FILE).map_err(|e| format!("cannot replace {FILE}: {e}"))
}

/// Checks a list the page wants to save. Names must be usable as the `server.` tool prefix.
pub fn validate(servers: &[ServerConfig]) -> Result<(), String> {
    let mut seen = Vec::new();
    for s in servers {
        let name = &s.name;
        let ok = (1..=40).contains(&name.len())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !ok {
            return Err(format!(
                "bad server name {name:?}: use 1-40 lowercase letters, digits, - or _"
            ));
        }
        if seen.contains(&name) {
            return Err(format!("duplicate server name {name:?}"));
        }
        seen.push(name);
        let remote = s.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
        match (remote, s.command.trim().is_empty()) {
            (Some(_), false) => return Err(format!("server {name:?} has both a command and a url: use one")),
            (Some(url), true) if !(url.starts_with("http://") || url.starts_with("https://")) => {
                return Err(format!("server {name:?}: the url must start with http:// or https://"));
            }
            (None, true) => return Err(format!("server {name:?} has no command or url")),
            _ => {}
        }
    }
    Ok(())
}

/// Splits a host tool name `server.tool` at the first dot (server names contain none,
/// tool names may).
pub fn split_tool_name(full: &str) -> Option<(&str, &str)> {
    full.split_once('.').filter(|(s, t)| !s.is_empty() && !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(name: &str, command: &str) -> ServerConfig {
        ServerConfig { name: name.into(), command: command.into(), url: None, args: vec![], env: Default::default() }
    }

    #[test]
    fn accepts_good_names() {
        assert!(validate(&[server("fs", "npx"), server("my-db_2", "x")]).is_ok());
    }

    #[test]
    fn rejects_bad_names_duplicates_and_empty_commands() {
        for bad in ["", "Fs", "a.b", "a b", &"x".repeat(41)] {
            assert!(validate(&[server(bad, "npx")]).is_err(), "{bad:?}");
        }
        assert!(validate(&[server("a", "x"), server("a", "y")]).is_err());
        assert!(validate(&[server("a", "  ")]).is_err());
    }

    #[test]
    fn a_server_is_local_or_remote_not_both() {
        let remote = |url: &str, command: &str| ServerConfig { url: Some(url.into()), ..server("r", command) };
        assert!(validate(&[remote("https://example.com/mcp", "")]).is_ok());
        assert!(validate(&[remote("https://example.com/mcp", "npx")]).is_err());
        assert!(validate(&[remote("ftp://example.com", "")]).is_err());
        assert!(validate(&[remote("  ", "")]).is_err());
    }

    #[test]
    fn splits_on_first_dot() {
        assert_eq!(split_tool_name("fs.read"), Some(("fs", "read")));
        assert_eq!(split_tool_name("fs.read.file"), Some(("fs", "read.file")));
        assert_eq!(split_tool_name("nodot"), None);
        assert_eq!(split_tool_name(".x"), None);
        assert_eq!(split_tool_name("x."), None);
    }
}
