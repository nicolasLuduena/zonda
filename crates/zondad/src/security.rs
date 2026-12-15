use std::fmt;
use std::net::SocketAddr;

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

use crate::error::DaemonError;
use crate::protocol::ErrorResponse;

/// Enforces ADR-0002 loopback-only bind (`127.0.0.1` or `[::1]`, never `0.0.0.0` or LAN).
pub fn validate_loopback_bind(addr: SocketAddr) -> Result<(), DaemonError> {
    if !addr.ip().is_loopback() {
        return Err(DaemonError::NonLoopbackBind { addr });
    }
    Ok(())
}

/// Constant-time bearer token verifier that stores only the SHA-256 digest of the expected token
/// and never exposes secret material in `Debug`.
#[derive(Clone)]
pub struct SecurityState {
    expected_port: u16,
    expected_token_sha256: [u8; 32],
}

impl fmt::Debug for SecurityState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityState")
            .field("expected_port", &self.expected_port)
            .field("expected_token_sha256", &"[REDACTED]")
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
        }
    }

    pub fn verify_request_headers(&self, headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
        validate_host_header(headers, self.expected_port)?;
        validate_origin_header(headers)?;
        self.verify_authorization_header(headers)?;
        Ok(())
    }

    fn verify_authorization_header(
        &self,
        headers: &HeaderMap,
    ) -> Result<(), (StatusCode, &'static str)> {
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
        let matches = provided_digest
            .as_slice()
            .ct_eq(self.expected_token_sha256.as_slice());
        if !bool::from(matches) {
            return Err((StatusCode::UNAUTHORIZED, "invalid bearer token"));
        }
        Ok(())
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
    request: Request,
    next: Next,
) -> Response {
    if let Err((status, message)) = security.verify_request_headers(request.headers()) {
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
}
