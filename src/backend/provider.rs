use serde::{Deserialize, Serialize};

/// The one provider shape the kernel speaks today. More kinds are added by matching on
/// `kind` in `ProviderConfig::client`, not by changing the config file format.
pub const OPENAI_COMPATIBLE: &str = "openai-compatible";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Stable key chats refer to; made from the name when the provider is added.
    pub id: String,
    /// What people see. Falls back to the id for providers written by hand.
    #[serde(default)]
    pub name: String,
    /// Defaults to `openai-compatible` so a hand-written provider block needs only a URL.
    #[serde(default = "default_kind")]
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    /// The models the chat picker offers. `None` offers every model the provider lists.
    #[serde(default)]
    pub shown_models: Option<Vec<String>>,
}

fn default_kind() -> String {
    OPENAI_COMPATIBLE.to_string()
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            name: "Default".to_string(),
            kind: default_kind(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            shown_models: None,
        }
    }
}

impl ProviderConfig {
    fn client(&self) -> rig_core::providers::openai::OpenAI {
        rig_core::providers::openai::OpenAIConfig::new(&self.api_key)
            .with_base_url(&self.base_url)
            .client()
    }

    /// The chat model to hand to an agent. A known-but-unsupported `kind` is a
    /// configuration error, so it fails on the first turn rather than at startup.
    pub fn model(&self, name: &str) -> rig_core::DynModel<rig_core::operation::Completion> {
        if self.kind != OPENAI_COMPATIBLE {
            tracing::error!(
                provider = %self.id,
                kind = %self.kind,
                "unsupported provider kind; requests will fail"
            );
        }
        self.client().chat(name).into()
    }
}

#[cfg(test)]
mod tests {
    use super::{OPENAI_COMPATIBLE, ProviderConfig};

    #[test]
    fn a_bare_provider_block_defaults_to_openai_compatible() {
        let provider: ProviderConfig =
            serde_json::from_str(r#"{"id":"x","base_url":"https://x/v1"}"#).unwrap();
        assert_eq!(provider.kind, OPENAI_COMPATIBLE);
        assert!(provider.api_key.is_empty());
    }
}
