//! Process-start environment facts: the legacy-config migration trigger set
//! and the `REASONIX_DNS` server list (CLI-049, CLI-050).
//!
//! Parity targets: `internal/frontend/cli/cli.go:182-189`
//! (`shouldMigrateLegacyConfigForCLI`) and `internal/base/netdns.Parse`. The
//! list is validated here because it is a pure parse: a field that is neither
//! an address nor `address:port` is dropped, and a bare address takes port 53.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Commands that migrate a legacy config before anything else reads it
/// (cli.go:184). The bare invocation is the empty command string.
pub fn should_migrate_legacy_config(command: &str) -> bool {
    matches!(
        command,
        "" | "run"
            | "serve"
            | "web"
            | "setup"
            | "config"
            | "init"
            | "acp"
            | "mcp"
            | "remote"
            | "plugin"
            | "subagent"
            | "doctor"
            | "upgrade"
            | "update"
            | "login"
            | "whoami"
            | "logout"
    )
}

/// The port a bare name-server address takes (`netdns.defaultPort`).
pub const DEFAULT_DNS_PORT: u16 = 53;

/// Splits a `REASONIX_DNS` value on commas, spaces, semicolons, newlines, tabs,
/// and pipes; trims each field and drops empties. Each surviving field is then
/// validated the way `netdns.Parse` does: a bare address gains port 53, a
/// bracketed v6 address or `host:port` form is kept with its port defaulted or
/// checked, and anything else is dropped rather than passed to the resolver.
pub fn parse_dns_servers(raw: &str) -> Vec<String> {
    raw.split(|c: char| [',', ' ', ';', '\n', '\t', '|'].contains(&c))
        .filter_map(|field| normalize_dns_server(field.trim()))
        .collect()
}

/// The servers this process inherited: `REASONIX_DNS`, parsed. Empty when the
/// variable is unset or names nothing usable, which is what leaves the system
/// resolver in place.
pub fn dns_servers_from_env() -> Vec<String> {
    dns_servers_from(|name| std::env::var(name).ok())
}

/// Testable half of [`dns_servers_from_env`].
pub fn dns_servers_from(get: impl Fn(&str) -> Option<String>) -> Vec<String> {
    get(crate::text::DNS_ENV)
        .map(|raw| parse_dns_servers(&raw))
        .unwrap_or_default()
}

/// `netip.ParseAddr` then `netip.ParseAddrPort`, in that order.
fn normalize_dns_server(field: &str) -> Option<String> {
    if field.is_empty() {
        return None;
    }
    if let Some(addr_port) = bare_address(field) {
        return Some(addr_port);
    }
    address_port(field)
}

/// A bare address (with an optional v6 zone) takes the default port.
fn bare_address(field: &str) -> Option<String> {
    if let Ok(ip) = field.parse::<IpAddr>() {
        return Some(format_addr_port(&ip, DEFAULT_DNS_PORT));
    }
    let (addr, zone) = field.split_once('%')?;
    if zone.is_empty() {
        return None;
    }
    let ip: Ipv6Addr = addr.parse().ok()?;
    Some(format!("[{ip}%{zone}]:{DEFAULT_DNS_PORT}"))
}

/// `address:port` or `[v6]:port`, with the port a plain decimal in range.
fn address_port(field: &str) -> Option<String> {
    if let Some(rest) = field.strip_prefix('[') {
        let (inner, port) = rest.split_once("]")?;
        let port = port.strip_prefix(':')?;
        let port = parse_port(port)?;
        let (addr, zone) = match inner.split_once('%') {
            Some((addr, zone)) if !zone.is_empty() => (addr, Some(zone)),
            Some(_) => return None,
            None => (inner, None),
        };
        let ip: Ipv6Addr = addr.parse().ok()?;
        return Some(format_addr_port_with_zone(&ip, zone, port));
    }
    let (addr, port) = field.rsplit_once(':')?;
    if addr.contains(':') {
        return None;
    }
    let port = parse_port(port)?;
    let ip: Ipv4Addr = addr.parse().ok()?;
    Some(format_addr_port(&IpAddr::V4(ip), port))
}

/// Go's `netip.ParsePort` refuses a leading zero, so `:053` names no port.
fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || (raw.len() > 1 && raw.starts_with('0')) {
        return None;
    }
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u16>().ok()
}

/// `netip.AddrPort.String`: v4 bare, v6 bracketed.
fn format_addr_port(ip: &IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

fn format_addr_port_with_zone(ip: &Ipv6Addr, zone: Option<&str>, port: u16) -> String {
    match zone {
        Some(zone) => format!("[{ip}%{zone}]:{port}"),
        None => format!("[{ip}]:{port}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_trigger_set_matches_reference() {
        let migrate = [
            "", "run", "serve", "web", "setup", "config", "init", "acp", "mcp", "remote", "plugin",
            "subagent", "doctor", "upgrade", "update", "login", "whoami", "logout",
        ];
        for cmd in migrate {
            assert!(should_migrate_legacy_config(cmd), "{cmd}");
        }
        let skip = [
            "tui",
            "chat",
            "code",
            "review",
            "report",
            "session",
            "hook",
            "trust",
            "task",
            "completion",
            "version",
            "schedule",
            "sandbox",
        ];
        for cmd in skip {
            assert!(!should_migrate_legacy_config(cmd), "{cmd}");
        }
    }

    #[test]
    fn dns_split_on_all_separators_and_trims() {
        assert_eq!(
            parse_dns_servers("1.1.1.1, 8.8.8.8;9.9.9.9\t10.0.0.1|10.0.0.2"),
            vec![
                "1.1.1.1:53".to_owned(),
                "8.8.8.8:53".to_owned(),
                "9.9.9.9:53".to_owned(),
                "10.0.0.1:53".to_owned(),
                "10.0.0.2:53".to_owned(),
            ]
        );
        assert!(parse_dns_servers("  , ; ").is_empty());
        assert!(parse_dns_servers("").is_empty());
    }

    #[test]
    fn bare_addresses_take_port_53_and_bracket_v6() {
        assert_eq!(parse_dns_servers("::1"), vec!["[::1]:53".to_owned()]);
        assert_eq!(
            parse_dns_servers("fe80::1%eth0"),
            vec!["[fe80::1%eth0]:53".to_owned()]
        );
        assert_eq!(
            parse_dns_servers("2001:db8:0:0:0:0:0:1"),
            vec!["[2001:db8::1]:53".to_owned()]
        );
    }

    #[test]
    fn address_port_forms_keep_their_port() {
        assert_eq!(
            parse_dns_servers("9.9.9.9:5353"),
            vec!["9.9.9.9:5353".to_owned()]
        );
        assert_eq!(
            parse_dns_servers("[2001:db8::1]:5353"),
            vec!["[2001:db8::1]:5353".to_owned()]
        );
        assert_eq!(parse_dns_servers("1.1.1.1:0"), vec!["1.1.1.1:0".to_owned()]);
    }

    #[test]
    fn the_environment_value_is_parsed_and_unset_means_none() {
        assert_eq!(
            dns_servers_from(|name| {
                (name == crate::text::DNS_ENV).then(|| "1.1.1.1, ::1".to_owned())
            }),
            vec!["1.1.1.1:53".to_owned(), "[::1]:53".to_owned()]
        );
        assert!(dns_servers_from(|_| None).is_empty());
        assert!(dns_servers_from(|_| Some("dns.example.net".to_owned())).is_empty());
    }

    #[test]
    fn names_and_malformed_ports_are_dropped() {
        assert!(parse_dns_servers("dns.example.net").is_empty());
        assert!(parse_dns_servers("dns.example.net:53").is_empty());
        assert!(parse_dns_servers("1.1.1.1:053").is_empty());
        assert!(parse_dns_servers("1.1.1.1:").is_empty());
        assert!(parse_dns_servers("1.1.1.1:70000").is_empty());
        assert!(parse_dns_servers("not-an-address").is_empty());
        assert!(parse_dns_servers("[::1]").is_empty());
        assert!(parse_dns_servers("fe80::1%").is_empty());
    }
}
