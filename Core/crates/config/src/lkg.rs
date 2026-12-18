//! Last-known-good snapshot recovery for a broken user config.
//!
//! Parity target: `internal/contract/config/lkg.go`
//! (`lastKnownGoodConfigPath`:16-22, `loadLastKnownGoodUserConfig`:26) and the
//! bad-user branch of `loadForRoot` (`load.go:107-125`).
//!
//! When the live user TOML will not parse, startup prefers the last verified
//! in-memory snapshot, then built-in defaults, and keeps loading. The broken
//! original is never rewritten by a load. The parse identity (`UnparsedFile`)
//! still rides the recovered config either way, so a later save refuses to
//! overwrite the file nothing read (unparsed.go:61-69).

use std::io;
use std::path::Path;

use reasonix_core::fileencoding::read_file_utf8;

use crate::delta::LayerDelta;
use crate::model::Config;
use crate::roots::RootEnv;
use crate::unparsed::{RECOVERED_DEFAULTS, RECOVERED_SNAPSHOT, as_unparsed_file};

/// Why a last-known-good recovery could not supply a snapshot.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LkgError {
    /// The state root could not resolve, so no snapshot path exists.
    #[error("last-known-good path unavailable")]
    Unavailable,
    /// The snapshot file could not be read.
    #[error("read last-known-good: {message}")]
    Read { message: String },
    /// The snapshot decoded but did not validate as TOML.
    #[error("last-known-good: {reason}")]
    Invalid { reason: String },
}

/// What a bad-user recovery actually held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LkgSource {
    /// A validated last-known-good snapshot was merged onto defaults.
    Snapshot,
    /// No usable snapshot existed; built-in defaults are held.
    Defaults,
}

/// The recovered config and where it came from.
#[derive(Debug, Clone)]
pub struct LkgRecovery {
    pub cfg: Config,
    pub source: LkgSource,
}

/// Reads the last-known-good snapshot and decodes it onto `cfg`
/// (`loadLastKnownGoodUserConfig`, lkg.go:26). A missing file, an unreadable
/// file, or invalid TOML returns an error and leaves `cfg` untouched.
pub fn load_last_known_good_user_config(
    cfg: &mut Config,
    binding: &RootEnv,
) -> Result<(), LkgError> {
    let path = binding.last_known_good_config_path();
    if path.as_os_str().is_empty() {
        return Err(LkgError::Unavailable);
    }
    let bytes = match read_file_utf8(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(LkgError::Unavailable),
        Err(error) => {
            return Err(LkgError::Read {
                message: error.to_string(),
            });
        }
    };
    let text = String::from_utf8(bytes).map_err(|error| LkgError::Invalid {
        reason: error.to_string(),
    })?;
    let delta: LayerDelta = toml::from_str(&text).map_err(|error| LkgError::Invalid {
        reason: error.to_string(),
    })?;
    // Merge the snapshot onto the receiver the same way the edit path decodes
    // one file; array-of-tables lists replace wholesale, and the cross-source
    // name merge belongs to the startup layered loader.
    delta.apply(cfg, false);
    if let Some(providers) = delta.providers {
        cfg.providers = providers;
    }
    if let Some(plugins) = delta.plugins {
        cfg.plugins = plugins;
    }
    Ok(())
}

/// Recovers after a broken user layer (load.go:107-125). The snapshot is tried
/// before defaults: when it validates its values win; otherwise defaults are
/// held. Either way the broken original's parse identity is attached so a
/// save cannot clobber it.
pub fn recover_user_config(
    binding: &RootEnv,
    broken_path: &Path,
    parse_error: &toml::de::Error,
) -> LkgRecovery {
    let mut snapshot = Config::builtin_defaults();
    match load_last_known_good_user_config(&mut snapshot, binding) {
        Ok(()) => {
            snapshot.edit_load_error = Some(as_unparsed_file(
                broken_path,
                parse_error,
                RECOVERED_SNAPSHOT,
            ));
            LkgRecovery {
                cfg: snapshot,
                source: LkgSource::Snapshot,
            }
        }
        Err(_) => {
            let mut defaults = Config::builtin_defaults();
            defaults.edit_load_error = Some(as_unparsed_file(
                broken_path,
                parse_error,
                RECOVERED_DEFAULTS,
            ));
            LkgRecovery {
                cfg: defaults,
                source: LkgSource::Defaults,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn binding(home: &std::path::Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert(
                "APPDATA".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        RootEnv {
            env: DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn parse_error_of(text: &str) -> toml::de::Error {
        toml::from_str::<LayerDelta>(text).expect_err("fixture must not parse")
    }

    #[test]
    fn broken_user_toml_recovers_the_snapshot_not_the_defaults() {
        // Order pin: the snapshot is consulted before defaults. A valid LKG
        // value must win over the built-in default_model; swapping the two
        // branches would leave the default and fail this assertion.
        let dir = TempDir::new().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let binding = binding(&home);

        let broken = home.join("config.toml");
        std::fs::write(&broken, "[broken\n").unwrap();
        let lkg = binding.last_known_good_config_path();
        std::fs::create_dir_all(lkg.parent().unwrap()).unwrap();
        std::fs::write(&lkg, "default_model = \"from-lkg\"\n").unwrap();

        let error = parse_error_of("[broken\n");
        let recovery = recover_user_config(&binding, &broken, &error);

        assert_eq!(recovery.source, LkgSource::Snapshot);
        assert_eq!(recovery.cfg.default_model, "from-lkg");
        // The parse identity still rides a snapshot recovery.
        let unparsed = recovery.cfg.unparsed().expect("identity carried");
        assert_eq!(unparsed.recovered, RECOVERED_SNAPSHOT);
        assert!(unparsed.path.ends_with("config.toml"));
    }

    #[test]
    fn missing_snapshot_falls_back_to_defaults_and_keeps_the_identity() {
        let dir = TempDir::new().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let binding = binding(&home);

        let broken = home.join("config.toml");
        std::fs::write(&broken, "[broken\n").unwrap();

        let error = parse_error_of("[broken\n");
        let recovery = recover_user_config(&binding, &broken, &error);

        assert_eq!(recovery.source, LkgSource::Defaults);
        assert_eq!(
            recovery.cfg.default_model,
            crate::model::DEFAULT_DEFAULT_MODEL
        );
        let unparsed = recovery.cfg.unparsed().expect("identity carried");
        assert_eq!(unparsed.recovered, RECOVERED_DEFAULTS);
    }

    #[test]
    fn an_invalid_snapshot_falls_back_to_defaults() {
        let dir = TempDir::new().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let binding = binding(&home);

        let broken = home.join("config.toml");
        std::fs::write(&broken, "[broken\n").unwrap();
        let lkg = binding.last_known_good_config_path();
        std::fs::create_dir_all(lkg.parent().unwrap()).unwrap();
        std::fs::write(&lkg, "[also-broken\n").unwrap();

        let error = parse_error_of("[broken\n");
        let recovery = recover_user_config(&binding, &broken, &error);

        assert_eq!(recovery.source, LkgSource::Defaults);
        assert!(recovery.cfg.unparsed().is_some());
    }

    #[test]
    fn a_valid_snapshot_decodes_without_an_unparsed_identity() {
        // A healthy snapshot load is not a parse failure on its own: decoding
        // it directly leaves no `edit_load_error` attached.
        let dir = TempDir::new().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let binding = binding(&home);
        let lkg = binding.last_known_good_config_path();
        std::fs::create_dir_all(lkg.parent().unwrap()).unwrap();
        std::fs::write(&lkg, "default_model = \"from-lkg\"\n").unwrap();

        let mut cfg = Config::builtin_defaults();
        load_last_known_good_user_config(&mut cfg, &binding).expect("valid snapshot");
        assert_eq!(cfg.default_model, "from-lkg");
        assert!(cfg.unparsed().is_none());
    }
}
