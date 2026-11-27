use serde_json::Value;
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME not set");
    PathBuf::from(home).join(".zrocore")
}

fn settings_path() -> PathBuf {
    dir().join("settings.json")
}

// Creates ~/.zrocore and the data files if missing; safe to call on every start.
pub fn init() -> std::io::Result<()> {
    let dir = dir();
    std::fs::create_dir_all(&dir)?;

    for (name, empty) in [("chats.json", "[]"), ("settings.json", "{}")] {
        let path = dir.join(name);
        if !path.exists() {
            std::fs::write(path, empty)?;
        }
    }
    Ok(())
}

pub async fn read_settings() -> Value {
    match tokio::fs::read_to_string(settings_path()).await {
        Ok(s) => serde_json::from_str(&s).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    }
}

pub async fn write_settings(value: &Value) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    tokio::fs::write(settings_path(), json).await
}
