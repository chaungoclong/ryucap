use std::time::Duration;

use oauth2::basic::BasicClient;
use oauth2::reqwest::{self, redirect::Policy};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RefreshToken, Scope, TokenResponse, TokenUrl,
};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";

pub type ConfiguredClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

#[derive(Debug, Error)]
pub enum OAuthError {
    #[error("OAuth configuration error: {0}")]
    Config(String),
    #[error("failed to bind loopback listener: {0}")]
    Bind(String),
    #[error("OAuth callback error: {0}")]
    Callback(String),
    #[error("token exchange failed: {0}")]
    TokenExchange(String),
    #[error("failed to open browser: {0}")]
    Browser(String),
    #[error("OAuth CSRF state mismatch")]
    StateMismatch,
    #[error("OAuth authorization timed out")]
    Timeout,
}

#[derive(Debug, Clone)]
pub struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in_secs: Option<u64>,
}

fn build_http_client() -> Result<reqwest::Client, OAuthError> {
    reqwest::ClientBuilder::new()
        .redirect(Policy::none())
        .build()
        .map_err(|e| OAuthError::Config(e.to_string()))
}

pub fn build_oauth_client(
    client_id: &str,
    client_secret: Option<&str>,
    redirect_uri: &str,
) -> Result<ConfiguredClient, OAuthError> {
    let auth_url =
        AuthUrl::new(GOOGLE_AUTH_URL.to_string()).map_err(|e| OAuthError::Config(e.to_string()))?;
    let token_url = TokenUrl::new(GOOGLE_TOKEN_URL.to_string())
        .map_err(|e| OAuthError::Config(e.to_string()))?;
    let redirect = RedirectUrl::new(redirect_uri.to_string())
        .map_err(|e| OAuthError::Config(e.to_string()))?;

    let mut client = BasicClient::new(ClientId::new(client_id.to_string()))
        .set_auth_uri(auth_url)
        .set_token_uri(token_url)
        .set_redirect_uri(redirect);

    if let Some(secret) = client_secret.filter(|s| !s.trim().is_empty()) {
        client = client.set_client_secret(ClientSecret::new(secret.to_string()));
    }

    Ok(client)
}

pub fn build_authorize_url(client: &ConfiguredClient) -> (String, CsrfToken, PkceCodeVerifier) {
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let (auth_url, csrf_token) = client
        .authorize_url(CsrfToken::new_random)
        .add_scope(Scope::new(GOOGLE_DRIVE_SCOPE.to_string()))
        .set_pkce_challenge(pkce_challenge)
        .add_extra_param("access_type", "offline")
        .add_extra_param("prompt", "consent")
        .url();
    (auth_url.to_string(), csrf_token, pkce_verifier)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parses an HTTP request line such as `GET /callback?code=...&state=... HTTP/1.1`.
pub fn parse_callback_query(request_line: &str) -> Result<(String, String), OAuthError> {
    let target = request_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| OAuthError::Callback("malformed HTTP request line".to_string()))?;
    let query = target
        .split_once('?')
        .map(|(_, q)| q)
        .ok_or_else(|| OAuthError::Callback("missing query string in callback".to_string()))?;

    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;

    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let key = percent_decode(k);
            let val = percent_decode(v);
            match key.as_str() {
                "code" => code = Some(val),
                "state" => state = Some(val),
                "error" => error = Some(val),
                _ => {}
            }
        }
    }

    if let Some(err) = error {
        return Err(OAuthError::Callback(format!("authorization denied: {err}")));
    }

    match (code, state) {
        (Some(c), Some(s)) if !c.is_empty() && !s.is_empty() => Ok((c, s)),
        _ => Err(OAuthError::Callback(
            "callback missing code or state parameter".to_string(),
        )),
    }
}

/// Runs the full OAuth2 PKCE flow using a loopback listener on `127.0.0.1:0`.
pub async fn authorize_google_drive(
    client_id: &str,
    client_secret: Option<&str>,
    timeout: Duration,
) -> Result<OAuthTokens, OAuthError> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| OAuthError::Bind(e.to_string()))?;
    let port = listener
        .local_addr()
        .map_err(|e| OAuthError::Bind(e.to_string()))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let client = build_oauth_client(client_id, client_secret, &redirect_uri)?;
    let (auth_url, csrf_token, pkce_verifier) = build_authorize_url(&client);

    open::that(&auth_url).map_err(|e| OAuthError::Browser(e.to_string()))?;

    let (mut stream, _) = tokio::time::timeout(timeout, listener.accept())
        .await
        .map_err(|_| OAuthError::Timeout)?
        .map_err(|e| OAuthError::Callback(e.to_string()))?;

    let mut buf = [0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buf))
        .await
        .map_err(|_| OAuthError::Timeout)?
        .map_err(|e| OAuthError::Callback(e.to_string()))?;

    let request = String::from_utf8_lossy(&buf[..n]);
    let first_line = request.lines().next().unwrap_or_default();
    let parsed = parse_callback_query(first_line);

    let (status_line, body) = match &parsed {
        Ok(_) => (
            "HTTP/1.1 200 OK",
            "<html><body style='font-family:sans-serif;text-align:center;padding:48px'>\
             <h2>RyuCap connected to Google Drive</h2>\
             <p>You can close this tab and return to RyuCap.</p></body></html>",
        ),
        Err(err) => (
            "HTTP/1.1 400 Bad Request",
            if matches!(err, OAuthError::Callback(_)) {
                "<html><body><h2>Authorization failed</h2><p>Please return to RyuCap and retry.</p></body></html>"
            } else {
                "<html><body><h2>Error</h2></body></html>"
            },
        ),
    };
    let response = format!(
        "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;

    let (code, state) = parsed?;
    if state != *csrf_token.secret() {
        return Err(OAuthError::StateMismatch);
    }

    let http_client = build_http_client()?;
    let token_res = client
        .exchange_code(AuthorizationCode::new(code))
        .set_pkce_verifier(pkce_verifier)
        .request_async(&http_client)
        .await
        .map_err(|e| OAuthError::TokenExchange(e.to_string()))?;

    Ok(OAuthTokens {
        access_token: token_res.access_token().secret().to_string(),
        refresh_token: token_res.refresh_token().map(|t| t.secret().to_string()),
        expires_in_secs: token_res.expires_in().map(|d| d.as_secs()),
    })
}

pub async fn refresh_access_token(
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
) -> Result<String, OAuthError> {
    let client = build_oauth_client(client_id, client_secret, "http://127.0.0.1/callback")?;
    let http_client = build_http_client()?;
    let token_res = client
        .exchange_refresh_token(&RefreshToken::new(refresh_token.to_string()))
        .request_async(&http_client)
        .await
        .map_err(|e| OAuthError::TokenExchange(e.to_string()))?;
    Ok(token_res.access_token().secret().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_url_contains_pkce_and_drive_scope() {
        let client = build_oauth_client("test-client-id", None, "http://127.0.0.1:4321/callback")
            .expect("client");
        let (url, state, _verifier) = build_authorize_url(&client);
        assert!(url.starts_with(GOOGLE_AUTH_URL));
        assert!(url.contains("drive.file"));
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("prompt=consent"));
        assert!(url.contains("code_challenge="));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(!state.secret().is_empty());
    }

    #[test]
    fn parse_callback_query_variants() {
        let ok = parse_callback_query("GET /callback?code=4%2Fabc123&state=xyz+1 HTTP/1.1")
            .expect("valid callback");
        assert_eq!(ok.0, "4/abc123");
        assert_eq!(ok.1, "xyz 1");

        let denied = parse_callback_query("GET /callback?error=access_denied&state=xyz HTTP/1.1");
        assert!(matches!(denied, Err(OAuthError::Callback(_))));

        let missing = parse_callback_query("GET /callback?state=only_state HTTP/1.1");
        assert!(matches!(missing, Err(OAuthError::Callback(_))));

        let malformed = parse_callback_query("INVALID");
        assert!(matches!(malformed, Err(OAuthError::Callback(_))));
    }
}
