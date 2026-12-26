//! Law L6 SSRF-safe HTTP fetcher for tools.
//!
//! Enforces:
//! - Only `http` and `https` schemes.
//! - DNS resolution via `tokio::net::lookup_host` BEFORE connecting, rejecting all non-public IPs
//!   (loopback, RFC1918, link-local incl. `169.254.169.254`, CGNAT `100.64.0.0/10`, multicast,
//!   unspecified, IPv6 loopback/ULA/link-local/IPv4-mapped, etc.).
//! - Pins the verified `SocketAddr` via `reqwest::ClientBuilder::resolve` so the TCP connection
//!   cannot rebind to a different IP while preserving the hostname for TLS SNI / cert checks.
//! - `reqwest::redirect::Policy::none()` — redirects are validated and resolved manually on EVERY hop.
//! - `.no_proxy()` — ignores environment proxy variables.
//! - Uncompressed (`Accept-Encoding: identity`) streamed body capped at `max_bytes`.
//! - Single hard deadline across all hops and body reads.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, USER_AGENT};
use thiserror::Error;
use url::{Host, Url};

pub const MAX_BYTES: usize = 3 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 3;
pub const TIMEOUT_S: f64 = 15.0;
pub const REDIRECT_STATUSES: &[u16] = &[301, 302, 303, 307, 308];

pub const NETGUARD_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";
pub const NETGUARD_ACCEPT: &str =
    "text/html,text/plain,application/json,application/xml;q=0.9,*/*;q=0.1";
pub const NETGUARD_ACCEPT_LANGUAGE: &str = "vi-VN,vi;q=0.9,en;q=0.8";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchErrorKind {
    Blocked,
    Scheme,
    Redirects,
    Timeout,
    Network,
}

impl FetchErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Scheme => "scheme",
            Self::Redirects => "redirects",
            Self::Timeout => "timeout",
            Self::Network => "network",
        }
    }
}

#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct FetchError {
    pub kind: FetchErrorKind,
    pub message: String,
}

impl FetchError {
    pub fn new(kind: FetchErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn blocked(message: impl Into<String>) -> Self {
        Self::new(FetchErrorKind::Blocked, message)
    }

    pub fn scheme(message: impl Into<String>) -> Self {
        Self::new(FetchErrorKind::Scheme, message)
    }

    pub fn redirects(message: impl Into<String>) -> Self {
        Self::new(FetchErrorKind::Redirects, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(FetchErrorKind::Timeout, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(FetchErrorKind::Network, message)
    }
}

#[derive(Debug, Clone)]
pub struct Fetched {
    /// Final URL after any redirects.
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub data: Vec<u8>,
    /// True if the server sent more than `max_bytes`.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub max_bytes: usize,
    pub timeout_s: f64,
    pub max_redirects: usize,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            max_bytes: MAX_BYTES,
            timeout_s: TIMEOUT_S,
            max_redirects: MAX_REDIRECTS,
        }
    }
}

#[async_trait]
pub trait DnsResolver: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> Vec<IpAddr>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemDnsResolver;

#[async_trait]
impl DnsResolver for SystemDnsResolver {
    async fn resolve(&self, host: &str, port: u16) -> Vec<IpAddr> {
        system_resolver(host, port).await
    }
}

pub async fn system_resolver(host: &str, port: u16) -> Vec<IpAddr> {
    match tokio::net::lookup_host((host, port)).await {
        Ok(addrs) => addrs.map(|sa| sa.ip()).collect(),
        Err(_) => Vec::new(),
    }
}

/// Checks whether an IPv4 address is globally routable (public).
pub fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    // 0.0.0.0/8 (unspecified / "this network")
    if a == 0 {
        return false;
    }
    // 10.0.0.0/8 (RFC1918)
    if a == 10 {
        return false;
    }
    // 100.64.0.0/10 (CGNAT / RFC6598)
    if a == 100 && (b & 0xc0) == 64 {
        return false;
    }
    // 127.0.0.0/8 (loopback)
    if a == 127 {
        return false;
    }
    // 169.254.0.0/16 (link-local, including cloud metadata 169.254.169.254)
    if a == 169 && b == 254 {
        return false;
    }
    // 172.16.0.0/12 (RFC1918)
    if a == 172 && (b & 0xf0) == 16 {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments) & 192.0.2.0/24 (TEST-NET-1)
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    // 192.168.0.0/16 (RFC1918)
    if a == 192 && b == 168 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if a == 198 && (b & 0xfe) == 18 {
        return false;
    }
    // 198.51.100.0/24 (TEST-NET-2)
    if a == 198 && b == 51 && c == 100 {
        return false;
    }
    // 203.0.113.0/24 (TEST-NET-3)
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    // 224.0.0.0/4 (multicast) and 240.0.0.0/4 (reserved + 255.255.255.255 broadcast)
    if a >= 224 {
        return false;
    }
    true
}

/// Checks whether an IPv6 address is globally routable (public).
/// IPv4-mapped (`::ffff:0:0/96`) and 6to4 (`2002::/16`) addresses are judged by their embedded IPv4.
pub fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    let s = ip.segments();
    // ::/96 (unspecified, loopback, deprecated IPv4-compatible ::a.b.c.d)
    if s[0..6] == [0, 0, 0, 0, 0, 0] {
        return false;
    }
    // ::ffff:0:0:0/96 (IPv4-translated, RFC2765)
    if s[0..4] == [0, 0, 0, 0] && s[4] == 0xffff && s[5] == 0 {
        return false;
    }
    // 64:ff9b::/96 and 64:ff9b:1::/48 (NAT64)
    if s[0] == 0x0064 && s[1] == 0xff9b {
        return false;
    }
    // 100::/64 (discard-only)
    if s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0 {
        return false;
    }
    // 2001:0::/32 (Teredo), 2001:2::/48 (benchmarking), 2001:10::/28, 2001:20::/28, 2001:db8::/32 (docs)
    if s[0] == 0x2001 {
        if s[1] == 0
            || (s[1] == 2 && s[2] == 0)
            || s[1] == 0x0db8
            || (s[1] & 0xfff0) == 0x0010
            || (s[1] & 0xfff0) == 0x0020
        {
            return false;
        }
    }
    // 2002::/16 (6to4 embeds IPv4 in segments 1..=2)
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::new(
            (s[1] >> 8) as u8,
            (s[1] & 0xff) as u8,
            (s[2] >> 8) as u8,
            (s[2] & 0xff) as u8,
        );
        return is_public_ipv4(embedded);
    }
    // fc00::/7 (Unique Local Address / ULA)
    if (s[0] & 0xfe00) == 0xfc00 {
        return false;
    }
    // fe80::/10 (link-local)
    if (s[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    // fec0::/10 (deprecated site-local)
    if (s[0] & 0xffc0) == 0xfec0 {
        return false;
    }
    // ff00::/8 (multicast)
    if (s[0] & 0xff00) == 0xff00 {
        return false;
    }
    true
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

pub fn is_public(address: &str) -> bool {
    let trimmed = address.trim().trim_start_matches('[').trim_end_matches(']');
    trimmed.parse::<IpAddr>().is_ok_and(is_public_ip)
}

/// Resolves `host` and returns the first verified public IP, or `FetchErrorKind::Blocked`.
pub async fn public_address(
    host: &str,
    port: u16,
    resolver: &dyn DnsResolver,
) -> Result<IpAddr, FetchError> {
    let stripped = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = stripped.parse::<IpAddr>() {
        return if is_public_ip(ip) {
            Ok(ip)
        } else {
            Err(FetchError::blocked(format!(
                "{host} does not lead to a public address"
            )))
        };
    }
    let candidates = resolver.resolve(stripped, port).await;
    for ip in candidates {
        if is_public_ip(ip) {
            return Ok(ip);
        }
    }
    Err(FetchError::blocked(format!(
        "{host} does not lead to a public address"
    )))
}

fn checked_url(value: &str) -> Result<Url, FetchError> {
    let url = Url::parse(value).map_err(|_| FetchError::scheme("not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(FetchError::scheme(
            "only http and https addresses can be fetched",
        ));
    }
    Ok(url)
}

fn default_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(NETGUARD_USER_AGENT));
    headers.insert(ACCEPT, HeaderValue::from_static(NETGUARD_ACCEPT));
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static(NETGUARD_ACCEPT_LANGUAGE),
    );
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    headers
}

pub async fn fetch(
    url: &str,
    form: Option<&[(String, String)]>,
    options: &FetchOptions,
) -> Result<Fetched, FetchError> {
    fetch_with_resolver(url, form, options, &SystemDnsResolver).await
}

pub async fn fetch_with_resolver(
    url: &str,
    form: Option<&[(String, String)]>,
    options: &FetchOptions,
    resolver: &dyn DnsResolver,
) -> Result<Fetched, FetchError> {
    let total_timeout = Duration::from_secs_f64(options.timeout_s.max(0.1));
    match tokio::time::timeout(
        total_timeout,
        follow_hops(url, form, options, resolver),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(FetchError::timeout("the fetch took too long")),
    }
}

async fn follow_hops(
    start: &str,
    form: Option<&[(String, String)]>,
    options: &FetchOptions,
    resolver: &dyn DnsResolver,
) -> Result<Fetched, FetchError> {
    let mut current = start.to_string();
    let per_req_timeout = Duration::from_secs_f64(options.timeout_s.max(0.1));

    for hop in 0..=options.max_redirects {
        let parsed = checked_url(&current)?;
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| FetchError::scheme("only http and https addresses can be fetched"))?;

        // Law L6: validate IP or resolve DNS BEFORE connecting, and pin verified SocketAddr.
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .default_headers(default_headers())
            .timeout(per_req_timeout);

        match parsed.host() {
            Some(Host::Ipv4(v4)) => {
                if !is_public_ipv4(v4) {
                    return Err(FetchError::blocked(format!(
                        "{v4} does not lead to a public address"
                    )));
                }
            }
            Some(Host::Ipv6(v6)) => {
                if !is_public_ipv6(v6) {
                    return Err(FetchError::blocked(format!(
                        "{v6} does not lead to a public address"
                    )));
                }
            }
            Some(Host::Domain(domain)) => {
                let ip = public_address(domain, port, resolver).await?;
                builder = builder.resolve(domain, SocketAddr::new(ip, port));
            }
            None => {
                return Err(FetchError::scheme(
                    "only http and https addresses can be fetched",
                ));
            }
        }

        let client = builder
            .build()
            .map_err(|err| FetchError::network(format!("failed to build HTTP client: {err}")))?;

        let req = match form {
            Some(fields) if hop == 0 => client.post(parsed.clone()).form(fields),
            _ => client.get(parsed.clone()),
        };

        let response = req.send().await.map_err(|err| {
            if err.is_timeout() {
                FetchError::timeout("the site did not answer in time")
            } else {
                FetchError::network(format!("the request failed ({err})"))
            }
        })?;

        let status = response.status().as_u16();
        let final_url = response.url().to_string();

        if REDIRECT_STATUSES.contains(&status) {
            if let Some(loc_hdr) = response.headers().get(reqwest::header::LOCATION) {
                let loc = loc_hdr
                    .to_str()
                    .map_err(|_| FetchError::network("invalid redirect Location header"))?;
                let next = parsed
                    .join(loc)
                    .map_err(|_| FetchError::scheme("not a valid redirect URL"))?;
                current = next.to_string();
                continue;
            }
        }

        let encoding = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !encoding.is_empty() && encoding != "identity" {
            return Err(FetchError::network(format!(
                "the site sent a compressed body ({encoding})"
            )));
        }

        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();

        let (data, truncated) = read_bounded(response, options.max_bytes).await?;
        return Ok(Fetched {
            url: final_url,
            status,
            content_type,
            data,
            truncated,
        });
    }

    Err(FetchError::redirects(format!(
        "more than {} redirects",
        options.max_redirects
    )))
}

async fn read_bounded(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), FetchError> {
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|err| {
            if err.is_timeout() {
                FetchError::timeout("the site did not answer in time")
            } else {
                FetchError::network(format!("failed reading response body ({err})"))
            }
        })?;
        let room = max_bytes.saturating_sub(out.len());
        if chunk.len() > room {
            out.extend_from_slice(&chunk[..room]);
            return Ok((out, true));
        }
        out.extend_from_slice(&chunk);
    }
    Ok((out, false))
}
