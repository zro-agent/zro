use crate::backend::agent::{AgentProfile, AgentSettings};
use crate::backend::store::Store;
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
    pub fn config_path() -> PathBuf {
        Self::data_dir().join("config.json")
    }

    pub fn data_dir() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(".zro-rig")
    }

    const STORE_KEY: &'static str = "config";

    /// Reads the settings, importing `config.json` once on the first start after the move.
    pub fn load(store: &Store) -> Result<Self> {
        if let Some(stored) = store.setting(Self::STORE_KEY)? {
            return Ok(serde_json::from_value(stored)?);
        }
        let legacy = Self::config_path();
        let config = if legacy.is_file() {
            let config: Self = serde_json::from_str(&std::fs::read_to_string(&legacy)?)?;
            config.save(store)?;
            let archived = legacy.with_extension("json.imported");
            std::fs::rename(&legacy, &archived)?;
            tracing::info!("moved settings from config.json into the database");
            config
        } else {
            Self::default()
        };
        Ok(config)
    }

    pub fn save(&self, store: &Store) -> Result<()> {
        store.put_setting(Self::STORE_KEY, &serde_json::to_value(self)?)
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

    #[test]
    fn settings_move_out_of_the_json_file_once() {
        let home = tempfile::tempdir().unwrap();
        let old_home = std::env::var_os("HOME");
        // SAFETY: this test does not read the environment from other threads.
        unsafe { std::env::set_var("HOME", home.path()) };
        let store = crate::backend::store::Store::open(home.path()).unwrap();
        let legacy = super::AppConfig::config_path();
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            r#"{"openai_api_key":"sk-1","openai_model":"m","provider_url":"u"}"#,
        )
        .unwrap();

        let config = super::AppConfig::load(&store).unwrap();
        assert_eq!(config.openai_api_key, "sk-1");
        assert!(!legacy.exists());
        assert!(legacy.with_extension("json.imported").exists());

        let resaved = super::AppConfig::load(&store).unwrap();
        assert_eq!(resaved.openai_api_key, "sk-1");
        match old_home {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}
