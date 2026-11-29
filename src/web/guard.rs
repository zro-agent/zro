//! Keeps other websites from driving the app. The agent runs shell commands, so a page
//! open in another tab must not be able to start a turn just because this server is on
//! localhost. The browser app is same-origin, so it needs no cross-origin access at all.

use axum::{
    extract::Request,
    http::{
        HeaderMap, StatusCode,
        header::{HOST, ORIGIN},
    },
    middleware::Next,
    response::{IntoResponse, Response},
};

/// Rejects a request whose `Host` is not this machine (a DNS-rebinding page) or whose
/// `Origin` is a different site (a cross-site page).
pub async fn same_origin(request: Request, next: Next) -> Response {
    if !allowed(request.headers()) {
        return (StatusCode::FORBIDDEN, "cross-origin requests are not allowed").into_response();
    }
    next.run(request).await
}

fn allowed(headers: &HeaderMap) -> bool {
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let host = header(HOST).unwrap_or_default();
    let same_site = header(ORIGIN).is_none_or(|origin| {
        origin.split_once("://").map(|(_, authority)| authority) == Some(host)
    });
    local_host(host) && same_site
}

/// This machine by name, or its Tailscale name (`tailscale.sh` forwards the app there).
fn local_host(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "localhost" | "127.0.0.1" | "[::1]") || name.ends_with(".ts.net")
}

#[cfg(test)]
mod tests {
    use super::local_host;

    #[test]
    fn only_this_machine_and_its_tailnet_name_are_hosts() {
        for host in ["localhost:20099", "127.0.0.1", "[::1]:20099", "[::1]", "m.tail1234.ts.net"] {
            assert!(local_host(host), "{host}");
        }
        for host in ["evil.example", "evil.example:20099", "127.0.0.1.evil.example", ""] {
            assert!(!local_host(host), "{host}");
        }
    }
}
