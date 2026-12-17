//! Minimal conformance adapter: handshake, sessions, turns and events over
//! NDJSON stdio.

mod profile;
mod server;

use std::collections::BTreeSet;
use std::env;
use std::error::Error;
use std::process::ExitCode;

use tui_model::AdapterInfo;
use tui_protocol::{InitializeResult, Limits, ProtocolVersion};

use crate::profile::Profile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    BadFrame,
    HangInit,
    CrashAfterInit,
    MajorMismatch,
}

impl Fault {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "bad-frame" => Ok(Self::BadFrame),
            "hang-init" => Ok(Self::HangInit),
            "crash-after-init" => Ok(Self::CrashAfterInit),
            "major-mismatch" => Ok(Self::MajorMismatch),
            other => Err(format!("unknown fault `{other}`")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub profile: Profile,
    pub disabled: BTreeSet<String>,
    pub chunk_delay_ms: u64,
    pub inflight_limit: Option<u32>,
    pub fault: Option<Fault>,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Serve,
    PrintCapabilities,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mock-adapter: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let (action, config) = parse_args(env::args().skip(1).collect())?;
    match action {
        Action::Help => {
            print_help();
            Ok(())
        }
        Action::PrintCapabilities => {
            let result = initialized(&config);
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(())
        }
        Action::Serve => server::serve(&config),
    }
}

fn parse_args(args: Vec<String>) -> Result<(Action, Config), String> {
    let mut profile = Profile::Full;
    let mut disabled = BTreeSet::new();
    let mut chunk_delay_ms = 0u64;
    let mut inflight_limit = None;
    let mut fault = None;
    let mut serve = false;
    let mut print_capabilities = false;
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "--serve" => serve = true,
            "--print-capabilities" => print_capabilities = true,
            "--profile" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--profile requires a value".to_owned())?;
                profile = Profile::parse(value)?;
            }
            "--disable" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--disable requires a capability id".to_owned())?;
                profile::validate_disable(value)?;
                disabled.insert(value.clone());
            }
            "--chunk-delay-ms" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--chunk-delay-ms requires a number".to_owned())?;
                chunk_delay_ms = value
                    .parse()
                    .map_err(|_| format!("invalid chunk delay `{value}`"))?;
            }
            "--inflight-limit" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--inflight-limit requires a number".to_owned())?;
                let limit = value
                    .parse::<u32>()
                    .map_err(|_| format!("invalid inflight limit `{value}`"))?;
                if limit == 0 {
                    return Err("--inflight-limit must be greater than zero".to_owned());
                }
                inflight_limit = Some(limit);
            }
            "--fault" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--fault requires a name".to_owned())?;
                fault = Some(Fault::parse(value)?);
            }
            "-h" | "--help" => {
                return Ok((
                    Action::Help,
                    Config {
                        profile,
                        disabled,
                        chunk_delay_ms,
                        inflight_limit,
                        fault,
                    },
                ));
            }
            other => return Err(format!("unknown argument `{other}`; run --help")),
        }
        index += 1;
    }

    let action = match (serve, print_capabilities) {
        (true, false) => Action::Serve,
        (false, true) => Action::PrintCapabilities,
        (false, false) => Action::Help,
        (true, true) => {
            return Err("--serve and --print-capabilities cannot be combined".to_owned());
        }
    };

    Ok((
        action,
        Config {
            profile,
            disabled,
            chunk_delay_ms,
            inflight_limit,
            fault,
        },
    ))
}

fn initialized(config: &Config) -> InitializeResult {
    let mut limits = Limits::default();
    if let Some(limit) = config.inflight_limit {
        limits.max_inflight_events_per_session = limit;
    }
    InitializeResult {
        protocol: ProtocolVersion::CURRENT,
        adapter: AdapterInfo {
            id: "mock".to_owned(),
            name: "Mock Adapter".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        capabilities: profile::capabilities(config.profile, &config.disabled),
        limits,
    }
}

fn print_help() {
    println!("usage: mock-adapter --serve [options]");
    println!("       mock-adapter --print-capabilities [options]");
    println!();
    println!("options:");
    println!("  --profile full|core      capability profile (default: full)");
    println!("  --disable <capability>   remove one capability; repeatable");
    println!("  --chunk-delay-ms <n>     delay between streamed chunks");
    println!("  --inflight-limit <n>     advertised per-session in-flight event limit");
    println!(
        "  --fault <name>           bad-frame | hang-init | crash-after-init | major-mismatch"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_profile_and_disables() {
        let (action, config) = parse_args(vec![
            "--serve".to_owned(),
            "--profile".to_owned(),
            "core".to_owned(),
            "--disable".to_owned(),
            "commands.invoke".to_owned(),
        ])
        .unwrap();
        assert_eq!(action, Action::Serve);
        assert_eq!(config.profile, Profile::Core);
        assert!(config.disabled.contains("commands.invoke"));
    }

    #[test]
    fn unknown_capability_is_rejected() {
        let error = parse_args(vec![
            "--print-capabilities".to_owned(),
            "--disable".to_owned(),
            "nope".to_owned(),
        ])
        .unwrap_err();
        assert!(error.contains("unknown capability"));
    }

    #[test]
    fn serve_and_print_conflict() {
        let error = parse_args(vec![
            "--serve".to_owned(),
            "--print-capabilities".to_owned(),
        ])
        .unwrap_err();
        assert!(error.contains("cannot be combined"));
    }
}
