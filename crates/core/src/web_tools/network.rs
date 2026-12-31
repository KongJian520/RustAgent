//! SSRF-hardened direct HTTP fetching and DeepSeek-compatible web API clients.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use futures::StreamExt as _;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, LOCATION, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;

use super::sanitize::{extract_html_title, extract_visible_text_from_html};

/// Maximum raw response body bytes accepted from any external web endpoint (2 MiB).
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum manual redirect hops in direct fetch mode.
const MAX_REDIRECT_HOPS: usize = 3;
/// User-Agent sent for direct web fetches.
const DIRECT_USER_AGENT: &str = "ai-harness-rs/0.1 (+https://github.com/KongJian520/RustAgent)";

/// Extracted web page payload returned by any fetch backend.
#[derive(Debug, Clone)]
pub struct FetchedPage {
    pub final_url: String,
    pub title: Option<String>,
    pub content: String,
}

/// Structured search hit returned by a search backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResultItem {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub site_name: Option<String>,
    pub date: Option<String>,
}

/// Returns `true` only when `ip` is globally routable (blocking loopback,
/// RFC1918 private networks, link-local / cloud metadata, CGNAT, and IPv4-mapped IPv6).
#[must_use]
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

const fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || octets[0] == 0
        || octets[0] >= 240
        || is_cgnat
        || is_benchmark)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    let is_unique_local = (segments[0] & 0xfe00) == 0xfc00;
    let is_link_local = (segments[0] & 0xffc0) == 0xfe80;
    let is_doc = segments[0] == 0x2001 && segments[1] == 0x0db8;
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_unique_local
        || is_link_local
        || is_doc)
}

/// Validates URL scheme (`http`/`https`) and resolves DNS to ensure every
/// resolved IP is globally routable before making a direct request.
async fn validate_public_url(raw_url: &str) -> Result<Url, String> {
    let parsed = Url::parse(raw_url.trim()).map_err(|error| format!("invalid URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported URL scheme `{}`; only http and https are allowed",
            parsed.scheme()
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL is missing a host".to_owned())?;
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err("direct web_fetch blocks localhost addresses".to_owned());
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|error| format!("failed to resolve host `{host}`: {error}"))?;
    let mut resolved_any = false;
    for socket_addr in addrs {
        resolved_any = true;
        if !is_public_ip(socket_addr.ip()) {
            return Err(format!(
                "direct web_fetch blocked non-public address for host `{host}`"
            ));
        }
    }
    if !resolved_any {
        return Err(format!("host `{host}` resolved to no addresses"));
    }
    Ok(parsed)
}

/// Fetches a web page directly with per-hop SSRF validation and streaming size limits.
///
/// # Errors
///
/// Returns an error if the URL is invalid, resolves to a private/loopback address,
/// exceeds redirect limits, fails over the network, or returns an HTTP error.
pub async fn fetch_direct(raw_url: &str, timeout: Duration) -> Result<FetchedPage, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))?;

    let mut current_url = validate_public_url(raw_url).await?;
    for hop in 0..=MAX_REDIRECT_HOPS {
        let response = client
            .get(current_url.clone())
            .header(USER_AGENT, DIRECT_USER_AGENT)
            .send()
            .await
            .map_err(|error| format!("HTTP request failed: {error}"))?;

        if response.status().is_redirection() {
            if hop == MAX_REDIRECT_HOPS {
                return Err("too many redirects".to_owned());
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|val| val.to_str().ok())
                .ok_or_else(|| "redirect response missing Location header".to_owned())?;
            let next_url = current_url
                .join(location)
                .map_err(|error| format!("invalid redirect URL: {error}"))?;
            current_url = validate_public_url(next_url.as_str()).await?;
            continue;
        }

        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status().as_u16()));
        }

        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|val| val.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = read_capped_body(response, MAX_RESPONSE_BYTES).await?;
        let raw_text = String::from_utf8_lossy(&bytes);

        let is_html = content_type.contains("text/html")
            || content_type.contains("application/xhtml")
            || raw_text.trim_start().starts_with('<');
        let (title, content) = if is_html {
            (
                extract_html_title(&raw_text),
                extract_visible_text_from_html(&raw_text),
            )
        } else {
            (None, raw_text.into_owned())
        };

        return Ok(FetchedPage {
            final_url: current_url.to_string(),
            title,
            content,
        });
    }

    Err("redirect loop aborted".to_owned())
}

/// Fetches a web page via a DeepSeek-compatible `POST {base_url}/v1/tools/fetch` API.
///
/// # Errors
///
/// Returns an error if the base URL is invalid, the request fails, or the
/// response body cannot be parsed. Credentials are never included in error text.
pub async fn fetch_via_deepseek(
    base_url: &str,
    bearer_token: &str,
    target_url: &str,
    timeout: Duration,
) -> Result<FetchedPage, String> {
    let parsed_target =
        Url::parse(target_url.trim()).map_err(|error| format!("invalid URL: {error}"))?;
    if !matches!(parsed_target.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported URL scheme `{}`; only http and https are allowed",
            parsed_target.scheme()
        ));
    }
    let endpoint = build_tool_endpoint(base_url, "v1/tools/fetch")?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))?;

    let response = client
        .post(endpoint)
        .header(AUTHORIZATION, format!("Bearer {bearer_token}"))
        .header(CONTENT_TYPE, "application/json")
        .json(&json!({ "url": parsed_target.as_str() }))
        .send()
        .await
        .map_err(|error| format!("web_fetch backend request failed: {error}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "web_fetch backend returned HTTP {}",
            response.status().as_u16()
        ));
    }

    let bytes = read_capped_body(response, MAX_RESPONSE_BYTES).await?;
    let payload: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid JSON from web_fetch backend: {error}"))?;

    let title = payload
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let content = payload
        .get("content")
        .or_else(|| payload.get("markdown"))
        .or_else(|| payload.get("text"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();

    Ok(FetchedPage {
        final_url: parsed_target.to_string(),
        title,
        content,
    })
}

/// Searches the web via a DeepSeek-compatible `POST {base_url}/v1/tools/search` API.
///
/// # Errors
///
/// Returns an error if the base URL is invalid, the request fails, or the
/// response body cannot be parsed.
pub async fn search_via_deepseek(
    base_url: &str,
    bearer_token: &str,
    query: &str,
    count: u32,
    need_content: bool,
    timeout: Duration,
) -> Result<Vec<SearchResultItem>, String> {
    let endpoint = build_tool_endpoint(base_url, "v1/tools/search")?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))?;

    let response = client
        .post(endpoint)
        .header(AUTHORIZATION, format!("Bearer {bearer_token}"))
        .header(CONTENT_TYPE, "application/json")
        .json(&json!({
            "query": query,
            "count": count.clamp(1, 20),
            "need_content": need_content,
        }))
        .send()
        .await
        .map_err(|error| format!("web_search backend request failed: {error}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "web_search backend returned HTTP {}",
            response.status().as_u16()
        ));
    }

    let bytes = read_capped_body(response, MAX_RESPONSE_BYTES).await?;
    let payload: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid JSON from web_search backend: {error}"))?;

    let items = payload
        .get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let url = entry.get("url").and_then(serde_json::Value::as_str)?.trim();
            if url.is_empty() {
                return None;
            }
            let title = entry
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(url)
                .trim()
                .to_owned();
            let snippet = entry
                .get("summary")
                .or_else(|| entry.get("content"))
                .or_else(|| entry.get("snippet"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            let site_name = entry
                .get("site_name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let date = entry
                .get("date")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            Some(SearchResultItem {
                title,
                url: url.to_owned(),
                snippet,
                site_name,
                date,
            })
        })
        .collect();

    Ok(items)
}

fn build_tool_endpoint(base_url: &str, path: &str) -> Result<Url, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let mut parsed =
        Url::parse(trimmed).map_err(|error| format!("invalid backend `base_url`: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("backend `base_url` must use http or https".to_owned());
    }
    let normalized = format!("{}/", parsed.as_str().trim_end_matches('/'));
    parsed =
        Url::parse(&normalized).map_err(|error| format!("invalid backend `base_url`: {error}"))?;
    parsed
        .join(path)
        .map_err(|error| format!("failed to construct backend endpoint: {error}"))
}

async fn read_capped_body(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut stream = response.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("failed reading response body: {error}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            let remaining = max_bytes.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..remaining]);
            break;
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_ip_blocks_loopback_private_metadata_and_mapped_ipv6() {
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(10, 126, 126, 2))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
        assert!(!is_public_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
        assert!(!is_public_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_public_ip(IpAddr::V6(
            Ipv4Addr::LOCALHOST.to_ipv6_mapped()
        )));
        assert!(is_public_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
    }

    #[test]
    fn build_tool_endpoint_joins_path_cleanly() {
        let url =
            build_tool_endpoint("https://api.deepseek.com/", "v1/tools/fetch").expect("valid url");
        assert_eq!(url.as_str(), "https://api.deepseek.com/v1/tools/fetch");
    }
}
