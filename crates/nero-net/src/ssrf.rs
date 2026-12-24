use nero_core::{NeroError, Result};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// SSRF, DNS-rebinding, and destination access policy enforced on every request and redirect hop.
///
/// When `block_private_ips` is `true`, every hostname is resolved once, ALL returned IPs are
/// checked against private/loopback/link-local/CGNAT/ULA/IPv4-mapped ranges, and the TCP socket
/// connects directly to the validated `SocketAddr` (pinning) while preserving `Host` and TLS SNI
/// — eliminating TOCTOU DNS rebinding.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityPolicy {
    pub block_private_ips: bool,
    pub allowed_hosts: Vec<String>,
    pub blocked_hosts: Vec<String>,
    pub max_redirects: usize,
    pub max_body_bytes: usize,
}

impl Default for SecurityPolicy {
    fn default() -> Self {
        Self {
            block_private_ips: false,
            allowed_hosts: Vec::new(),
            blocked_hosts: Vec::new(),
            max_redirects: 10,
            max_body_bytes: 16 * 1024 * 1024,
        }
    }
}

impl SecurityPolicy {
    /// Strict production policy for untrusted user URLs and multi-tenant bots.
    pub fn strict() -> Self {
        Self {
            block_private_ips: true,
            allowed_hosts: Vec::new(),
            blocked_hosts: Vec::new(),
            max_redirects: 8,
            max_body_bytes: 16 * 1024 * 1024,
        }
    }

    pub fn host_matches_list(host: &str, list: &[String]) -> bool {
        let h = host.trim_end_matches('.').to_ascii_lowercase();
        list.iter().any(|entry| {
            let e = entry.trim().trim_end_matches('.').to_ascii_lowercase();
            !e.is_empty() && (h == e || h.ends_with(&format!(".{e}")))
        })
    }
}

/// Returns `true` only if `ip` is a globally routable unicast address (blocks loopback,
/// RFC 1918 private, link-local/metadata `169.254.0.0/16`, CGNAT `100.64.0.0/10`, multicast,
/// unspecified, documentation, reserved, IPv6 ULA/link-local, and IPv4-mapped IPv6 variants).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ipv4(mapped);
            }
            is_public_ipv6(v6)
        }
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // 0.0.0.0/8 (this network / unspecified)
    if o[0] == 0 {
        return false;
    }
    // 10.0.0.0/8 (RFC 1918)
    if o[0] == 10 {
        return false;
    }
    // 100.64.0.0/10 (RFC 6598 CGNAT)
    if o[0] == 100 && (64..=127).contains(&o[1]) {
        return false;
    }
    // 127.0.0.0/8 (loopback)
    if o[0] == 127 {
        return false;
    }
    // 169.254.0.0/16 (link-local + cloud metadata 169.254.169.254)
    if o[0] == 169 && o[1] == 254 {
        return false;
    }
    // 172.16.0.0/12 (RFC 1918)
    if o[0] == 172 && (16..=31).contains(&o[1]) {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol), 192.0.2.0/24 (TEST-NET-1)
    if o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2) {
        return false;
    }
    // 192.168.0.0/16 (RFC 1918)
    if o[0] == 192 && o[1] == 168 {
        return false;
    }
    // 198.18.0.0/15 (benchmarking), 198.51.100.0/24 (TEST-NET-2)
    if o[0] == 198 && (o[1] == 18 || o[1] == 19 || (o[1] == 51 && o[2] == 100)) {
        return false;
    }
    // 203.0.113.0/24 (TEST-NET-3)
    if o[0] == 203 && o[1] == 0 && o[2] == 113 {
        return false;
    }
    // 224.0.0.0/4 (multicast) and 240.0.0.0/4 (reserved/broadcast)
    if o[0] >= 224 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let seg = ip.segments();
    // fc00::/7 (Unique Local Address)
    if (seg[0] & 0xFE00) == 0xFC00 {
        return false;
    }
    // fe80::/10 (Link-local)
    if (seg[0] & 0xFFC0) == 0xFE80 {
        return false;
    }
    // 2001:db8::/32 (Documentation)
    if seg[0] == 0x2001 && seg[1] == 0x0DB8 {
        return false;
    }
    // 100::/64 (Discard-only)
    if seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 {
        return false;
    }
    // ::/96 deprecated IPv4-compatible addresses
    if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
        return false;
    }
    // 64:ff9b::/96 (NAT64 well-known prefix — could embed private IPv4!)
    if seg[0] == 0x0064 && seg[1] == 0xFF9B {
        let embedded = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            (seg[6] & 0xFF) as u8,
            (seg[7] >> 8) as u8,
            (seg[7] & 0xFF) as u8,
        );
        return is_public_ipv4(embedded);
    }
    true
}

/// Resolves `host:port` once and validates every returned address against `policy`.
/// Returns pinned `SocketAddr`s so callers never perform a second DNS lookup.
pub async fn resolve_and_validate(
    host: &str,
    port: u16,
    policy: &SecurityPolicy,
) -> Result<Vec<SocketAddr>> {
    let bare = host.trim_matches(['[', ']']);
    if SecurityPolicy::host_matches_list(bare, &policy.blocked_hosts) {
        return Err(NeroError::Blocked(format!("host is blocked: {bare}")));
    }

    let explicitly_allowed = SecurityPolicy::host_matches_list(bare, &policy.allowed_hosts);

    let addrs: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((bare, port))
            .await
            .map_err(|e| NeroError::Network(format!("dns resolve {bare}:{port}: {e}")))?
            .collect()
    };

    if addrs.is_empty() {
        return Err(NeroError::Network(format!("dns returned no addresses for {bare}")));
    }

    if policy.block_private_ips && !explicitly_allowed {
        for sa in &addrs {
            if !is_public_ip(sa.ip()) {
                return Err(NeroError::Blocked(format!(
                    "destination {} resolved to non-public IP {}",
                    bare,
                    sa.ip()
                )));
            }
        }
    }

    Ok(addrs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_all_private_and_mapped_ips() {
        let blocked = [
            "127.0.0.1",
            "127.1.2.3",
            "10.0.0.5",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::127.0.0.1",
        ];
        for s in blocked {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!is_public_ip(ip), "expected {s} to be blocked");
        }

        let public = [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "172.15.255.255",
            "172.32.0.1",
            "2606:2800:220:1:248:1893:25c8:1946",
            "::ffff:8.8.8.8",
        ];
        for s in public {
            let ip: IpAddr = s.parse().unwrap();
            assert!(is_public_ip(ip), "expected {s} to be public");
        }
    }

    #[tokio::test]
    async fn resolve_rejects_localhost_under_strict_policy() {
        let strict = SecurityPolicy::strict();
        assert!(resolve_and_validate("127.0.0.1", 80, &strict).await.is_err());
        assert!(resolve_and_validate("::1", 80, &strict).await.is_err());
        assert!(resolve_and_validate("169.254.169.254", 80, &strict).await.is_err());

        let mut allow_local = SecurityPolicy::strict();
        allow_local.allowed_hosts.push("127.0.0.1".into());
        assert!(resolve_and_validate("127.0.0.1", 80, &allow_local).await.is_ok());
    }
}
