//! Resolved filesystem context for the bootstrap run.

use std::path::PathBuf;

use crate::target::DATA_ROOT_DIR;

/// Home, shell-data roots, and the programs directory this run reads and
/// writes. Paths are resolved once so tests can point every root at a temp dir.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootEnv {
    pub home: PathBuf,
    pub appdata: PathBuf,
    pub local_appdata: PathBuf,
    pub programs_dir: PathBuf,
    pub data_root: PathBuf,
}

impl BootEnv {
    pub fn new(home: PathBuf, appdata: PathBuf, local_appdata: PathBuf) -> Self {
        let programs_dir = local_appdata.join("Programs");
        let data_root = home.join(DATA_ROOT_DIR);
        Self {
            home,
            appdata,
            local_appdata,
            programs_dir,
            data_root,
        }
    }

    /// Resolves roots from the process environment, honoring an explicit home
    /// override. An explicit `--home` reroutes the shell-data roots under that
    /// home so an isolated run never touches the real machine's AppData;
    /// otherwise Windows `APPDATA` / `LOCALAPPDATA` win, with home-relative
    /// defaults off Windows.
    pub fn resolve(home_override: Option<&std::path::Path>) -> Self {
        let home = home_override
            .map(PathBuf::from)
            .or_else(|| std::env::var("USERPROFILE").ok().map(PathBuf::from))
            .or_else(|| std::env::var("HOME").ok().map(PathBuf::from))
            .expect("neither USERPROFILE, HOME, nor --home is set");
        let (appdata, local_appdata) = match home_override {
            Some(_) => (
                home.join("AppData").join("Roaming"),
                home.join("AppData").join("Local"),
            ),
            None => (
                std::env::var("APPDATA")
                    .ok()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Roaming")),
                std::env::var("LOCALAPPDATA")
                    .ok()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join("AppData").join("Local")),
            ),
        };
        Self::new(home, appdata, local_appdata)
    }
}
