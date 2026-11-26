use crate::backend::agent::{AgentProfile, AgentSettings};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub openai_api_key: String,
    pub openai_model: String,
    pub provider_url: String,
    #[serde(default)]
    pub agents: Vec<AgentProfile>,
    #[serde(default)]
    pub main_agent: AgentSettings,
    // Remembers the folder you last picked in the app; each session stores its own copy.
    #[serde(default)]
    pub workspace: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            openai_api_key: String::new(),
            openai_model: "gpt-4o-mini".to_string(),
            provider_url: "https://api.openai.com/v1".to_string(),
            agents: Vec::new(),
            main_agent: AgentSettings::default(),
            workspace: None,
        }
    }
}

impl AppConfig {
    pub fn data_dir() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(".zro-rig")
    }

    pub fn config_path() -> PathBuf {
        Self::data_dir().join("config.json")
    }

    pub fn load() -> Result<Self> {
        let path = Self::config_path();
        if path.exists() {
            let content = std::fs::read_to_string(path)?;
            Ok(serde_json::from_str(&content)?)
        } else {
            Ok(Self::default())
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(self)?;
        std::fs::write(path, content)?;
        Ok(())
    }
}

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 20099;

#[cfg(test)]
mod tests {
    use super::{AgentSettings, AppConfig};

    #[test]
    fn old_config_defaults_to_no_agent_profiles() {
        let config: AppConfig =
            serde_json::from_str(r#"{"openai_api_key":"","openai_model":"m","provider_url":"u"}"#)
                .unwrap();
        assert!(config.agents.is_empty());
        assert_eq!(config.main_agent, AgentSettings::default());
    }
}
