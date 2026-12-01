//! User config save-by-patch (CONFIG-030, `docs/contracts/config.md` §15.5).
//!
//! Parity target: `internal/contract/config/preserve.go` plus
//! `preserve_known.go`. A user-scope save rewrites only the keys whose rendered
//! value changed and keeps every other byte, including comments, so a hand
//! written config survives a settings change it did not ask for.
