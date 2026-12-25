//! SSH transport for remote hosts: dial, authentication, the jump chain, and
//! host-key trust. Maps to the reference `internal/platform/remote`.
//!
//! The host book it dials from stays in reasonix-config, which owns the single
//! config writer. Three invariants travel with everything that lands here: an
//! entry names environment variables for its secrets and never holds one, a
//! target's credential is never handed to a jump host upstream of it, and a
//! host-key policy that cannot verify is refused rather than silently widened.
#![forbid(unsafe_code)]

pub mod agent;
pub mod attach;
pub mod auth;
pub mod backoff;
pub mod bootstrap;
pub mod connector;
pub mod dial;
pub mod error;
pub mod exec;
pub mod execfs;
pub mod forward;
pub mod host;
pub mod keepalive;
pub mod knownhosts;
pub mod knownhosts_managed;
pub mod pool;
pub mod sftpfs;
pub mod sshconfig;
pub mod supervise;
pub mod target;
pub mod volume;
pub mod wslconn;
