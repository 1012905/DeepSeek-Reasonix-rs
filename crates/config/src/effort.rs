//! Effort and reasoning-protocol ladders (CONFIG-024, `docs/contracts/config.md` §13).
//!
//! Parity target: `internal/contract/config/effort.go` with its siblings
//! `effort_models.go`, `effort_protocol.go`, `effort_field.go`, and
//! `model_effort.go`. The request-side mapping lives in `reasonix-provider`; this
//! module is the configuration-layer ladder the CLI and the settings UI read
//! before any request is built, so it must not depend on the provider crate.
