use anyhow::{Result, anyhow, bail};
use std::path::{Path, PathBuf};

// Largest file listing pasted into the prompt; keeps the preamble bounded.
const MAX_LISTED_FILES: usize = 200;
// Directories that make a listing huge without telling the model much.
const SKIPPED_DIRS: [&str; 5] = ["target", "node_modules", "vendor", "dist", ".git"];

/// A directory the agent may work in. Paths handed to tools must go through `resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    /// Canonicalises the directory so later path checks compare real paths.
    pub fn open(path: &str) -> Result<Self> {
        let path = path.trim();
        anyhow::ensure!(!path.is_empty(), "workspace path is required");
        let root = std::fs::canonicalize(expand_home(path))
            .map_err(|e| anyhow!("cannot open workspace {path}: {e}"))?;
        anyhow::ensure!(root.is_dir(), "workspace is not a directory: {path}");
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a model-supplied path inside the root, refusing anything that escapes it.
    pub fn resolve(&self, relative: &str) -> Result<PathBuf> {
        let candidate = self.root.join(relative);
        // Canonicalise what exists, so symlinks are followed before the containment check.
        // What does not exist yet may only be plain names under it.
        let mut existing = candidate.as_path();
        let mut missing = Vec::new();
        let checked = loop {
            if let Ok(real) = std::fs::canonicalize(existing) {
                break missing.iter().rev().fold(real, |path, name| path.join(name));
            }
            // A link to nowhere would be followed by a write, wherever it points.
            if existing.is_symlink() {
                bail!("path is a broken link: {relative}");
            }
            let name = existing.file_name().ok_or_else(|| anyhow!("invalid path: {relative}"))?;
            missing.push(name.to_os_string());
            existing = existing.parent().ok_or_else(|| anyhow!("path does not exist: {relative}"))?;
        };
        if !checked.starts_with(&self.root) {
            bail!("path is outside the workspace: {relative}");
        }
        Ok(checked)
    }

    /// The prompt section that tells the model where it is.
    pub fn context(&self) -> String {
        let mut out = format!(
            "Your workspace is the directory {}. Paths you are given are relative to it.\n",
            self.root.display()
        );
        match self.list_files() {
            Ok(files) if files.is_empty() => out.push_str("The workspace is empty."),
            Ok(files) => {
                out.push_str("Files:\n");
                for file in files {
                    out.push_str("- ");
                    out.push_str(&file);
                    out.push('\n');
                }
            }
            Err(error) => out.push_str(&format!("Files could not be listed: {error}")),
        }
        out
    }

    // Tree walk with a depth cap, so a nested repo cannot stall the host.
    fn list_files(&self) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let mut pending = vec![(self.root.clone(), 1usize)];
        while let Some((dir, depth)) = pending.pop() {
            if depth > 4 || files.len() >= MAX_LISTED_FILES {
                continue;
            }
            for entry in std::fs::read_dir(&dir)? {
                let path = entry?.path();
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                if name.starts_with('.') || SKIPPED_DIRS.contains(&name) {
                    continue;
                }
                if path.is_dir() {
                    pending.push((path, depth + 1));
                } else if let Ok(relative) = path.strip_prefix(&self.root) {
                    files.push(relative.display().to_string());
                }
            }
        }
        files.sort();
        Ok(files)
    }
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => match std::env::var("HOME") {
            Ok(home) => PathBuf::from(home).join(rest),
            Err(_) => PathBuf::from(path),
        },
        None => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::Workspace;

    #[test]
    fn paths_stay_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path().to_str().unwrap()).unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();

        let inside = workspace.resolve("src/main.rs").unwrap();
        assert!(inside.starts_with(workspace.root()));
        // A file that does not exist yet still resolves for a later write.
        assert!(workspace.resolve("src/new.rs").is_ok());

        assert!(workspace.resolve("../outside").is_err());
        assert!(workspace.resolve("/etc/passwd").is_err());
        assert!(workspace.resolve("src/../../outside").is_err());

        let context = workspace.context();
        assert!(context.contains("src/main.rs"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_the_workspace() {
        let outside = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let workspace = Workspace::open(dir.path().to_str().unwrap()).unwrap();

        assert!(workspace.resolve("link/secret").is_err());
    }

    #[test]
    fn missing_directories_are_rejected() {
        assert!(Workspace::open("/definitely/not/here").is_err());
        assert!(Workspace::open("  ").is_err());
    }
}
