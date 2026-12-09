//! Studio's telemetry consent (host.md §6.3), written where the reference
//! writes it: the daily ping asks the user file again on every send, so a
//! window that turns reporting off takes effect on the next ping rather than
//! on the next launch.

use std::path::{Path, PathBuf};

use reasonix_serve::boot::Config;

/// What this launch may report. `telemetry_enabled` is the merged answer that
/// decides whether a reporter exists at all; `ping_allowed` is re-read from the
/// user file on every send; `suppress_ping` is the launch's merged answer for
/// the ping alone, so metrics can outlive a telemetry opt-out without the ping
/// coming back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioConsent {
    pub telemetry_enabled: bool,
    pub ping_allowed: bool,
    pub suppress_ping: bool,
    pub market_install_report: bool,
}

/// The user config path the launch reads. The ping gate opens this file and
/// nothing else, so a project config never joins the consent answer.
pub fn user_config_path() -> PathBuf {
    reasonix_serve::boot::user_config_path()
}

/// The launch's private telemetry state: the installation id and the durable
/// pending queue live here, beside the session state. Empty when no state root
/// resolves, so a reporter never invents a directory in the working tree.
pub fn telemetry_state_dir() -> PathBuf {
    let state = reasonix_serve::boot::reasonix_config::reasonix_state_dir();
    if state.as_os_str().is_empty() {
        return PathBuf::new();
    }
    state.join("telemetry")
}

/// Go `desktopTelemetryOn`: the user file alone, read strictly. A file that
/// does not parse is not consent; a missing file is the documented default.
pub fn ping_allowed(user_path: &Path) -> bool {
    user_flag(user_path, Config::desktop_telemetry)
}

/// The metrics half of the same strict read: a project config cannot opt a user
/// into aggregate reporting either.
pub fn metrics_allowed(user_path: &Path) -> bool {
    user_flag(user_path, Config::desktop_metrics)
}

fn user_flag(user_path: &Path, flag: fn(&Config) -> bool) -> bool {
    Config::load_strict(std::slice::from_ref(&user_path)).is_ok_and(|config| flag(&config))
}

/// The consent answer for a launch: the merged config decides whether a
/// reporter starts, and the user file decides every ping after that.
pub fn studio_consent(user_path: &Path, config: &Config, version: &str) -> StudioConsent {
    StudioConsent {
        telemetry_enabled: config.desktop_telemetry() || config.desktop_metrics(),
        ping_allowed: ping_allowed(user_path),
        suppress_ping: !config.desktop_telemetry(),
        market_install_report: release_version(version),
    }
}

/// Go `telemetry.ReleaseVersion`: a development build grants nothing, so the
/// pattern is matched whole, on a trimmed spelling.
pub fn release_version(version: &str) -> bool {
    let mut core = version.trim();
    if let Some(rest) = core.strip_prefix('v') {
        core = rest;
    }
    // The sign comes first: `[-+]` opens the tail, and every dot-separated part
    // before it belongs to the three-number core.
    let (numbers, extra) = match core.find(['-', '+']) {
        Some(at) => (&core[..at], Some(&core[at + 1..])),
        None => (core, None),
    };
    let mut parts = numbers.split('.');
    let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    // A fourth dot-separated number is outside the pattern, and so is any
    // non-numeric core.
    if !is_digits(major) || !is_digits(minor) || !is_digits(patch) || parts.next().is_some() {
        return false;
    }
    match extra {
        None => true,
        Some(extra) => {
            !extra.is_empty()
                && extra
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        }
    }
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/assembly-host");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_release_version_names_a_release_and_a_dev_build_does_not() {
        for version in [
            "1.2.3",
            "v1.2.3",
            "0.0.0",
            "1.20.303",
            "1.2.3-rc1",
            "1.2.3+build.7",
            "v1.2.3-alpha_1.2",
            "  1.2.3  ",
        ] {
            assert!(release_version(version), "{version} is a release");
        }
        for version in [
            "",
            "   ",
            "dev",
            "V1.2.3",
            "vv1.2.3",
            "1.2",
            "1.2.3.4",
            "1.2.3-",
            "1.2.3+",
            "1.2.3 rc1",
            "1.2.3-rc 1",
            "1.2.3-rc!",
            "1.x.3",
            "v",
        ] {
            assert!(!release_version(version), "{version} is not a release");
        }
    }

    #[test]
    fn a_development_build_grants_the_install_report_to_nobody() {
        let dir = temp_dir("consent-release");
        let user = dir.join("config.toml");
        let config = Config::default();
        assert!(
            studio_consent(&user, &config, "1.4.0").market_install_report,
            "a released build grants it"
        );
        assert!(
            !studio_consent(&user, &config, "dev").market_install_report,
            "a dev build grants nothing"
        );
    }

    #[test]
    fn a_missing_user_file_is_the_default_and_consent_starts_on() {
        let dir = temp_dir("consent-missing");
        let user = dir.join("config.toml");
        assert!(ping_allowed(&user));
        let consent = studio_consent(&user, &Config::default(), "dev");
        assert!(consent.telemetry_enabled);
        assert!(consent.ping_allowed);
        assert!(!consent.suppress_ping);
        assert!(!consent.market_install_report);
    }

    #[test]
    fn a_corrupt_user_file_is_not_consent() {
        let dir = temp_dir("consent-corrupt");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop\nbroken").unwrap();
        assert!(!ping_allowed(&user));
        assert!(!studio_consent(&user, &Config::default(), "1.0.0").ping_allowed);
    }

    #[test]
    fn a_wrong_typed_switch_is_not_consent_either() {
        let dir = temp_dir("consent-mistyped");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntelemetry = \"yes\"\n").unwrap();
        assert!(!ping_allowed(&user));
    }

    #[test]
    fn the_ping_asks_the_user_file_again_on_every_send() {
        let dir = temp_dir("consent-live");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntelemetry = true\nmetrics = false\n").unwrap();
        assert!(ping_allowed(&user));
        std::fs::write(&user, "[desktop]\ntelemetry = false\n").unwrap();
        assert!(!ping_allowed(&user), "the switch flipped without a restart");
        std::fs::write(&user, "[desktop]\ntelemetry = true\n").unwrap();
        assert!(ping_allowed(&user), "and flipping it back takes effect too");
    }

    #[test]
    fn a_project_file_cannot_turn_the_ping_on() {
        let dir = temp_dir("consent-project");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntelemetry = false\n").unwrap();
        let project = dir.join("reasonix.toml");
        std::fs::write(&project, "[desktop]\ntelemetry = true\n").unwrap();
        // The merged load does let a workspace file speak for [desktop] (like
        // the reference's user-globals list, which names [telemetry] and not
        // this key). The ping read does not: it opens the user path alone.
        let merged = Config::load(&[&user, &project]).expect("merged");
        assert!(merged.desktop_telemetry());
        assert!(!ping_allowed(&user));
        let consent = studio_consent(&user, &merged, "1.0.0");
        assert!(consent.telemetry_enabled, "the merged file did enable it");
        assert!(
            !consent.suppress_ping,
            "the merged file dropped the launch gate"
        );
        assert!(
            !consent.ping_allowed,
            "the strict per-ping read is what keeps the ping off"
        );
    }

    #[test]
    fn a_project_file_cannot_turn_metrics_on_either() {
        let dir = temp_dir("consent-project-metrics");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntelemetry = false\nmetrics = false\n").unwrap();
        let project = dir.join("reasonix.toml");
        std::fs::write(&project, "[desktop]\nmetrics = true\n").unwrap();
        let merged = Config::load(&[&user, &project]).expect("merged");
        assert!(merged.desktop_metrics());
        assert!(!metrics_allowed(&user));
    }

    #[test]
    fn metrics_and_telemetry_are_two_independent_strict_reads() {
        let dir = temp_dir("consent-split");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntelemetry = false\nmetrics = true\n").unwrap();
        assert!(!ping_allowed(&user));
        assert!(metrics_allowed(&user));
        let consent = studio_consent(&user, &Config::load(&[&user]).unwrap(), "1.0.0");
        assert!(
            consent.telemetry_enabled,
            "metrics keeps the reporter alive"
        );
        assert!(consent.suppress_ping, "the ping follows telemetry alone");
        assert!(!consent.ping_allowed);

        std::fs::write(&user, "[desktop]\ntelemetry = true\nmetrics = false\n").unwrap();
        assert!(ping_allowed(&user));
        assert!(!metrics_allowed(&user));
    }

    #[test]
    fn the_telemetry_state_lives_under_the_state_root() {
        assert!(telemetry_state_dir().ends_with("telemetry"));
    }
}
