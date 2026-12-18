//! Adapter process supervision and stdio transport.
//!
//! The shell never sees a concrete agent: it owns model commands, events and
//! typed replies. This crate turns one child process into those channels.

mod flow;
mod runtime;

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;
use tui_protocol::{ClientInfo, Limits};

pub use runtime::{AdapterHandle, start};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterSpec {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
}

impl AdapterSpec {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            cwd: None,
        }
    }

    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn validate(&self) -> Result<(), AdapterStartError> {
        if self.command.trim().is_empty() {
            return Err(AdapterStartError::InvalidSpec("adapter command is empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct AdapterOptions {
    pub client: ClientInfo,
    pub limits: Limits,
    pub handshake_timeout: Duration,
    pub command_timeout: Duration,
    pub attach_timeout: Duration,
}

impl Default for AdapterOptions {
    fn default() -> Self {
        Self {
            client: ClientInfo {
                name: "agent-tui".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
            limits: Limits::default(),
            handshake_timeout: Duration::from_secs(10),
            command_timeout: Duration::from_secs(10),
            attach_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Error)]
pub enum AdapterStartError {
    #[error("adapter io: {0}")]
    Io(#[from] io::Error),
    #[error("adapter process is missing its {0} pipe")]
    MissingPipe(&'static str),
    #[error("invalid adapter spec: {0}")]
    InvalidSpec(&'static str),
    /// `stderr` holds the adapter's last lines before the failed handshake.
    #[error("adapter handshake failed: {message}")]
    Handshake {
        message: String,
        stderr: Vec<String>,
    },
    #[error("adapter protocol: {0}")]
    Protocol(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_command_is_rejected() {
        let spec = AdapterSpec::new("   ");
        assert!(matches!(
            spec.validate(),
            Err(AdapterStartError::InvalidSpec(_))
        ));
    }

    #[test]
    fn spec_builder_keeps_order() {
        let spec = AdapterSpec::new("mock-adapter")
            .with_args(["--serve", "--verbose"])
            .with_cwd(".");
        assert_eq!(spec.args, vec!["--serve", "--verbose"]);
        assert!(spec.cwd.is_some());
    }
}
