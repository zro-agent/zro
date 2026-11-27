use crate::backend::agent::AgentSettings;
use crate::backend::provider::ProviderConfig;
use crate::backend::store::Store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Endpoints the app may talk to, in the order the picker shows them.
    pub providers: Vec<ProviderConfig>,
    /// The id new chats start on. Absent or unknown falls back to the first entry,
    /// so a config written before this field existed keeps working.
    #[serde(default)]
    pub default_provider_id: Option<String>,
    pub model: String,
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
            default_provider_id: None,
            model: "gpt-4o-mini".to_string(),
            main_agent: AgentSettings::default(),
            workspace: None,
        }
    }
}

impl AppConfig {
    /// The provider new chats use: `default_provider_id`, else the first entry.
    pub fn provider(&self) -> Option<&ProviderConfig> {
        self.default_provider_id
            .as_deref()
            .and_then(|id| self.provider_by_id(id))
            .or_else(|| self.providers.first())
    }

    /// Looks a provider up by id; ids reach stored sessions, so this is the
    /// only lookup that keeps list order from mattering.
    pub fn provider_by_id(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn provider_by_id_mut(&mut self, id: &str) -> Option<&mut ProviderConfig> {
        self.providers.iter_mut().find(|p| p.id == id)
    }

    /// Adds a provider, rejecting a duplicate id or an unknown kind.
    pub fn add_provider(&mut self, provider: ProviderConfig) -> Result<()> {
        provider.validate()?;
        anyhow::ensure!(
            self.provider_by_id(&provider.id).is_none(),
            "a provider with id `{}` already exists",
            provider.id
        );
        self.providers.push(provider);
        Ok(())
    }

    /// Replaces the provider with the same id. The id itself is not editable —
    /// stored sessions point at it — so a rename is add + remove.
    pub fn update_provider(&mut self, provider: ProviderConfig) -> Result<()> {
        provider.validate()?;
        let slot = self
            .provider_by_id_mut(&provider.id)
            .ok_or_else(|| anyhow::anyhow!("no provider with id `{}`", provider.id))?;
        *slot = provider;
        Ok(())
    }

    /// Removes a provider. The last one cannot go, since every chat needs an
    /// endpoint; the default moves to the first survivor if it was removed.
    pub fn remove_provider(&mut self, id: &str) -> Result<()> {
        anyhow::ensure!(
            self.provider_by_id(id).is_some(),
            "no provider with id `{id}`"
        );
        anyhow::ensure!(
            self.providers.len() > 1,
            "the last provider cannot be removed"
        );
        self.providers.retain(|p| p.id != id);
        if self.default_provider_id.as_deref() == Some(id) {
            self.default_provider_id = None;
        }
        Ok(())
    }

    /// Makes `id` the default. Kept separate from the provider list order so
    /// reordering the picker never silently repoints new chats.
    pub fn set_default_provider(&mut self, id: &str) -> Result<()> {
        anyhow::ensure!(
            self.provider_by_id(id).is_some(),
            "no provider with id `{id}`"
        );
        self.default_provider_id = Some(id.to_string());
        Ok(())
    }

    /// The provider a request asked for, falling back to the default. Matching
    /// on `id` keeps the config order from mattering for a stored session.
    pub fn provider_or_first(&self, id: Option<&str>) -> Option<&ProviderConfig> {
        id.and_then(|id| self.provider_by_id(id))
            .or_else(|| self.provider())
    }

    pub fn config_path() -> PathBuf {
        Self::data_dir().join("config.json")
    }

    pub fn data_dir() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(".zrocore")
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
    fn an_old_config_still_loads() {
        let config = AppConfig::from_stored(
            serde_json::json!({"openai_api_key":"","openai_model":"m","provider_url":"u"}),
        )
        .unwrap();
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
    fn a_request_can_name_any_provider_and_falls_back_to_the_first() {
        let config = AppConfig::from_stored(serde_json::json!({
            "providers":[
                {"id":"a","base_url":"https://a/v1"},
                {"id":"b","base_url":"https://b/v1"}
            ],
            "model":"m"
        }))
        .unwrap();

        assert_eq!(config.provider_or_first(Some("b")).unwrap().id, "b");
        assert_eq!(config.provider_or_first(Some("a")).unwrap().id, "a");
        // Unknown or absent ids keep working instead of failing the turn.
        assert_eq!(config.provider_or_first(Some("nope")).unwrap().id, "a");
        assert_eq!(config.provider_or_first(None).unwrap().id, "a");
    }

    #[test]
    fn the_default_provider_id_beats_list_order() {
        let mut config = AppConfig::from_stored(serde_json::json!({
            "providers":[
                {"id":"a","base_url":"https://a/v1"},
                {"id":"b","base_url":"https://b/v1"}
            ],
            "default_provider_id":"b",
            "model":"m"
        }))
        .unwrap();
        assert_eq!(config.provider().unwrap().id, "b");
        // A request naming nothing gets the default, not the first entry.
        assert_eq!(config.provider_or_first(None).unwrap().id, "b");
        assert_eq!(config.provider_or_first(Some("a")).unwrap().id, "a");

        // An id that no longer exists falls back instead of failing.
        config.set_default_provider("a").unwrap();
        assert_eq!(config.provider().unwrap().id, "a");
        config.default_provider_id = Some("gone".into());
        assert_eq!(config.provider().unwrap().id, "a");
    }

    #[test]
    fn a_provider_can_be_added_updated_and_removed() {
        let mut config = AppConfig::default();
        let anthropic = crate::backend::provider::ProviderConfig {
            id: "claude".into(),
            kind: crate::backend::provider::ANTHROPIC.into(),
            base_url: "https://api.anthropic.com/v1".into(),
            api_key: "sk-ant".into(),
        };
        config.add_provider(anthropic.clone()).unwrap();
        assert_eq!(config.providers.len(), 2);
        assert_eq!(config.provider_by_id("claude").unwrap().kind, "anthropic");

        // Ids are unique.
        assert!(config.add_provider(anthropic.clone()).is_err());

        let edited = crate::backend::provider::ProviderConfig {
            base_url: "https://proxy.example/v1".into(),
            ..anthropic
        };
        config.update_provider(edited).unwrap();
        assert_eq!(
            config.provider_by_id("claude").unwrap().base_url,
            "https://proxy.example/v1"
        );

        assert!(config.update_provider(crate::backend::provider::ProviderConfig {
            id: "absent".into(),
            ..crate::backend::provider::ProviderConfig::default()
        })
        .is_err());

        config.set_default_provider("claude").unwrap();
        config.remove_provider("claude").unwrap();
        assert_eq!(config.providers.len(), 1);
        // The default followed the removal back to the survivor.
        assert_eq!(config.default_provider_id, None);
        assert_eq!(config.provider().unwrap().id, "default");
    }

    #[test]
    fn the_last_provider_cannot_be_removed() {
        let mut config = AppConfig::default();
        assert!(config.remove_provider("default").is_err());
        assert!(config.remove_provider("nope").is_err());
        assert_eq!(config.providers.len(), 1);
    }

    #[test]
    fn an_unknown_kind_cannot_be_added() {
        let mut config = AppConfig::default();
        let bad = crate::backend::provider::ProviderConfig {
            id: "bad".into(),
            kind: "carrier-pigeon".into(),
            ..crate::backend::provider::ProviderConfig::default()
        };
        assert!(config.add_provider(bad).is_err());
        assert_eq!(config.providers.len(), 1);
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
