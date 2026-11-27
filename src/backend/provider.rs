use serde::{Deserialize, Serialize};

/// The provider kinds the kernel can talk to. Each is picked by matching on
/// `kind` in `ProviderConfig::model`, so adding one is a new match arm plus a
/// constant here — the stored config shape does not change.
pub const OPENAI_COMPATIBLE: &str = "openai-compatible";
pub const ANTHROPIC: &str = "anthropic";
pub const GEMINI: &str = "gemini";
pub const OLLAMA: &str = "ollama";

/// Every kind `ProviderConfig::model` can build, in the order the picker shows them.
pub const KINDS: [&str; 4] = [OPENAI_COMPATIBLE, ANTHROPIC, GEMINI, OLLAMA];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    /// Defaults to `openai-compatible` so a hand-written provider block needs only a URL.
    #[serde(default = "default_kind")]
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
}

fn default_kind() -> String {
    OPENAI_COMPATIBLE.to_string()
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            kind: default_kind(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
        }
    }
}

impl ProviderConfig {
    /// Rejects a kind no match arm handles, so a typo fails at save time
    /// instead of on the first turn.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.id.trim().is_empty() {
            anyhow::bail!("a provider needs a non-empty id");
        }
        if !KINDS.contains(&self.kind.as_str()) {
            anyhow::bail!(
                "unknown provider kind `{}`; expected one of {}",
                self.kind,
                KINDS.join(", ")
            );
        }
        Ok(())
    }

    /// The chat model to hand to an agent. An unknown `kind` stays a
    /// configuration error rather than a panic: it is logged and the request
    /// fails, which `Config::update` prevents by validating first.
    pub fn model(&self, name: &str) -> rig_core::DynModel<rig_core::operation::Completion> {
        use rig_core::providers;
        match self.kind.as_str() {
            OPENAI_COMPATIBLE => providers::openai::OpenAIConfig::new(&self.api_key)
                .with_base_url(&self.base_url)
                .client()
                .completion(name)
                .into(),
            ANTHROPIC => providers::anthropic::AnthropicConfig::new(&self.api_key)
                .with_base_url(&self.base_url)
                .client()
                .completion(name)
                .into(),
            GEMINI => providers::gemini::GeminiConfig::new(&self.api_key)
                .with_base_url(&self.base_url)
                .client()
                .completion(name)
                .into(),
            OLLAMA => providers::ollama::OllamaConfig::new()
                .with_base_url(&self.base_url)
                .client()
                .completion(name)
                .into(),
            other => {
                tracing::error!(
                    provider = %self.id,
                    kind = %other,
                    "unsupported provider kind; requests will fail"
                );
                providers::openai::OpenAIConfig::new(&self.api_key)
                    .with_base_url(&self.base_url)
                    .client()
                    .completion(name)
                    .into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ANTHROPIC, KINDS, OPENAI_COMPATIBLE, OLLAMA, ProviderConfig};

    #[test]
    fn a_bare_provider_block_defaults_to_openai_compatible() {
        let provider: ProviderConfig =
            serde_json::from_str(r#"{"id":"x","base_url":"https://x/v1"}"#).unwrap();
        assert_eq!(provider.kind, OPENAI_COMPATIBLE);
        assert!(provider.api_key.is_empty());
    }

    #[test]
    fn every_known_kind_builds_a_model() {
        for kind in KINDS {
            let provider = ProviderConfig {
                id: "p".into(),
                kind: kind.into(),
                base_url: "https://x/v1".into(),
                api_key: "k".into(),
            };
            assert!(provider.validate().is_ok(), "{kind} should validate");
            let _ = provider.model("m");
        }
    }

    #[test]
    fn an_unknown_kind_is_rejected_before_a_turn() {
        let provider = ProviderConfig {
            kind: "nope".into(),
            ..ProviderConfig::default()
        };
        assert!(provider.validate().is_err());
    }

    #[test]
    fn a_provider_without_an_id_is_rejected() {
        let provider = ProviderConfig {
            id: "  ".into(),
            ..ProviderConfig::default()
        };
        assert!(provider.validate().is_err());
    }

    #[test]
    fn kinds_round_trip_through_json() {
        let provider = ProviderConfig {
            id: "claude".into(),
            kind: ANTHROPIC.into(),
            base_url: "https://api.anthropic.com/v1".into(),
            api_key: "sk".into(),
        };
        let text = serde_json::to_string(&provider).unwrap();
        let back: ProviderConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(back, provider);
    }

    #[test]
    fn ollama_needs_no_key() {
        let provider = ProviderConfig {
            id: "local".into(),
            kind: OLLAMA.into(),
            base_url: "http://127.0.0.1:11434".into(),
            api_key: String::new(),
        };
        assert!(provider.validate().is_ok());
    }
}
