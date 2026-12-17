//! 命令行：子命令、适配器参数与帮助文案

use std::env;
use std::path::PathBuf;

#[cfg(feature = "media")]
use crate::config::ImageProtocolSetting;
use tui_adapter::AdapterSpec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Version,
    Smoke,
    Demo,
    Adapter {
        spec: Option<AdapterSpec>,
        config: Option<PathBuf>,
        kernel: Option<String>,
        #[cfg(feature = "media")]
        image_protocol: Option<ImageProtocolSetting>,
    },
}

pub(crate) fn parse_args(args: &[String]) -> Result<Command, String> {
    let Some(first) = args.first() else {
        return parse_run(args);
    };
    match first.as_str() {
        "-h" | "--help" => Ok(Command::Help),
        "-V" | "--version" => Ok(Command::Version),
        "--smoke" => Ok(Command::Smoke),
        "--demo" => Ok(Command::Demo),
        _ => parse_run(args),
    }
}

fn parse_run(args: &[String]) -> Result<Command, String> {
    #[cfg(feature = "media")]
    let mut image_protocol = None;
    let mut program = None;
    let mut config = None;
    let mut kernel = None;
    let mut adapter_args = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--" => {
                if program.is_none() {
                    return Err("adapter arguments must follow --adapter <program>".to_owned());
                }
                adapter_args = args[index + 1..].to_vec();
                break;
            }
            "--config" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--config requires a path".to_owned())?;
                if value.is_empty() || value.starts_with("--") {
                    return Err("--config requires a path".to_owned());
                }
                config = Some(PathBuf::from(value));
                index += 2;
            }
            other if other.starts_with("--config=") => {
                let value = &other["--config=".len()..];
                if value.is_empty() {
                    return Err("--config requires a path".to_owned());
                }
                config = Some(PathBuf::from(value));
                index += 1;
            }
            "--adapter" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--adapter requires a program".to_owned())?;
                if value.starts_with("--") {
                    return Err("--adapter requires a program".to_owned());
                }
                program = Some(value.clone());
                index += 2;
            }
            "--kernel" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--kernel requires an id".to_owned())?;
                kernel = Some(kernel_id(value)?);
                index += 2;
            }
            other if other.starts_with("--kernel=") => {
                kernel = Some(kernel_id(&other["--kernel=".len()..])?);
                index += 1;
            }
            #[cfg(feature = "media")]
            "--image-protocol" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "--image-protocol requires a value".to_owned())?;
                image_protocol = Some(parse_image_protocol(value)?);
                index += 2;
            }
            #[cfg(feature = "media")]
            other if other.starts_with("--image-protocol=") => {
                image_protocol = Some(parse_image_protocol(&other["--image-protocol=".len()..])?);
                index += 1;
            }
            other => return Err(format!("unknown argument `{other}`; run --help")),
        }
    }
    Ok(Command::Adapter {
        spec: program.map(|program| AdapterSpec::new(program).with_args(adapter_args)),
        config,
        kernel,
        #[cfg(feature = "media")]
        image_protocol,
    })
}

fn kernel_id(value: &str) -> Result<String, String> {
    let id = value.trim();
    if id.is_empty()
        || id.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        || id.starts_with("--")
    {
        return Err("--kernel requires a single id".to_owned());
    }
    Ok(id.to_owned())
}

#[cfg(feature = "media")]
fn parse_image_protocol(value: &str) -> Result<ImageProtocolSetting, String> {
    ImageProtocolSetting::parse(value).ok_or_else(|| {
        format!("unknown image protocol `{value}`; expected auto|sixel|halfblocks|none")
    })
}

pub(crate) fn print_help() {
    println!("agent-tui {}", env!("CARGO_PKG_VERSION"));
    println!("usage: agent-tui [--demo | --smoke | --version | --help]");
    #[cfg(feature = "media")]
    println!(
        "       agent-tui [--config <path>] [--kernel <id>] [--image-protocol=<mode>] [--adapter <program> [-- <args>...]]"
    );
    #[cfg(not(feature = "media"))]
    println!(
        "       agent-tui [--config <path>] [--kernel <id>] [--adapter <program> [-- <args>...]]"
    );
    println!("  --demo      run the terminal heartbeat (q or esc to exit)");
    println!("  --config    read settings from this TOML file instead of the user config");
    println!(
        "  --adapter   run the product UI against an adapter process; defaults to adapter.command"
    );
    println!("  --kernel    start with a startup.toml profile id");
    #[cfg(feature = "media")]
    println!("  --image-protocol  auto|sixel|halfblocks|none");
    println!("  --smoke     run headless contract checks");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_known_commands() {
        assert_eq!(parse_args(&["--demo".to_owned()]).unwrap(), Command::Demo);
        assert_eq!(parse_args(&["--smoke".to_owned()]).unwrap(), Command::Smoke);
        assert!(matches!(
            parse_args(&[]).unwrap(),
            Command::Adapter { spec: None, .. }
        ));
        assert!(matches!(
            parse_args(&["--config".to_owned(), "x.toml".to_owned()]).unwrap(),
            Command::Adapter {
                config: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn config_path_must_not_be_empty() {
        assert!(parse_args(&["--config=".to_owned()]).is_err());
        assert!(parse_args(&["--config".to_owned(), String::new()]).is_err());
        assert!(parse_args(&["--config".to_owned(), "--adapter".to_owned()]).is_err());
    }

    #[test]
    fn kernel_option_accepts_bare_and_equals_forms() {
        let Command::Adapter { kernel, .. } =
            parse_args(&["--kernel".to_owned(), "work".to_owned()]).unwrap()
        else {
            panic!("expected adapter");
        };
        assert_eq!(kernel.as_deref(), Some("work"));

        let Command::Adapter { kernel, .. } =
            parse_args(&["--kernel=acp-opencode".to_owned()]).unwrap()
        else {
            panic!("expected adapter");
        };
        assert_eq!(kernel.as_deref(), Some("acp-opencode"));
    }

    #[test]
    fn kernel_option_rejects_missing_or_blank_ids() {
        assert!(parse_args(&["--kernel".to_owned()]).is_err());
        assert!(parse_args(&["--kernel=".to_owned()]).is_err());
        assert!(parse_args(&["--kernel".to_owned(), "--adapter".to_owned()]).is_err());
        assert!(parse_args(&["--kernel".to_owned(), "a b".to_owned()]).is_err());
    }

    #[test]
    fn adapter_command_keeps_arguments_after_separator() {
        let command = parse_args(&[
            "--adapter".to_owned(),
            "mock-adapter".to_owned(),
            "--".to_owned(),
            "--serve".to_owned(),
            "--profile".to_owned(),
            "full".to_owned(),
        ])
        .unwrap();
        let Command::Adapter { spec, .. } = command else {
            panic!("expected adapter");
        };
        let spec = spec.expect("adapter spec");
        assert_eq!(spec.command, "mock-adapter");
        assert_eq!(spec.args, vec!["--serve", "--profile", "full"]);
    }

    #[test]
    fn adapter_arguments_require_a_separator() {
        assert!(
            parse_args(&[
                "--adapter".to_owned(),
                "mock-adapter".to_owned(),
                "--serve".to_owned(),
            ])
            .is_err()
        );
        assert!(parse_args(&["--adapter".to_owned()]).is_err());
    }

    #[test]
    fn unknown_argument_is_rejected() {
        assert!(parse_args(&["--nope".to_owned()]).is_err());
    }

    #[cfg(feature = "media")]
    #[test]
    fn image_protocol_override_is_parsed_after_the_adapter() {
        let command = parse_args(&[
            "--adapter".to_owned(),
            "mock-adapter".to_owned(),
            "--image-protocol=sixel".to_owned(),
            "--".to_owned(),
            "--serve".to_owned(),
        ])
        .unwrap();
        let Command::Adapter {
            spec,
            image_protocol,
            ..
        } = command
        else {
            panic!("expected adapter");
        };
        assert_eq!(image_protocol, Some(ImageProtocolSetting::Sixel));
        assert_eq!(spec.expect("adapter spec").args, vec!["--serve"]);

        let command = parse_args(&[
            "--image-protocol".to_owned(),
            "halfblocks".to_owned(),
            "--adapter".to_owned(),
            "mock-adapter".to_owned(),
        ])
        .unwrap();
        let Command::Adapter { image_protocol, .. } = command else {
            panic!("expected adapter");
        };
        assert_eq!(image_protocol, Some(ImageProtocolSetting::Halfblocks));

        let command = parse_args(&[
            "--image-protocol=auto".to_owned(),
            "--adapter".to_owned(),
            "mock-adapter".to_owned(),
        ])
        .unwrap();
        let Command::Adapter { image_protocol, .. } = command else {
            panic!("expected adapter");
        };
        assert_eq!(
            image_protocol,
            Some(ImageProtocolSetting::Auto),
            "显式 auto 仍要覆盖配置文件"
        );
        assert!(
            parse_args(&[
                "--adapter".to_owned(),
                "mock-adapter".to_owned(),
                "--image-protocol=warp".to_owned(),
            ])
            .is_err()
        );
    }

    #[cfg(not(feature = "media"))]
    #[test]
    fn image_protocol_is_not_a_flag_without_media() {
        assert!(
            parse_args(&[
                "--adapter".to_owned(),
                "mock-adapter".to_owned(),
                "--image-protocol=sixel".to_owned(),
            ])
            .is_err()
        );
        assert!(parse_args(&["--image-protocol".to_owned(), "sixel".to_owned()]).is_err());
    }
}
