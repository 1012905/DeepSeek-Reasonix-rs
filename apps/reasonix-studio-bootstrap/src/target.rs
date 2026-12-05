//! Identity of the 0.10.0 Rust target and the legacy lines it replaces.
//!
//! These values are the post-rebrand contract: the 0.3.0 / 0.9.0 line shipped
//! under `com.esengine.reasonix-studio` / `Reasonix Studio`, while the Rust
//! target uses its own identifier and product name, so same-identifier
//! in-place upgrade is impossible and this bootstrap is the migration path.

/// 0.10.0 target product name shown in the registry and the start menu.
pub const TARGET_PRODUCT_NAME: &str = "Reasonix Studio (Rust)";

/// 0.10.0 target bundle identifier (release contract; not read from the
/// registry at detection time).
#[allow(dead_code)]
pub const TARGET_IDENTIFIER: &str = "io.github.1012905.reasonix-rs-studio";

/// Leaf directory under `%LOCALAPPDATA%\Programs` for the target install.
pub const TARGET_INSTALL_DIR_NAME: &str = "Reasonix Studio (Rust)";

/// Target GUI executable inside the install directory.
pub const TARGET_APP_EXE_NAME: &str = "Reasonix Studio (Rust).exe";

/// Legacy product name shared by the 0.3.0 and 0.9.0 lines.
pub const LEGACY_PRODUCT_NAME: &str = "Reasonix Studio";

/// Home data root for the Rust target (`~/.reasonix-rs`).
pub const DATA_ROOT_DIR: &str = ".reasonix-rs";

/// CLI binary that owns the `import --from` contract.
pub const CLI_BIN: &str = "reasonix-rs";

/// Upstream uninstaller executable name (Electron/NSIS packaging).
pub const UPSTREAM_UNINSTALL_EXE: &str = "Uninstall Reasonix Studio.exe";
