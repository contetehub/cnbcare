//! Client IP resolution for login rate-limiting.
//!
//! 1:1 Rust port of `pema/api/client_ip.py` (SEC-41):
//! - Without a trusted proxy, only the TCP peer address is trusted.
//! - With `behind_proxy = true`, `X-Forwarded-For` is honored ONLY when the socket peer
//!   itself belongs to `trusted_proxies` (`PEMA_TRUSTED_PROXIES`).
//! - The chain is walked from right to left, skipping trusted proxy hops, and the first
//!   non-proxy IP address is returned; any malformed entry aborts the walk and falls back
//!   to the socket peer address.

use std::net::{IpAddr, SocketAddr};

use axum::extract::ConnectInfo;
use axum::http::Extensions;
use ipnet::IpNet;
use thiserror::Error;

/// Error returned when `PEMA_TRUSTED_PROXIES` contains an invalid IP or CIDR entry.
#[derive(Debug, Clone, Error)]
#[error("invalid trusted proxy entry {entry:?}: {reason}")]
pub struct TrustedProxyError {
    pub entry: String,
    pub reason: String,
}

/// Parse comma-separated IP addresses and/or CIDRs (e.g. `"172.29.80.2, 10.0.0.0/8"`).
///
/// Bare IP addresses are promoted to `/32` (IPv4) or `/128` (IPv6), and CIDRs with host
/// bits set are truncated (`strict=False` semantics of Python's `ipaddress.ip_network`).
/// Any malformed entry fails loudly at startup.
pub fn parse_trusted_proxies(raw: &str) -> Result<Vec<IpNet>, TrustedProxyError> {
    let mut networks = Vec::new();
    for piece in raw.split(',') {
        let entry = piece.trim();
        if entry.is_empty() {
            continue;
        }
        if entry.contains('/') {
            let net = entry
                .parse::<IpNet>()
                .map(|n| n.trunc())
                .map_err(|err| TrustedProxyError {
                    entry: entry.to_string(),
                    reason: err.to_string(),
                })?;
            networks.push(net);
        } else {
            let addr = entry
                .parse::<IpAddr>()
                .map_err(|err| TrustedProxyError {
                    entry: entry.to_string(),
                    reason: err.to_string(),
                })?;
            networks.push(IpNet::from(addr));
        }
    }
    Ok(networks)
}

/// Return the rightmost non-empty entry from an `X-Forwarded-For` header, if any.
pub fn rightmost_forwarded_for(header: Option<&str>) -> Option<String> {
    entries(header).into_iter().last().map(ToOwned::to_owned)
}

/// Resolve the client IP address from the peer TCP address and `X-Forwarded-For` header.
pub fn resolve_client_ip(
    peer_ip: Option<IpAddr>,
    x_forwarded_for: Option<&str>,
    behind_proxy: bool,
    trusted_proxies: &[IpNet],
) -> String {
    if behind_proxy {
        if let Some(peer) = peer_ip {
            if is_trusted_addr(peer, trusted_proxies) {
                if let Some(forwarded) = client_from_chain(x_forwarded_for, trusted_proxies) {
                    return forwarded;
                }
            }
        }
    }
    peer_ip
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Extract the TCP peer `IpAddr` from Axum request extensions (`ConnectInfo<SocketAddr>`).
pub fn peer_ip_from_extensions(extensions: &Extensions) -> Option<IpAddr> {
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip())
}

fn entries(header: Option<&str>) -> Vec<&str> {
    header
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn client_from_chain(header: Option<&str>, trusted_proxies: &[IpNet]) -> Option<String> {
    for entry in entries(header).into_iter().rev() {
        let Ok(addr) = entry.parse::<IpAddr>() else {
            return None;
        };
        if !is_trusted_addr(addr, trusted_proxies) {
            return Some(entry.to_string());
        }
    }
    None
}

fn is_trusted_addr(addr: IpAddr, trusted_proxies: &[IpNet]) -> bool {
    trusted_proxies.iter().any(|net| net.contains(&addr))
}
