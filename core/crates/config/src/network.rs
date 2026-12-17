//! `[network]`: the name-server settings (network_dns_config.go:12-19, :47) and
//! the outbound proxy every model call and account call shares
//! (config.go:694-773, netclient.go). The proxy decision is a pure function
//! here; opening the tunnel belongs to the transport that carries the request.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::Config;
use crate::mutator::MutatorError;
use crate::paths::expand_vars;

/// `[network]`: DNS resolvers, the DoH endpoint, and the proxy settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct NetworkSection {
    /// Resolvers to use instead of the system's, most useful first; each is a
    /// `host` or `host:port`.
    pub dns: Vec<String>,
    /// DNS-over-HTTPS endpoint, e.g. "https://1.1.1.1/dns-query"; when set it
    /// takes precedence over `dns`.
    pub doh: String,
    /// Raw mode text; empty and unknown spellings read as auto.
    pub proxy_mode: String,
    /// Custom override such as `socks5://127.0.0.1:7890`; `${VAR}` expands.
    pub proxy_url: String,
    /// NO_PROXY list a custom proxy honors; auto/env read the process values.
    pub no_proxy: String,
    /// The structured custom-proxy editor shape.
    pub proxy: NetworkProxySection,
}

/// `[network.proxy]`: the structured custom proxy; `proxy_url` wins when set.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct NetworkProxySection {
    #[serde(rename = "type")]
    pub kind: String,
    pub server: String,
    pub port: i64,
    pub username: String,
    pub password: String,
}

/// The four proxy modes (netclient.go:21-26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyMode {
    Auto,
    Env,
    Custom,
    Off,
}

impl ProxyMode {
    /// `NormalizeMode`: empty and unknown spellings are auto, so an older
    /// config keeps working.
    pub fn normalize(raw: &str) -> ProxyMode {
        match raw.trim().to_ascii_lowercase().as_str() {
            "env" => ProxyMode::Env,
            "custom" => ProxyMode::Custom,
            "off" => ProxyMode::Off,
            _ => ProxyMode::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProxyMode::Auto => "auto",
            ProxyMode::Env => "env",
            ProxyMode::Custom => "custom",
            ProxyMode::Off => "off",
        }
    }
}

/// The schemes a proxy URL may name (Go `validateProxyURL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyScheme {
    Http,
    Https,
    Socks5,
    Socks5h,
}

impl ProxyScheme {
    pub fn parse(raw: &str) -> Option<ProxyScheme> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "http" => Some(ProxyScheme::Http),
            "https" => Some(ProxyScheme::Https),
            "socks5" => Some(ProxyScheme::Socks5),
            "socks5h" => Some(ProxyScheme::Socks5h),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProxyScheme::Http => "http",
            ProxyScheme::Https => "https",
            ProxyScheme::Socks5 => "socks5",
            ProxyScheme::Socks5h => "socks5h",
        }
    }

    fn default_port(self) -> u16 {
        match self {
            ProxyScheme::Http => 80,
            ProxyScheme::Https => 443,
            ProxyScheme::Socks5 | ProxyScheme::Socks5h => 1080,
        }
    }
}

/// One validated proxy address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyUrl {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl ProxyUrl {
    /// The URL the dialer receives; credentials included.
    pub fn to_url(&self) -> String {
        let mut out = format!("{}://", self.scheme.as_str());
        if !self.username.is_empty() {
            out.push_str(&self.username);
            if !self.password.is_empty() {
                out.push(':');
                out.push_str(&self.password);
            }
            out.push('@');
        }
        out.push_str(&bracketed_host(&self.host));
        out.push(':');
        out.push_str(&self.port.to_string());
        out
    }

    /// The same URL with the password dropped, for logs and diagnostics.
    pub fn redacted(&self) -> String {
        if self.username.is_empty() {
            return self.to_url();
        }
        let mut copy = self.clone();
        copy.password.clear();
        copy.to_url()
    }
}

/// A typed `[network]` rejection; messages are the reference's wording.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetworkConfigError {
    #[error("network proxy_url: parse {value:?}: {detail}")]
    Unparseable { value: String, detail: String },

    #[error("network proxy_url scheme {scheme:?}: must be http|https|socks5|socks5h")]
    UrlScheme { scheme: String },

    #[error("network proxy_url host is required")]
    UrlHostRequired,

    #[error("network proxy_url port {port:?} is not a port number")]
    UrlPort { port: String },

    #[error("network proxy type {kind:?}: must be http|https|socks5|socks5h")]
    ProxyType { kind: String },

    #[error("network proxy server is required when proxy_mode = custom")]
    ServerRequired,

    #[error("network proxy port must be 1..65535")]
    PortRange,

    #[error("invalid proxy address {value:?}: {detail}")]
    InvalidAddress { value: String, detail: String },
}

/// Where one request goes: straight out, through the proxy a variable names,
/// or through the configured one (netclient `ProxyFunc`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyRoute {
    Direct,
    Env(String),
    Custom(ProxyUrl),
}

/// The request side of a proxy decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyTarget<'a> {
    pub scheme: &'a str,
    pub host: &'a str,
    pub port: u16,
}

impl<'a> ProxyTarget<'a> {
    pub fn new(scheme: &'a str, host: &'a str, port: u16) -> ProxyTarget<'a> {
        ProxyTarget { scheme, host, port }
    }

    /// `https://api.example/v1` → (`https`, `api.example`, 443).
    pub fn from_url(url: &'a str) -> ProxyTarget<'a> {
        let scheme = url
            .split_once("://")
            .map(|(scheme, _)| scheme)
            .unwrap_or("");
        let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        let authority = match authority.rfind('@') {
            Some(at) => &authority[at + 1..],
            None => authority,
        };
        let (host, port) = split_authority(authority).unwrap_or((authority, ""));
        let port = port
            .parse::<u16>()
            .ok()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        ProxyTarget { scheme, host, port }
    }
}

/// The resolved proxy settings one transport receives (netclient `ProxySpec`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxySpec {
    pub mode: String,
    pub url: String,
    pub no_proxy: String,
    pub kind: String,
    pub server: String,
    pub port: i64,
    pub username: String,
    pub password: String,
    pub direct_hosts: Vec<String>,
}

impl ProxySpec {
    /// The per-request decision; `getenv` keeps the core free of process state.
    pub fn route(
        &self,
        target: ProxyTarget<'_>,
        getenv: &dyn Fn(&str) -> String,
    ) -> Result<ProxyRoute, NetworkConfigError> {
        match ProxyMode::normalize(&self.mode) {
            ProxyMode::Off => Ok(ProxyRoute::Direct),
            ProxyMode::Custom => {
                let url = self.custom_proxy_url()?;
                if self.bypasses(target) {
                    return Ok(ProxyRoute::Direct);
                }
                Ok(ProxyRoute::Custom(url))
            }
            ProxyMode::Env | ProxyMode::Auto => {
                if self.bypasses(target) {
                    return Ok(ProxyRoute::Direct);
                }
                let no_proxy = env_nonempty(getenv, &["NO_PROXY", "no_proxy"]);
                if let Some(list) = no_proxy
                    && NoProxyTable::parse(&list).matches(target.host, target.port)
                {
                    return Ok(ProxyRoute::Direct);
                }
                let names: [&str; 2] = if target.scheme.eq_ignore_ascii_case("https") {
                    ["HTTPS_PROXY", "https_proxy"]
                } else {
                    ["HTTP_PROXY", "http_proxy"]
                };
                for name in names {
                    if !getenv(name).trim().is_empty() {
                        return Ok(ProxyRoute::Env(name.to_owned()));
                    }
                }
                Ok(ProxyRoute::Direct)
            }
        }
    }

    /// The address the request is dialed through, or `None` for a direct one.
    pub fn endpoint(
        &self,
        target: ProxyTarget<'_>,
        getenv: &dyn Fn(&str) -> String,
    ) -> Result<Option<ProxyUrl>, NetworkConfigError> {
        match self.route(target, getenv)? {
            ProxyRoute::Direct => Ok(None),
            ProxyRoute::Custom(url) => Ok(Some(url)),
            ProxyRoute::Env(name) => parse_env_proxy(&getenv(&name)),
        }
    }

    /// `customProxyURL`: the URL override first, then the structured editor.
    pub fn custom_proxy_url(&self) -> Result<ProxyUrl, NetworkConfigError> {
        let raw = self.url.trim();
        if !raw.is_empty() {
            return parse_proxy_url(raw);
        }
        let kind = self.kind.trim();
        let scheme = if kind.is_empty() {
            ProxyScheme::Http
        } else {
            ProxyScheme::parse(kind).ok_or_else(|| NetworkConfigError::ProxyType {
                kind: kind.to_owned(),
            })?
        };
        let server = self.server.trim();
        if server.is_empty() {
            return Err(NetworkConfigError::ServerRequired);
        }
        if self.port <= 0 || self.port > 65535 {
            return Err(NetworkConfigError::PortRange);
        }
        Ok(ProxyUrl {
            scheme,
            host: server.trim_matches(['[', ']']).to_owned(),
            port: self.port as u16,
            username: self.username.trim().to_owned(),
            password: self.password.clone(),
        })
    }

    /// `Summary`: the redacted, user-facing description of where requests go.
    /// A custom proxy that will not compose says so rather than guessing,
    /// because the pane shows this sentence for a setting the user just typed.
    pub fn summary(&self) -> String {
        match ProxyMode::normalize(&self.mode) {
            ProxyMode::Off => "off (direct)".to_owned(),
            ProxyMode::Env => "env".to_owned(),
            ProxyMode::Custom => match self.custom_proxy_url() {
                Ok(url) => format!("custom ({})", url.redacted()),
                Err(_) => "custom (invalid)".to_owned(),
            },
            ProxyMode::Auto => "auto (env)".to_owned(),
        }
    }

    fn bypasses(&self, target: ProxyTarget<'_>) -> bool {
        target_is_local(target.host)
            || direct_host_matches(&self.direct_hosts, target.host)
            || (!self.no_proxy.trim().is_empty()
                && NoProxyTable::parse(&self.no_proxy).matches(target.host, target.port))
    }
}

fn env_nonempty(getenv: &dyn Fn(&str) -> String, names: &[&str]) -> Option<String> {
    names
        .iter()
        .map(|name| getenv(name))
        .find(|value| !value.trim().is_empty())
}

/// `localhost` and every loopback literal stay direct (httpproxy `useProxy`).
fn target_is_local(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// `withDirectHosts`: an exact host or any subdomain of a listed one.
fn direct_host_matches(hosts: &[String], host: &str) -> bool {
    if hosts.is_empty() {
        return false;
    }
    let host = host.trim().to_ascii_lowercase();
    hosts.iter().any(|entry| {
        let entry = entry.trim().to_ascii_lowercase();
        !entry.is_empty() && (host == entry || host.ends_with(&format!(".{entry}")))
    })
}

/// Reads an already-chosen proxy variable the way `parseProxy` does: a bare
/// `host[:port]` means http.
fn parse_env_proxy(raw: &str) -> Result<Option<ProxyUrl>, NetworkConfigError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if let Ok(url) = parse_proxy_url(raw) {
        return Ok(Some(url));
    }
    if !raw.contains("://")
        && let Ok(url) = parse_proxy_url(&format!("http://{raw}"))
    {
        return Ok(Some(url));
    }
    Err(NetworkConfigError::InvalidAddress {
        value: raw.to_owned(),
        detail: "want a proxy URL or host[:port]".to_owned(),
    })
}

/// Splits a URL authority into host and port text; IPv6 keeps its brackets.
fn split_authority(authority: &str) -> Result<(&str, &str), NetworkConfigError> {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(NetworkConfigError::Unparseable {
                value: format!("[{rest}"),
                detail: "missing ']' in host".to_owned(),
            });
        };
        return Ok((host, after.strip_prefix(':').unwrap_or("")));
    }
    match authority.rfind(':') {
        Some(colon) => Ok((&authority[..colon], &authority[colon + 1..])),
        None => Ok((authority, "")),
    }
}

fn bracketed_host(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Parses one proxy URL; `network proxy_url` is the only caller-visible name.
pub fn parse_proxy_url(raw: &str) -> Result<ProxyUrl, NetworkConfigError> {
    let raw = raw.trim();
    let Some((scheme_text, rest)) = raw.split_once("://") else {
        if raw.contains(':') {
            return Err(NetworkConfigError::Unparseable {
                value: raw.to_owned(),
                detail: "first path segment in URL cannot contain colon".to_owned(),
            });
        }
        return Err(NetworkConfigError::UrlScheme {
            scheme: String::new(),
        });
    };
    let scheme = ProxyScheme::parse(scheme_text).ok_or_else(|| NetworkConfigError::UrlScheme {
        scheme: scheme_text.trim().to_owned(),
    })?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(at) => (Some(&authority[..at]), &authority[at + 1..]),
        None => (None, authority),
    };
    let (host, port_text) = split_authority(hostport)?;
    if host.trim().is_empty() {
        return Err(NetworkConfigError::UrlHostRequired);
    }
    let port = match port_text {
        "" => scheme.default_port(),
        digits => digits
            .parse::<u16>()
            .map_err(|_| NetworkConfigError::UrlPort {
                port: digits.to_owned(),
            })?,
    };
    let mut username = String::new();
    let mut password = String::new();
    if let Some(info) = userinfo {
        match info.split_once(':') {
            Some((user, pass)) => {
                username = percent_decode(user);
                password = percent_decode(pass);
            }
            None => username = percent_decode(info),
        }
    }
    Ok(ProxyUrl {
        scheme,
        host: host.trim().to_owned(),
        port,
        username,
        password,
    })
}

/// `RedactProxyURL`: masks a password written inside a proxy URL. A proxy line
/// reaches screenshots and bug reports far more often than it gets typed, and
/// this runs on text `parse_proxy_url` refuses, so it never parses at all.
///
/// Stricter than Go by intent: Go's `url.Parse` hands a scheme-less
/// `user:pass@host` back untouched — one it itself refuses to load — and the
/// pane would show it. This masks that form too, and never masks less.
pub fn redact_proxy_url(raw: &str) -> String {
    match raw.find("://") {
        Some(scheme_end) => {
            let rest = &raw[scheme_end + 3..];
            let authority = rest.find(AUTHORITY_END).unwrap_or(rest.len());
            mask_userinfo(raw, scheme_end + 3, scheme_end + 3 + authority)
        }
        None => match raw.rfind('@') {
            Some(at) => {
                let start = raw[..at].rfind(AUTHORITY_END).map_or(0, |i| i + 1);
                mask_userinfo(raw, start, at + 1)
            }
            None => raw.to_owned(),
        },
    }
}

/// Ends the host part of a URL, and delimits a bare token holding credentials.
const AUTHORITY_END: [char; 10] = ['/', '?', '#', ' ', '"', '\'', '<', '>', ',', ';'];

/// Masks `span[..at]`'s password, where `span` is the region userinfo can live
/// in. No `@` or no `:` inside it means there is nothing to hide.
fn mask_userinfo(raw: &str, from: usize, to: usize) -> String {
    let span = &raw[from..to];
    let Some(at) = span.rfind('@') else {
        return raw.to_owned();
    };
    let Some(colon) = span[..at].rfind(':') else {
        return raw.to_owned();
    };
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..from + colon + 1]);
    out.push_str("••••");
    out.push_str(&raw[from + at..]);
    out
}

/// A NO_PROXY list parsed once (httpproxy `config.init`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoProxyTable {
    rules: Vec<NoProxyRule>,
    all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NoProxyRule {
    Cidr {
        net: IpAddr,
        prefix: u8,
    },
    Ip {
        addr: IpAddr,
        port: Option<u16>,
    },
    Domain {
        host: String,
        port: Option<u16>,
        apex: bool,
    },
}

impl NoProxyTable {
    pub fn parse(raw: &str) -> NoProxyTable {
        let mut table = NoProxyTable::default();
        for entry in raw.split(',') {
            let entry = entry.trim().to_ascii_lowercase();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                table.all = true;
                return table;
            }
            if let Some(rule) = parse_cidr(&entry) {
                table.rules.push(rule);
                continue;
            }
            let (phost, pport) = split_host_port(&entry).unwrap_or((entry.as_str(), ""));
            if phost.is_empty() {
                continue;
            }
            let port = pport.parse::<u16>().ok();
            let bare = phost.trim_matches(['[', ']']);
            if let Ok(addr) = bare.parse::<IpAddr>() {
                table.rules.push(NoProxyRule::Ip { addr, port });
                continue;
            }
            let (domain, apex) = if let Some(rest) = phost.strip_prefix("*.") {
                (format!(".{rest}"), true)
            } else if phost.starts_with('.') {
                (phost.to_owned(), false)
            } else {
                (format!(".{phost}"), true)
            };
            table.rules.push(NoProxyRule::Domain {
                host: domain,
                port,
                apex,
            });
        }
        table
    }

    pub fn matches(&self, host: &str, port: u16) -> bool {
        if self.all {
            return true;
        }
        let host = host.trim().to_ascii_lowercase();
        let ip = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
        self.rules.iter().any(|rule| match rule {
            NoProxyRule::Cidr { net, prefix } => {
                ip.is_some_and(|ip| ip_in_network(ip, *net, *prefix))
            }
            NoProxyRule::Ip { addr, port: want } => {
                ip == Some(*addr) && want.is_none_or(|want| want == port)
            }
            NoProxyRule::Domain {
                host: domain,
                port: want,
                apex,
            } => {
                if ip.is_some() || want.is_some_and(|want| want != port) {
                    return false;
                }
                host.ends_with(domain.as_str()) || (*apex && host == domain.trim_start_matches('.'))
            }
        })
    }
}

fn parse_cidr(entry: &str) -> Option<NoProxyRule> {
    let (addr, prefix) = entry.split_once('/')?;
    let addr = addr.parse::<IpAddr>().ok()?;
    let prefix = prefix.parse::<u8>().ok()?;
    let max = if addr.is_ipv4() { 32 } else { 128 };
    if prefix > max {
        return None;
    }
    Some(NoProxyRule::Cidr { net: addr, prefix })
}

fn ip_in_network(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(ip) & mask) == (u32::from(net) & mask)
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(ip) & mask) == (u128::from(net) & mask)
        }
        _ => false,
    }
}

/// Go `net.SplitHostPort`: brackets take the host half, one colon outside
/// them, and a missing port or an unbracketed extra colon is an error.
fn split_host_port(host_port: &str) -> Option<(&str, &str)> {
    if let Some(rest) = host_port.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        return Some((host, after.strip_prefix(':')?));
    }
    let colon = host_port.rfind(':')?;
    if host_port[..colon].contains(':') {
        return None;
    }
    Some((&host_port[..colon], &host_port[colon + 1..]))
}

/// The proxy configuration as an editor needs it (`control.NetworkSettings`).
/// The stored secret is never a field: `has_password` reports that one exists so
/// the pane can offer to keep or clear it, and both free-text surfaces — `url`
/// and `effective` — pass through redaction, because the URL form can carry
/// `user:pass@` inside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NetworkSettings {
    pub mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub no_proxy: String,
    #[serde(rename = "type", skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub server: String,
    #[serde(skip_serializing_if = "is_zero_port")]
    pub port: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(skip_serializing_if = "is_false")]
    pub has_password: bool,
    pub effective: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub direct: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_port(value: &i64) -> bool {
    *value == 0
}

impl Config {
    /// `NetworkProxyMode`: the mode every consumer reads.
    pub fn network_proxy_mode(&self) -> ProxyMode {
        ProxyMode::normalize(&self.network.proxy_mode)
    }

    /// `NetworkProxySpec`: the expanded settings, with `${VAR}` read from the
    /// process environment only — never from a workspace `.env`.
    pub fn network_proxy_spec(&self) -> ProxySpec {
        ProxySpec {
            mode: self.network.proxy_mode.clone(),
            url: expand_vars(&self.network.proxy_url),
            no_proxy: expand_vars(&self.network.no_proxy),
            kind: self.network.proxy.kind.clone(),
            server: expand_vars(&self.network.proxy.server),
            port: self.network.proxy.port,
            username: expand_vars(&self.network.proxy.username),
            password: expand_vars(&self.network.proxy.password),
            direct_hosts: self.direct_proxy_hosts(),
        }
    }

    /// `directProxyHosts`: providers marked `no_proxy`, only for a proxy the
    /// host detected itself. An explicit custom proxy routes everything.
    pub fn direct_proxy_hosts(&self) -> Vec<String> {
        if self.network_proxy_mode() == ProxyMode::Custom {
            return Vec::new();
        }
        let mut seen = Vec::new();
        for provider in &self.providers {
            if !provider.no_proxy {
                continue;
            }
            let target = ProxyTarget::from_url(provider.base_url.trim());
            let host = target.host.trim();
            if host.is_empty() || seen.iter().any(|known| known == host) {
                continue;
            }
            seen.push(host.to_owned());
        }
        seen
    }

    /// `NetworkSettings`: the read an editor needs, and nothing more. Writes
    /// nothing; `model_ref` is the caller's active model, which decides whose
    /// endpoint the pane shows (Go reads it off its controller).
    pub fn network_settings(&self, model_ref: &str) -> NetworkSettings {
        let spec = self.network_proxy_spec();
        NetworkSettings {
            mode: self.network_proxy_mode().as_str().to_owned(),
            url: redact_proxy_url(&self.network.proxy_url),
            no_proxy: self.network.no_proxy.clone(),
            kind: self.network.proxy.kind.clone(),
            server: self.network.proxy.server.clone(),
            port: self.network.proxy.port,
            username: self.network.proxy.username.clone(),
            has_password: !self.network.proxy.password.trim().is_empty(),
            effective: redact_proxy_url(&spec.summary()),
            direct: spec.direct_hosts,
            endpoint: self
                .resolve_model(model_ref)
                .map(|entry| entry.base_url.trim().to_owned())
                .unwrap_or_default(),
        }
    }

    /// The in-memory half of `SaveNetworkSettings`: the three password arms over
    /// what is stored — clear, set, or keep when the pane sent nothing — then
    /// `SetNetwork`'s validation. `[network].dns` and `doh` ride through: the
    /// pane edits the proxy, not the resolver.
    pub fn apply_network_input(
        &mut self,
        input: &NetworkSettings,
        password: &str,
        clear_password: bool,
    ) -> Result<(), MutatorError> {
        let kept = if clear_password {
            String::new()
        } else if password.trim().is_empty() {
            self.network.proxy.password.clone()
        } else {
            password.to_owned()
        };
        self.set_network(NetworkSection {
            dns: self.network.dns.clone(),
            doh: self.network.doh.clone(),
            proxy_mode: input.mode.clone(),
            proxy_url: input.url.clone(),
            no_proxy: input.no_proxy.clone(),
            proxy: NetworkProxySection {
                kind: input.kind.clone(),
                server: input.server.clone(),
                port: input.port,
                username: input.username.clone(),
                password: kept,
            },
        })
    }

    /// `SetNetwork`: normalize the spelling, trim, and validate the custom
    /// proxy so a panel cannot save a config that breaks provider startup.
    pub fn set_network(&mut self, network: NetworkSection) -> Result<(), MutatorError> {
        self.network = NetworkSection {
            dns: network.dns,
            doh: network.doh.trim().to_owned(),
            proxy_mode: ProxyMode::normalize(&network.proxy_mode)
                .as_str()
                .to_owned(),
            proxy_url: network.proxy_url.trim().to_owned(),
            no_proxy: network.no_proxy.trim().to_owned(),
            proxy: NetworkProxySection {
                kind: network.proxy.kind.trim().to_ascii_lowercase(),
                server: network.proxy.server.trim().to_owned(),
                username: network.proxy.username.trim().to_owned(),
                port: network.proxy.port,
                password: network.proxy.password,
            },
        };
        if self.network_proxy_mode() == ProxyMode::Custom {
            self.network_proxy_spec().custom_proxy_url()?;
        }
        Ok(())
    }
}

/// `netdns.ValidateEndpoint` rules: a DoH endpoint must speak HTTPS, name a
/// host, and carry no user credentials. Any other spelling reads as encrypted
/// DNS while sending queries in the clear.
fn validate_doh_endpoint(raw: &str) -> Result<(), String> {
    let endpoint = raw.trim();
    if endpoint.is_empty() {
        return Ok(());
    }
    let Some((scheme, rest)) = endpoint.split_once("://") else {
        return Err("doh: missing scheme".to_owned());
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(format!(
            "doh: scheme {scheme:?} is not https; a cleartext endpoint would defeat the setting"
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.contains('@') {
        return Err(format!(
            "doh: {endpoint:?} carries credentials; the endpoint must not"
        ));
    }
    let host = authority.split(':').next().unwrap_or(authority);
    if host.trim().is_empty() {
        return Err(format!("doh: {endpoint:?} names no host"));
    }
    Ok(())
}

/// `network_dns_config.go:47` — refuses a DoH endpoint that would not be
/// encrypted: a cleartext or credential-bearing value, or one that names no
/// host, is dropped through the load warnings rather than left to fail at the
/// first lookup. A rejected `doh` falls back to `dns`. Returns whether
/// anything changed.
pub fn normalize_network_resolver(cfg: &mut Config) -> bool {
    let raw = cfg.network.doh.trim().to_owned();
    if raw.is_empty() {
        return false;
    }
    let expanded = expand_vars(&raw);
    if let Err(error) = validate_doh_endpoint(&expanded) {
        cfg.load_warnings
            .push(format!("{error}; the DoH endpoint was ignored"));
        cfg.network.doh.clear();
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::expand_vars_lookup;

    /// A stand-in for the process environment, so the tests stay parallel-safe.
    fn env_map<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> String + 'a {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
                .unwrap_or_default()
        }
    }

    fn provider(name: &str, base_url: &str, no_proxy: bool) -> crate::provider::ProviderEntry {
        crate::provider::ProviderEntry {
            name: name.to_owned(),
            base_url: base_url.to_owned(),
            no_proxy,
            ..crate::provider::ProviderEntry::default()
        }
    }

    fn https(host: &str) -> ProxyTarget<'_> {
        ProxyTarget::new("https", host, 443)
    }

    #[test]
    fn the_four_modes_normalize_and_unknown_reads_as_auto() {
        assert_eq!(ProxyMode::normalize(""), ProxyMode::Auto);
        assert_eq!(ProxyMode::normalize(" AUTO "), ProxyMode::Auto);
        assert_eq!(ProxyMode::normalize("Env"), ProxyMode::Env);
        assert_eq!(ProxyMode::normalize("custom"), ProxyMode::Custom);
        assert_eq!(ProxyMode::normalize("OFF"), ProxyMode::Off);
        assert_eq!(ProxyMode::normalize("wireguard"), ProxyMode::Auto);
        for mode in [
            ProxyMode::Auto,
            ProxyMode::Env,
            ProxyMode::Custom,
            ProxyMode::Off,
        ] {
            assert_eq!(ProxyMode::normalize(mode.as_str()), mode);
        }
    }

    #[test]
    fn a_custom_proxy_url_rejects_unknown_schemes_and_missing_hosts() {
        let unknown = parse_proxy_url("ftp://proxy.example:21").expect_err("ftp is not a proxy");
        assert_eq!(
            unknown.to_string(),
            "network proxy_url scheme \"ftp\": must be http|https|socks5|socks5h"
        );
        let hostless = parse_proxy_url("http://").expect_err("no host");
        assert_eq!(hostless.to_string(), "network proxy_url host is required");
        let no_scheme = parse_proxy_url("proxy.example:8080").expect_err("no scheme");
        assert_eq!(
            no_scheme.to_string(),
            "network proxy_url: parse \"proxy.example:8080\": first path segment in URL cannot \
             contain colon"
        );
        let bad_port = parse_proxy_url("http://proxy.example:http").expect_err("bad port");
        assert!(bad_port.to_string().contains("not a port number"));
    }

    #[test]
    fn a_custom_proxy_url_keeps_userinfo_scheme_and_default_port() {
        let url = parse_proxy_url("socks5://ada:s3cret@127.0.0.1:7890").expect("socks5 url");
        assert_eq!(url.scheme, ProxyScheme::Socks5);
        assert_eq!(url.host, "127.0.0.1");
        assert_eq!(url.port, 7890);
        assert_eq!(url.username, "ada");
        assert_eq!(url.password, "s3cret");
        assert_eq!(url.redacted(), "socks5://ada@127.0.0.1:7890");
        assert_eq!(parse_proxy_url("https://proxy.example").unwrap().port, 443);
        assert_eq!(parse_proxy_url("http://[::1]").unwrap().port, 80);
        assert_eq!(parse_proxy_url("socks5h://[::1]:1081").unwrap().host, "::1");
    }

    #[test]
    fn set_network_normalizes_and_rejects_the_reference_texts() {
        let mut cfg = Config::builtin_defaults();
        let mut section = NetworkSection {
            proxy_mode: " CUSTOM ".to_owned(),
            proxy_url: "  socks5://127.0.0.1:7890  ".to_owned(),
            no_proxy: " localhost,.corp ".to_owned(),
            proxy: NetworkProxySection {
                kind: " SOCKS5 ".to_owned(),
                ..NetworkProxySection::default()
            },
            ..NetworkSection::default()
        };
        cfg.set_network(section.clone())
            .expect("a valid custom proxy");
        assert_eq!(cfg.network.proxy_mode, "custom");
        assert_eq!(cfg.network.proxy_url, "socks5://127.0.0.1:7890");
        assert_eq!(cfg.network.no_proxy, "localhost,.corp");
        assert_eq!(cfg.network.proxy.kind, "socks5");

        section.proxy_url = "ftp://proxy.example".to_owned();
        let error = cfg.set_network(section.clone()).expect_err("ftp");
        assert_eq!(
            error.to_string(),
            "network proxy_url scheme \"ftp\": must be http|https|socks5|socks5h"
        );

        section.proxy_url = String::new();
        section.proxy = NetworkProxySection {
            kind: "socks5".to_owned(),
            server: String::new(),
            port: 7890,
            ..NetworkProxySection::default()
        };
        assert_eq!(
            cfg.set_network(section.clone()).unwrap_err().to_string(),
            "network proxy server is required when proxy_mode = custom"
        );

        section.proxy.server = "proxy.example".to_owned();
        section.proxy.port = 0;
        assert_eq!(
            cfg.set_network(section.clone()).unwrap_err().to_string(),
            "network proxy port must be 1..65535"
        );

        section.proxy.port = 7890;
        section.proxy.kind = "wireguard".to_owned();
        assert_eq!(
            cfg.set_network(section).unwrap_err().to_string(),
            "network proxy type \"wireguard\": must be http|https|socks5|socks5h"
        );
    }

    #[test]
    fn a_structured_custom_proxy_composes_the_url() {
        let spec = ProxySpec {
            mode: "custom".to_owned(),
            kind: String::new(),
            server: "proxy.example".to_owned(),
            port: 3128,
            username: "ada".to_owned(),
            ..ProxySpec::default()
        };
        let url = spec.custom_proxy_url().expect("structured url");
        assert_eq!(url.scheme, ProxyScheme::Http);
        assert_eq!(url.to_url(), "http://ada@proxy.example:3128");
    }

    #[test]
    fn provider_no_proxy_hosts_bypass_only_an_auto_detected_proxy() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![
            provider("local", "https://api.mimo.example/v1", true),
            provider("plain", "https://api.deepseek.com", false),
        ];
        cfg.network.proxy_mode = "auto".to_owned();
        assert_eq!(cfg.direct_proxy_hosts(), vec!["api.mimo.example"]);

        let env = env_map(&[("HTTPS_PROXY", "http://proxy.corp:3128")]);
        let route = cfg
            .network_proxy_spec()
            .route(https("api.mimo.example"), &env)
            .expect("route");
        assert_eq!(route, ProxyRoute::Direct);
        let route = cfg
            .network_proxy_spec()
            .route(https("api.deepseek.com"), &env)
            .expect("route");
        assert_eq!(route, ProxyRoute::Env("HTTPS_PROXY".to_owned()));

        cfg.network.proxy_mode = "custom".to_owned();
        cfg.network.proxy_url = "http://proxy.corp:3128".to_owned();
        assert!(cfg.direct_proxy_hosts().is_empty(), "custom routes all");
        let route = cfg
            .network_proxy_spec()
            .route(https("api.mimo.example"), &env)
            .expect("route");
        assert!(matches!(route, ProxyRoute::Custom(_)));

        cfg.network.proxy_mode = "off".to_owned();
        assert_eq!(
            cfg.network_proxy_spec()
                .route(https("api.deepseek.com"), &env)
                .unwrap(),
            ProxyRoute::Direct
        );
    }

    #[test]
    fn the_environment_names_the_variable_for_the_request_scheme() {
        let spec = ProxySpec {
            mode: "env".to_owned(),
            ..ProxySpec::default()
        };
        let both = env_map(&[
            ("HTTPS_PROXY", "http://proxy.corp:3128"),
            ("HTTP_PROXY", "http://plain.corp:3128"),
        ]);
        assert_eq!(
            spec.route(https("api.example"), &both).unwrap(),
            ProxyRoute::Env("HTTPS_PROXY".to_owned())
        );
        assert_eq!(
            spec.route(ProxyTarget::new("http", "api.example", 80), &both)
                .unwrap(),
            ProxyRoute::Env("HTTP_PROXY".to_owned())
        );
        let lower = env_map(&[("https_proxy", "socks5://127.0.0.1:7890")]);
        let endpoint = spec
            .endpoint(https("api.example"), &lower)
            .unwrap()
            .expect("a proxy");
        assert_eq!(endpoint.to_url(), "socks5://127.0.0.1:7890");
        let none = env_map(&[]);
        assert_eq!(
            spec.route(https("api.example"), &none).unwrap(),
            ProxyRoute::Direct
        );
        let only_http = env_map(&[("HTTP_PROXY", "http://plain.corp:3128")]);
        assert_eq!(
            spec.route(https("api.example"), &only_http).unwrap(),
            ProxyRoute::Direct,
            "Go never falls back to HTTP_PROXY for an https request"
        );
    }

    #[test]
    fn a_bare_host_proxy_variable_means_http() {
        let url = parse_env_proxy("proxy.corp:3128").unwrap().expect("url");
        assert_eq!(url.scheme, ProxyScheme::Http);
        assert_eq!(url.port, 3128);
        assert!(parse_env_proxy("   ").unwrap().is_none());
        assert!(parse_env_proxy("http://").is_err());
    }

    #[test]
    fn no_proxy_entries_match_domains_ips_ports_and_wildcards() {
        let table = NoProxyTable::parse(
            "localhost, .corp.example, api.example:8443, 10.0.0.0/8, *.dev.example, 192.168.1.7",
        );
        assert!(table.matches("localhost", 443));
        assert!(table.matches("box.corp.example", 443));
        assert!(
            !table.matches("corp.example", 443),
            "a leading dot is subdomains only"
        );
        assert!(table.matches("api.example", 8443));
        assert!(!table.matches("api.example", 443), "the entry pins a port");
        assert!(table.matches("10.1.2.3", 443));
        assert!(!table.matches("11.1.2.3", 443));
        assert!(table.matches("svc.dev.example", 443));
        assert!(
            table.matches("dev.example", 443),
            "a wildcard keeps its apex"
        );
        assert!(table.matches("192.168.1.7", 443));
        assert!(!table.matches("192.168.1.8", 443));
        assert!(NoProxyTable::parse("*").matches("anything.example", 443));
        assert!(!NoProxyTable::parse("").matches("anything.example", 443));
    }

    #[test]
    fn localhost_and_loopback_are_never_proxied() {
        let spec = ProxySpec {
            mode: "env".to_owned(),
            ..ProxySpec::default()
        };
        let env = env_map(&[("HTTPS_PROXY", "http://proxy.corp:3128")]);
        for host in ["localhost", "127.0.0.1", "::1"] {
            assert_eq!(
                spec.route(https(host), &env).unwrap(),
                ProxyRoute::Direct,
                "{host}"
            );
        }
    }

    #[test]
    fn a_custom_proxy_honors_the_configured_no_proxy_list() {
        let spec = ProxySpec {
            mode: "custom".to_owned(),
            url: "http://proxy.corp:3128".to_owned(),
            no_proxy: "internal.example".to_owned(),
            ..ProxySpec::default()
        };
        let env = env_map(&[]);
        assert_eq!(
            spec.route(https("api.internal.example"), &env).unwrap(),
            ProxyRoute::Direct
        );
        assert!(matches!(
            spec.route(https("api.example"), &env).unwrap(),
            ProxyRoute::Custom(_)
        ));
    }

    #[test]
    fn the_environment_expansions_never_read_a_workspace_dotenv() {
        assert_eq!(
            expand_vars_lookup("${REASONIX_PROXY_PASSWORD}", &|name| {
                if name == "REASONIX_PROXY_PASSWORD" {
                    "hunter2".to_owned()
                } else {
                    String::new()
                }
            }),
            "hunter2"
        );
    }

    #[test]
    fn an_https_endpoint_with_a_host_and_no_credentials_is_kept() {
        assert!(validate_doh_endpoint("https://1.1.1.1/dns-query").is_ok());
        assert!(validate_doh_endpoint("https://dns.example.net/resolve").is_ok());
        let mut cfg = Config::builtin_defaults();
        cfg.network.doh = "https://1.1.1.1/dns-query".to_owned();
        assert!(!normalize_network_resolver(&mut cfg));
        assert_eq!(cfg.network.doh, "https://1.1.1.1/dns-query");
        assert!(cfg.load_warnings.is_empty());
    }

    #[test]
    fn a_cleartext_endpoint_is_dropped_with_a_load_warning() {
        let mut cfg = Config::builtin_defaults();
        cfg.network.doh = "http://1.1.1.1/dns-query".to_owned();
        assert!(normalize_network_resolver(&mut cfg));
        assert!(cfg.network.doh.is_empty());
        assert!(
            cfg.load_warnings
                .iter()
                .any(|warning| warning.contains("https") && warning.contains("ignored")),
            "warnings = {:?}",
            cfg.load_warnings
        );
    }

    #[test]
    fn a_credential_bearing_or_hostless_endpoint_is_refused() {
        assert!(validate_doh_endpoint("https://user:pass@1.1.1.1/dns-query").is_err());
        assert!(validate_doh_endpoint("https:///dns-query").is_err());
        assert!(validate_doh_endpoint("not-a-url").is_err());
        let mut cfg = Config::builtin_defaults();
        cfg.network.doh = "https://user:pass@dns.example/dns-query".to_owned();
        normalize_network_resolver(&mut cfg);
        assert!(cfg.network.doh.is_empty());
        assert!(!cfg.load_warnings.is_empty());
    }

    #[test]
    fn an_empty_resolver_changes_nothing() {
        let mut cfg = Config::builtin_defaults();
        assert!(!normalize_network_resolver(&mut cfg));
        assert!(cfg.load_warnings.is_empty());
    }

    #[test]
    fn the_resolvers_decode() {
        let network: NetworkSection = toml::from_str(
            r#"
dns = ["1.1.1.1", "8.8.8.8:53"]
doh = "https://1.1.1.1/dns-query"
proxy_mode = "custom"
proxy_url = "socks5://127.0.0.1:7890"
no_proxy = "localhost"

[proxy]
type = "socks5"
server = "127.0.0.1"
port = 7890
username = "ada"
password = "${REASONIX_PROXY_PASSWORD}"
"#,
        )
        .expect("network document decodes");
        assert_eq!(network.dns, vec!["1.1.1.1", "8.8.8.8:53"]);
        assert_eq!(network.proxy_mode, "custom");
        assert_eq!(network.proxy_url, "socks5://127.0.0.1:7890");
        assert_eq!(network.no_proxy, "localhost");
        assert_eq!(network.proxy.kind, "socks5");
        assert_eq!(network.proxy.port, 7890);
        assert_eq!(network.proxy.username, "ada");

        let network: NetworkSection = toml::from_str(
            r#"
dns = ["1.1.1.1", "8.8.8.8:53"]
doh = "https://1.1.1.1/dns-query"
"#,
        )
        .expect("network document decodes");
        assert_eq!(network.dns, vec!["1.1.1.1", "8.8.8.8:53"]);
        assert_eq!(network.doh, "https://1.1.1.1/dns-query");
        assert!(network.proxy_mode.is_empty());
    }

    #[test]
    fn defaults_are_no_resolver_and_no_doh() {
        let network = NetworkSection::default();
        assert!(network.dns.is_empty());
        assert_eq!(network.doh, "");
        assert_eq!(ProxyMode::normalize(&network.proxy_mode), ProxyMode::Auto);
    }

    #[test]
    fn the_summary_names_the_route_and_never_the_password() {
        let url_mode = |mode: &str, url: &str| ProxySpec {
            mode: mode.to_owned(),
            url: url.to_owned(),
            ..ProxySpec::default()
        };
        assert_eq!(url_mode("off", "").summary(), "off (direct)");
        assert_eq!(url_mode(" ENV ", "").summary(), "env");
        assert_eq!(url_mode("", "").summary(), "auto (env)");
        assert_eq!(url_mode("wireguard", "").summary(), "auto (env)");
        assert_eq!(
            url_mode("custom", "socks5://ada:s3cret@127.0.0.1:7890").summary(),
            "custom (socks5://ada@127.0.0.1:7890)"
        );
        assert_eq!(
            url_mode("custom", "ftp://x.example:21").summary(),
            "custom (invalid)"
        );

        let structured = ProxySpec {
            mode: "custom".to_owned(),
            kind: "socks5h".to_owned(),
            server: "[10.0.0.1]".to_owned(),
            port: 1080,
            username: "ada".to_owned(),
            password: "s3cret".to_owned(),
            ..ProxySpec::default()
        };
        assert_eq!(structured.summary(), "custom (socks5h://ada@10.0.0.1:1080)");
        assert_eq!(
            ProxySpec {
                port: 0,
                ..structured.clone()
            }
            .summary(),
            "custom (invalid)"
        );
        assert_eq!(
            ProxySpec {
                kind: "wireguard".to_owned(),
                ..structured
            }
            .summary(),
            "custom (invalid)"
        );
    }

    #[test]
    fn the_mask_covers_every_form_a_paste_arrives_in() {
        assert_eq!(
            redact_proxy_url("socks5://ada:s3cret@127.0.0.1:7890"),
            "socks5://ada:••••@127.0.0.1:7890"
        );
        // A username alone is not a secret; Go keeps it, so does this.
        for plain in [
            "http://ada@proxy.example:8080",
            "http://proxy.example:8080",
            "http://proxy.example/path?a@b",
            "",
        ] {
            assert_eq!(redact_proxy_url(plain), plain);
        }
        // Scheme-less text is the form the parser refuses and Go leaks outright.
        assert_eq!(
            redact_proxy_url("ada:s3cret@proxy.example:8080"),
            "ada:••••@proxy.example:8080"
        );
        let quoted = r#"network proxy_url: parse "ada:s3cret@proxy.example:8080": colon"#;
        assert_eq!(
            redact_proxy_url(quoted),
            r#"network proxy_url: parse "ada:••••@proxy.example:8080": colon"#
        );
    }

    #[test]
    fn the_projection_is_what_the_pane_drew_and_the_neighbours_stay() {
        let mut config = Config::builtin_defaults();
        config.providers.push(crate::provider::ProviderEntry {
            name: "relay".to_owned(),
            base_url: "https://relay.example/v1".to_owned(),
            models: vec!["deepseek-chat".to_owned()],
            ..crate::provider::ProviderEntry::default()
        });
        config.default_model = "relay/deepseek-chat".to_owned();
        config.network = NetworkSection {
            proxy_mode: "CUSTOM".to_owned(),
            proxy_url: "socks5://ada:s3cret@127.0.0.1:7890".to_owned(),
            no_proxy: "corp.example".to_owned(),
            dns: vec!["1.1.1.1".to_owned()],
            doh: "https://dns.example/dns-query".to_owned(),
            proxy: NetworkProxySection {
                kind: "socks5".to_owned(),
                server: "127.0.0.1".to_owned(),
                port: 7890,
                username: "ada".to_owned(),
                password: "s3cret".to_owned(),
            },
        };

        let seen = config.network_settings("relay/deepseek-chat");
        assert_eq!(seen.mode, "custom");
        assert_eq!(seen.url, "socks5://ada:••••@127.0.0.1:7890");
        assert_eq!(seen.no_proxy, "corp.example");
        assert_eq!(seen.kind, "socks5");
        assert_eq!(seen.server, "127.0.0.1");
        assert_eq!(seen.port, 7890);
        assert_eq!(seen.username, "ada");
        assert!(seen.has_password);
        assert_eq!(seen.effective, "custom (socks5://ada@127.0.0.1:7890)");
        assert_eq!(seen.endpoint, "https://relay.example/v1");
        assert!(seen.direct.is_empty());
        let body = serde_json::to_string(&seen).expect("settings serialize");
        assert!(!body.contains("s3cret"), "{body}");
        // An unknown model leaves the endpoint blank rather than guessing one.
        assert!(config.network_settings("nope/nope").endpoint.is_empty());

        // The three password arms, against what would be written.
        let input = NetworkSettings {
            mode: "custom".to_owned(),
            url: String::new(),
            no_proxy: String::new(),
            kind: "http".to_owned(),
            server: "127.0.0.1".to_owned(),
            port: 8080,
            username: "ada".to_owned(),
            ..NetworkSettings::default()
        };
        // The three password arms as data: the label, what the field receives,
        // whether the caller asked for a clear, and what the stored proxy ends up
        // holding. These are fixture strings in a config file this test deletes;
        // no credential of any kind is stored or sent here.
        let stored = "s3cret".to_owned();
        let rotated = "rotated".to_owned();
        let arms: [(&str, String, bool, String); 3] = [
            (
                "keeping the stored secret",
                String::new(),
                false,
                stored.clone(),
            ),
            ("setting a secret", rotated.clone(), false, rotated),
            (
                "clearing a secret",
                "ignored".to_owned(),
                true,
                String::new(),
            ),
        ];
        for (what, given, clear, want) in &arms {
            config
                .apply_network_input(&input, given, *clear)
                .unwrap_or_else(|e| panic!("{what} validates: {e}"));
            assert_eq!(config.network.proxy.password, *want, "{what}");
        }
        assert_eq!(config.network.dns, vec!["1.1.1.1"]);
        assert_eq!(config.network.doh, "https://dns.example/dns-query");

        let hostless = NetworkSettings {
            mode: "custom".to_owned(),
            kind: "http".to_owned(),
            server: String::new(),
            port: 8080,
            ..NetworkSettings::default()
        };
        let absent_password = String::new();
        let refused = config
            .apply_network_input(&hostless, &absent_password, false)
            .expect_err("a hostless custom proxy is refused");
        assert!(matches!(
            refused,
            MutatorError::Network(NetworkConfigError::ServerRequired)
        ));
    }
}
