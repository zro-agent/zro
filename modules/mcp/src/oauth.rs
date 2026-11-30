//! OAuth credentials for remote servers, kept as one file per server under `oauth/`.

use async_trait::async_trait;
use rmcp::transport::auth::{AuthError, CredentialStore, StoredCredentials};
use std::{fs, path::PathBuf};

pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    /// Server names are validated to letters, digits, `-` and `_`, so the name is a safe file name.
    pub fn new(server: &str) -> Self {
        FileStore { path: PathBuf::from("oauth").join(format!("{server}.json")) }
    }

    pub fn signed_in(&self) -> bool {
        self.path.exists()
    }
}

fn failed(e: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(e.to_string())
}

#[async_trait]
impl CredentialStore for FileStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(failed),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(failed(e)),
        }
    }

    /// Tokens are secrets: written to a temp file only the user can read, then renamed over the old one.
    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let text = serde_json::to_string_pretty(&credentials).map_err(failed)?;
        fs::create_dir_all("oauth").map_err(failed)?;
        let tmp = self.path.with_extension("json.tmp");
        write_private(&tmp, &text).map_err(failed)?;
        fs::rename(&tmp, &self.path).map_err(failed)
    }

    async fn clear(&self) -> Result<(), AuthError> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(failed(e)),
        }
    }
}

#[cfg(unix)]
fn write_private(path: &PathBuf, text: &str) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &PathBuf, text: &str) -> std::io::Result<()> {
    fs::write(path, text)
}
