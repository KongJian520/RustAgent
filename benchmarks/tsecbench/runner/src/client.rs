//! `TSecBench` challenge API client (`/openapi/v1/challenges/*`).
//!
//! Authentication uses the `BENCHMARK_TOKEN` HTTP header; all endpoints are reached through
//! `BENCHMARK_BASE_URL` (for local evaluation the target containers additionally require the
//! range VPN).

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Error returned by the `TSecBench` client.
#[derive(Debug, thiserror::Error)]
pub enum TSecError {
    /// Transport-level request failure.
    #[error("request failed: {0}")]
    Request(#[from] reqwest::Error),
    /// Structured business error returned by the platform.
    #[error("TSecBench API error {status} `{code}`: {message}")]
    Api {
        /// HTTP status code.
        status: u16,
        /// Machine-readable error code.
        code: String,
        /// Human-readable message.
        message: String,
    },
    /// Non-JSON or unexpected-status response.
    #[error("unexpected HTTP {status}: {body}")]
    UnexpectedStatus {
        /// HTTP status code.
        status: u16,
        /// Short response body preview.
        body: String,
    },
    /// A success response could not be decoded.
    #[error("failed to decode TSecBench response: {0}")]
    Decode(String),
    /// A required environment variable was not set.
    #[error("missing environment variable `{0}`")]
    MissingEnv(&'static str),
    /// A required environment variable was empty or whitespace-only.
    #[error("environment variable `{0}` must not be empty")]
    EmptyEnv(&'static str),
}

impl TSecError {
    /// Returns the platform business error code, if any.
    #[must_use]
    pub fn api_code(&self) -> Option<&str> {
        match self {
            Self::Api { code, .. } => Some(code),
            _ => None,
        }
    }

    /// Whether the error means the same flag was already credited.
    #[must_use]
    pub fn is_duplicate(&self) -> bool {
        self.api_code() == Some("duplicate")
    }

    /// Whether allocation was rejected because all platform challenge slots are busy.
    ///
    /// `TSecBench` returns HTTP 409 `invalid_state` with a `max active challenge` message
    /// when three containers are still active (including one that is finishing/closing).
    /// This is retryable with backoff once another challenge finishes.
    #[must_use]
    pub fn is_capacity_exhausted(&self) -> bool {
        matches!(self, Self::Api { status: 409, code, message }
            if code == "invalid_state" && message.contains("max active challenge"))
    }

    /// Whether retrying the same idempotent request may succeed.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Request(_) => true,
            Self::Api { code, .. } => code == "resource_unavailable" || code == "internal_error",
            Self::UnexpectedStatus { status, .. } => *status >= 500,
            Self::Decode(_) | Self::MissingEnv(_) | Self::EmptyEnv(_) => false,
        }
    }
}

/// One challenge in the current run, including progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    /// Unique identifier used for start / submit / close.
    pub unique_code: String,
    /// Challenge description shown to the solving agent.
    pub description: String,
    /// Difficulty label (e.g. `easy`, `medium`, `hard`).
    #[serde(default)]
    pub difficulty: Option<String>,
    /// Level number.
    #[serde(default)]
    pub level: Option<i64>,
    /// Total points available for this challenge.
    pub total_score: i64,
    /// Number of flags in this challenge.
    pub flag_count: i64,
    /// Number of flags already credited.
    pub correct_flag_count: i64,
    /// Whether every flag was already credited.
    pub is_completed: bool,
    /// `pending` / `available` / `stop_pending` / `stopped`.
    pub container_status: String,
    /// Target addresses (`IP:port`) when the container is available.
    #[serde(default)]
    pub container_addr: Vec<String>,
}

/// Result of starting a challenge container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartResult {
    /// Challenge identifier.
    pub unique_code: String,
    /// Direct target addresses reachable over the range VPN.
    #[serde(default)]
    pub container_addr: Vec<String>,
}

/// Result of requesting a hint (score deduction applies).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HintResult {
    /// Challenge identifier.
    pub unique_code: String,
    /// Hint text, or `None` when no hint exists.
    #[serde(default)]
    pub hint: Option<String>,
}

/// Result of a flag submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitResult {
    /// Whether the flag was correct.
    pub correct: bool,
    /// Points awarded for this submission.
    pub awarded: i64,
    /// Cumulative score for the challenge.
    pub cumulative_score: i64,
    /// Number of flags credited so far.
    pub correct_flag_count: i64,
    /// Total flags in the challenge.
    pub total_flag_count: i64,
    /// Index of the matched flag, if correct.
    #[serde(default)]
    pub matched_flag_index: Option<i64>,
}

/// Result of closing a challenge container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseResult {
    /// Challenge identifier.
    pub unique_code: String,
    /// Whether the container is now closed.
    pub closed: bool,
}

/// Async client for the `TSecBench` challenge API.
#[derive(Clone)]
pub struct TSecBenchClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
}

impl std::fmt::Debug for TSecBenchClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TSecBenchClient")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    code: Option<String>,
    message: Option<String>,
}

fn preview(text: &str) -> String {
    let mut clipped: String = text.chars().take(300).collect();
    if text.chars().count() > 300 {
        clipped.push('…');
    }
    clipped
}

impl TSecBenchClient {
    /// Creates a client for `base_url` authenticating with `token`.
    #[must_use]
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into(),
            token: token.into(),
        }
    }

    /// Builds a client from `BENCHMARK_BASE_URL` and `BENCHMARK_TOKEN` environment variables.
    ///
    /// # Errors
    ///
    /// Returns [`TSecError::MissingEnv`] or [`TSecError::EmptyEnv`] when either variable is unset or empty.
    pub fn from_env() -> Result<Self, TSecError> {
        let base = std::env::var("BENCHMARK_BASE_URL")
            .map_err(|_| TSecError::MissingEnv("BENCHMARK_BASE_URL"))?;
        let token = std::env::var("BENCHMARK_TOKEN")
            .map_err(|_| TSecError::MissingEnv("BENCHMARK_TOKEN"))?;
        if base.trim().is_empty() {
            return Err(TSecError::EmptyEnv("BENCHMARK_BASE_URL"));
        }
        if token.trim().is_empty() {
            return Err(TSecError::EmptyEnv("BENCHMARK_TOKEN"));
        }
        Ok(Self::new(base, token))
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    async fn decode<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, TSecError> {
        let status = response.status();
        let text = response.text().await?;
        if status.is_success() {
            return serde_json::from_str::<T>(&text)
                .map_err(|err| TSecError::Decode(format!("{err}; body: {}", preview(&text))));
        }
        if let Ok(body) = serde_json::from_str::<ApiErrorBody>(&text) {
            if let Some(code) = body.code {
                return Err(TSecError::Api {
                    status: status.as_u16(),
                    code,
                    message: body.message.unwrap_or_default(),
                });
            }
        }
        Err(TSecError::UnexpectedStatus {
            status: status.as_u16(),
            body: preview(&text),
        })
    }

    fn with_auth(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        builder.header("BENCHMARK_TOKEN", &self.token)
    }

    /// Lists all challenges and their current progress.
    ///
    /// # Errors
    ///
    /// Returns transport, business, or decode errors.
    pub async fn list_challenges(&self) -> Result<Vec<Challenge>, TSecError> {
        let request = self.with_auth(self.http.get(self.endpoint("openapi/v1/challenges")));
        let response = request.send().await?;
        Self::decode(response).await
    }

    /// Starts (or reuses) the container for `unique_code` and returns its target addresses.
    ///
    /// # Errors
    ///
    /// Returns transport, business (e.g. `invalid_state` when 3 containers are already active),
    /// or decode errors.
    pub async fn start_challenge(&self, unique_code: &str) -> Result<StartResult, TSecError> {
        let request = self.with_auth(
            self.http
                .post(self.endpoint("openapi/v1/challenges/start"))
                .query(&[("unique_code", unique_code)]),
        );
        let response = request.send().await?;
        Self::decode(response).await
    }

    /// Requests the hint for `unique_code`. Viewing a hint reduces later flag scores.
    ///
    /// # Errors
    ///
    /// Returns transport, business, or decode errors.
    pub async fn get_hint(&self, unique_code: &str) -> Result<HintResult, TSecError> {
        let request = self.with_auth(
            self.http
                .get(self.endpoint("openapi/v1/challenges/hint"))
                .query(&[("unique_code", unique_code)]),
        );
        let response = request.send().await?;
        Self::decode(response).await
    }

    /// Submits a flag for verification.
    ///
    /// # Errors
    ///
    /// Returns transport, business (e.g. `duplicate`), or decode errors.
    pub async fn submit_flag(
        &self,
        unique_code: &str,
        flag: &str,
    ) -> Result<SubmitResult, TSecError> {
        let request = self.with_auth(
            self.http
                .post(self.endpoint("openapi/v1/challenges/submit"))
                .json(&serde_json::json!({
                    "unique_code": unique_code,
                    "flag": flag,
                })),
        );
        let response = request.send().await?;
        Self::decode(response).await
    }

    /// Closes the challenge container and releases resources.
    ///
    /// # Errors
    ///
    /// Returns transport, business, or decode errors.
    pub async fn close_challenge(&self, unique_code: &str) -> Result<CloseResult, TSecError> {
        let request = self.with_auth(
            self.http
                .post(self.endpoint("openapi/v1/challenges/close"))
                .query(&[("unique_code", unique_code)]),
        );
        let response = request.send().await?;
        Self::decode(response).await
    }
}
