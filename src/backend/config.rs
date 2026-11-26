use crate::backend::agent::{AgentProfile, AgentSettings};
use crate::backend::provider::ProviderConfig;
use crate::backend::store::Store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Endpoints the app may talk to. The first one is the default.
    pub providers: Vec<ProviderConfig>,
    pub model: String,
    #[serde(default)]
    pub agents: Vec<AgentProfile>,
    #[serde(default)]
    pub main_agent: AgentSettings,
    // Remembers the folder you last picked in the app; each session stores its own copy.
    #[serde(default)]
    pub workspace: Option<String>,
}

/// The flat fields the app used before providers were a list. Read once, then dropped.
#[derive(Deserialize, Default)]
struct LegacyProvider {
    #[serde(default)]
    openai_api_key: String,
    #[serde(default)]
    openai_model: String,
    #[serde(default)]
    provider_url: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            providers: vec![ProviderConfig::default()],
            model: "gpt-4o-mini".to_string(),
            agents: Vec::new(),
            main_agent: AgentSettings::default(),
            workspace: None,
        }
    }
}

impl AppConfig {
    /// The provider new chats use: the first one, so reordering the list repoints the app.
    pub fn provider(&self) -> Option<&ProviderConfig> {
        self.providers.first()
    }

    pub fn provider_mut(&mut self) -> Option<&mut ProviderConfig> {
        self.providers.first_mut()
    }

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
            let config = Self::from_stored(stored)?;
            // Rewrites on every start only while the old shape is still on disk.
            config.save(store)?;
            return Ok(config);
        }
        let legacy = Self::config_path();
        let config = if legacy.is_file() {
            let stored: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&legacy)?)?;
            let config = Self::from_stored(stored)?;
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

    /// Accepts both shapes: a `providers` list, or the three flat fields from before it.
    fn from_stored(stored: serde_json::Value) -> Result<Self> {
        let mut value = stored;
        if value.get("providers").is_none() {
            let legacy: LegacyProvider = serde_json::from_value(value.clone())?;
            if let Some(object) = value.as_object_mut() {
                object.remove("openai_api_key");
                object.remove("openai_model");
                object.remove("provider_url");
                object.insert(
                    "providers".into(),
                    serde_json::json!([ProviderConfig {
                        id: "default".into(),
                        kind: crate::backend::provider::OPENAI_COMPATIBLE.into(),
                        base_url: legacy.provider_url,
                        api_key: legacy.openai_api_key,
                    }]),
                );
                object.insert("model".into(), serde_json::json!(legacy.openai_model));
            }
        }
        Ok(serde_json::from_value(value)?)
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
        let config = AppConfig::from_stored(
            serde_json::json!({"openai_api_key":"","openai_model":"m","provider_url":"u"}),
        )
        .unwrap();
        assert!(config.agents.is_empty());
        assert_eq!(config.main_agent, AgentSettings::default());
    }

    #[test]
    fn flat_provider_fields_become_a_provider_list() {
        let config = AppConfig::from_stored(serde_json::json!({
            "openai_api_key":"sk-1","openai_model":"m","provider_url":"https://x/v1"
        }))
        .unwrap();
        assert_eq!(config.model, "m");
        let provider = config.provider().unwrap();
        assert_eq!(provider.base_url, "https://x/v1");
        assert_eq!(provider.api_key, "sk-1");
        assert_eq!(provider.kind, crate::backend::provider::OPENAI_COMPATIBLE);
    }

    #[test]
    fn a_provider_list_is_left_alone() {
        let config = AppConfig::from_stored(serde_json::json!({
            "providers":[{"id":"a","base_url":"https://a/v1"}],"model":"m"
        }))
        .unwrap();
        assert_eq!(config.providers.len(), 1);
        assert_eq!(config.provider().unwrap().kind, "openai-compatible");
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
        assert_eq!(config.provider().unwrap().api_key, "sk-1");
        assert!(!legacy.exists());
        assert!(legacy.with_extension("json.imported").exists());

        let resaved = super::AppConfig::load(&store).unwrap();
        assert_eq!(resaved.provider().unwrap().api_key, "sk-1");
        match old_home {
            Some(home) => unsafe { std::env::set_var("HOME", home) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}
