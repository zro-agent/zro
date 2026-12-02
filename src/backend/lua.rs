//! Lua modules: a folder with `module.lua`. Every call gets a fresh interpreter, so calls run
//! side by side, an edited script applies to the next call, and nothing carries over.
//!
//! A script sees only the pure libraries and the `zro` table. Files are reached through
//! functions that keep to the chat's folder; `zro.exec` runs a shell command there and is as
//! powerful as the shell.

use crate::backend::workspace::Workspace;
use anyhow::{Result, anyhow};
use mlua::{
    HookTriggers, Lua, LuaOptions, LuaSerdeExt, LuaString, StdLib, Table, Value as LuaValue, VmState,
    serde::{de::Options as DeserializeOptions, ser::Options as SerializeOptions},
};
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The script that makes a folder a Lua module.
pub const ENTRY: &str = "module.lua";
/// The examples a module's tools are held to.
pub const TESTS: &str = "tests.lua";
/// Where a module's untouched copy sits; a script that will not load is read from here.
pub const PRISTINE: &str = ".pristine";

const MEMORY_LIMIT: usize = 256 * 1024 * 1024;
/// Same limits pi uses, so a big file or log cannot flood the model.
const MAX_OUTPUT_BYTES: usize = 50 * 1024;
const MAX_OUTPUT_LINES: usize = 2_000;
const DEFAULT_COMMAND_MS: u64 = 120_000;

/// The examples in `tests.lua`, each in a scratch folder. Returns what failed.
pub async fn check(dir: &Path) -> Result<Vec<String>> {
    let limit = Duration::from_secs(20);
    // The examples are data: read with the same sandbox the tools run in, with no folder.
    let tests = {
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let lua = interpreter(&dir, None, Instant::now() + limit, Arc::default()).map_err(plain)?;
            let table = load(&lua, &dir, TESTS).map_err(plain)?;
            from_lua(&lua, table).map_err(plain)
        })
        .await??
    };
    let mut failures = Vec::new();
    for (number, case) in tests.as_array().into_iter().flatten().enumerate() {
        let scratch = Scratch::new()?;
        let workspace = &scratch.0;
        for (path, content) in case["files"].as_object().into_iter().flatten() {
            let path = workspace.join(path);
            std::fs::create_dir_all(path.parent().unwrap_or(workspace))?;
            std::fs::write(path, content.as_str().unwrap_or_default())?;
        }
        let tool = case["tool"].as_str().unwrap_or_default();
        let message = json!({"type": "tool", "name": tool, "args": case["args"], "context": {"workspace": workspace.to_str()}});
        let reply: Value = serde_json::from_str(&call(dir, message, limit).await?)?;
        let mut wrong = Vec::new();
        let (field, other) = if case["error"].is_string() { ("error", "result") } else { ("result", "error") };
        match reply[field].as_str() {
            Some(text) if text.contains(case[field].as_str().unwrap_or_default()) => {}
            _ => wrong.push(format!("expected {field} containing {}, got {}", case[field], reply.get(field).unwrap_or(&reply[other]))),
        }
        for (path, content) in case["after"].as_object().into_iter().flatten() {
            let found = std::fs::read_to_string(workspace.join(path)).unwrap_or_default();
            if Some(found.as_str()) != content.as_str() {
                wrong.push(format!("{path} holds {found:?}, expected {content}"));
            }
        }
        failures.extend(wrong.into_iter().map(|wrong| format!("example {} ({tool}): {wrong}", number + 1)));
    }
    Ok(failures)
}

/// Where earlier versions of changed scripts are kept: `.history/<file>/<milliseconds>`.
const HISTORY: &str = ".history";

/// A script of a Lua module, as the page shows it.
#[derive(serde::Serialize)]
pub struct Script {
    pub file: String,
    pub content: String,
    /// Differs from the copy that shipped.
    pub changed: bool,
    /// Earlier versions that can be restored, newest first.
    pub versions: Vec<String>,
}

fn editable(file: &str) -> bool {
    file.ends_with(".lua") && file != TESTS && Path::new(file).file_name().and_then(|name| name.to_str()) == Some(file)
}

/// The module's scripts that may be changed; `tests.lua` is not one of them.
pub fn scripts(dir: &Path) -> Result<Vec<Script>> {
    let mut scripts = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let file = entry?.file_name().to_string_lossy().into_owned();
        if !editable(&file) {
            continue;
        }
        let content = std::fs::read_to_string(dir.join(&file))?;
        let changed = std::fs::read_to_string(dir.join(PRISTINE).join(&file)).is_ok_and(|shipped| shipped != content);
        let mut versions: Vec<String> = std::fs::read_dir(dir.join(HISTORY).join(&file))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        versions.sort_by(|a, b| b.cmp(a));
        scripts.push(Script { file, content, changed, versions });
    }
    scripts.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(scripts)
}

/// Whether `content` may replace `file`: it must load, keep every tool, and pass the
/// examples. This runs the new code, shell commands included, so only ask on a person's
/// behalf, for code they have seen.
pub async fn check_change(dir: &Path, file: &str, content: &str) -> Result<Vec<String>> {
    anyhow::ensure!(editable(file) && dir.join(file).is_file(), "no script named {file} can be changed");
    // A copy with no pristine files beside it, so a broken script cannot hide behind one.
    let copy = Scratch::new()?;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if let (true, Some(name)) = (path.extension().is_some_and(|extension| extension == "lua"), path.file_name()) {
            std::fs::copy(&path, copy.0.join(name))?;
        }
    }
    let shipped = dir.join(PRISTINE).join(TESTS);
    if shipped.is_file() {
        std::fs::copy(shipped, copy.0.join(TESTS))?;
    }
    let names = |dir: PathBuf| async move {
        let reply = call(&dir, json!({"type": "init"}), Duration::from_secs(10)).await?;
        let reply: Value = serde_json::from_str(&reply)?;
        Ok::<Vec<String>, anyhow::Error>(
            reply["tools"].as_array().into_iter().flatten().filter_map(|tool| tool["name"].as_str().map(str::to_string)).collect(),
        )
    };
    let before = names(dir.to_path_buf()).await?;
    std::fs::write(copy.0.join(file), content)?;
    let after = match names(copy.0.clone()).await {
        Ok(after) => after,
        Err(error) => return Ok(vec![format!("it does not load: {error}")]),
    };
    let lost: Vec<&String> = before.iter().filter(|name| !after.contains(name)).collect();
    if !lost.is_empty() {
        return Ok(vec![format!("these tools would disappear: {lost:?}")]);
    }
    if copy.0.join(TESTS).is_file() { check(&copy.0).await } else { Ok(Vec::new()) }
}

/// Swaps a script for new content in one move, keeping the old version. A call already
/// running has read the old file; the next one reads the new.
pub fn replace(dir: &Path, file: &str, content: &str) -> Result<()> {
    anyhow::ensure!(editable(file) && dir.join(file).is_file(), "no script named {file} can be changed");
    let history = dir.join(HISTORY).join(file);
    std::fs::create_dir_all(&history)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    std::fs::copy(dir.join(file), history.join(format!("{now:015}")))?;
    let beside = dir.join(format!("{file}.new"));
    std::fs::write(&beside, content)?;
    std::fs::rename(beside, dir.join(file))?;
    Ok(())
}

/// Brings back the shipped copy (`pristine`) or an earlier version. Nothing is tested: this
/// is the way out, so it must work whatever state the tools are in.
pub fn restore(dir: &Path, file: &str, version: &str) -> Result<()> {
    let source = match version {
        "pristine" => dir.join(PRISTINE).join(file),
        id if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) => dir.join(HISTORY).join(file).join(id),
        _ => anyhow::bail!("no such version"),
    };
    anyhow::ensure!(editable(file), "no script named {file} can be changed");
    let content = std::fs::read_to_string(source).map_err(|_| anyhow!("no such version of {file}"))?;
    replace(dir, file, &content)
}

/// A folder for one example, removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("zro-check-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Answers one protocol message as a process module would, with one line of JSON. Dropping
/// the future stops the script and kills any command it is running.
pub async fn call(dir: &Path, message: Value, limit: Duration) -> Result<String> {
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let stop = Stop(Arc::new(AtomicBool::new(false)));
    let stopped = stop.0.clone();
    // Held by the caller: dropping this future closes the channel.
    let (_caller, mut gone) = tokio::sync::oneshot::channel::<()>();
    let dir = dir.to_path_buf();
    let runtime = tokio::runtime::Handle::current();
    // A script may compute for a long time, so it gets a thread of its own.
    let worker = tokio::task::spawn_blocking(move || {
        runtime.block_on(async move {
            tokio::select! {
                answer = answer(&dir, message, Instant::now() + limit, stopped) => answer,
                _ = &mut gone => Err(anyhow!("cancelled")),
                () = tokio::time::sleep(limit) => Err(anyhow!("module did not answer within {limit:?}")),
            }
        })
    });
    Ok(worker.await??.to_string())
}

async fn answer(dir: &Path, message: Value, deadline: Instant, stop: Arc<AtomicBool>) -> Result<Value> {
    let workspace = message["context"]["workspace"].as_str().and_then(|path| Workspace::open(path).ok());
    let lua = interpreter(dir, workspace, deadline, stop).map_err(plain)?;
    let module = load(&lua, dir, ENTRY).map_err(plain)?;
    let module = module.as_table().ok_or_else(|| anyhow!("{ENTRY} must return a table"))?.clone();
    let context = to_lua(&lua, &message["context"]).map_err(plain)?;
    match message["type"].as_str().unwrap_or_default() {
        "init" => manifest(&lua, &module).map_err(plain),
        "tool" => {
            let name = message["name"].as_str().unwrap_or_default();
            let args = to_lua(&lua, &message["args"]).map_err(plain)?;
            let run = async {
                let tools: Option<Table> = module.get("tools")?;
                for tool in tools.iter().flat_map(|tools| tools.sequence_values::<Table>()) {
                    let tool = tool?;
                    if tool.get::<String>("name")? == name {
                        if let Some(run) = tool.get::<Option<mlua::Function>>("run")? {
                            return run.call_async::<String>((args, context)).await;
                        }
                    }
                }
                let fallback: mlua::Function = module
                    .get::<Option<mlua::Function>>("tool")?
                    .ok_or_else(|| mlua::Error::runtime(format!("no tool named {name}")))?;
                fallback.call_async::<String>((name, args, context)).await
            };
            Ok(match run.await {
                Ok(result) => json!({"result": result}),
                Err(error) => json!({"error": plain(error).to_string()}),
            })
        }
        "event" => {
            let Some(handler) = module.get::<Option<mlua::Function>>("event").map_err(plain)? else {
                return Ok(json!({"action": "allow"}));
            };
            let payload = to_lua(&lua, &message["payload"]).map_err(plain)?;
            let event = message["event"].as_str().unwrap_or_default();
            let reply: LuaValue = handler.call_async((event, payload, context)).await.map_err(plain)?;
            Ok(match reply {
                LuaValue::Nil => json!({"action": "allow"}),
                reply => from_lua(&lua, reply).map_err(plain)?,
            })
        }
        "rpc" => {
            let Some(handler) = module.get::<Option<mlua::Function>>("rpc").map_err(plain)? else {
                return Ok(json!({"action": "allow"}));
            };
            let payload = to_lua(&lua, &message["payload"]).map_err(plain)?;
            Ok(match handler.call_async::<LuaValue>(payload).await {
                Ok(result) => json!({"result": from_lua(&lua, result).map_err(plain)?}),
                Err(error) => json!({"error": plain(error).to_string()}),
            })
        }
        other => Err(anyhow!("unknown message type {other}")),
    }
}

/// What a script returned from `error(...)` or from a `zro` function, without Lua's traceback.
fn plain(error: mlua::Error) -> anyhow::Error {
    fn text(error: &mlua::Error) -> String {
        match error {
            mlua::Error::CallbackError { cause, .. } => text(cause),
            mlua::Error::RuntimeError(message) => message.split("\nstack traceback").next().unwrap_or(message).to_string(),
            other => other.to_string(),
        }
    }
    anyhow!(text(&error))
}

/// JSON to Lua. A null becomes `nil`, so `args.limit or 10` works.
fn to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    let options = SerializeOptions::new().serialize_none_to_null(false).serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

fn from_lua(lua: &Lua, value: LuaValue) -> mlua::Result<Value> {
    lua.from_value_with(value, DeserializeOptions::new())
}

/// The module's `init` reply: its table without the functions.
fn manifest(lua: &Lua, module: &Table) -> mlua::Result<Value> {
    let copy = |from: &Table, keys: &[&str]| -> mlua::Result<Map<String, Value>> {
        let mut out = Map::new();
        for key in keys {
            let value: LuaValue = from.get(*key)?;
            // An empty table reads as `{}`; leaving it out means the same.
            let empty = value.as_table().is_some_and(|table| table.is_empty());
            if !value.is_nil() && !empty {
                out.insert((*key).to_string(), from_lua(lua, value)?);
            }
        }
        Ok(out)
    };
    let mut reply = copy(module, &["name", "hooks", "pages", "timeout", "instructions"])?;
    if let Some(tools) = module.get::<Option<Table>>("tools")? {
        let tools = tools
            .sequence_values::<Table>()
            .map(|tool| copy(&tool?, &["name", "description", "parameters", "deferred", "workspace"]).map(Value::Object))
            .collect::<mlua::Result<Vec<_>>>()?;
        reply.insert("tools".into(), Value::Array(tools));
    }
    Ok(Value::Object(reply))
}

/// Runs one of the module's script files. One that is broken or missing is replaced by its
/// pristine copy, so a bad edit never takes a tool away.
fn load(lua: &Lua, dir: &Path, file: &str) -> mlua::Result<LuaValue> {
    if Path::new(file).file_name().and_then(|name| name.to_str()) != Some(file) {
        return Err(mlua::Error::runtime(format!("a module includes only its own files, not {file}")));
    }
    let run = |path: PathBuf| -> mlua::Result<LuaValue> {
        let source = std::fs::read_to_string(&path).map_err(|e| mlua::Error::runtime(format!("cannot read {file}: {e}")))?;
        lua.load(source).set_name(format!("@{file}")).eval()
    };
    run(dir.join(file)).or_else(|error| {
        let pristine = dir.join(PRISTINE).join(file);
        if !pristine.is_file() {
            return Err(error);
        }
        tracing::warn!(module = %dir.display(), file, %error, "Script does not load; using the pristine copy");
        run(pristine)
    })
}

/// A fresh interpreter with the `zro` table, stopped at the deadline or when the caller leaves.
fn interpreter(dir: &Path, workspace: Option<Workspace>, deadline: Instant, stop: Arc<AtomicBool>) -> mlua::Result<Lua> {
    let lua = Lua::new_with(StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE, LuaOptions::default())?;
    lua.set_memory_limit(MEMORY_LIMIT)?;
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(10_000), move |_, _| {
        if stop.load(Ordering::Relaxed) || Instant::now() > deadline {
            return Err(mlua::Error::runtime("the script ran too long and was stopped"));
        }
        Ok(VmState::Continue)
    })?;
    let globals = lua.globals();
    // The ways the base library has to read files or run text it was handed.
    for name in ["dofile", "loadfile", "load", "require"] {
        globals.set(name, LuaValue::Nil)?;
    }
    globals.set("print", lua.create_function(|_, text: String| {
        tracing::info!(%text, "Lua module");
        Ok(())
    })?)?;

    let zro = lua.create_table()?;
    zro.set("windows", cfg!(windows))?;
    let own = dir.to_path_buf();
    zro.set("include", lua.create_function(move |lua, file: String| load(lua, &own, &file))?)?;
    zro.set("cap_head", lua.create_function(|_, text: String| Ok(cap_head(&text)))?)?;
    zro.set("cap_tail", lua.create_function(|_, text: String| Ok(cap_tail(&text)))?)?;

    let folder = Arc::new(workspace);
    let at = folder.clone();
    zro.set("read", lua.create_function(move |_, path: String| {
        let file = resolve(&at, &path)?;
        std::fs::read_to_string(file).map_err(|e| mlua::Error::runtime(format!("cannot read {path}: {e}")))
    })?)?;
    let at = folder.clone();
    // Streams, so only the requested window is held in memory.
    zro.set("read_lines", lua.create_function(move |_, (path, first, limit): (String, usize, usize)| {
        let failed = |e: std::io::Error| mlua::Error::runtime(format!("cannot read {path}: {e}"));
        let file = std::fs::File::open(resolve(&at, &path)?).map_err(failed)?;
        BufReader::new(file).lines().skip(first.saturating_sub(1)).take(limit).collect::<std::io::Result<Vec<_>>>().map_err(failed)
    })?)?;
    let at = folder.clone();
    zro.set("write", lua.create_function(move |_, (path, content): (String, LuaString)| {
        let file = resolve(&at, &path)?;
        let write = || -> std::io::Result<()> {
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&file, content.as_bytes())
        };
        write().map_err(|e| mlua::Error::runtime(format!("cannot write {path}: {e}")))
    })?)?;
    let at = folder;
    zro.set("exec", lua.create_async_function(move |lua, (command, timeout_ms): (String, Option<u64>)| {
        let at = at.clone();
        async move {
            let root = at.as_ref().as_ref().ok_or_else(no_folder)?.root();
            let (status, stdout, stderr) = exec(root, &command, Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_COMMAND_MS))).await?;
            let reply = lua.create_table()?;
            reply.set("status", status)?;
            reply.set("stdout", stdout)?;
            reply.set("stderr", stderr)?;
            Ok(reply)
        }
    })?)?;
    globals.set("zro", zro)?;
    Ok(lua)
}

fn no_folder() -> mlua::Error {
    mlua::Error::runtime("this chat has no folder")
}

fn resolve(workspace: &Option<Workspace>, path: &str) -> mlua::Result<PathBuf> {
    workspace.as_ref().ok_or_else(no_folder)?.resolve(path).map_err(|error| mlua::Error::runtime(error.to_string()))
}

/// Ends a command and everything it started, unless it finished by itself.
struct KillGroup(Option<u32>);

impl Drop for KillGroup {
    fn drop(&mut self) {
        let Some(id) = self.0 else { return };
        let mut kill = if cfg!(windows) {
            let mut kill = std::process::Command::new("taskkill");
            kill.args(["/T", "/F", "/PID", &id.to_string()]);
            kill
        } else {
            let mut kill = std::process::Command::new("kill");
            kill.args(["-KILL", "--", &format!("-{id}")]);
            kill
        };
        kill.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().ok();
    }
}

async fn exec(root: &Path, line: &str, timeout: Duration) -> mlua::Result<(i32, String, String)> {
    let (program, flags) = shell();
    let mut command = tokio::process::Command::new(program);
    command
        .args(flags)
        .arg(script(line, cfg!(windows)))
        .current_dir(plain_path(root))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let failed = |e: std::io::Error| mlua::Error::runtime(format!("cannot run command: {e}"));
    let child = command.spawn().map_err(failed)?;
    let mut group = KillGroup(child.id());
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| mlua::Error::runtime(format!("command timed out after {}s", timeout.as_secs())))?
        .map_err(failed)?;
    group.0 = None;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ok((output.status.code().unwrap_or(-1), text(&output.stdout), text(&output.stderr)))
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
    let bash = ["/bin/bash", "/usr/bin/bash"].into_iter().find(|path| Path::new(path).exists());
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
fn plain_path(path: &Path) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        // A network share (`\\?\UNC\...`) keeps its form.
        Some(rest) if !rest.starts_with("UNC") => rest.into(),
        _ => path.to_path_buf(),
    }
}

/// Keeps the head of a listing within the byte and line budget.
fn cap_head(text: &str) -> String {
    let mut out = String::new();
    for (lines, line) in text.lines().enumerate() {
        if lines == MAX_OUTPUT_LINES || out.len() + line.len() + 1 > MAX_OUTPUT_BYTES {
            out.push_str("\n[output truncated; narrow the request to see more]");
            break;
        }
        if lines > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// Keeps the tail, where command errors and log endings live.
fn cap_tail(text: &str) -> String {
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
        let mut from = out.len() - MAX_OUTPUT_BYTES;
        while !out.is_char_boundary(from) {
            from += 1;
        }
        out = format!("[earlier output truncated]\n{}", &out[from..]);
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(source: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(ENTRY), source).unwrap();
        dir
    }

    async fn run(dir: &Path, workspace: &Path, name: &str, args: Value) -> Value {
        let message = json!({"type": "tool", "name": name, "args": args, "context": {"workspace": workspace.to_str()}});
        serde_json::from_str(&call(dir, message, Duration::from_secs(20)).await.unwrap()).unwrap()
    }

    /// The bundled tools pass the examples a changed script is held to.
    #[tokio::test]
    async fn the_basic_module_passes_its_examples() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("modules/basic");
        let failures = check(&dir).await.unwrap();
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// A change is applied only when it passes, can always be undone, and never loses the
    /// shipped copy.
    #[tokio::test]
    async fn a_script_change_is_checked_swapped_and_restorable() {
        let modules = tempfile::tempdir().unwrap();
        crate::backend::bundled::install(modules.path());
        let dir = modules.path().join("basic");
        let original = std::fs::read_to_string(dir.join("write.lua")).unwrap();

        for broken in ["not lua (", "return { name = 'renamed' }", &original.replace("Wrote %d", "Saved %d")] {
            assert!(!check_change(&dir, "write.lua", broken).await.unwrap().is_empty(), "{broken}");
        }
        let better = original.replace("Create or overwrite", "Write");
        assert_eq!(check_change(&dir, "write.lua", &better).await.unwrap(), Vec::<String>::new());
        assert!(check_change(&dir, TESTS, "return {}").await.is_err(), "the examples are not editable");
        assert!(replace(&dir, "../write.lua", "x").is_err());

        replace(&dir, "write.lua", &better).unwrap();
        let listed = scripts(&dir).unwrap();
        let write = listed.iter().find(|script| script.file == "write.lua").unwrap();
        assert!(write.changed && write.versions.len() == 1);
        restore(&dir, "write.lua", &write.versions[0]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("write.lua")).unwrap(), original);

        // A script broken by hand: calls use the shipped copy, and restoring repairs the file.
        std::fs::write(dir.join("read.lua"), "not lua (").unwrap();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a"), "kept").unwrap();
        assert!(run(&dir, folder.path(), "read", json!({"path": "a"})).await["result"].as_str().unwrap().contains("kept"));
        restore(&dir, "read.lua", "pristine").unwrap();
        assert!(!scripts(&dir).unwrap().iter().any(|script| script.changed));
    }

    const PROBE: &str = r#"
return {
  name = "probe",
  tool = function(name, args)
    if name == "read" then return zro.read(args.path) end
    if name == "write" then zro.write(args.path, "x") return "ok" end
    if name == "reach" then
      return tostring(io) .. tostring(os) .. tostring(load) .. tostring(require) .. tostring(dofile)
    end
    if name == "spin" then while true do end end
    if name == "sh" then return zro.exec(args.command, args.timeout).stdout end
    if args.missing == nil then error("boom", 0) end
  end,
}
"#;

    #[tokio::test]
    async fn a_script_reaches_files_only_inside_the_chats_folder() {
        let (dir, outside) = (module(PROBE), tempfile::tempdir().unwrap());
        let workspace = outside.path().join("inside");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(outside.path().join("secret"), "s").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path().join("later"), workspace.join("dangling")).unwrap();

        for (tool, path) in [("read", "../secret"), ("write", "../new"), ("write", "a/../../new"), ("write", "dangling")] {
            let reply = run(dir.path(), &workspace, tool, json!({"path": path})).await;
            assert!(reply["error"].is_string(), "{tool} {path}: {reply}");
        }
        assert!(!outside.path().join("new").exists() && !outside.path().join("later").exists());
        assert_eq!(run(dir.path(), &workspace, "write", json!({"path": "a/b/c.txt"})).await["result"], "ok");
        assert_eq!(run(dir.path(), &workspace, "reach", json!({})).await["result"], "nilnilnilnilnil");
        // A JSON null is nil, and `error` reaches the model without a traceback.
        assert_eq!(run(dir.path(), &workspace, "other", json!({"missing": null})).await["error"], "boom");
    }

    #[tokio::test]
    async fn a_runaway_script_or_command_is_stopped_and_others_run_beside_it() {
        let (dir, folder) = (module(PROBE), tempfile::tempdir().unwrap());
        let context = json!({"workspace": folder.path().to_str()});
        let spin = json!({"type": "tool", "name": "spin", "args": {}, "context": context});
        let quick = run(dir.path(), folder.path(), "reach", json!({}));
        let (stuck, quick) = tokio::join!(call(dir.path(), spin, Duration::from_millis(500)), quick);
        assert!(stuck.map(|reply| reply.contains("too long")).unwrap_or(true));
        assert!(quick["result"].is_string());

        // A command that outlives its timeout takes its children with it.
        let late = run(dir.path(), folder.path(), "sh", json!({"command": "(sleep 1; touch late) & wait", "timeout": 200})).await;
        assert!(late["error"].as_str().unwrap().contains("timed out"), "{late}");
        // So does one whose caller gives up, as a cancelled turn does.
        let gone = run(dir.path(), folder.path(), "sh", json!({"command": "(sleep 1; touch gone) & wait"}));
        assert!(tokio::time::timeout(Duration::from_millis(200), gone).await.is_err());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!folder.path().join("late").exists() && !folder.path().join("gone").exists());
    }

    #[test]
    fn shell_input_and_paths_are_adjusted_only_for_windows() {
        assert_eq!(script("ls", false), "ls");
        assert!(script("ls", true).contains("\nls\nif (-not $?)"));
        assert_eq!(plain_path(Path::new(r"\\?\C:\work")), PathBuf::from(r"C:\work"));
        let share = Path::new(r"\\?\UNC\host\share");
        assert_eq!(plain_path(share), share);
    }
}
