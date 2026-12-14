/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
};
use tokio::net::TcpListener;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerAddressKind {
    Lan,
    Vpn,
    Public,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedHostAddress {
    pub host: String,
    pub kind: ServerAddressKind,
}

/// Bind a companion IPv6-only (`IPV6_V6ONLY = true`) listener on `[::]:port` alongside an
/// IPv4 wildcard listener on `0.0.0.0:port`. Returns `None` if IPv6 is unavailable on this host
/// so IPv4-only environments never fail to start.
pub fn bind_ipv6_companion(port: u16) -> Option<TcpListener> {
    let socket = match Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)) {
        Ok(socket) => socket,
        Err(error) => {
            tracing::debug!(%error, port, "skipping IPv6 companion listener (IPv6 unavailable)");
            return None;
        }
    };
    if let Err(error) = socket.set_only_v6(true) {
        tracing::debug!(%error, port, "skipping IPv6 companion listener (IPV6_V6ONLY failed)");
        return None;
    }
    #[cfg(unix)]
    let _ = socket.set_reuse_address(true);
    let addr = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
    if let Err(error) = socket.bind(&addr.into()) {
        tracing::debug!(%error, port, "skipping IPv6 companion listener (bind failed)");
        return None;
    }
    if let Err(error) = socket.listen(128) {
        tracing::debug!(%error, port, "skipping IPv6 companion listener (listen failed)");
        return None;
    }
    if let Err(error) = socket.set_nonblocking(true) {
        tracing::debug!(%error, port, "skipping IPv6 companion listener (nonblocking failed)");
        return None;
    }
    let std_listener: std::net::TcpListener = socket.into();
    match TcpListener::from_std(std_listener) {
        Ok(listener) => Some(listener),
        Err(error) => {
            tracing::debug!(%error, port, "skipping IPv6 companion listener (tokio wrap failed)");
            None
        }
    }
}

/// Validate a configured advertise/extra hostname or IP literal (without scheme or port).
pub fn validate_advertised_host(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Host address must not be empty".into());
    }
    if trimmed.contains("://")
        || trimmed.contains('/')
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(
            "Host address must be a bare hostname or IP without scheme, path, or port".into(),
        );
    }
    let unbracketed = trimmed.trim_matches(['[', ']']);
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if ip.is_unspecified() {
            return Err(
                "Host address cannot be an unspecified wildcard IP (0.0.0.0 or ::); enter a reachable LAN/VPN IP or hostname, or leave blank for automatic detection"
                    .into(),
            );
        }
        return Ok(ip.to_string());
    }
    if trimmed.contains(':') {
        return Err(
            "Host address must not include a port number; ports are configured separately".into(),
        );
    }
    if rustls::pki_types::DnsName::try_from(trimmed).is_err() {
        return Err(format!("Invalid hostname or IP address: {trimmed}"));
    }
    Ok(trimmed.to_owned())
}

fn is_vpn_interface(iface_name: Option<&str>) -> bool {
    let Some(name) = iface_name else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.starts_with("tailscale")
        || lower.starts_with("ts")
        || lower.starts_with("wg")
        || lower.starts_with("zt")
        || lower.starts_with("utun")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.contains("wireguard")
        || lower.contains("zerotier")
}

/// Returns true if an IPv4 address belongs to the RFC 6598 CGNAT range (100.64.0.0/10),
/// commonly assigned to Tailscale, Headscale, and overlay VPN interfaces.
pub fn is_cgnat_vpn_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

/// Returns true if an IPv6 address belongs to Tailscale's ULA prefix (fd7a:115c:a1e0::/48).
pub fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let [s0, s1, s2, ..] = ip.segments();
    s0 == 0xfd7a && s1 == 0x115c && s2 == 0xa1e0
}

pub fn classify_ipv4(ip: Ipv4Addr, iface_name: Option<&str>) -> ServerAddressKind {
    if is_cgnat_vpn_ipv4(ip) || is_vpn_interface(iface_name) {
        return ServerAddressKind::Vpn;
    }
    if ip.is_private() {
        ServerAddressKind::Lan
    } else {
        ServerAddressKind::Public
    }
}

pub fn classify_ipv6(ip: Ipv6Addr, iface_name: Option<&str>) -> ServerAddressKind {
    if is_tailscale_ipv6(ip) || is_vpn_interface(iface_name) {
        return ServerAddressKind::Vpn;
    }
    let seg0 = ip.segments()[0];
    if (seg0 & 0xfe00) == 0xfc00 {
        ServerAddressKind::Lan
    } else {
        ServerAddressKind::Public
    }
}

pub fn classify_ip(ip: IpAddr, iface_name: Option<&str>) -> ServerAddressKind {
    match ip {
        IpAddr::V4(v4) => classify_ipv4(v4, iface_name),
        IpAddr::V6(v6) => classify_ipv6(v6, iface_name),
    }
}

/// Best-effort default-route IPv4 lookup (UDP route table query; sends zero packets).
pub fn default_route_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(1, 1, 1, 1), 80)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if is_usable_ipv4(ip) => Some(ip),
        _ => None,
    }
}

fn is_usable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
}

fn is_usable_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let [s0, s1, ..] = ip.segments();
    // Exclude link-local (fe80::/10) and RFC 3849 documentation (2001:db8::/32).
    if (s0 & 0xffc0) == 0xfe80 || (s0 == 0x2001 && s1 == 0x0db8) {
        return false;
    }
    // Keep Global Unicast (2000::/3) and Unique Local Addresses (fc00::/7, including Tailscale).
    (s0 & 0xe000) == 0x2000 || (s0 & 0xfe00) == 0xfc00
}

/// Enumerate all active non-loopback, non-link-local IPv4 and IPv6 addresses on this machine,
/// ordered with default-route LAN IPv4 first, followed by other IPv4s (LAN/VPN/Public) and
/// usable IPv6 addresses (LAN/VPN/Public).
pub fn detect_reachable_addresses() -> Vec<DetectedHostAddress> {
    let default_ip = default_route_ipv4();
    let mut seen: HashSet<IpAddr> = HashSet::new();
    let mut found: Vec<(IpAddr, ServerAddressKind)> = Vec::new();

    for iface in netdev::get_interfaces() {
        if !iface.is_up() || iface.is_loopback() {
            continue;
        }
        let name = iface.name.as_str();
        for net in iface.ipv4 {
            let ip = net.addr();
            let addr = IpAddr::V4(ip);
            if !is_usable_ipv4(ip) || !seen.insert(addr) {
                continue;
            }
            found.push((addr, classify_ipv4(ip, Some(name))));
        }
        for net in iface.ipv6 {
            let ip = net.addr();
            let addr = IpAddr::V6(ip);
            if !is_usable_ipv6(ip) || !seen.insert(addr) {
                continue;
            }
            found.push((addr, classify_ipv6(ip, Some(name))));
        }
    }

    if let Some(ip) = default_ip {
        let addr = IpAddr::V4(ip);
        if seen.insert(addr) {
            found.push((addr, classify_ipv4(ip, None)));
        }
    }

    found.sort_by_key(|(ip, kind)| {
        let priority = match ip {
            IpAddr::V4(v4) => {
                let is_default = default_ip == Some(*v4);
                match kind {
                    ServerAddressKind::Lan if is_default => 0,
                    ServerAddressKind::Lan => 1,
                    ServerAddressKind::Vpn => 2,
                    ServerAddressKind::Public => 3,
                    ServerAddressKind::Custom => 4,
                }
            }
            IpAddr::V6(_) => match kind {
                ServerAddressKind::Lan => 5,
                ServerAddressKind::Vpn => 6,
                ServerAddressKind::Public => 7,
                ServerAddressKind::Custom => 8,
            },
        };
        (priority, *ip)
    });

    found
        .into_iter()
        .map(|(ip, kind)| DetectedHostAddress {
            host: ip.to_string(),
            kind,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_advertised_host_rejects_unspecified_and_urls() {
        assert!(validate_advertised_host("0.0.0.0").is_err());
        assert!(validate_advertised_host("::").is_err());
        assert!(validate_advertised_host("[::]").is_err());
        assert!(validate_advertised_host("http://192.168.1.2").is_err());
        assert!(validate_advertised_host("192.168.1.2:3341").is_err());
        assert!(validate_advertised_host("   ").is_err());
        assert_eq!(
            validate_advertised_host("100.72.168.38").unwrap(),
            "100.72.168.38"
        );
        assert_eq!(
            validate_advertised_host("[fd7a:115c:a1e0::1]").unwrap(),
            "fd7a:115c:a1e0::1"
        );
        assert_eq!(
            validate_advertised_host("maka.example.com").unwrap(),
            "maka.example.com"
        );
    }

    #[test]
    fn classify_distinguishes_lan_vpn_and_public() {
        assert_eq!(
            classify_ipv4(Ipv4Addr::new(192, 168, 124, 8), Some("en0")),
            ServerAddressKind::Lan
        );
        assert_eq!(
            classify_ipv4(Ipv4Addr::new(100, 72, 168, 38), Some("utun8")),
            ServerAddressKind::Vpn
        );
        assert_eq!(
            classify_ipv4(Ipv4Addr::new(100, 100, 1, 2), None),
            ServerAddressKind::Vpn
        );
        assert_eq!(
            classify_ipv4(Ipv4Addr::new(10, 0, 0, 5), Some("wg0")),
            ServerAddressKind::Vpn
        );
        assert_eq!(
            classify_ipv4(Ipv4Addr::new(1, 2, 3, 4), Some("eth0")),
            ServerAddressKind::Public
        );
        assert_eq!(
            classify_ipv6("fd7a:115c:a1e0::42".parse().unwrap(), None),
            ServerAddressKind::Vpn
        );
        assert_eq!(
            classify_ipv6("fd00::1".parse().unwrap(), Some("en0")),
            ServerAddressKind::Lan
        );
        assert_eq!(
            classify_ipv6("240e:1234::1".parse().unwrap(), Some("en0")),
            ServerAddressKind::Public
        );
        assert!(!is_usable_ipv6("fe80::1".parse().unwrap()));
        assert!(is_usable_ipv6("240e:1234::1".parse().unwrap()));
        assert!(is_usable_ipv6("fd7a:115c:a1e0::42".parse().unwrap()));
    }
}
