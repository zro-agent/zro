//! Plugins that ship inside zrocore. Each lives under `modules/<name>/` as its own crate
//! (see `build.rs`): zrocore embeds its `web/` folder and its compiled program, and puts
//! both into `~/.zroagent/extensions/<name>/` at startup. A plugin's own settings files are
//! never touched.

use rust_embed::RustEmbed;
use std::path::Path;

/// Only each plugin's `web/` folder is embedded here; its program comes from `build.rs`.
#[derive(RustEmbed)]
#[folder = "modules/"]
#[include = "*/web/*"]
struct Bundled;

/// Each bundled plugin: its folder under `modules/` and its program, compiled by `build.rs`.
const PLUGINS: [(&str, &[u8]); 3] = [
    ("mcp", include_bytes!(env!("ZRO_MCP_PROGRAM"))),
    ("subagent", include_bytes!(env!("ZRO_SUBAGENT_PROGRAM"))),
    ("memory", include_bytes!(env!("ZRO_MEMORY_PROGRAM"))),
];

/// Left in each folder this installs, so a later version knows it may replace the program.
const MARKER: &str = ".bundled";

/// Puts the bundled plugins in `extensions`. Problems are logged and skipped, so a plugin
/// that cannot be installed never stops the app.
pub fn install(extensions: &Path) {
    for (folder, program) in PLUGINS {
        if let Err(error) = install_one(extensions, folder, program) {
            tracing::warn!(plugin = folder, %error, "Bundled plugin not installed");
        }
    }
}

fn install_one(extensions: &Path, folder: &str, program: &[u8]) -> std::io::Result<()> {
    let dir = extensions.join(folder);
    let launcher = dir.join("plugin");
    // A folder someone made themselves is theirs: a script of their own, or a program of their
    // own with neither our marker nor a page of ours beside it. Ours may be replaced.
    let own_script = ["plugin.py", "plugin.ts", "plugin.js"].iter().any(|file| dir.join(file).exists());
    // The marker covers plugins with no page; older installs are known by theirs.
    let ours = dir.join(MARKER).is_file() || dir.join("web/index.html").is_file();
    let own_program = launcher.is_file() && !launcher.is_symlink() && !ours;
    if own_script || own_program {
        tracing::info!(plugin = folder, "A plugin of that name is already installed; the bundled one is skipped");
        return Ok(());
    }

    let prefix = format!("{folder}/");
    for path in Bundled::iter().filter(|path| path.starts_with(&prefix)) {
        let target = extensions.join(path.as_ref());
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
    // An older install linked to a program beside zrocore; replace the link, not its target.
    if launcher.is_symlink() {
        std::fs::remove_file(launcher)?;
    }
    std::fs::rename(temporary, launcher)
}

#[cfg(test)]
mod tests {
    use super::install_one;

    #[test]
    fn a_plugin_without_a_page_is_still_refreshed() {
        let extensions = tempfile::tempdir().unwrap();
        install_one(extensions.path(), "memory", b"v1").unwrap();
        install_one(extensions.path(), "memory", b"v2").unwrap();
        assert_eq!(std::fs::read(extensions.path().join("memory/plugin")).unwrap(), b"v2");
    }

    #[test]
    fn a_bundled_plugin_is_installed_refreshed_and_never_overwrites_someone_elses() {
        let extensions = tempfile::tempdir().unwrap();
        let dir = extensions.path().join("mcp");

        install_one(extensions.path(), "mcp", b"program v1").unwrap();
        assert!(dir.join("web/index.html").is_file());
        assert!(!dir.join("Cargo.toml").exists() && !dir.join("src").exists(), "only web/ is installed");
        assert_eq!(std::fs::read(dir.join("plugin")).unwrap(), b"program v1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("plugin")).unwrap().permissions().mode() & 0o111, 0o111);
        }

        // Starting again refreshes our files and the program but leaves the user's settings alone.
        std::fs::write(dir.join("servers.json"), r#"{"servers":[]}"#).unwrap();
        std::fs::write(dir.join("web/index.html"), "stale").unwrap();
        install_one(extensions.path(), "mcp", b"program v2").unwrap();
        assert_ne!(std::fs::read_to_string(dir.join("web/index.html")).unwrap(), "stale");
        assert_eq!(std::fs::read(dir.join("plugin")).unwrap(), b"program v2");
        assert_eq!(std::fs::read_to_string(dir.join("servers.json")).unwrap(), r#"{"servers":[]}"#);

        // A folder the user made under the same name is left as it is.
        let own = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(own.path().join("mcp")).unwrap();
        std::fs::write(own.path().join("mcp/plugin.py"), "# mine").unwrap();
        install_one(own.path(), "mcp", b"program v1").unwrap();
        assert!(!own.path().join("mcp/web").exists());
        assert_eq!(std::fs::read_to_string(own.path().join("mcp/plugin.py")).unwrap(), "# mine");
    }

    /// Every bundled plugin gets installed, each with its own page and program.
    #[test]
    fn every_bundled_plugin_is_installed() {
        let extensions = tempfile::tempdir().unwrap();
        super::install(extensions.path());
        for folder in ["mcp", "subagent"] {
            let dir = extensions.path().join(folder);
            assert!(dir.join("web/index.html").is_file(), "{folder} page");
            assert!(dir.join("plugin").is_file(), "{folder} program");
        }
    }
}
