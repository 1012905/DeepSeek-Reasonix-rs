//! Bringing a provider entry still shaped the way the project shipped it up to
//! the preset that replaced that shape (CONFIG-017 residual).
//!
//! Parity target: `internal/contract/config/preset_upgrade.go`. An entry whose
//! catalog, window, default and kind still match a shipped shape is ours to
//! move forward; anything the user curated is theirs, and curation is the one
//! thing an upgrade must never overwrite.
