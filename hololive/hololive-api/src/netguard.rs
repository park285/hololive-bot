use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Action, Attempt};
use reqwest::{Method, RequestBuilder, Url};

#[cfg(test)]
mod tests;

const DEFAULT_SCHEMES: [&str; 2] = ["http", "https"];
const DEFAULT_MAX_REDIRECTS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefix {
    addr: IpAddr,
    len: u8,
}

impl Prefix {
    pub const fn v4(addr: Ipv4Addr, len: u8) -> Self {
        Self {
            addr: IpAddr::V4(addr),
            len,
        }
    }

    pub const fn v6(addr: Ipv6Addr, len: u8) -> Self {
        Self {
            addr: IpAddr::V6(addr),
            len,
        }
    }

    pub fn contains(self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                masked(u128::from(net.to_bits()) << 96, self.len)
                    == masked(u128::from(ip.to_bits()) << 96, self.len)
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                masked(net.to_bits(), self.len) == masked(ip.to_bits(), self.len)
            }
            _ => false,
        }
    }
}

fn masked(bits: u128, len: u8) -> u128 {
    u128::MAX
        .checked_shl(128 - u32::from(len.min(128)))
        .map_or(0, |mask| bits & mask)
}

const fn v6(segments: [u16; 4], len: u8) -> Prefix {
    let [a, b, c, d] = segments;
    Prefix::v6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0), len)
}

const BLOCKED: [Prefix; 34] = [
    Prefix::v4(Ipv4Addr::UNSPECIFIED, 8),
    Prefix::v4(Ipv4Addr::new(10, 0, 0, 0), 8),
    Prefix::v4(Ipv4Addr::new(100, 64, 0, 0), 10),
    Prefix::v4(Ipv4Addr::new(127, 0, 0, 0), 8),
    Prefix::v4(Ipv4Addr::new(169, 254, 0, 0), 16),
    Prefix::v4(Ipv4Addr::new(172, 16, 0, 0), 12),
    Prefix::v4(Ipv4Addr::new(192, 0, 0, 0), 24),
    Prefix::v4(Ipv4Addr::new(192, 0, 2, 0), 24),
    Prefix::v4(Ipv4Addr::new(192, 31, 196, 0), 24),
    Prefix::v4(Ipv4Addr::new(192, 52, 193, 0), 24),
    Prefix::v4(Ipv4Addr::new(192, 88, 99, 0), 24),
    Prefix::v4(Ipv4Addr::new(192, 168, 0, 0), 16),
    Prefix::v4(Ipv4Addr::new(192, 175, 48, 0), 24),
    Prefix::v4(Ipv4Addr::new(198, 18, 0, 0), 15),
    Prefix::v4(Ipv4Addr::new(198, 51, 100, 0), 24),
    Prefix::v4(Ipv4Addr::new(203, 0, 113, 0), 24),
    Prefix::v4(Ipv4Addr::new(224, 0, 0, 0), 4),
    Prefix::v4(Ipv4Addr::new(240, 0, 0, 0), 4),
    v6([0, 0, 0, 0], 96),
    Prefix::v6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0), 96),
    v6([0x64, 0xff9b, 0, 0], 96),
    v6([0x64, 0xff9b, 1, 0], 48),
    v6([0x100, 0, 0, 0], 64),
    v6([0x100, 0, 0, 1], 64),
    v6([0x2001, 0, 0, 0], 23),
    v6([0x2001, 0xdb8, 0, 0], 32),
    v6([0x2002, 0, 0, 0], 16),
    v6([0x2620, 0x4f, 0x8000, 0], 48),
    v6([0x3fff, 0, 0, 0], 20),
    v6([0x5f00, 0, 0, 0], 16),
    v6([0xfc00, 0, 0, 0], 7),
    v6([0xfe80, 0, 0, 0], 10),
    v6([0xfec0, 0, 0, 0], 10),
    v6([0xff00, 0, 0, 0], 8),
];

const fn unmapped(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => ip,
        },
        IpAddr::V4(_) => ip,
    }
}

const fn global_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !(v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_multicast()
                || v4.is_link_local())
        }
        IpAddr::V6(v6) => {
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unicast_link_local())
        }
    }
}

pub fn is_blocked(ip: IpAddr) -> bool {
    let ip = unmapped(ip);
    BLOCKED.iter().any(|prefix| prefix.contains(ip)) || !global_unicast(ip)
}

#[derive(Clone, Debug, Default)]
pub enum Resolver {
    #[default]
    System,
    Static(HashMap<String, Vec<IpAddr>>),
}

#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub hosts: Vec<String>,
    pub schemes: Vec<String>,
    pub ports: Vec<u16>,
    pub allowed_prefixes: Vec<Prefix>,
    pub resolver: Resolver,
    pub lookup_timeout: Option<Duration>,
}

fn normalize_host(host: &str) -> String {
    let host = host.trim().to_lowercase();
    let host = host.trim_end_matches('.');
    if host.is_ascii() {
        return host.to_owned();
    }
    Url::parse(&format!("http://{host}/"))
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| host.to_owned())
}

fn literal(host: &str) -> Option<IpAddr> {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

#[derive(Debug)]
pub enum Error {
    InvalidUrl(String),
    Scheme(String),
    MissingHost,
    Userinfo,
    Host(String),
    Port(Option<u16>),
    Blocked {
        host: String,
        ip: IpAddr,
    },
    Lookup {
        host: String,
        source: std::io::Error,
    },
    LookupTimeout(String),
    NoAddresses(String),
    TooManyRedirects,
    Tls(hololive_shared::holodex::Error),
    Build(reqwest::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(detail) => write!(f, "netguard: parse URL: {detail}"),
            Self::Scheme(scheme) => write!(f, "netguard: unsupported URL scheme: {scheme}"),
            Self::MissingHost => f.write_str("netguard: URL missing host"),
            Self::Userinfo => f.write_str("netguard: URL must not carry userinfo"),
            Self::Host(host) => write!(f, "netguard: host not allowed: {host}"),
            Self::Port(port) => write!(f, "netguard: port {port:?} is not allowed"),
            Self::Blocked { host, ip } => {
                write!(
                    f,
                    "netguard: target resolves to a blocked IP address: {host} -> {ip}"
                )
            }
            Self::Lookup { host, .. } => write!(f, "netguard: resolve host {host:?}"),
            Self::LookupTimeout(host) => write!(f, "netguard: resolve host {host:?}: timed out"),
            Self::NoAddresses(host) => write!(f, "netguard: resolve host {host:?}: no addresses"),
            Self::TooManyRedirects => f.write_str("netguard: too many redirects"),
            Self::Tls(_) => f.write_str("netguard: load platform tls"),
            Self::Build(_) => f.write_str("netguard: build http client"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Lookup { source, .. } => Some(source),
            Self::Tls(source) => Some(source),
            Self::Build(source) => Some(source),
            _ => None,
        }
    }
}

impl Policy {
    #[cfg(test)]
    pub fn loopback() -> Self {
        Self {
            schemes: vec!["http".to_owned()],
            allowed_prefixes: vec![Prefix::v4(Ipv4Addr::LOCALHOST, 32)],
            ..Self::default()
        }
    }

    pub fn allows_ip(&self, ip: IpAddr) -> bool {
        let ip = unmapped(ip);
        !is_blocked(ip)
            || self
                .allowed_prefixes
                .iter()
                .any(|prefix| prefix.contains(ip))
    }

    fn allows_addr(&self, addr: SocketAddr) -> bool {
        match addr {
            SocketAddr::V6(v6) if v6.scope_id() != 0 => false,
            _ => self.allows_ip(addr.ip()),
        }
    }

    fn check_scheme(&self, scheme: &str) -> Result<(), Error> {
        let allowed = if self.schemes.is_empty() {
            DEFAULT_SCHEMES
                .iter()
                .any(|known| known.eq_ignore_ascii_case(scheme))
        } else {
            self.schemes
                .iter()
                .any(|known| known.trim().eq_ignore_ascii_case(scheme))
        };
        allowed
            .then_some(())
            .ok_or_else(|| Error::Scheme(scheme.to_owned()))
    }

    fn check_host(&self, host: &str) -> Result<(), Error> {
        let host = normalize_host(host);
        if self.hosts.is_empty() || self.hosts.iter().any(|known| normalize_host(known) == host) {
            Ok(())
        } else {
            Err(Error::Host(host))
        }
    }

    fn check_port(&self, port: Option<u16>) -> Result<(), Error> {
        if self.ports.is_empty() || port.is_some_and(|port| self.ports.contains(&port)) {
            Ok(())
        } else {
            Err(Error::Port(port))
        }
    }

    pub fn check(&self, url: &Url) -> Result<(), Error> {
        self.check_scheme(url.scheme())?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::Userinfo);
        }
        let host = url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or(Error::MissingHost)?;
        self.check_host(host)?;
        self.check_port(url.port_or_known_default())?;
        match literal(host) {
            Some(ip) if !self.allows_ip(ip) => Err(Error::Blocked {
                host: host.to_owned(),
                ip,
            }),
            _ => Ok(()),
        }
    }

    pub fn check_str(&self, raw: &str) -> Result<Url, Error> {
        let url = Url::parse(raw.trim()).map_err(|error| Error::InvalidUrl(error.to_string()))?;
        self.check(&url)?;
        Ok(url)
    }

    pub async fn validate(&self, url: &Url) -> Result<Vec<IpAddr>, Error> {
        self.check(url)?;
        let host = url.host_str().unwrap_or_default();
        match literal(host) {
            Some(ip) => Ok(vec![ip]),
            None => Ok(self
                .resolve(&normalize_host(host))
                .await?
                .iter()
                .map(SocketAddr::ip)
                .collect()),
        }
    }

    async fn lookup(&self, host: &str) -> Result<Vec<SocketAddr>, Error> {
        if let Resolver::Static(answers) = &self.resolver {
            let ips = answers.get(host).cloned().unwrap_or_default();
            return Ok(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect());
        }
        let owned = host.to_owned();
        let lookup = tokio::task::spawn_blocking(move || {
            (owned.as_str(), 0)
                .to_socket_addrs()
                .map(Iterator::collect::<Vec<_>>)
        });
        let joined = match self.lookup_timeout {
            Some(limit) => tokio::time::timeout(limit, lookup)
                .await
                .map_err(|_| Error::LookupTimeout(host.to_owned()))?,
            None => lookup.await,
        };
        joined
            .map_err(std::io::Error::other)
            .and_then(|resolved| resolved)
            .map_err(|source| Error::Lookup {
                host: host.to_owned(),
                source,
            })
    }

    async fn resolve(&self, host: &str) -> Result<Vec<SocketAddr>, Error> {
        self.check_host(host)?;
        let resolved = self.lookup(host).await?;
        if resolved.is_empty() {
            return Err(Error::NoAddresses(host.to_owned()));
        }
        if let Some(addr) = resolved.iter().find(|addr| !self.allows_addr(**addr)) {
            return Err(Error::Blocked {
                host: host.to_owned(),
                ip: addr.ip(),
            });
        }
        Ok(resolved)
    }
}

struct Guarded(Arc<Policy>);

impl Resolve for Guarded {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = Arc::clone(&self.0);
        let host = normalize_host(name.as_str());
        Box::pin(async move {
            let resolved = policy.resolve(&host).await?;
            Ok(Box::new(resolved.into_iter()) as Addrs)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirects {
    Stop,
    Follow(usize),
}

#[derive(Clone, Debug)]
pub struct Options {
    pub policy: Policy,
    pub redirects: Redirects,
    pub timeout: Duration,
    pub connect_timeout: Duration,
}

fn redirect(policy: &Policy, redirects: Redirects, attempt: Attempt<'_>) -> Action {
    let Redirects::Follow(limit) = redirects else {
        return attempt.stop();
    };
    let limit = if limit == 0 {
        DEFAULT_MAX_REDIRECTS
    } else {
        limit
    };
    if attempt.previous().len() > limit {
        return attempt.error(Error::TooManyRedirects);
    }
    match policy.check(attempt.url()) {
        Ok(()) => attempt.follow(),
        Err(error) => attempt.error(error),
    }
}

#[derive(Clone, Debug)]
pub struct Client {
    http: reqwest::Client,
    policy: Arc<Policy>,
}

impl Client {
    pub fn new(options: Options) -> Result<Self, Error> {
        let tls = hololive_shared::holodex::platform_tls().map_err(Error::Tls)?;
        let policy = Arc::new(options.policy);
        let https_only = policy.check_scheme("http").is_err();
        let redirect_policy = Arc::clone(&policy);
        let redirects = options.redirects;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .no_proxy()
            .https_only(https_only)
            .connect_timeout(options.connect_timeout)
            .timeout(options.timeout)
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                redirect(&redirect_policy, redirects, attempt)
            }))
            .dns_resolver(Arc::new(Guarded(Arc::clone(&policy))))
            .retry(reqwest::retry::never())
            .build()
            .map_err(Error::Build)?;
        Ok(Self { http, policy })
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn request(&self, method: Method, raw: &str) -> Result<RequestBuilder, Error> {
        let url = self.policy.check_str(raw)?;
        Ok(self.http.request(method, url))
    }

    pub fn get(&self, raw: &str) -> Result<RequestBuilder, Error> {
        self.request(Method::GET, raw)
    }
}
