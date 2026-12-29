//! Local password authentication, in-memory session cookies, and Host/Origin guards.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, Method, header};
use harness_core::{ExposeSecret as _, SecretString};
use subtle::ConstantTimeEq as _;

/// Name of the `HttpOnly` cookie storing the authenticated session token.
pub const SESSION_COOKIE_NAME: &str = "harness_session";

/// Lifetime of an authenticated browser session cookie (7 days).
pub const SESSION_TTL_SECS: u64 = 7 * 24 * 60 * 60;

const SESSION_TTL: Duration = Duration::from_secs(SESSION_TTL_SECS);
const MAX_ACTIVE_SESSIONS: usize = 128;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const MAX_FAILED_ATTEMPTS: usize = 10;

/// Alphabet used for auto-generated local passwords (unambiguous alphanumerics).
const PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

/// Error returned when too many failed login attempts occur within the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimited;

/// Reason a browser boundary (`Host` / `Origin`) check rejected a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundaryRejection {
    /// Request `Host` header is not in the allowed host list (DNS rebinding protection).
    Host,
    /// State-changing request `Origin` header does not match an allowed host (CSRF protection).
    Origin,
}

struct AuthInner {
    password: Option<SecretString>,
    allowed_hosts: Vec<String>,
    sessions: Mutex<HashMap<String, Instant>>,
    failed_attempts: Mutex<VecDeque<Instant>>,
}

/// Shared authentication and browser-boundary guard for the HTTP server.
#[derive(Clone)]
pub struct AuthManager {
    inner: Arc<AuthInner>,
}

impl AuthManager {
    /// Creates an authenticator enforcing `password` and allowing `listen_ip`
    /// plus standard loopback hostnames in `Host`/`Origin` headers.
    #[must_use]
    pub fn with_password(password: SecretString, listen_ip: IpAddr) -> Self {
        Self {
            inner: Arc::new(AuthInner {
                password: Some(password),
                allowed_hosts: build_allowed_hosts(listen_ip),
                sessions: Mutex::new(HashMap::new()),
                failed_attempts: Mutex::new(VecDeque::new()),
            }),
        }
    }

    /// Creates an authenticator with a freshly generated 20-character random
    /// password, returning both the manager and the generated password for
    /// one-time startup display.
    ///
    /// # Errors
    ///
    /// Returns an error if the OS cryptographic RNG fails.
    pub fn with_generated_password(listen_ip: IpAddr) -> Result<(Self, SecretString), String> {
        let mut bytes = [0_u8; 20];
        getrandom::fill(&mut bytes)
            .map_err(|error| format!("failed to generate random password: {error}"))?;
        let password: String = bytes
            .into_iter()
            .map(|b| PASSWORD_ALPHABET[usize::from(b) % PASSWORD_ALPHABET.len()] as char)
            .collect();
        let secret = SecretString::from(password);
        let manager = Self::with_password(secret.clone(), listen_ip);
        Ok((manager, secret))
    }

    /// Creates a no-op authenticator for in-memory test states while still
    /// keeping standard loopback `Host`/`Origin` validation active.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            inner: Arc::new(AuthInner {
                password: None,
                allowed_hosts: build_allowed_hosts(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                sessions: Mutex::new(HashMap::new()),
                failed_attempts: Mutex::new(VecDeque::new()),
            }),
        }
    }

    /// Returns `true` when password authentication is enforced.
    #[must_use]
    pub fn is_required(&self) -> bool {
        self.inner.password.is_some()
    }

    /// Verifies a candidate password in constant time with sliding-window rate
    /// limiting on failures.
    ///
    /// # Errors
    ///
    /// Returns [`RateLimited`] when too many failed login attempts occurred
    /// within the last minute.
    pub fn verify_password(&self, candidate: &str) -> Result<bool, RateLimited> {
        let Some(expected) = &self.inner.password else {
            return Ok(true);
        };

        let now = Instant::now();
        let mut attempts = self
            .inner
            .failed_attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_attempts(&mut attempts, now);
        if attempts.len() >= MAX_FAILED_ATTEMPTS {
            return Err(RateLimited);
        }

        let matched = constant_time_eq_str(candidate, expected.expose_secret());
        if !matched {
            attempts.push_back(now);
        }
        Ok(matched)
    }

    /// Issues a new 256-bit random session token and records it in memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the OS cryptographic RNG fails.
    pub fn issue_session(&self) -> Result<String, String> {
        let mut raw = [0_u8; 32];
        getrandom::fill(&mut raw)
            .map_err(|error| format!("failed to generate session token: {error}"))?;
        let token = hex_encode(&raw);
        let now = Instant::now();
        let expires_at = now + SESSION_TTL;

        let mut sessions = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.retain(|_, expiry| *expiry > now);
        if sessions.len() >= MAX_ACTIVE_SESSIONS
            && let Some(oldest_key) = sessions
                .iter()
                .min_by_key(|(_, expiry)| **expiry)
                .map(|(k, _)| k.clone())
        {
            sessions.remove(&oldest_key);
        }
        sessions.insert(token.clone(), expires_at);
        Ok(token)
    }

    /// Returns `true` when the request carries a valid session cookie or
    /// `Authorization: Bearer <password>` header, or when authentication is
    /// disabled.
    #[must_use]
    pub fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        let Some(expected) = &self.inner.password else {
            return true;
        };

        if let Some(bearer) = extract_bearer_token(headers)
            && constant_time_eq_str(bearer, expected.expose_secret())
        {
            return true;
        }

        let Some(cookie_token) = extract_session_cookie(headers) else {
            return false;
        };
        let now = Instant::now();
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match sessions.get(cookie_token) {
            Some(&expiry) if expiry > now => true,
            Some(_) => {
                sessions.remove(cookie_token);
                false
            }
            None => false,
        }
    }

    /// Revokes the session token carried in the request's `Cookie` header, if any.
    pub fn revoke_from_headers(&self, headers: &HeaderMap) {
        if let Some(token) = extract_session_cookie(headers) {
            let mut sessions = self
                .inner
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sessions.remove(token);
        }
    }

    /// Validates `Host` (DNS rebinding protection) and state-changing `Origin`
    /// headers (CSRF protection).
    ///
    /// # Errors
    ///
    /// Returns [`BoundaryRejection::Host`] or [`BoundaryRejection::Origin`]
    /// when a supplied header does not match an allowed host.
    pub fn check_browser_boundary(
        &self,
        method: &Method,
        headers: &HeaderMap,
    ) -> Result<(), BoundaryRejection> {
        if let Some(host_header) = headers.get(header::HOST) {
            let host_str = host_header.to_str().map_err(|_| BoundaryRejection::Host)?;
            let normalized = normalize_host_header(host_str).ok_or(BoundaryRejection::Host)?;
            if !self.is_allowed_host(&normalized) {
                return Err(BoundaryRejection::Host);
            }
        }

        if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
            && let Some(origin_header) = headers.get(header::ORIGIN)
        {
            let origin_str = origin_header
                .to_str()
                .map_err(|_| BoundaryRejection::Origin)?;
            let parsed = url::Url::parse(origin_str).map_err(|_| BoundaryRejection::Origin)?;
            let host = parsed
                .host_str()
                .ok_or(BoundaryRejection::Origin)?
                .to_ascii_lowercase();
            if !self.is_allowed_host(&host) {
                return Err(BoundaryRejection::Origin);
            }
        }

        Ok(())
    }

    fn is_allowed_host(&self, host: &str) -> bool {
        self.inner
            .allowed_hosts
            .iter()
            .any(|allowed| allowed == host)
    }
}

fn build_allowed_hosts(listen_ip: IpAddr) -> Vec<String> {
    let mut hosts = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "[::1]".to_owned(),
        "::1".to_owned(),
    ];
    if !listen_ip.is_unspecified() {
        let formatted = match listen_ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        };
        if !hosts.contains(&formatted) {
            hosts.push(formatted);
        }
        if let IpAddr::V6(v6) = listen_ip {
            let bare = v6.to_string();
            if !hosts.contains(&bare) {
                hosts.push(bare);
            }
        }
    }
    hosts
}

fn normalize_host_header(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest.find(']')?;
        let ipv6 = &rest[..end];
        let trailing = &rest[end + 1..];
        if !trailing.is_empty() && !trailing.starts_with(':') {
            return None;
        }
        return Some(format!("[{}]", ipv6.to_ascii_lowercase()));
    }
    let host = match trimmed.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => h,
        Some(_) => return None,
        None => trimmed,
    };
    if host.is_empty() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let trimmed = token.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let Some((name, val)) = pair.trim().split_once('=') else {
                continue;
            };
            if name.trim() == SESSION_COOKIE_NAME {
                let token = val.trim();
                if !token.is_empty() {
                    return Some(token);
                }
            }
        }
    }
    None
}

fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    if a_bytes.len() != b_bytes.len() {
        return false;
    }
    bool::from(a_bytes.ct_eq(b_bytes))
}

fn prune_attempts(attempts: &mut VecDeque<Instant>, now: Instant) {
    while let Some(&front) = attempts.front() {
        if now.saturating_duration_since(front) >= RATE_LIMIT_WINDOW {
            attempts.pop_front();
        } else {
            break;
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use axum::http::{HeaderMap, HeaderValue, Method, header};
    use harness_core::SecretString;

    use super::{AuthManager, BoundaryRejection, MAX_FAILED_ATTEMPTS, SESSION_COOKIE_NAME};

    #[test]
    fn password_verification_and_rate_limiting_work() {
        let auth = AuthManager::with_password(
            SecretString::from("my-secret-pass".to_owned()),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        );
        assert!(auth.verify_password("my-secret-pass").expect("verify"));

        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(!auth.verify_password("wrong").expect("verify wrong"));
        }
        assert!(auth.verify_password("my-secret-pass").is_err());
    }

    #[test]
    fn cookie_and_bearer_authentication_and_revocation_work() {
        let auth = AuthManager::with_password(
            SecretString::from("pass-123".to_owned()),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        );
        assert!(!auth.is_authenticated(&HeaderMap::new()));

        let mut bearer_headers = HeaderMap::new();
        bearer_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer pass-123"),
        );
        assert!(auth.is_authenticated(&bearer_headers));

        let token = auth.issue_session().expect("issue session");
        let mut cookie_headers = HeaderMap::new();
        cookie_headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={token}")).expect("header"),
        );
        assert!(auth.is_authenticated(&cookie_headers));

        auth.revoke_from_headers(&cookie_headers);
        assert!(!auth.is_authenticated(&cookie_headers));
    }

    #[test]
    fn host_and_origin_boundary_checks_block_rebinding_and_csrf() {
        let auth = AuthManager::with_password(
            SecretString::from("pass".to_owned()),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        );

        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        ok_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:5173"),
        );
        assert!(
            auth.check_browser_boundary(&Method::POST, &ok_headers)
                .is_ok()
        );

        let mut bad_host = HeaderMap::new();
        bad_host.insert(header::HOST, HeaderValue::from_static("evil.example:8080"));
        assert_eq!(
            auth.check_browser_boundary(&Method::GET, &bad_host),
            Err(BoundaryRejection::Host)
        );

        let mut bad_origin = HeaderMap::new();
        bad_origin.insert(header::HOST, HeaderValue::from_static("localhost:8080"));
        bad_origin.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert_eq!(
            auth.check_browser_boundary(&Method::POST, &bad_origin),
            Err(BoundaryRejection::Origin)
        );
    }
}
