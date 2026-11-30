//! A small client for the app's own HTTP API (`ZRO_API_URL`).

use reqwest::{Method, Response};
use serde_json::Value;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Api {
    client: reqwest::Client,
    base: String,
}

/// Percent-encodes everything but the unreserved characters, for ids in URLs.
fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl Api {
    pub fn from_env() -> Self {
        let base = std::env::var("ZRO_API_URL").unwrap_or_else(|_| "http://127.0.0.1:20099".into());
        let client = reqwest::Client::builder().connect_timeout(TIMEOUT).build().expect("http client");
        Api { client, base: base.trim_end_matches('/').to_string() }
    }

    /// One request with the 10 second limit; returns the status and the body text.
    async fn raw(&self, method: Method, path: &str, body: Option<&Value>) -> Result<(u16, String), String> {
        let mut req = self.client.request(method.clone(), format!("{}{path}", self.base)).timeout(TIMEOUT);
        if let Some(body) = body {
            req = req.header("Content-Type", "application/json").body(body.to_string());
        }
        let res = req.send().await.map_err(|e| format!("{method} {path}: {e}"))?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(|e| format!("{method} {path}: {e}"))?;
        Ok((status, text))
    }

    /// Like `raw`, but any non-2xx status becomes an error carrying the status and body.
    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> Result<String, String> {
        let (status, text) = self.raw(method.clone(), path, body).await?;
        if (200..300).contains(&status) {
            Ok(text)
        } else {
            Err(format!("{method} {path} failed: HTTP {status} {}", text.trim()))
        }
    }

    pub async fn create_session(&self, body: &Value) -> Result<String, String> {
        let text = self.call(Method::POST, "/api/session", Some(body)).await?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("bad session reply: {e}"))?;
        v["session_id"].as_str().map(str::to_string).ok_or_else(|| format!("session reply has no session_id: {text}"))
    }

    pub async fn set_workspace(&self, id: &str, path: &str) -> Result<(), String> {
        let body = serde_json::json!({"workspace": path});
        self.call(Method::PATCH, &format!("/api/sessions/{}", enc(id)), Some(&body)).await.map(drop)
    }

    pub async fn chat(&self, id: &str, message: &str) -> Result<(), String> {
        let body = serde_json::json!({"session_id": id, "message": message});
        self.call(Method::POST, "/api/chat", Some(&body)).await.map(drop)
    }

    pub async fn cancel(&self, id: &str) -> Result<(), String> {
        self.call(Method::POST, &format!("/api/chat/cancel?session_id={}", enc(id)), None).await.map(drop)
    }

    /// Deletes a chat; one that is already gone counts as deleted.
    pub async fn delete(&self, id: &str) -> Result<(), String> {
        let path = format!("/api/sessions/{}", enc(id));
        match self.raw(Method::DELETE, &path, None).await? {
            (404, _) => Ok(()),
            (s, _) if (200..300).contains(&s) => Ok(()),
            (s, text) => Err(format!("DELETE {path} failed: HTTP {s} {}", text.trim())),
        }
    }

    /// The chat's messages and whether a turn is running.
    pub async fn messages(&self, id: &str) -> Result<(Vec<Value>, bool), String> {
        let text = self.call(Method::GET, &format!("/api/messages?session_id={}", enc(id)), None).await?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("bad messages reply: {e}"))?;
        let messages = v["messages"].as_array().cloned().unwrap_or_default();
        Ok((messages, v["running"].as_bool().unwrap_or(false)))
    }

    /// Opens the SSE stream of the running turn. No timeout: a turn can be quiet for long.
    pub async fn stream(&self, id: &str, from: usize) -> Result<Response, String> {
        let url = format!("{}/api/chat/stream?session_id={}&from={from}", self.base, enc(id));
        self.client.get(url).send().await.map_err(|e| format!("stream: {e}"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn enc_escapes_reserved_characters() {
        assert_eq!(super::enc("a-b_c.d~1"), "a-b_c.d~1");
        assert_eq!(super::enc("a b/c&d"), "a%20b%2Fc%26d");
    }
}
