//! Which addresses an outbound call may reach.

use std::net::IpAddr;

/// Whether `ip` is a public internet address. Loopback, private, link-local (cloud metadata), carrier NAT, multicast,
/// documentation and IPv4-mapped addresses are not.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && (b == 168 || b == 0 || b == 2))
                || (a == 100 && (64..=127).contains(&b))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            // Only global unicast (2000::/3) qualifies.
            let global = (0x2000..=0x3fff).contains(&segments[0]);
            let reserved =
                segments[0] == 0x2001 && matches!(segments[1], 0x0db8 | 0x0000 | 0x0010 | 0x0020);
            global && !reserved
        }
    }
}
