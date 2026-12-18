//! What this machine does about a newer release on its own: the user config's
//! update mode, read with the reference's fail-safe and written through the one
//! mutator that refuses a mode this build does not offer (Go `update.Mode` and
//! `update.SetMode`, `desktop_update_mode.go`).
//!
//! The mode is a user-scope key alone — a project file cannot carry it — so the
//! user config is the whole authority for what this reads, and no catalog or
//! network answer belongs anywhere in it.

use std::path::Path;

use reasonix_config::{Config, RootEnv, SaveError};

/// The modes this build offers, least to most automatic. `download` fetches and
/// verifies a newer release and leaves it waiting; none of them installs.
const MANUAL: &str = "manual";
const NOTIFY: &str = "notify";
const DOWNLOAD: &str = "download";

/// Why a mode did not land, in the classes this writer knows apart: the mode is
/// not one this build offers, or the file would not take a valid one.
pub(crate) enum ModeError {
    /// A mode the config refused; its own account. Nothing was written.
    Invalid(String),
    /// A valid mode the user config could not be saved with.
    Save(SaveError),
}

/// The mode as this machine behaves: a file the kernel cannot read answers
/// `manual`, because an unreadable config must never turn background work on;
/// a config that reads with no choice stored, and a hand-edited value outside
/// the three, both answer `notify`, which is the posture nobody picked is taken
/// to mean.
pub(crate) fn read(path: &Path) -> &'static str {
    // The strict read separates the answers: an absent file is the defaults, one
    // that will not parse is a failure. Go recovers a parse failure to defaults,
    // so it reads `notify`; this key authorizes background work, so it stays inert.
    let Ok(config) = Config::load_for_edit_strict(path) else {
        return MANUAL;
    };
    match chosen(&config.desktop.update_mode) {
        Some(mode) => mode,
        None => NOTIFY,
    }
}

/// Records the mode the window chose (Go `SetMode`): the tolerant load, the
/// mutator's refusal of anything outside the three, then the save. A file that
/// needs repairing is never overwritten with the recovered defaults.
pub(crate) fn write(path: &Path, binding: &RootEnv, mode: &str) -> Result<(), ModeError> {
    let mut config = Config::load_for_edit(path);
    config
        .set_desktop_update_mode(mode)
        .map_err(|error| ModeError::Invalid(error.to_string()))?;
    config.save_to_in(binding, path).map_err(ModeError::Save)
}

/// The stored choice, or none for a value this build does not offer
/// (Go `chosenUpdateMode`).
fn chosen(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        MANUAL => Some(MANUAL),
        NOTIFY => Some(NOTIFY),
        DOWNLOAD => Some(DOWNLOAD),
        _ => None,
    }
}
