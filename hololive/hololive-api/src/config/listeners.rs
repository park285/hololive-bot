use std::net::IpAddr;

use hololive_shared::failure::Failure;

use super::RuntimeConfig;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Network {
    Tcp,
    Udp,
}

impl Network {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

struct Endpoint<'a> {
    name: &'a str,
    network: Network,
    host: String,
    port: u16,
}

pub fn validate_listener_ports(runtime: &RuntimeConfig) -> Result<(), Failure> {
    let bot_port = usize::try_from(runtime.bot.server.port).unwrap_or(0);
    let admin_port = usize::try_from(runtime.admin.server.port).unwrap_or(0);
    let candidates = [
        (
            "bot-h3",
            Network::Udp,
            &runtime.bot.server.h3_addr,
            Some(bot_port),
        ),
        (
            "admin-h3",
            Network::Udp,
            &runtime.admin.server.h3_addr,
            Some(admin_port),
        ),
        (
            "short-link",
            Network::Tcp,
            &runtime.bot.server.short_link_addr,
            None,
        ),
        (
            "metrics",
            Network::Tcp,
            &runtime.bot.server.metrics_addr,
            None,
        ),
        ("pprof", Network::Tcp, &runtime.bot.server.pprof_addr, None),
    ];
    let mut active = Vec::with_capacity(candidates.len());
    for (name, network, addr, expected) in candidates {
        if addr.trim().is_empty() {
            continue;
        }
        let current = parse_endpoint(name, network, addr, expected)?;
        for prev in &active {
            check_overlap(prev, &current)?;
        }
        active.push(current);
    }
    Ok(())
}

fn parse_endpoint<'a>(
    name: &'a str,
    network: Network,
    addr: &str,
    expected_port: Option<usize>,
) -> Result<Endpoint<'a>, Failure> {
    let (host, port) = split_host_port(addr.trim())
        .map_err(|reason| Failure::new(format!("{name} listener: invalid address: {reason}")))?;
    if let Some(expected) = expected_port {
        if !(1..=65535).contains(&expected) {
            return Err(Failure::new(format!(
                "{name} listener: configured port must be between 1 and 65535"
            )));
        }
        if usize::from(port) != expected {
            return Err(Failure::new(format!(
                "{name} listener: address port {port} must match configured port {expected}"
            )));
        }
    }
    Ok(Endpoint {
        name,
        network,
        host: normalize_host(host),
        port,
    })
}

fn split_host_port(addr: &str) -> Result<(&str, u16), &'static str> {
    let (host, port_raw) = if let Some(rest) = addr.strip_prefix('[') {
        rest.split_once("]:")
            .ok_or("missing closing bracket or port")?
    } else {
        let (h, p) = addr.rsplit_once(':').ok_or("missing port separator")?;
        if h.contains(':') {
            return Err("IPv6 host must be bracketed");
        }
        (h, p)
    };
    let port: u16 = port_raw.parse().map_err(|_| "invalid port number")?;
    if port == 0 {
        return Err("port must be between 1 and 65535");
    }
    Ok((host, port))
}

fn normalize_host(host: &str) -> String {
    let trimmed = host.trim().to_ascii_lowercase();
    trimmed.strip_suffix('.').unwrap_or(&trimmed).to_owned()
}

fn check_overlap(left: &Endpoint<'_>, right: &Endpoint<'_>) -> Result<(), Failure> {
    if left.network != right.network || left.port != right.port {
        return Ok(());
    }
    if endpoints_overlap(&left.host, &right.host) {
        let host = if is_wildcard(&left.host) {
            &right.host
        } else {
            &left.host
        };
        return Err(Failure::new(format!(
            "listener endpoint {}/{}:{} is shared by {} and {}",
            left.network.as_str(),
            host,
            left.port,
            left.name,
            right.name
        )));
    }
    Ok(())
}

fn endpoints_overlap(left: &str, right: &str) -> bool {
    if is_wildcard(left) || is_wildcard(right) || left == right {
        return true;
    }
    match (left.parse::<IpAddr>().ok(), right.parse::<IpAddr>().ok()) {
        (Some(a), Some(b)) => a == b,
        (Some(ip), None) => right == "localhost" && ip.is_loopback(),
        (None, Some(ip)) => left == "localhost" && ip.is_loopback(),
        (None, None) => false,
    }
}

fn is_wildcard(host: &str) -> bool {
    host.is_empty() || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified())
}
