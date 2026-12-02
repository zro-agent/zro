use crate::backend::workspace::Workspace;
use rig_agent::tool::{DynamicTool, ToolErrorKind, ToolExecutionError, ToolOutput};
use rig_core::completion::message::ToolName;
use rig_core::wasm_compat::WasmBoxedFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::time::Duration;


/// Same limits pi uses, so a big file or log cannot flood the model.
const MAX_OUTPUT_BYTES: usize = 50 * 1024;
const MAX_OUTPUT_LINES: usize = 2_000;
const DEFAULT_READ_LINES: usize = 2_000;
/// Longest command run time before it is killed.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// What a tool is called and what it does.
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    /// Builds the callable tool bound to one workspace.
    build: fn(Workspace) -> DynamicTool,
}

/// The built-in tools, bound to one workspace directory.
pub struct ToolSet {
    workspace: Workspace,
}

impl ToolSet {
    pub fn new(workspace: &Workspace) -> Self {
        Self {
            workspace: workspace.clone(),
        }
    }

    /// The built-in tools. Known without a folder, so the settings page can always list them.
    pub fn specs() -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "read",
                description: "Read a file from the workspace, or one window of it.",
                build: read,
            },
            ToolSpec {
                name: "bash",
                description: "Run a shell command inside the workspace.",
                build: bash,
            },
            ToolSpec {
                name: "edit",
                description: "Replace one exact snippet in a workspace file.",
                build: edit,
            },
            ToolSpec {
                name: "write",
                description: "Write a whole file into the workspace.",
                build: write,
            },
        ]
    }

    pub fn tools(&self) -> Vec<DynamicTool> {
        Self::specs()
            .into_iter()
            .map(|spec| (spec.build)(self.workspace.clone()))
            .collect()
    }
}

fn tool(
    name: &str,
    description: &str,
    parameters: Value,
    handler: impl Fn(Value) -> WasmBoxedFuture<'static, Result<ToolOutput, ToolExecutionError>>
    + Send
    + Sync
    + 'static,
) -> DynamicTool {
    DynamicTool::new(
        ToolName::new(name).expect("tool names are constant"),
        description,
        parameters,
        handler,
    )
}

pub(crate) fn failure(message: impl Into<String>) -> ToolExecutionError {
    ToolExecutionError::new(ToolErrorKind::Other, message)
}

pub(crate) fn failed(error: impl std::fmt::Display) -> ToolExecutionError {
    failure(error.to_string())
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, ToolExecutionError> {
    serde_json::from_value(args).map_err(|error| failure(format!("invalid arguments: {error}")))
}

/// Keeps the head of a listing within pi's byte and line budget.
pub(crate) fn cap_head(text: &str) -> String {
    let mut out = String::new();
    let mut lines = 0;
    for line in text.lines() {
        if lines == MAX_OUTPUT_LINES || out.len() + line.len() + 1 > MAX_OUTPUT_BYTES {
            out.push_str("\n[output truncated; narrow the request to see more]");
            break;
        }
        if lines > 0 {
            out.push('\n');
        }
        out.push_str(line);
        lines += 1;
    }
    out
}

/// Keeps the tail, where command errors and log endings live.
pub(crate) fn cap_tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(MAX_OUTPUT_LINES);
    let mut out = String::new();
    if start > 0 {
        out.push_str("[earlier lines truncated]\n");
    }
    for line in &lines[start..] {
        out.push_str(line);
        out.push('\n');
    }
    if out.len() > MAX_OUTPUT_BYTES {
        out = out[out.len() - MAX_OUTPUT_BYTES..].to_string();
        out.insert_str(0, "[earlier output truncated]\n");
    }
    out.trim_end().to_string()
}

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

fn read(workspace: Workspace) -> DynamicTool {
    tool(
        "read",
        "Read a text file from the workspace. Returns numbered lines, at most 2000 by default; use offset (1-based line) and limit for large files.",
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the workspace."},
                "offset": {"type": "integer", "description": "First line to return, 1-based."},
                "limit": {"type": "integer", "description": "Number of lines to return."}
            },
            "required": ["path"]
        }),
        move |args| {
            let workspace = workspace.clone();
            Box::pin(async move {
                let args: ReadArgs = parse_args(args)?;
                let path = workspace.resolve(&args.path).map_err(failed)?;
                let file = std::fs::File::open(&path)
                    .map_err(|e| failure(format!("cannot read {}: {e}", args.path)))?;
                let start = args.offset.unwrap_or(1).max(1) - 1;
                let limit = args.limit.unwrap_or(DEFAULT_READ_LINES);
                // Streams the file so only the requested window is held in memory.
                let mut out = String::new();
                for (index, line) in BufReader::new(file)
                    .lines()
                    .skip(start)
                    .take(limit)
                    .enumerate()
                {
                    let line =
                        line.map_err(|e| failure(format!("cannot read {}: {e}", args.path)))?;
                    out.push_str(&format!("{:>5}\t{}\n", start + index + 1, line));
                }
                if out.is_empty() {
                    return Ok(ToolOutput::text(format!(
                        "{} has no lines at or after {}",
                        args.path,
                        start + 1
                    )));
                }
                Ok(ToolOutput::text(cap_head(&out)))
            })
        },
    )
}

#[derive(Deserialize)]
struct BashArgs {
    command: String,
    #[serde(default)]
    #[allow(dead_code)]
    description: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

fn bash(workspace: Workspace) -> DynamicTool {
    // The name stays `bash` everywhere, so hooks and tool lists work on every OS.
    let description = if cfg!(windows) {
        "Run a PowerShell command in the workspace (this machine is Windows, so write PowerShell, not bash) and return its output and exit status. Use it to list files, search, build or run tests. Output is truncated to the last 2000 lines."
    } else {
        "Run a bash command in the workspace and return its output and exit status. Use it to list files, search with rg, build or run tests. Output is truncated to the last 2000 lines."
    };
    tool(
        "bash",
        description,
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "The command to run."},
                "description": {"type": "string", "description": "What the command does, in five words."},
                "timeout_ms": {"type": "integer", "description": "Timeout in milliseconds; defaults to 120000."}
            },
            "required": ["command"]
        }),
        move |args| {
            let workspace = workspace.clone();
            Box::pin(async move {
                let args: BashArgs = parse_args(args)?;
                let timeout = args
                    .timeout_ms
                    .map(Duration::from_millis)
                    .unwrap_or(COMMAND_TIMEOUT);
                let (program, flags) = shell();
                let run = tokio::process::Command::new(program)
                    .args(flags)
                    .arg(script(&args.command, cfg!(windows)))
                    .current_dir(plain_path(workspace.root()))
                    .kill_on_drop(true)
                    .output();
                let output = match tokio::time::timeout(timeout, run).await {
                    Ok(result) => {
                        result.map_err(|e| failure(format!("cannot run command: {e}")))?
                    }
                    Err(_) => {
                        return Err(failure(format!(
                            "command timed out after {}s",
                            timeout.as_secs()
                        )));
                    }
                };
                let mut text = String::from_utf8_lossy(&output.stdout).to_string();
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stderr.is_empty() {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&stderr);
                }
                let status = output.status.code().unwrap_or(-1);
                if text.trim().is_empty() {
                    text = "(no output)".to_string();
                }
                Ok(ToolOutput::text(format!(
                    "{}\n[exit status: {status}]",
                    cap_tail(&text)
                )))
            })
        },
    )
}

/// The program that runs one command line on this OS, and the flags before the command.
/// Neither choice reads aliases or startup files.
fn shell() -> (&'static str, &'static [&'static str]) {
    if cfg!(windows) {
        // PowerShell 7 when installed, else the one every Windows ships with.
        let modern = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("pwsh.exe").is_file()));
        let program = if modern { "pwsh.exe" } else { "powershell.exe" };
        return (program, &["-NoProfile", "-NonInteractive", "-Command"]);
    }
    let bash = ["/bin/bash", "/usr/bin/bash"].into_iter().find(|path| std::path::Path::new(path).exists());
    (bash.unwrap_or("/bin/sh"), &["-c"])
}

/// What the shell is handed. PowerShell alone exits 0 or 1 and writes the console's code
/// page, so it is told to write UTF-8 and to pass on a failed program's exit status.
fn script(command: &str, windows: bool) -> String {
    if !windows {
        return command.to_string();
    }
    format!(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8\n{command}\nif (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}"
    )
}

/// Windows canonical paths start `\\?\`, which shells and many programs cannot work in.
fn plain_path(path: &std::path::Path) -> std::path::PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        // A network share (`\\?\UNC\...`) keeps its form.
        Some(rest) if !rest.starts_with("UNC") => rest.into(),
        _ => path.to_path_buf(),
    }
}

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    old_text: String,
    new_text: String,
}

fn edit(workspace: Workspace) -> DynamicTool {
    tool(
        "edit",
        "Replace one exact occurrence of old_text with new_text in a workspace file. Fails when old_text is missing or appears more than once, so include enough surrounding text to make it unique.",
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the workspace."},
                "old_text": {"type": "string", "description": "Exact text to replace."},
                "new_text": {"type": "string", "description": "Replacement text."}
            },
            "required": ["path", "old_text", "new_text"]
        }),
        move |args| {
            let workspace = workspace.clone();
            Box::pin(async move {
                let args: EditArgs = parse_args(args)?;
                if args.old_text == args.new_text {
                    return Ok(ToolOutput::text("No change: old_text equals new_text."));
                }
                let path = workspace.resolve(&args.path).map_err(failed)?;
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| failure(format!("cannot read {}: {e}", args.path)))?;
                // `read` shows lines without their endings, so a snippet for a CRLF file arrives with bare LF.
                let (mut old_text, mut new_text) = (args.old_text, args.new_text);
                if text.contains("\r\n") && !text.contains(&old_text) {
                    let crlf = |snippet: &str| snippet.replace("\r\n", "\n").replace('\n', "\r\n");
                    (old_text, new_text) = (crlf(&old_text), crlf(&new_text));
                }
                let count = text.matches(&old_text).count();
                match count {
                    0 => return Err(failure("old_text was not found in the file")),
                    1 => {}
                    count => {
                        return Err(failure(format!(
                            "old_text appears {count} times; include more context to make it unique"
                        )));
                    }
                }
                std::fs::write(&path, text.replacen(&old_text, &new_text, 1))
                    .map_err(|e| failure(format!("cannot write {}: {e}", args.path)))?;
                Ok(ToolOutput::text(format!("Edited {}", args.path)))
            })
        },
    )
}

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
}

fn write(workspace: Workspace) -> DynamicTool {
    tool(
        "write",
        "Create or overwrite a file in the workspace. Parent directories are created. Overwrites the whole file, so prefer edit for small changes.",
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path relative to the workspace."},
                "content": {"type": "string", "description": "Full file content."}
            },
            "required": ["path", "content"]
        }),
        move |args| {
            let workspace = workspace.clone();
            Box::pin(async move {
                let args: WriteArgs = parse_args(args)?;
                let path = workspace.resolve(&args.path).map_err(failed)?;
                if std::fs::read_to_string(&path).is_ok_and(|current| current == args.content) {
                    return Ok(ToolOutput::text(format!(
                        "{} already has that content; nothing written",
                        args.path
                    )));
                }
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| failure(format!("cannot create directory: {e}")))?;
                }
                std::fs::write(&path, &args.content)
                    .map_err(|e| failure(format!("cannot write {}: {e}", args.path)))?;
                Ok(ToolOutput::text(format!(
                    "Wrote {} bytes to {}",
                    args.content.len(),
                    args.path
                )))
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::ToolSet;
    use crate::backend::workspace::Workspace;

    #[tokio::test]
    async fn edit_matches_a_windows_file_and_keeps_its_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let workspace = Workspace::open(dir.path().to_str().unwrap()).unwrap();
        let edit = rig_agent::tool::RegisteredTool::from_dynamic(super::edit(workspace));
        let args = serde_json::json!({"path": "a.txt", "old_text": "one\ntwo", "new_text": "1\n2"}).to_string();
        let result = edit.execute(args, &mut rig_core::tool::ToolContext::default()).await;
        assert!(result.error().is_none(), "{:?}", result.error());
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "1\r\n2\r\nthree\r\n");
    }

    #[test]
    fn shell_input_and_paths_are_adjusted_only_for_windows() {
        assert_eq!(super::script("ls", false), "ls");
        assert!(super::script("ls", true).contains("\nls\nif (-not $?)"));
        assert_eq!(super::plain_path(std::path::Path::new(r"\\?\C:\work")), std::path::PathBuf::from(r"C:\work"));
        let share = std::path::Path::new(r"\\?\UNC\host\share");
        assert_eq!(super::plain_path(share), share);
    }

    #[test]
    fn four_tools_with_schemas() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path().to_str().unwrap()).unwrap();
        let definitions: Vec<_> = ToolSet::new(&workspace)
            .tools()
            .into_iter()
            .map(|tool| tool.definition())
            .collect();
        let names: Vec<_> = definitions
            .iter()
            .map(|definition| definition.name.clone())
            .collect();

        assert_eq!(names, vec!["read", "bash", "edit", "write"]);
        for definition in &definitions {
            assert!(definition.parameters.get("type").is_some());
        }
    }
}
