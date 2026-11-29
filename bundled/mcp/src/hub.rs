//! The running MCP servers: spawning them, listing their tools, calling them.

use crate::config::ServerConfig;
use futures::future::join_all;
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::RunningService,
    transport::TokioChildProcess,
};
use serde_json::{Map, Value, json};
use std::time::Duration;
use tokio::{process::Command, time::timeout};

/// Overall start-up budget: the host drops a plugin that takes 30s to answer `init`.
const START_DEADLINE: Duration = Duration::from_secs(25);
/// Per tool call; the host itself gives up after the `timeout` we announce (120s).
const CALL_DEADLINE: Duration = Duration::from_secs(110);

pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// A started server. Dropping it kills the child process.
struct Live {
    client: RunningService<RoleClient, ()>,
    tools: Vec<Tool>,
}

pub struct Server {
    pub config: ServerConfig,
    state: Result<Live, String>,
}

/// All configured servers, started or failed.
#[derive(Default)]
pub struct Hub {
    servers: Vec<Server>,
}

impl Hub {
    /// Starts every server concurrently. Each one gets the full deadline in parallel, so a
    /// slow or broken server cannot delay the others.
    pub async fn start(configs: Vec<ServerConfig>) -> Hub {
        let servers = join_all(configs.into_iter().map(|config| async {
            let state = match timeout(START_DEADLINE, connect(&config)).await {
                Ok(result) => result,
                Err(_) => Err(format!("no answer within {}s", START_DEADLINE.as_secs())),
            };
            if let Err(e) = &state {
                eprintln!("zro-mcp: server {} failed: {e}", config.name);
            }
            Server { config, state }
        }))
        .await;
        Hub { servers }
    }

    pub fn servers(&self) -> &[Server] {
        &self.servers
    }

    /// Calls `tool` on `server`; returns the text of the result, or the error text.
    pub async fn call(&self, server: &str, tool: &str, args: &Value) -> Result<String, String> {
        let server = self
            .servers
            .iter()
            .find(|s| s.config.name == server)
            .ok_or_else(|| format!("unknown server {server:?}"))?;
        let live = server.state.as_ref().map_err(|e| format!("server {:?} is not running: {e}", server.config.name))?;
        if !live.tools.iter().any(|t| t.name == tool) {
            return Err(format!("server {:?} has no tool {tool:?}", server.config.name));
        }
        let mut params = CallToolRequestParams::new(tool.to_string());
        match args {
            Value::Object(map) => params = params.with_arguments(map.clone()),
            Value::Null => {}
            _ => return Err("tool arguments must be a JSON object".into()),
        }
        let result = timeout(CALL_DEADLINE, live.client.call_tool(params))
            .await
            .map_err(|_| format!("tool call timed out after {}s", CALL_DEADLINE.as_secs()))?
            .map_err(|e| e.to_string())?;
        // Read the result as plain JSON: only `content` and `isError` matter here.
        let result = serde_json::to_value(result).map_err(|e| e.to_string())?;
        let text = content_text(&result);
        if result["isError"] == true { Err(text) } else { Ok(text) }
    }
}

impl Server {
    pub fn error(&self) -> Option<&str> {
        self.state.as_ref().err().map(String::as_str)
    }

    pub fn tools(&self) -> &[Tool] {
        self.state.as_ref().map_or(&[], |l| &l.tools)
    }

    /// The `status` shape the plugin page reads.
    pub fn status(&self) -> Value {
        let c = &self.config;
        json!({
            "name": c.name, "command": c.command, "args": c.args, "env": c.env,
            "status": if self.error().is_some() { "failed" } else { "running" },
            "error": self.error(),
            "tools": self.tools().iter()
                .map(|t| json!({"name": t.name, "description": t.description}))
                .collect::<Vec<_>>(),
        })
    }
}

/// Spawns the child, runs the MCP handshake and lists its tools.
async fn connect(config: &ServerConfig) -> Result<Live, String> {
    let mut command = Command::new(&config.command);
    command.args(&config.args).envs(&config.env).kill_on_drop(true);
    let transport = TokioChildProcess::new(command).map_err(|e| format!("cannot start: {e}"))?;
    let client = ().serve(transport).await.map_err(|e| format!("handshake failed: {e}"))?;
    let tools = client.list_all_tools().await.map_err(|e| format!("tools/list failed: {e}"))?;
    let tools = tools
        .into_iter()
        .map(|t| Tool {
            name: t.name.to_string(),
            description: t.description.as_deref().unwrap_or_default().to_string(),
            schema: Value::Object(Map::clone(&t.input_schema)),
        })
        .collect();
    Ok(Live { client, tools })
}

/// Joins the text parts of an MCP result with newlines; other parts become `[type]`.
fn content_text(result: &Value) -> String {
    let parts = result["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    parts
        .iter()
        .map(|p| match (p["type"].as_str(), p["text"].as_str()) {
            (Some("text"), Some(text)) => text.to_string(),
            (Some(kind), _) => format!("[{kind}]"),
            _ => "[unknown]".to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_text_and_marks_other_parts() {
        let r = json!({"content":[
            {"type":"text","text":"a"}, {"type":"image","data":"x","mimeType":"image/png"}, {"type":"text","text":"b"}]});
        assert_eq!(content_text(&r), "a\n[image]\nb");
        assert_eq!(content_text(&json!({})), "");
    }
}
