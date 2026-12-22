use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use axum::Json;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, CONNECTION, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zonda_doc::validate_json_depth;
use zonda_proto::{DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH};

use crate::discovery::generate_bearer_token;
use crate::error::DaemonError;
use crate::protocol::ErrorResponse;

/// Authenticated principal attached to validated `zondad` HTTP requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestAuth {
    /// Authenticated with the per-user `0600` daemon bearer token (full loopback API + MCP access).
    Daemon,
    /// Authenticated with a per-session MCP bearer token (`/v1/mcp` only, scoped to one Project & thread).
    McpSession {
        project_dir: PathBuf,
        thread_id: String,
    },
}

#[derive(Clone)]
struct McpSessionTokenEntry {
    token_sha256: [u8; 32],
    project_dir: PathBuf,
    thread_id: String,
}

/// A bearer token for one agent session, valid until this is dropped. An agent that starts late
/// or stops can so never take the token of another one.
pub struct McpSessionToken {
    token: String,
    token_sha256: [u8; 32],
    mcp_tokens: Arc<RwLock<Vec<McpSessionTokenEntry>>>,
}

impl McpSessionToken {
    pub fn as_str(&self) -> &str {
        &self.token
    }
}

impl fmt::Debug for McpSessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("McpSessionToken([REDACTED])")
    }
}

impl Drop for McpSessionToken {
    fn drop(&mut self) {
        let mut guard = self
            .mcp_tokens
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.retain(|entry| entry.token_sha256 != self.token_sha256);
    }
}

const MAX_ACTIVE_MCP_SESSION_TOKENS: usize = 256;

/// Enforces ADR-0002 loopback-only bind (`127.0.0.1` or `[::1]`, never `0.0.0.0` or LAN).
pub fn validate_loopback_bind(addr: SocketAddr) -> Result<(), DaemonError> {
    if !addr.ip().is_loopback() {
        return Err(DaemonError::NonLoopbackBind { addr });
    }
    Ok(())
}

/// Constant-time bearer token verifier that stores only SHA-256 digests of the daemon token
/// and active per-session MCP tokens, never exposing secret material in `Debug`.
#[derive(Clone)]
pub struct SecurityState {
    expected_port: u16,
    expected_token_sha256: [u8; 32],
    mcp_tokens: Arc<RwLock<Vec<McpSessionTokenEntry>>>,
}

impl fmt::Debug for SecurityState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityState")
            .field("expected_port", &self.expected_port)
            .field("expected_token_sha256", &"[REDACTED]")
            .field("mcp_tokens", &"[REDACTED]")
            .finish()
    }
}

impl SecurityState {
    pub fn new(expected_port: u16, token: &str) -> Self {
        let digest = Sha256::digest(token.as_bytes());
        let mut expected_token_sha256 = [0u8; 32];
        expected_token_sha256.copy_from_slice(digest.as_slice());
        Self {
            expected_port,
            expected_token_sha256,
            mcp_tokens: Arc::new(RwLock::new(Vec::new())),
        }
    }

    pub fn expected_port(&self) -> u16 {
        self.expected_port
    }

    /// Issues a fresh >= 256-bit per-session bearer token scoped strictly to `/v1/mcp` and
    /// `(project_dir, thread_id)`. Other tokens for that same thread stay valid.
    pub fn issue_mcp_session_token(
        &self,
        project_dir: PathBuf,
        thread_id: String,
    ) -> Result<McpSessionToken, DaemonError> {
        let token = generate_bearer_token()?;
        let digest = Sha256::digest(token.as_bytes());
        let mut token_sha256 = [0u8; 32];
        token_sha256.copy_from_slice(digest.as_slice());

        let mut guard = self
            .mcp_tokens
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() >= MAX_ACTIVE_MCP_SESSION_TOKENS {
            let _ = guard.remove(0);
        }
        guard.push(McpSessionTokenEntry {
            token_sha256,
            project_dir,
            thread_id,
        });
        drop(guard);
        Ok(McpSessionToken {
            token,
            token_sha256,
            mcp_tokens: Arc::clone(&self.mcp_tokens),
        })
    }

    /// Returns true if any active per-session MCP bearer token is currently bound to `project_dir`.
    pub fn has_active_mcp_token_for_project(&self, project_dir: &Path) -> bool {
        let guard = self
            .mcp_tokens
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.iter().any(|e| e.project_dir == project_dir)
    }

    /// Revokes all active per-session MCP bearer tokens bound to `project_dir`.
    pub fn revoke_mcp_session_tokens_for_project(&self, project_dir: &Path) {
        let mut guard = self
            .mcp_tokens
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.retain(|e| e.project_dir != project_dir);
    }

    /// Revokes every per-session MCP bearer token (called during daemon shutdown).
    pub fn revoke_all_mcp_session_tokens(&self) {
        let mut guard = self
            .mcp_tokens
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clear();
    }

    pub fn verify_request_headers(&self, headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
        let _ = self.verify_request_for_path(headers, "/v1/health")?;
        Ok(())
    }

    pub fn verify_request_for_path(
        &self,
        headers: &HeaderMap,
        path: &str,
    ) -> Result<RequestAuth, (StatusCode, &'static str)> {
        validate_host_header(headers, self.expected_port)?;
        validate_origin_header(headers)?;
        self.verify_authorization_header(headers, path)
    }

    fn verify_authorization_header(
        &self,
        headers: &HeaderMap,
        path: &str,
    ) -> Result<RequestAuth, (StatusCode, &'static str)> {
        let mut iter = headers.get_all(AUTHORIZATION).iter();
        let Some(first) = iter.next() else {
            return Err((StatusCode::UNAUTHORIZED, "missing Authorization header"));
        };
        if iter.next().is_some() {
            return Err((StatusCode::UNAUTHORIZED, "duplicate Authorization header"));
        }
        let Ok(value) = first.to_str() else {
            return Err((StatusCode::UNAUTHORIZED, "invalid Authorization header"));
        };
        let Some(provided) = value.strip_prefix("Bearer ") else {
            return Err((
                StatusCode::UNAUTHORIZED,
                "Authorization header must use Bearer scheme",
            ));
        };
        if provided.is_empty() {
            return Err((StatusCode::UNAUTHORIZED, "empty bearer token"));
        }

        // Hash provided token before constant-time comparison so length differences cannot leak timing.
        let provided_digest = Sha256::digest(provided.as_bytes());
        let daemon_matches = provided_digest
            .as_slice()
            .ct_eq(self.expected_token_sha256.as_slice());
        if bool::from(daemon_matches) {
            return Ok(RequestAuth::Daemon);
        }

        if path == crate::mcp::MCP_ENDPOINT_PATH {
            let guard = self
                .mcp_tokens
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut matched: Option<RequestAuth> = None;
            for entry in guard.iter() {
                let eq = provided_digest
                    .as_slice()
                    .ct_eq(entry.token_sha256.as_slice());
                if bool::from(eq) {
                    matched = Some(RequestAuth::McpSession {
                        project_dir: entry.project_dir.clone(),
                        thread_id: entry.thread_id.clone(),
                    });
                }
            }
            if let Some(auth) = matched {
                return Ok(auth);
            }
        }

        Err((StatusCode::UNAUTHORIZED, "invalid bearer token"))
    }
}

/// Validates `Host` strictly against `127.0.0.1:<port>`, `localhost:<port>`, or `[::1]:<port>` (ADR-0002).
pub fn validate_host_header(
    headers: &HeaderMap,
    expected_port: u16,
) -> Result<(), (StatusCode, &'static str)> {
    let mut iter = headers.get_all(HOST).iter();
    let Some(first) = iter.next() else {
        return Err((StatusCode::BAD_REQUEST, "missing Host header"));
    };
    if iter.next().is_some() {
        return Err((StatusCode::BAD_REQUEST, "duplicate Host header"));
    }
    let Ok(raw_host) = first.to_str() else {
        return Err((StatusCode::BAD_REQUEST, "malformed Host header"));
    };

    if is_allowed_loopback_host(raw_host, expected_port) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "forbidden Host header"))
    }
}

fn is_allowed_loopback_host(raw_host: &str, expected_port: u16) -> bool {
    let expected_v4 = format!("127.0.0.1:{expected_port}");
    if raw_host == expected_v4 {
        return true;
    }

    let expected_v6 = format!("[::1]:{expected_port}");
    if raw_host == expected_v6 {
        return true;
    }

    if let Some((host_part, port_part)) = raw_host.split_once(':')
        && host_part.eq_ignore_ascii_case("localhost")
        && port_part == expected_port.to_string()
    {
        return true;
    }

    false
}

/// Rejects any request carrying an `Origin` header (blocking cross-origin browser & WS hijacking).
pub fn validate_origin_header(headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
    if headers.contains_key(ORIGIN) {
        return Err((StatusCode::FORBIDDEN, "unexpected Origin header rejected"));
    }
    Ok(())
}

/// Axum middleware enforcing `Host`, `Origin`, and constant-time `Authorization: Bearer` on every route.
pub async fn security_middleware(
    State(security): State<SecurityState>,
    mut request: Request,
    next: Next,
) -> Response {
    let auth = match security.verify_request_for_path(request.headers(), request.uri().path()) {
        Ok(auth) => auth,
        Err((status, message)) => {
            let mut resp = (
                status,
                Json(ErrorResponse {
                    error: message.to_string(),
                }),
            )
                .into_response();
            resp.headers_mut()
                .insert(CONNECTION, HeaderValue::from_static("close"));
            return resp;
        }
    };
    request.extensions_mut().insert(auth);
    next.run(request).await
}

/// Enforces pre-decode byte-size and JSON nesting-depth bounds before deserializing untrusted payloads.
pub fn decode_bounded_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, DaemonError> {
    if bytes.len() > DEFAULT_MAX_PROTO_JSON_BYTES {
        return Err(DaemonError::PayloadTooLarge {
            actual: bytes.len(),
            max: DEFAULT_MAX_PROTO_JSON_BYTES,
        });
    }
    validate_json_depth(bytes, DEFAULT_MAX_PROTO_JSON_DEPTH)?;
    let text = std::str::from_utf8(bytes).map_err(|source| DaemonError::InvalidUtf8 { source })?;
    serde_json::from_str(text).map_err(|source| DaemonError::MalformedJson { source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn loopback_bind_validation_accepts_loopback_and_rejects_wildcard() {
        assert!(validate_loopback_bind("127.0.0.1:0".parse().expect("v4")).is_ok());
        assert!(validate_loopback_bind("[::1]:8080".parse().expect("v6")).is_ok());
        assert!(validate_loopback_bind("0.0.0.0:8080".parse().expect("any v4")).is_err());
        assert!(validate_loopback_bind("[::]:8080".parse().expect("any v6")).is_err());
        assert!(validate_loopback_bind("192.168.1.5:8080".parse().expect("lan")).is_err());
    }

    #[test]
    fn host_origin_and_constant_time_token_checks_work() {
        let sec = SecurityState::new(4321, "0123456789abcdef");
        assert!(!format!("{sec:?}").contains("0123456789abcdef"));

        let mut ok = HeaderMap::new();
        ok.insert(HOST, HeaderValue::from_static("127.0.0.1:4321"));
        ok.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Bearer 0123456789abcdef"),
        );
        assert!(sec.verify_request_headers(&ok).is_ok());

        let mut bad_host = ok.clone();
        bad_host.insert(HOST, HeaderValue::from_static("evil.example:4321"));
        assert_eq!(
            sec.verify_request_headers(&bad_host).map_err(|(s, _)| s),
            Err(StatusCode::FORBIDDEN)
        );

        let mut bad_origin = ok.clone();
        bad_origin.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert_eq!(
            sec.verify_request_headers(&bad_origin).map_err(|(s, _)| s),
            Err(StatusCode::FORBIDDEN)
        );

        let mut bad_auth = ok;
        bad_auth.insert(AUTHORIZATION, HeaderValue::from_static("Bearer wrong"));
        assert_eq!(
            sec.verify_request_headers(&bad_auth).map_err(|(s, _)| s),
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    /// An agent that is slow to start can hold its token while the next one uses its own.
    #[test]
    fn dropping_a_token_revokes_no_other_of_the_same_chat() {
        let sec = SecurityState::new(8080, "daemon-token");
        let issue = || {
            sec.issue_mcp_session_token(PathBuf::from("/tmp/a"), "thread-a".to_string())
                .expect("issue token")
        };
        let lets_in = |token: &str| {
            let mut headers = HeaderMap::new();
            let bearer = HeaderValue::from_str(&format!("Bearer {token}")).expect("header");
            headers.insert(AUTHORIZATION, bearer);
            headers.insert(HOST, HeaderValue::from_static("127.0.0.1:8080"));
            sec.verify_request_for_path(&headers, "/v1/mcp").is_ok()
        };
        let first = issue();
        let second = issue();
        assert!(lets_in(first.as_str()) && lets_in(second.as_str()));
        let revoked = first.as_str().to_string();
        drop(first);
        assert!(!lets_in(&revoked));
        assert!(lets_in(second.as_str()));
    }

    #[test]
    fn project_scoped_mcp_token_presence_and_revocation_are_isolated() {
        let sec = SecurityState::new(4321, "0123456789abcdef");
        let proj_a = PathBuf::from("/tmp/zonda-proj-a");
        let proj_b = PathBuf::from("/tmp/zonda-proj-b");
        assert!(!sec.has_active_mcp_token_for_project(&proj_a));

        let _tok_a = sec
            .issue_mcp_session_token(proj_a.clone(), "thread-a".to_string())
            .expect("issue token a");
        let _tok_b = sec
            .issue_mcp_session_token(proj_b.clone(), "thread-b".to_string())
            .expect("issue token b");

        assert!(sec.has_active_mcp_token_for_project(&proj_a));
        assert!(sec.has_active_mcp_token_for_project(&proj_b));

        sec.revoke_mcp_session_tokens_for_project(&proj_a);
        assert!(!sec.has_active_mcp_token_for_project(&proj_a));
        assert!(sec.has_active_mcp_token_for_project(&proj_b));
    }
}
