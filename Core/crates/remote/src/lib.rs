//! SSH transport for remote hosts: dial, authentication, the jump chain, and
//! host-key trust. Maps to the reference `internal/platform/remote`.
//!
//! Admitted by ADR 0006 and deliberately empty today. The host book it dials
//! from stays in reasonix-config, which owns the single config writer, and
//! russh enters the graph with the dialer instead of ahead of it. Two
//! invariants travel with whatever lands here: an entry names environment
//! variables for its secrets and never holds one, and a target's credential is
//! never handed to a jump host upstream of it.
#![forbid(unsafe_code)]
