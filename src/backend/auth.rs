//! Sign-in for the subscription providers (ChatGPT, GitHub Copilot).
//!
//! rig-core owns the OAuth device-code flows, the token refresh and the token store; this
//! file wires them to the app. Tokens live in `~/.zroagent/auth/<provider id>/<vendor>.json`
//! (rig's `FileTokenStore`: files 0600, directories 0700) and are read lazily, when a request
//! needs one. A sign-in runs in a background task (`Logins`), so no HTTP handler waits for a
//! person to finish authorizing in their browser. Only the device-code flow is offered: the
//! browser flow returns to a port on the machine running zrocore, which is the wrong machine
//! when the page is opened remotely.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use rig_core::{
    client::chatgpt_models,
    http_client::{
        Bytes, DynHttpClient, Error, HeaderValue, HttpClientExt, LazyBody, MultipartForm, Request,
        Response, StreamingResponse, Uri,
    },
    providers::{
        auth::{AuthContext, AuthError, DeviceCodeHandler, DeviceCodePrompt, FileTokenStore},
        chatgpt, copilot,
    },
    wasm_compat::WasmCompatSend,
};
use serde::Serialize;
use tokio::{sync::watch, task::JoinHandle};

use crate::backend::{config::AppConfig, provider::shared_http};

/// A provider's folder of tokens. Ids are made from names, but a hand-written one must still
/// not be able to leave `auth/`.
fn dir(provider_id: &str) -> PathBuf {
    let safe: String = provider_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    AppConfig::data_dir().join("auth").join(safe)
}

/// The store keeps one record per vendor, under the vendor's name.
fn store(provider_id: &str) -> FileTokenStore {
    FileTokenStore::new(dir(provider_id))
}

/// Whether a sign-in is stored for this provider.
pub fn is_signed_in(provider_id: &str, vendor: &str) -> bool {
    store(provider_id).path(vendor).exists()
}

/// rig's authenticator for one vendor.
#[derive(Clone)]
enum Authenticator {
    ChatGpt(chatgpt::auth::Authenticator),
    Copilot(copilot::auth::Authenticator),
}

impl Authenticator {
    /// `may_sign_in` lets a missing sign-in start a device flow, which shows its code to
    /// `handler`. A chat turn must not: it fails and asks the person to sign in instead.
    fn new(vendor: &str, provider_id: &str, handler: DeviceCodeHandler, may_sign_in: bool) -> Result<Self> {
        let store = store(provider_id);
        Ok(match vendor {
            chatgpt::PROVIDER_NAME => Self::ChatGpt(chatgpt::auth::Authenticator::new(
                chatgpt::auth::AuthSource::OAuth,
                store,
                handler,
                may_sign_in,
            )),
            copilot::PROVIDER_NAME => Self::Copilot(copilot::auth::Authenticator::new(
                copilot::auth::AuthSource::OAuth,
                store,
                handler,
                may_sign_in,
            )),
            other => bail!("{other} has no sign-in"),
        })
    }

    /// The credential to send with now, refreshed through `http` when it has expired.
    async fn context(&self, http: &DynHttpClient) -> Result<AuthContext, AuthError> {
        match self {
            Self::ChatGpt(auth) => auth.auth_context(http).await,
            Self::Copilot(auth) => auth.auth_context(http).await,
        }
    }
}

/// `http`, with every request carrying the credential `provider_id`'s sign-in resolves at
/// that moment (the key, ChatGPT's account, Copilot's session endpoint), so a long chat
/// outlives its access token.
pub fn signed_in(provider_id: &str, vendor: &str, http: DynHttpClient) -> Result<DynHttpClient> {
    let auth = Authenticator::new(vendor, provider_id, DeviceCodeHandler::default(), false)?;
    Ok(DynHttpClient::new(SignedIn { auth, http }))
}

#[derive(Clone)]
struct SignedIn {
    auth: Authenticator,
    http: DynHttpClient,
}

impl SignedIn {
    async fn sign<B>(self, request: Request<B>) -> Result<Request<B>, Error> {
        let context = self.auth.context(&self.http).await.map_err(|error| match error {
            // A dropped connection stays retryable; anything else needs a new sign-in.
            AuthError::Http(error) => error,
            other => Error::permanent(format!("{other}; sign in again in Settings")),
        })?;
        let (mut parts, body) = request.into_parts();
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", context.api_key.expose()))
            .map_err(|_| Error::permanent("the sign-in gave an unusable token"))?;
        bearer.set_sensitive(true);
        parts.headers.insert("authorization", bearer);
        if let Some(account) = &context.account_id {
            let account = HeaderValue::from_str(account).map_err(|_| Error::permanent("unusable account id"))?;
            parts.headers.insert("chatgpt-account-id", account);
        }
        // Copilot names the host its session belongs to.
        if let Some(base) = context.api_base.as_deref().and_then(|base| base.parse::<Uri>().ok()) {
            let mut uri = parts.uri.into_parts();
            (uri.scheme, uri.authority) = (base.scheme().cloned(), base.authority().cloned());
            parts.uri = Uri::from_parts(uri).map_err(Error::permanent)?;
        }
        Ok(Request::from_parts(parts, body))
    }
}

impl HttpClientExt for SignedIn {
    fn send(
        &self,
        request: Request<Bytes>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + WasmCompatSend + 'static {
        let this = self.clone();
        async move {
            let request = this.clone().sign(request).await?;
            this.http.send(request).await
        }
    }

    fn send_multipart(
        &self,
        request: Request<MultipartForm>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + WasmCompatSend + 'static {
        let this = self.clone();
        async move {
            let request = this.clone().sign(request).await?;
            this.http.send_multipart(request).await
        }
    }

    fn send_streaming(
        &self,
        request: Request<Bytes>,
    ) -> impl Future<Output = Result<StreamingResponse, Error>> + WasmCompatSend {
        let this = self.clone();
        async move {
            let request = this.clone().sign(request).await?;
            this.http.send_streaming(request).await
        }
    }
}

/// The models a signed-in ChatGPT account may use.
pub async fn account_models(provider_id: &str, vendor: &str) -> Result<Vec<String>> {
    let http = shared_http()?;
    let auth = Authenticator::new(vendor, provider_id, DeviceCodeHandler::default(), false)?;
    let context = auth.context(&http).await.map_err(|error| anyhow!("{error}; sign in first"))?;
    Ok(chatgpt_models::account_models(&context, &http).await?)
}

/// Signs out: the provider revokes ChatGPT's tokens when it can, then everything stored for
/// the provider is deleted whether or not it answered.
pub async fn sign_out(provider_id: &str, vendor: &str) -> Result<()> {
    if is_signed_in(provider_id, vendor)
        && let Ok(Authenticator::ChatGpt(auth)) =
            Authenticator::new(vendor, provider_id, DeviceCodeHandler::default(), false)
        && let Err(error) = auth.sign_out(&shared_http()?).await
    {
        tracing::warn!(provider = provider_id, %error, "could not revoke the ChatGPT sign-in; deleting it anyway");
    }
    match std::fs::remove_dir_all(dir(provider_id)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState {
    SignedOut,
    Pending,
    SignedIn,
    Failed,
}

/// Where a sign-in stands, as the page reads it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoginStatus {
    pub state: LoginState,
    /// Where to authorize, and the code to enter there; set while `pending`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl LoginStatus {
    pub fn new(state: LoginState) -> Self {
        Self { state, verification_uri: None, user_code: None, error: None }
    }

    fn failed(error: String) -> Self {
        Self { error: Some(error), ..Self::new(LoginState::Failed) }
    }
}

/// How long starting a sign-in waits for the provider to hand out its code. Past it the
/// answer is `pending` without a code, and the page polls for it.
const PROMPT_WAIT: Duration = Duration::from_secs(20);

/// What a flow calls when it has a code for the person to enter.
pub type ShowCode = Arc<dyn Fn(DeviceCodePrompt) + Send + Sync>;

/// A running or finished sign-in.
struct Login {
    status: Arc<watch::Sender<LoginStatus>>,
    task: JoinHandle<()>,
}

/// The sign-ins started since the app began, one per provider.
#[derive(Default)]
pub struct Logins(Mutex<HashMap<String, Login>>);

/// The app's sign-ins.
pub static LOGINS: LazyLock<Logins> = LazyLock::new(Logins::default);

impl Logins {
    /// Runs `flow` in the background as `provider_id`'s sign-in and answers once the code to
    /// enter is known (or the flow already ended). `flow` gets the callback that shows the code.
    /// Starting again cancels the sign-in that was running: its task is dropped mid-wait.
    pub async fn start<F, Fut>(&self, provider_id: &str, flow: F) -> LoginStatus
    where
        F: FnOnce(ShowCode) -> Fut,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let status = Arc::new(watch::channel(LoginStatus::new(LoginState::Pending)).0);
        let shown = status.clone();
        let flow = flow(Arc::new(move |prompt| {
            shown.send_modify(|status| {
                status.verification_uri = Some(prompt.verification_uri);
                status.user_code = Some(prompt.user_code);
            })
        }));
        let finished = status.clone();
        let task = tokio::spawn(async move {
            let outcome = match flow.await {
                Ok(()) => LoginStatus::new(LoginState::SignedIn),
                Err(error) => LoginStatus::failed(error),
            };
            finished.send_replace(outcome);
        });
        let mut waiting = status.subscribe();
        if let Some(old) = self.0.lock().unwrap().insert(provider_id.to_string(), Login { status: status.clone(), task }) {
            old.task.abort();
        }
        let _ = tokio::time::timeout(
            PROMPT_WAIT,
            waiting.wait_for(|s| s.state != LoginState::Pending || s.user_code.is_some()),
        )
        .await
        .map(|_| ());
        let current = status.borrow().clone();
        current
    }

    /// The sign-in started for this provider, if the app has started one.
    pub fn status(&self, provider_id: &str) -> Option<LoginStatus> {
        self.0.lock().unwrap().get(provider_id).map(|login| login.status.borrow().clone())
    }

    /// Stops and forgets this provider's sign-in.
    pub fn cancel(&self, provider_id: &str) {
        if let Some(login) = self.0.lock().unwrap().remove(provider_id) {
            login.task.abort();
        }
    }

    /// Signs `provider_id` in with its real service: ChatGPT always asks for a new code;
    /// Copilot reuses a stored sign-in that still works.
    pub async fn sign_in(&self, provider_id: &str, vendor: &'static str) -> LoginStatus {
        let id = provider_id.to_string();
        self.start(provider_id, move |show| async move {
            let handler = DeviceCodeHandler::new(move |prompt| show(prompt));
            let auth = Authenticator::new(vendor, &id, handler, true).map_err(|e| e.to_string())?;
            let http = shared_http().map_err(|e| e.to_string())?;
            match &auth {
                Authenticator::ChatGpt(auth) => auth.sign_in_with_device_code(&http).await.map(drop),
                Authenticator::Copilot(_) => auth.context(&http).await.map(drop),
            }
            .map_err(|e| e.to_string())
        })
        .await
    }

    /// What the page shows: this run's sign-in when there is one, else whether a sign-in is
    /// stored from an earlier run.
    pub fn report(&self, provider_id: &str, vendor: &str) -> LoginStatus {
        self.status(provider_id).unwrap_or_else(|| {
            LoginStatus::new(if is_signed_in(provider_id, vendor) { LoginState::SignedIn } else { LoginState::SignedOut })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a provider's flow does when it has a code for the person.
    fn prompt(show: &ShowCode) {
        show(DeviceCodePrompt {
            verification_uri: "https://example.test/device".into(),
            user_code: "ABCD-1234".into(),
        });
    }

    #[tokio::test]
    async fn a_sign_in_is_pending_with_its_code_then_signed_in() {
        let logins = Logins::default();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let started = logins
            .start("p", |show| async move {
                prompt(&show);
                released.await.map_err(|e| e.to_string())
            })
            .await;
        assert_eq!(started.state, LoginState::Pending);
        assert_eq!(started.user_code.as_deref(), Some("ABCD-1234"));
        assert_eq!(started.verification_uri.as_deref(), Some("https://example.test/device"));
        assert_eq!(logins.status("p").unwrap().state, LoginState::Pending);

        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while logins.status("p").unwrap().state != LoginState::SignedIn {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        logins.cancel("p");
        assert!(logins.status("p").is_none());
    }

    #[tokio::test]
    async fn a_failed_flow_reports_why() {
        let logins = Logins::default();
        let status = logins.start("p", |_| async { Err("the service cannot be reached".to_string()) }).await;
        assert_eq!(status.state, LoginState::Failed);
        assert_eq!(status.error.as_deref(), Some("the service cannot be reached"));
        assert_eq!(logins.status("p"), Some(status));
    }

    #[tokio::test]
    async fn starting_again_cancels_the_sign_in_that_was_running() {
        let logins = Logins::default();
        let first = logins
            .start("p", |show| async move {
                prompt(&show);
                std::future::pending::<Result<(), String>>().await
            })
            .await;
        assert_eq!(first.state, LoginState::Pending);
        let first_task = logins.0.lock().unwrap()["p"].task.abort_handle();
        let second = logins.start("p", |_| async { Ok(()) }).await;
        assert_eq!(second.state, LoginState::SignedIn);
        tokio::task::yield_now().await;
        assert!(first_task.is_finished(), "the first flow was dropped");
    }
}
