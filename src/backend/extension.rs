use crate::backend::agent::AgentProfile;
use crate::backend::tools::{cap_head, failed, failure, shell};
use crate::backend::workspace::Workspace;
use anyhow::{Context, Result};
use rig_agent::tool::{DynamicTool, ToolOutput};
use rig_core::completion::message::ToolName;
use rig_core::wasm_compat::WasmBoxedFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Longest an extension tool may run before it is killed.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// Reads every `*/agent.json`. Same rule as tools: a broken file is logged and skipped.
pub fn load_agents(dir: &Path) -> Vec<AgentProfile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path().join("agent.json");
        if !path.is_file() {
            continue;
        }
        let parsed = std::fs::read_to_string(&path)
            .context("cannot read agent.json")
            .and_then(|text| Ok(serde_json::from_str::<AgentProfile>(&text)?));
        match parsed {
            Ok(profile) => found.push(profile),
            Err(error) => tracing::warn!(%error, path = %path.display(), "agent extension skipped"),
        }
    }
    found
}

/// One folder under `~/.zro-rig/extensions/`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExtension {
    pub name: String,
    pub description: String,
    pub command: String,
    /// The folder the extension came from, so a relative command resolves against it.
    pub dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolManifest {
    name: String,
    description: String,
    command: String,
    #[serde(default)]
    parameters: Value,
}

/// Reads every `*/tool.json` folder. A broken one is skipped and logged, never fatal:
/// a half-written extension must not stop the server.
pub fn load_all(dir: &Path) -> Vec<ToolExtension> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path().join("tool.json");
        if !path.is_file() {
            continue;
        }
        match read_manifest(&path) {
            Ok(tool) => found.push(tool),
            Err(error) => tracing::warn!(%error, path = %path.display(), "extension skipped"),
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn read_manifest(path: &Path) -> Result<ToolExtension> {
    let text = std::fs::read_to_string(path).context("cannot read tool.json")?;
    let manifest: ToolManifest = serde_json::from_str(&text).context("invalid tool.json")?;
    anyhow::ensure!(
        !manifest.name.trim().is_empty() && manifest.name.chars().count() <= 64,
        "tool name is required and must be at most 64 characters"
    );
    anyhow::ensure!(
        manifest
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        "tool name may only hold letters, digits, _ and -"
    );
    anyhow::ensure!(
        !manifest.description.trim().is_empty() && manifest.description.len() <= 500,
        "tool description is required and must be at most 500 characters"
    );
    anyhow::ensure!(
        !manifest.command.trim().is_empty(),
        "tool command is required"
    );
    let dir = path
        .parent()
        .expect("manifest path has a folder")
        .to_path_buf();
    Ok(ToolExtension {
        name: manifest.name,
        description: manifest.description,
        command: manifest.command,
        dir,
    })
}

impl ToolExtension {
    /// The callable tool. Arguments are substituted into `{name}` placeholders in the
    /// command, then it runs through the shell inside the workspace.
    pub fn build(&self, workspace: &Workspace, parameters: Value) -> DynamicTool {
        let command = self.command.clone();
        let dir = self.dir.clone();
        let parameters = if parameters.is_null() {
            json!({"type": "object", "properties": {}})
        } else {
            parameters
        };
        let workspace = workspace.clone();
        DynamicTool::new(
            ToolName::new(self.name.clone()).expect("extension names are checked"),
            self.description.clone(),
            parameters,
            move |args: Value| -> WasmBoxedFuture<'static, Result<ToolOutput, _>> {
                let command = command.clone();
                let dir = dir.clone();
                let workspace = workspace.clone();
                Box::pin(async move {
                    let mut line = command.clone();
                    for (key, value) in args.as_object().cloned().unwrap_or_default() {
                        let value = match value {
                            Value::String(text) => text,
                            other => other.to_string(),
                        };
                        line = line.replace(&format!("{{{key}}}"), &quote(&value));
                    }
                    let run = tokio::process::Command::new(shell())
                        .arg("-c")
                        .arg(&line)
                        .current_dir(workspace.root())
                        .env("ZRO_EXTENSION_DIR", &dir)
                        .kill_on_drop(true)
                        .output();
                    let output = match tokio::time::timeout(COMMAND_TIMEOUT, run).await {
                        Ok(result) => {
                            result.map_err(|e| failure(format!("cannot run tool: {e}")))?
                        }
                        Err(_) => {
                            return Err(failure(format!(
                                "tool timed out after {}s",
                                COMMAND_TIMEOUT.as_secs()
                            )));
                        }
                    };
                    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    if !stderr.trim().is_empty() {
                        if !text.is_empty() && !text.ends_with('\n') {
                            text.push('\n');
                        }
                        text.push_str(&stderr);
                    }
                    if !output.status.success() {
                        return Err(failure(format!(
                            "tool exited with {}: {}",
                            output.status.code().unwrap_or(-1),
                            text.trim()
                        )));
                    }
                    if text.trim().is_empty() {
                        text = "(no output)".to_string();
                    }
                    Ok(ToolOutput::text(cap_head(&text)))
                })
            },
        )
    }
}

/// Single-quotes a value for the shell so an argument cannot inject a command.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::{load_all, quote};

    #[test]
    fn shell_quotes_cannot_break_out() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn an_agent_file_is_read_from_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("reviewer")).unwrap();
        std::fs::write(
            dir.path().join("reviewer/agent.json"),
            r#"{"id":"reviewer","name":"Reviewer","description":"Reviews Rust","model":"m",
                "instructions":"Review carefully"}"#,
        )
        .unwrap();
        let agents = super::load_agents(dir.path());
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id, "reviewer");
    }

    #[test]
    fn a_broken_manifest_is_skipped_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("good")).unwrap();
        std::fs::create_dir_all(dir.path().join("bad")).unwrap();
        std::fs::write(
            dir.path().join("good/tool.json"),
            r#"{"name":"git_log","description":"Recent commits","command":"git log -n {count}"}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("bad/tool.json"), r#"{"name":""}"#).unwrap();

        let tools = load_all(dir.path());
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "git_log");
    }
}
