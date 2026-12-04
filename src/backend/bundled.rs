//! Modules that ship inside zrocore. Each lives under `modules/<name>/` as its own crate
//! (see `build.rs`): zrocore embeds its `web/` folder and its compiled program, and puts
//! both into `~/.zroagent/modules/<name>/` at startup. A module's own settings files are
//! never touched. skills is a Lua script module installed from `modules/skills/*.lua`.

use rust_embed::RustEmbed;
use std::path::Path;

/// Only each module's `web/` folder is embedded here; its program comes from `build.rs`.
#[derive(RustEmbed)]
#[folder = "modules/"]
#[include = "*/web/*"]
#[include = "basic/*.lua"]
#[include = "skills/*.lua"]
struct Bundled;

/// Each bundled module: its folder under `modules/` and its program, compiled by `build.rs`.
const MODULES: [(&str, &[u8]); 4] = [
    ("mcp", include_bytes!(env!("ZRO_MCP_PROGRAM"))),
    ("subagent", include_bytes!(env!("ZRO_SUBAGENT_PROGRAM"))),
    ("memory", include_bytes!(env!("ZRO_MEMORY_PROGRAM"))),
    ("improve", include_bytes!(env!("ZRO_IMPROVE_PROGRAM"))),
];

/// Bundled modules that are scripts, meant to be changed once installed.
const SCRIPTS: [&str; 2] = [crate::backend::modules::BASIC, "skills"];

/// Left in each folder this installs, so a later version knows it may replace the program.
const MARKER: &str = ".bundled";

/// Puts the bundled modules in `modules`. Problems are logged and skipped, so a module
/// that cannot be installed never stops the app.
pub fn install(modules: &Path) {
    for folder in SCRIPTS {
        if let Err(error) = install_scripts(modules, folder) {
            tracing::warn!(module = folder, %error, "Bundled module not installed");
        }
    }
    for (folder, program) in MODULES {
        if let Err(error) = install_one(modules, folder, program) {
            tracing::warn!(module = folder, %error, "Bundled module not installed");
        }
    }
}

fn install_one(modules: &Path, folder: &str, program: &[u8]) -> std::io::Result<()> {
    let dir = modules.join(folder);
    let launcher = dir.join("module");
    // A folder someone made themselves is theirs: a script of their own, or a program of their
    // own without our marker. Ours may be replaced.
    let own_script = ["module.py", "module.ts", "module.js"].iter().any(|file| dir.join(file).exists());
    let own_program = launcher.is_file() && !dir.join(MARKER).is_file();
    if own_script || own_program {
        tracing::info!(module = folder, "A module of that name is already installed; the bundled one is skipped");
        return Ok(());
    }

    let prefix = format!("{folder}/");
    for path in Bundled::iter().filter(|path| path.starts_with(&prefix)) {
        let target = modules.join(path.as_ref());
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Some(file) = Bundled::get(&path) {
            std::fs::write(target, file.data)?;
        }
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(MARKER), "")?;
    write_program(&launcher, program)
}

/// Writes a script module's files, keeping each one that has been changed since it was
/// installed, and refreshes the pristine copies beside them.
fn install_scripts(modules: &Path, folder: &str) -> std::io::Result<()> {
    let dir = modules.join(folder);
    let someone_elses = ["module", "module.lua", "module.py", "module.ts", "module.js"].iter().any(|file| dir.join(file).exists())
        && !dir.join(MARKER).is_file();
    if someone_elses {
        tracing::info!(module = folder, "A module of that name is already installed; the bundled one is skipped");
        return Ok(());
    }
    let pristine = dir.join(crate::backend::lua::PRISTINE);
    std::fs::create_dir_all(&pristine)?;
    std::fs::write(dir.join(MARKER), "")?;
    let prefix = format!("{folder}/");
    for path in Bundled::iter().filter(|path| path.starts_with(&prefix) && path.ends_with(".lua")) {
        let (Some(file), Some(name)) = (Bundled::get(&path), path.strip_prefix(&prefix)) else {
            continue;
        };
        let installed = std::fs::read(dir.join(name)).ok();
        let untouched = installed.is_none() || installed == std::fs::read(pristine.join(name)).ok();
        if untouched {
            std::fs::write(dir.join(name), &file.data)?;
        }
        std::fs::write(pristine.join(name), &file.data)?;
    }
    Ok(())
}

/// True when the launcher already is this exact program, so starting again changes nothing.
fn is_ours(launcher: &Path, program: &[u8]) -> bool {
    std::fs::read(launcher).is_ok_and(|bytes| bytes == program)
}

/// Writes the program next to its page and makes it runnable. It goes through a temporary
/// file and a rename, because a running program cannot be overwritten in place.
fn write_program(launcher: &Path, program: &[u8]) -> std::io::Result<()> {
    if is_ours(launcher, program) {
        return Ok(());
    }
    let temporary = launcher.with_extension("new");
    std::fs::write(&temporary, program)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(temporary, launcher)
}

#[cfg(test)]
mod tests {
    use super::install_one;

    #[test]
    fn an_edited_script_survives_the_next_start_and_the_rest_are_refreshed() {
        let modules = tempfile::tempdir().unwrap();
        let dir = modules.path().join("basic");
        super::install_scripts(modules.path(), "basic").unwrap();
        let original = std::fs::read_to_string(dir.join("edit.lua")).unwrap();
        std::fs::write(dir.join("read.lua"), "-- mine").unwrap();
        // An untouched file from an older release: it matches its own pristine copy.
        for file in [dir.join("edit.lua"), dir.join(".pristine/edit.lua")] {
            std::fs::write(file, "-- last release").unwrap();
        }
        super::install_scripts(modules.path(), "basic").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("read.lua")).unwrap(), "-- mine");
        assert_eq!(std::fs::read_to_string(dir.join("edit.lua")).unwrap(), original);
        assert!(std::fs::read_to_string(dir.join(".pristine/read.lua")).unwrap().contains("read_lines"));
    }

    #[test]
    fn a_module_without_a_page_is_still_refreshed() {
        let modules = tempfile::tempdir().unwrap();
        install_one(modules.path(), "memory", b"v1").unwrap();
        install_one(modules.path(), "memory", b"v2").unwrap();
        assert_eq!(std::fs::read(modules.path().join("memory/module")).unwrap(), b"v2");
    }

    #[test]
    fn a_bundled_module_is_installed_refreshed_and_never_overwrites_someone_elses() {
        let modules = tempfile::tempdir().unwrap();
        let dir = modules.path().join("mcp");

        install_one(modules.path(), "mcp", b"program v1").unwrap();
        assert!(dir.join("web/index.html").is_file());
        assert!(!dir.join("Cargo.toml").exists() && !dir.join("src").exists(), "only web/ is installed");
        assert_eq!(std::fs::read(dir.join("module")).unwrap(), b"program v1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("module")).unwrap().permissions().mode() & 0o111, 0o111);
        }

        // Starting again refreshes our files and the program but leaves the user's settings alone.
        std::fs::write(dir.join("servers.json"), r#"{"servers":[]}"#).unwrap();
        std::fs::write(dir.join("web/index.html"), "stale").unwrap();
        install_one(modules.path(), "mcp", b"program v2").unwrap();
        assert_ne!(std::fs::read_to_string(dir.join("web/index.html")).unwrap(), "stale");
        assert_eq!(std::fs::read(dir.join("module")).unwrap(), b"program v2");
        assert_eq!(std::fs::read_to_string(dir.join("servers.json")).unwrap(), r#"{"servers":[]}"#);

        // A folder the user made under the same name is left as it is.
        let own = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(own.path().join("mcp")).unwrap();
        std::fs::write(own.path().join("mcp/module.py"), "# mine").unwrap();
        install_one(own.path(), "mcp", b"program v1").unwrap();
        assert!(!own.path().join("mcp/web").exists());
        assert_eq!(std::fs::read_to_string(own.path().join("mcp/module.py")).unwrap(), "# mine");
    }

    /// Every bundled module gets installed, each with its own page and program.
    #[test]
    fn every_bundled_module_is_installed() {
        let modules = tempfile::tempdir().unwrap();
        super::install(modules.path());
        for folder in ["mcp", "subagent"] {
            let dir = modules.path().join(folder);
            assert!(dir.join("web/index.html").is_file(), "{folder} page");
            assert!(dir.join("module").is_file(), "{folder} program");
        }
    }
}
