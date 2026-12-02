//! Providers: what a chat talks to. `KINDS` is the registry of every kind of provider the
//! app can build a chat model for; `ProviderConfig` is one saved provider of one kind.
//! rig-core does the per-vendor work (endpoints, auth headers, request dialects), so a kind
//! is only its rig vendor plus what the settings page needs to know about it.

use std::future::{Future, ready};
use std::sync::OnceLock;

use anyhow::{Result, anyhow, ensure};
use rig_core::{
    DynModel,
    catalog::{Catalog, Connector},
    http_client::{
        Bytes, DynHttpClient, Error, HttpClientExt, LazyBody, MultipartForm, Request, Response,
        StreamingResponse,
    },
    operation::Completion,
    providers::{
        chatgpt,
        openai::OpenAIConfig,
        registry::{ProviderConfig as RigConfig, ProviderId},
    },
    wasm_compat::WasmCompatSend,
};
use serde::{Deserialize, Serialize};

use crate::backend::auth;

/// The kind a provider block has when none is written: any server that speaks the OpenAI
/// Chat Completions API.
pub const OPENAI_COMPATIBLE: &str = "openai-compatible";

/// How a kind of provider proves who is asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    /// An API key typed into the provider form.
    ApiKey,
    /// Nothing: a local server.
    None,
    /// A sign-in the user completes in a browser (see `auth.rs`); no key is stored here.
    OAuth,
}

impl Auth {
    pub fn as_str(self) -> &'static str {
        match self {
            Auth::ApiKey => "api_key",
            Auth::None => "none",
            Auth::OAuth => "oauth",
        }
    }
}

/// What a provider's `base_url` means for a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseUrl {
    /// The kind has one address; whatever is saved is ignored.
    Fixed,
    /// The kind has a default address; a saved URL (a proxy, another port) replaces it.
    Optional,
    /// There is no default: the user's own server or resource.
    Required,
}

/// One kind of provider.
#[derive(Debug, Clone, Copy)]
pub struct Kind {
    /// What a saved provider calls it in `kind`.
    pub id: &'static str,
    pub label: &'static str,
    /// The rig-core vendor that speaks to it (`ProviderId::catalog`).
    pub vendor: &'static str,
    pub auth: Auth,
    pub base_url: BaseUrl,
    /// Whether the provider has an endpoint that lists its models.
    pub lists_models: bool,
    /// Talk Chat Completions, which every OpenAI-compatible server has, instead of the
    /// route rig-core picks for the vendor (OpenAI's own is the newer Responses API).
    chat_route: bool,
    /// What the settings page tells the user about it.
    pub notes: &'static str,
}

/// The common case: an API key, the vendor's own address, a model list.
const fn api(id: &'static str, label: &'static str) -> Kind {
    Kind {
        id,
        label,
        vendor: id,
        auth: Auth::ApiKey,
        base_url: BaseUrl::Optional,
        lists_models: true,
        chat_route: false,
        notes: "",
    }
}

const NO_TOOLS: &str = "Does not take tool calls: chats with it run without the agent's tools.";

/// Every kind of provider, in the order the settings page offers them. rig-core also ships
/// voyageai (embeddings only) and catalog entries served by other crates (Bedrock, Vertex AI,
/// candle); none of them can run a chat from this config shape.
pub const KINDS: &[Kind] = &[
    Kind {
        vendor: "openai",
        base_url: BaseUrl::Required,
        chat_route: true,
        notes: "Any server that speaks the OpenAI Chat Completions API (vLLM, LM Studio, a proxy). The key may stay empty.",
        ..api(OPENAI_COMPATIBLE, "OpenAI-compatible server")
    },
    Kind {
        vendor: "openai",
        base_url: BaseUrl::Required,
        notes: "A server that speaks the OpenAI Responses API (/responses). The key may stay empty.",
        ..api("openai-compatible-responses", "OpenAI-compatible server (Responses)")
    },
    api("openai", "OpenAI"),
    api("anthropic", "Anthropic"),
    Kind { vendor: "gcp.gemini", ..api("gemini", "Google Gemini") },
    Kind {
        vendor: "azure.openai",
        base_url: BaseUrl::Required,
        notes: "The base URL is your resource endpoint; the model name is the deployment name.",
        ..api("azure", "Azure OpenAI")
    },
    api("xai", "xAI"),
    api("groq", "Groq"),
    api("mistral", "Mistral"),
    api("deepseek", "DeepSeek"),
    api("openrouter", "OpenRouter"),
    api("together", "Together AI"),
    Kind { lists_models: false, notes: NO_TOOLS, ..api("perplexity", "Perplexity") },
    api("moonshot", "Moonshot"),
    Kind { notes: NO_TOOLS, ..api("hyperbolic", "Hyperbolic") },
    api("huggingface", "Hugging Face"),
    api("cohere", "Cohere"),
    api("zai", "Z.ai"),
    api("minimax", "MiniMax"),
    api("venice", "Venice"),
    api("doubleword", "Doubleword"),
    api("xiaomimimo", "Xiaomi MiMo"),
    api("opencode", "OpenCode Zen"),
    api("opencode-go", "OpenCode Go"),
    Kind { notes: NO_TOOLS, ..api("mira", "Mira") },
    Kind { auth: Auth::None, notes: "A local Ollama server.", ..api("ollama", "Ollama") },
    Kind { auth: Auth::None, notes: "A local llama.cpp server.", ..api("llamacpp", "llama.cpp") },
    Kind {
        auth: Auth::OAuth,
        base_url: BaseUrl::Fixed,
        notes: "Uses your ChatGPT plan. Sign in with a device code; ChatGPT must allow device-code sign-in in its security settings.",
        ..api("chatgpt", "ChatGPT subscription")
    },
    Kind {
        auth: Auth::OAuth,
        base_url: BaseUrl::Fixed,
        lists_models: false,
        notes: "Uses your GitHub Copilot plan. Sign in with a device code.",
        ..api("copilot", "GitHub Copilot")
    },
];

/// The kind with this id.
pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.id == id)
}

/// A kind as the settings page reads it.
#[derive(Serialize)]
pub struct KindView {
    id: &'static str,
    label: &'static str,
    auth: &'static str,
    /// `fixed`, `optional` or `required`.
    base_url: &'static str,
    base_url_required: bool,
    /// Where the kind goes when no URL is saved; empty when the user must supply one.
    base_url_default: String,
    can_list_models: bool,
    hint: &'static str,
}

impl Kind {
    pub fn view(&self) -> KindView {
        KindView {
            id: self.id,
            label: self.label,
            auth: self.auth.as_str(),
            base_url: match self.base_url {
                BaseUrl::Fixed => "fixed",
                BaseUrl::Optional => "optional",
                BaseUrl::Required => "required",
            },
            base_url_required: self.base_url == BaseUrl::Required,
            base_url_default: match self.base_url {
                BaseUrl::Required => String::new(),
                _ => self.rig_config("", "").map(|c| c.base_url().to_string()).unwrap_or_default(),
            },
            can_list_models: self.lists_models,
            hint: self.notes,
        }
    }

    /// rig-core's own configuration for this kind. A saved `base_url` replaces the vendor's
    /// address unless the kind has only one; a kind that needs one it does not have is refused.
    fn rig_config(&self, api_key: &str, base_url: &str) -> Result<RigConfig> {
        let config = ProviderId::catalog(self.vendor)
            .and_then(|id| id.config(api_key))
            .ok_or_else(|| anyhow!("rig-core has no `{}` provider", self.vendor))?;
        match self.base_url {
            BaseUrl::Fixed => Ok(config),
            BaseUrl::Optional if base_url.is_empty() => Ok(config),
            BaseUrl::Required if base_url.is_empty() => {
                Err(anyhow!("{} needs a base URL", self.label))
            }
            _ => Ok(config.with_base_url(base_url)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Stable key chats refer to; made from the name when the provider is added.
    pub id: String,
    /// What people see. Falls back to the id for providers written by hand.
    #[serde(default)]
    pub name: String,
    /// One of `KINDS`. Defaults to `openai-compatible` so a hand-written provider block
    /// needs only a URL.
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Empty for a kind that has its own address.
    #[serde(default)]
    pub base_url: String,
    /// Only for kinds that take a key.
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

/// Context sizes providers advertised in their model lists, by (provider id, model); filled as the lists are read.
static ADVERTISED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(String, String), u32>>> =
    std::sync::LazyLock::new(Default::default);

/// The process-wide HTTP client every provider sends through.
pub fn shared_http() -> Result<DynHttpClient> {
    static SHARED: OnceLock<Option<DynHttpClient>> = OnceLock::new();
    SHARED
        .get_or_init(|| Connector::default().transport().shared())
        .clone()
        .ok_or_else(|| anyhow!("this build has no HTTP client"))
}

impl ProviderConfig {
    /// This provider's kind, or why it has none.
    pub fn kind(&self) -> Result<&'static Kind> {
        kind(&self.kind).ok_or_else(|| anyhow!("unknown provider kind `{}`", self.kind))
    }

    /// The HTTP client for this provider: the shared one, or, for a sign-in kind, one that
    /// attaches the signed-in credential to every request.
    fn http(&self, kind: &Kind) -> Result<DynHttpClient> {
        let shared = shared_http()?;
        match kind.auth {
            Auth::OAuth => auth::signed_in(&self.id, kind.vendor, shared),
            _ => Ok(shared),
        }
    }

    /// The chat model to hand to an agent. A kind that cannot be built (unknown, or missing
    /// a base URL) is a configuration error, so it fails on the turn, with the reason, rather
    /// than at startup: the model it returns refuses every request.
    pub fn model(&self, name: &str) -> DynModel<Completion> {
        self.build_model(name).unwrap_or_else(|error| {
            tracing::error!(provider = %self.id, kind = %self.kind, %error, "provider unusable; its turns will fail");
            let reason = format!("provider `{}` is unusable: {error}", self.name_or_id());
            OpenAIConfig::new("").connect(Refused(reason)).chat(name).erase()
        })
    }

    fn name_or_id(&self) -> &str {
        if self.name.is_empty() { &self.id } else { &self.name }
    }

    fn build_model(&self, name: &str) -> Result<DynModel<Completion>> {
        let kind = self.kind()?;
        let config = kind.rig_config(&self.api_key_for(kind), &self.base_url)?;
        let http = self.http(kind)?;
        Ok(match config {
            RigConfig::OpenAi(config) if kind.chat_route => config.connect(http).chat(name).erase(),
            config => {
                let facts = Catalog::builtin().facts(config.id().expect("a registry kind"), name);
                config.completion_model(name, http, facts)
            }
        })
    }

    /// The key to send: only kinds that take one use the saved key.
    fn api_key_for(&self, kind: &Kind) -> String {
        match kind.auth {
            Auth::ApiKey => self.api_key.clone(),
            _ => String::new(),
        }
    }

    /// How many tokens the model's context holds: what the provider's model list said, else
    /// rig's catalog, else a guess.
    pub fn context_window(&self, model: &str) -> u64 {
        let advertised = ADVERTISED.lock().unwrap_or_else(|e| e.into_inner()).get(&(self.id.clone(), model.to_string())).copied();
        if let Some(tokens) = advertised {
            return tokens.into();
        }
        let id = self.kind().ok().and_then(|kind| ProviderId::catalog(kind.vendor));
        let listed = id.and_then(|id| Catalog::builtin().get(id, model)?.spec.input_limit());
        listed.map_or(128_000, u64::from)
    }

    /// The model names the provider offers, or an error that says why it cannot list them.
    pub async fn list_models(&self) -> Result<Vec<String>> {
        let kind = self.kind()?;
        ensure!(kind.lists_models, "{} cannot list models; type the model name", kind.id);
        if kind.vendor == chatgpt::PROVIDER_NAME {
            return auth::account_models(&self.id, kind.vendor).await;
        }
        let config = kind.rig_config(&self.api_key_for(kind), &self.base_url)?;
        let http = self.http(kind)?;
        let list = match config {
            RigConfig::OpenAi(config) => config.connect(http).list_models().await,
            RigConfig::Anthropic(config) => config.connect(http).list_models().await,
            RigConfig::Gemini(config) => config.connect(http).list_models().await,
        }?;
        let mut advertised = ADVERTISED.lock().unwrap_or_else(|e| e.into_inner());
        for model in &list.data {
            if let Some(tokens) = model.context_length.filter(|&tokens| tokens > 0) {
                advertised.insert((self.id.clone(), model.id.clone()), tokens);
            }
        }
        drop(advertised);
        Ok(list.data.into_iter().map(|model| model.id).collect())
    }
}

/// A transport that sends nothing and answers every request with `reason`: what a provider
/// that cannot be built talks through, so the reason reaches the person on their turn.
struct Refused(String);

impl Refused {
    fn error(&self) -> Error {
        Error::permanent(self.0.clone())
    }
}

impl HttpClientExt for Refused {
    fn send(
        &self,
        _: Request<Bytes>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + WasmCompatSend + 'static {
        ready(Err(self.error()))
    }

    fn send_multipart(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + WasmCompatSend + 'static {
        ready(Err(self.error()))
    }

    fn send_streaming(
        &self,
        _: Request<Bytes>,
    ) -> impl Future<Output = Result<StreamingResponse, Error>> + WasmCompatSend {
        ready(Err(self.error()))
    }
}

#[cfg(test)]
mod tests {
    use super::{Auth, BaseUrl, KINDS, OPENAI_COMPATIBLE, ProviderConfig, kind};
    use rig_core::completion::CompletionRequest;

    #[test]
    fn a_bare_provider_block_defaults_to_openai_compatible() {
        let provider: ProviderConfig =
            serde_json::from_str(r#"{"id":"x","base_url":"https://x/v1"}"#).unwrap();
        assert_eq!(provider.kind, OPENAI_COMPATIBLE);
        assert!(provider.api_key.is_empty());
    }

    /// A provider of `kind` with what it needs to be built, and nothing more.
    fn plausible(kind: &super::Kind) -> ProviderConfig {
        ProviderConfig {
            id: format!("test-{}", kind.id),
            name: kind.label.to_string(),
            kind: kind.id.to_string(),
            base_url: match kind.base_url {
                BaseUrl::Required => "https://example.test/v1".to_string(),
                _ => String::new(),
            },
            api_key: if kind.auth == Auth::ApiKey { "key".to_string() } else { String::new() },
            shown_models: None,
        }
    }

    #[tokio::test]
    async fn every_kind_builds_a_model_without_touching_the_network() {
        let mut ids: Vec<_> = KINDS.iter().map(|kind| kind.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), KINDS.len(), "kind ids are unique");
        for kind in KINDS {
            let provider = plausible(kind);
            provider.build_model("some-model").unwrap_or_else(|e| panic!("{}: {e}", kind.id));
            // The settings page reads a default address for every kind that has one.
            let view = kind.view();
            assert_eq!(view.base_url_default.is_empty(), kind.base_url == BaseUrl::Required, "{}", kind.id);
        }
    }

    #[tokio::test]
    async fn each_compatible_kind_calls_its_own_route() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (id, path) in [(OPENAI_COMPATIBLE, "/v1/chat/completions"), ("openai-compatible-responses", "/v1/responses")] {
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let provider = ProviderConfig { kind: id.into(), base_url: format!("http://{}/v1", server.local_addr().unwrap()), ..ProviderConfig::default() };
            let heard = tokio::spawn(async move {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap();
                socket.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await.unwrap();
                String::from_utf8_lossy(&buffer[..read]).into_owned()
            });
            assert!(provider.model("m").call(CompletionRequest::new("hi")).await.is_err());
            let request = heard.await.unwrap();
            assert!(request.starts_with(&format!("POST {path} ")), "{id}: {request}");
        }
    }

    #[test]
    fn a_kind_that_needs_a_base_url_refuses_to_build_without_one() {
        let mut provider = plausible(kind("azure").unwrap());
        provider.base_url.clear();
        assert!(provider.build_model("deployment").unwrap_err().to_string().contains("base URL"));
    }

    /// An unknown kind must not panic: the turn fails and says why.
    #[tokio::test]
    async fn an_unusable_provider_fails_the_turn_with_the_reason() {
        let provider = ProviderConfig { kind: "no-such-kind".into(), ..ProviderConfig::default() };
        assert!(provider.build_model("m").unwrap_err().to_string().contains("unknown provider kind"));
        let error = provider.model("m").call(CompletionRequest::new("hi")).await.unwrap_err();
        assert!(error.to_string().contains("unknown provider kind `no-such-kind`"), "{error}");
    }

    #[tokio::test]
    async fn kinds_without_a_model_endpoint_say_so() {
        let error = plausible(kind("copilot").unwrap()).list_models().await.unwrap_err();
        assert_eq!(error.to_string(), "copilot cannot list models; type the model name");
    }
}
