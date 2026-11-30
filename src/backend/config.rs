use crate::backend::agent::AgentSettings;
use crate::backend::provider::{Auth, BaseUrl, Kind, ProviderConfig};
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
    pub main_agent: AgentSettings,
    /// The folders chats may work in, to pick from per chat.
    #[serde(default)]
    pub workspaces: Vec<String>,
    /// The folder new chats start in. Each chat keeps the one it was given.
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
            main_agent: AgentSettings::default(),
            workspaces: Vec::new(),
            workspace: None,
        }
    }
}

impl AppConfig {
    /// The default provider: the first one, so reordering the list repoints the app.
    pub fn provider(&self) -> Option<&ProviderConfig> {
        self.providers.first()
    }

    /// The provider with this id, or the default when none is asked for.
    pub fn provider_named(&self, id: Option<&str>) -> Result<&ProviderConfig> {
        match id.filter(|id| !id.is_empty()) {
            Some(id) => self
                .providers
                .iter()
                .find(|provider| provider.id == id)
                .ok_or_else(|| anyhow::anyhow!("Unknown provider: {id}")),
            None => self.provider().ok_or_else(|| anyhow::anyhow!("No provider is configured")),
        }
    }

    /// Adds a provider of `kind` and returns its id, made from the name and kept unique.
    pub fn add_provider(&mut self, kind: &str, name: &str, base_url: &str, api_key: Option<&str>) -> Result<String> {
        let kind = crate::backend::provider::kind(kind)
            .ok_or_else(|| anyhow::anyhow!("unknown provider kind `{kind}`"))?;
        let name = clean_name(name)?;
        let (base_url, api_key) = clean_endpoint(kind, base_url, api_key)?;
        let slug: String = name
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let slug = if slug.is_empty() { "provider".to_string() } else { slug };
        let taken = |id: &str| self.providers.iter().any(|provider| provider.id == id);
        let id = (1..)
            .map(|n| if n == 1 { slug.clone() } else { format!("{slug}-{n}") })
            .find(|id| !taken(id))
            .expect("some suffix is free");
        self.providers.push(ProviderConfig {
            id: id.clone(),
            name,
            kind: kind.id.to_string(),
            base_url,
            api_key: api_key.unwrap_or_default(),
            ..ProviderConfig::default()
        });
        Ok(id)
    }

    /// Changes a provider; its kind stays. A missing or empty key keeps the saved one, so a
    /// form that never shows the key can still save the rest.
    pub fn update_provider(&mut self, id: &str, name: &str, base_url: &str, api_key: Option<&str>) -> Result<()> {
        let provider = self
            .providers
            .iter_mut()
            .find(|provider| provider.id == id)
            .ok_or_else(|| anyhow::anyhow!("Unknown provider: {id}"))?;
        let (name, (base_url, api_key)) = (clean_name(name)?, clean_endpoint(provider.kind()?, base_url, api_key)?);
        provider.name = name;
        provider.base_url = base_url;
        if let Some(key) = api_key.filter(|key| !key.is_empty()) {
            provider.api_key = key;
        }
        Ok(())
    }

    /// Chooses which of a provider's models the chat picker offers; `None` offers them all.
    pub fn set_shown_models(&mut self, id: &str, models: Option<Vec<String>>) -> Result<()> {
        let provider = self
            .providers
            .iter_mut()
            .find(|provider| provider.id == id)
            .ok_or_else(|| anyhow::anyhow!("Unknown provider: {id}"))?;
        provider.shown_models = models.map(|models| {
            let mut kept: Vec<String> = Vec::new();
            for model in models.into_iter().map(|model| model.trim().to_string()).filter(|model| !model.is_empty()) {
                if !kept.contains(&model) {
                    kept.push(model);
                }
            }
            kept
        });
        Ok(())
    }

    /// Removes a provider. The last one stays: chats always need somewhere to go.
    pub fn remove_provider(&mut self, id: &str) -> Result<()> {
        self.provider_named(Some(id))?;
        anyhow::ensure!(self.providers.len() > 1, "the last provider cannot be removed");
        self.providers.retain(|provider| provider.id != id);
        Ok(())
    }

    /// Moves a provider to the front, where new chats look for it.
    pub fn make_default_provider(&mut self, id: &str) -> Result<()> {
        let at = self
            .providers
            .iter()
            .position(|provider| provider.id == id)
            .ok_or_else(|| anyhow::anyhow!("Unknown provider: {id}"))?;
        let provider = self.providers.remove(at);
        self.providers.insert(0, provider);
        Ok(())
    }

    pub fn config_path() -> PathBuf {
        Self::data_dir().join("config.json")
    }

    pub fn data_dir() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(".zroagent")
    }

    /// Remembers a folder. The first one becomes the default for new chats.
    pub fn add_workspace(&mut self, path: String) {
        if !self.workspaces.contains(&path) {
            self.workspaces.push(path.clone());
        }
        self.workspace.get_or_insert(path);
    }

    /// Forgets a folder; if it was the default, the next one takes over.
    pub fn remove_workspace(&mut self, path: &str) {
        self.workspaces.retain(|known| known != path);
        if self.workspace.as_deref() == Some(path) {
            self.workspace = self.workspaces.first().cloned();
        }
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
                        name: "Default".into(),
                        kind: crate::backend::provider::OPENAI_COMPATIBLE.into(),
                        base_url: legacy.provider_url,
                        api_key: legacy.openai_api_key,
                        shown_models: None,
                    }]),
                );
                object.insert("model".into(), serde_json::json!(legacy.openai_model));
            }
        }
        let mut config: Self = serde_json::from_value(value)?;
        // Before there was a list, the one folder was all there was.
        if let Some(folder) = config.workspace.clone() {
            config.add_workspace(folder);
        }
        Ok(config)
    }

    pub fn save(&self, store: &Store) -> Result<()> {
        store.put_setting(Self::STORE_KEY, &serde_json::to_value(self)?)
    }
}

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 20099;

/// `PORT` from the environment, so a second instance can run beside the first.
fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    anyhow::ensure!(
        (1..=60).contains(&name.chars().count()),
        "the provider needs a name of at most 60 characters"
    );
    Ok(name.to_string())
}

/// The address and key to save for a provider of `kind`: an address only where the kind
/// takes one, a key only where the kind takes one.
fn clean_endpoint(kind: &Kind, base_url: &str, api_key: Option<&str>) -> Result<(String, Option<String>)> {
    let base_url = match (kind.base_url, base_url.trim()) {
        (BaseUrl::Fixed, _) | (BaseUrl::Optional, "") => String::new(),
        (BaseUrl::Required, "") => anyhow::bail!("{} needs a base URL", kind.label),
        _ => clean_url(base_url)?,
    };
    let key = api_key.map(str::trim).filter(|key| !key.is_empty());
    anyhow::ensure!(key.is_none() || kind.auth == Auth::ApiKey, "{} takes no API key", kind.label);
    Ok((base_url, key.map(str::to_string)))
}

fn clean_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    anyhow::ensure!(
        url.starts_with("http://") || url.starts_with("https://"),
        "the endpoint must start with http:// or https://"
    );
    Ok(url.to_string())
}

pub fn port() -> u16 {
    std::env::var("PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(DEFAULT_PORT)
}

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

    #[test]
    fn workspaces_are_listed_once_and_the_default_follows_removals() {
        let mut config = AppConfig::default();
        config.add_workspace("/a".into());
        config.add_workspace("/b".into());
        config.add_workspace("/a".into());
        assert_eq!(config.workspaces, ["/a", "/b"]);
        assert_eq!(config.workspace.as_deref(), Some("/a"), "the first is the default");

        config.remove_workspace("/a");
        assert_eq!(config.workspace.as_deref(), Some("/b"));
        config.remove_workspace("/b");
        assert_eq!(config.workspace, None);
    }

    #[test]
    fn the_single_folder_of_an_old_config_joins_the_list() {
        let config = AppConfig::from_stored(serde_json::json!({
            "providers": [], "model": "m", "workspace": "/old"
        }))
        .unwrap();
        assert_eq!(config.workspaces, ["/old"]);
    }

    #[test]
    fn providers_are_added_changed_defaulted_and_never_emptied() {
        let mut config = AppConfig::default();
        let local = config.add_provider("openai-compatible", "My Local LLM", "http://localhost:8080/v1/", Some("k1")).unwrap();
        assert_eq!(local, "my-local-llm");
        assert_eq!(config.add_provider("openai-compatible", "My Local LLM", "http://x", None).unwrap(), "my-local-llm-2");
        assert_eq!(config.add_provider("openai-compatible", "!!!", "http://x", None).unwrap(), "provider");
        assert_eq!(config.provider_named(Some(&local)).unwrap().base_url, "http://localhost:8080/v1");

        // No key sent: the saved one stays.
        config.update_provider(&local, "Local", "http://localhost:9000/v1", None).unwrap();
        let saved = config.provider_named(Some(&local)).unwrap();
        assert_eq!((saved.name.as_str(), saved.api_key.as_str()), ("Local", "k1"));

        assert!(config.add_provider("openai-compatible", "  ", "http://x", None).is_err());
        assert!(config.add_provider("openai-compatible", "x", "ftp://x", None).is_err());
        assert!(config.update_provider("nope", "x", "http://x", None).is_err());

        config.make_default_provider(&local).unwrap();
        assert_eq!(config.provider().unwrap().id, local);
        assert_eq!(config.provider_named(None).unwrap().id, local);
        assert!(config.provider_named(Some("nope")).is_err());

        let rest: Vec<String> = config.providers.iter().map(|p| p.id.clone()).collect();
        for id in &rest[..rest.len() - 1] {
            config.remove_provider(id).unwrap();
        }
        assert!(config.remove_provider(&rest[rest.len() - 1]).is_err(), "the last one stays");
    }

    #[test]
    fn a_provider_is_checked_against_its_kind() {
        let mut config = AppConfig::default();
        // An address is optional where the kind has one, and dropped where it is fixed.
        let groq = config.add_provider("groq", "Groq", "", Some("k")).unwrap();
        assert_eq!(config.provider_named(Some(&groq)).unwrap().base_url, "");
        let copilot = config.add_provider("copilot", "Copilot", "http://ignored", None).unwrap();
        assert_eq!(config.provider_named(Some(&copilot)).unwrap().base_url, "");
        // Required where there is no default; no key where the kind takes none.
        assert!(config.add_provider("azure", "Az", "", None).is_err());
        assert!(config.add_provider("openai-compatible", "x", "", None).is_err());
        assert!(config.add_provider("ollama", "x", "", Some("k")).is_err());
        assert!(config.add_provider("chatgpt", "x", "", Some("k")).is_err());
        assert!(config.add_provider("ollama", "Local", "", None).is_ok());
        assert!(config.add_provider("no-such", "x", "", None).is_err());
        // The kind never changes; a key for a kind without one is still refused.
        config.update_provider(&groq, "Groq 2", "", None).unwrap();
        assert_eq!(config.provider_named(Some(&groq)).unwrap().kind, "groq");
        assert!(config.update_provider(&copilot, "C", "", Some("k")).is_err());
    }

    #[test]
    fn shown_models_are_cleaned_and_can_be_reset_to_all() {
        let mut config = AppConfig::default();
        config.set_shown_models("default", Some(vec![" a ".into(), "b".into(), "a".into(), "".into()])).unwrap();
        assert_eq!(config.provider().unwrap().shown_models, Some(vec!["a".to_string(), "b".to_string()]));
        config.set_shown_models("default", Some(vec![])).unwrap();
        assert_eq!(config.provider().unwrap().shown_models, Some(vec![]), "none shown is allowed");
        config.set_shown_models("default", None).unwrap();
        assert_eq!(config.provider().unwrap().shown_models, None);
        assert!(config.set_shown_models("nope", None).is_err());
    }
}
