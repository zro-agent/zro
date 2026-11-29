//! Plugins that ship with zrocore. Each is a folder under `bundled/` that is copied into
//! `~/.zrocore/extensions/` at startup, next to a launcher for the helper binary that
//! must sit beside the `zrocore` executable. Their own settings files are never touched.

use rust_embed::RustEmbed;
use std::path::Path;

/// Only each plugin's `web/` folder is embedded: the rest of `bundled/` is the plugin's own
/// Rust crate, built separately (see the workspace in Cargo.toml).
#[derive(RustEmbed)]
#[folder = "bundled/"]
#[include = "*/web/*"]
struct Bundled;

/// The MCP bridge: its page comes from `bundled/mcp/`, its program is `zro-mcp`.
const MCP: (&str, &str) = ("mcp", "zro-mcp");

/// Puts the bundled plugins in `extensions` and points each launcher at its binary in
/// `binary_dir`. Problems are logged and skipped, so a missing binary never stops the app.
pub fn install(extensions: &Path, binary_dir: &Path) {
    let (folder, program) = MCP;
    if let Err(error) = install_one(extensions, binary_dir, folder, program) {
        tracing::warn!(plugin = folder, %error, "Bundled plugin not installed");
    }
}

fn install_one(extensions: &Path, binary_dir: &Path, folder: &str, program: &str) -> std::io::Result<()> {
    let dir = extensions.join(folder);
    let launcher = dir.join("plugin");
    // A folder someone made themselves is theirs: only ours may be overwritten.
    let ours = launcher.is_symlink();
    let theirs = ["plugin", "plugin.py", "plugin.ts", "plugin.js"].iter().any(|file| dir.join(file).exists());
    if theirs && !ours {
        tracing::info!(plugin = folder, "A plugin of that name is already installed; the bundled one is skipped");
        return Ok(());
    }
    let binary = binary_dir.join(format!("{program}{}", std::env::consts::EXE_SUFFIX));
    if !binary.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} is not next to zrocore (build with `cargo build`, which makes both)", binary.display()),
        ));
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
    if ours {
        std::fs::remove_file(&launcher)?;
    }
    link(&binary, &launcher)
}

#[cfg(unix)]
fn link(binary: &Path, launcher: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(binary, launcher)
}

/// Windows cannot symlink without privileges, and this copy is replaced on every start anyway.
#[cfg(not(unix))]
fn link(binary: &Path, launcher: &Path) -> std::io::Result<()> {
    std::fs::copy(binary, launcher).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::install;

    #[test]
    fn the_mcp_plugin_is_installed_refreshed_and_never_overwrites_someone_elses() {
        let extensions = tempfile::tempdir().unwrap();
        let binaries = tempfile::tempdir().unwrap();

        // No binary beside zrocore: nothing is created.
        install(extensions.path(), binaries.path());
        assert!(!extensions.path().join("mcp").exists());

        std::fs::write(binaries.path().join("zro-mcp"), "#!/bin/sh\n").unwrap();
        install(extensions.path(), binaries.path());
        let dir = extensions.path().join("mcp");
        assert!(dir.join("web/index.html").is_file());
        assert!(!dir.join("Cargo.toml").exists() && !dir.join("src").exists(), "only web/ is installed");
        assert_eq!(std::fs::read_link(dir.join("plugin")).unwrap(), binaries.path().join("zro-mcp"));

        // Starting again refreshes our files but leaves the user's settings alone.
        std::fs::write(dir.join("servers.json"), r#"{"servers":[]}"#).unwrap();
        std::fs::write(dir.join("web/index.html"), "stale").unwrap();
        install(extensions.path(), binaries.path());
        assert_ne!(std::fs::read_to_string(dir.join("web/index.html")).unwrap(), "stale");
        assert_eq!(std::fs::read_to_string(dir.join("servers.json")).unwrap(), r#"{"servers":[]}"#);

        // A folder the user made under the same name is left as it is.
        let own = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(own.path().join("mcp")).unwrap();
        std::fs::write(own.path().join("mcp/plugin.py"), "# mine").unwrap();
        install(own.path(), binaries.path());
        assert!(!own.path().join("mcp/web").exists());
        assert_eq!(std::fs::read_to_string(own.path().join("mcp/plugin.py")).unwrap(), "# mine");
    }
}
