//! 产品主二进制：子命令分发与模块装配

mod app;
mod cli;
mod command;
mod config;
mod host;
mod io;
mod orch;

use std::env;
use std::error::Error;
use std::process::ExitCode;

use tui_adapter::{AdapterSpec, AdapterStartError};

use crate::cli::{Command, parse_args, print_help};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("agent-tui: {error}");
            if let Some(AdapterStartError::Handshake { stderr, .. }) =
                error.downcast_ref::<AdapterStartError>()
            {
                for line in stderr {
                    eprintln!("  adapter: {line}");
                }
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    // 启动时先捕获一次本地时区：界面渲染的偏移与注入时间的兜底都取自这里
    let local_time = host::clock::LocalTime::capture();
    let mut args: Vec<String> = env::args().skip(1).collect();
    loop {
        match parse_args(&args)? {
            Command::Help => {
                print_help();
                return Ok(());
            }
            Command::Version => {
                println!("agent-tui {}", env!("CARGO_PKG_VERSION"));
                println!("protocol {}", tui_protocol::ProtocolVersion::CURRENT.major);
                return Ok(());
            }
            Command::Smoke => {
                command::smoke::run()?;
                println!("smoke ok");
                return Ok(());
            }
            Command::Demo => return command::demo::run(),
            Command::Adapter {
                spec,
                config,
                kernel,
                #[cfg(feature = "media")]
                image_protocol,
            } => {
                let startup = config::startup::load();
                for warning in &startup.warnings {
                    eprintln!("agent-tui: {warning}");
                }
                if let Some(id) = kernel {
                    let Some(launch) = startup.launch(&id) else {
                        let available = if startup.groups.is_empty() {
                            "no startup profiles found".to_owned()
                        } else {
                            format!(
                                "available: {}",
                                startup
                                    .groups
                                    .iter()
                                    .map(|group| group.id.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        };
                        return Err(format!("unknown kernel `{id}` ({available})").into());
                    };
                    args = apply_launch(launch)?;
                    continue;
                }
                let loaded = config::load(config.as_deref());
                for warning in &loaded.warnings {
                    eprintln!("agent-tui: {warning}");
                }
                let spec = spec.or_else(|| {
                    let command = loaded.config.adapter.command.clone()?;
                    Some(AdapterSpec::new(command).with_args(loaded.config.adapter.args.clone()))
                });
                let Some(spec) = spec else {
                    if startup.groups.is_empty() {
                        print_help();
                        return Ok(());
                    }
                    match app::guide::run(loaded, startup, local_time.clone())? {
                        app::ui_loop::RunOutcome::Done => return Ok(()),
                        app::ui_loop::RunOutcome::Restart(launch) => {
                            args = apply_launch(launch)?;
                            continue;
                        }
                    }
                };
                #[cfg(feature = "media")]
                let outcome =
                    app::ui_loop::run(spec, loaded, startup, image_protocol, local_time.clone())?;
                #[cfg(not(feature = "media"))]
                let outcome = app::ui_loop::run(spec, loaded, startup, local_time.clone())?;
                match outcome {
                    app::ui_loop::RunOutcome::Done => return Ok(()),
                    app::ui_loop::RunOutcome::Restart(launch) => {
                        args = apply_launch(launch)?;
                        continue;
                    }
                }
            }
        }
    }
}

/// 在进程内应用启动组的 `cwd`/`env`，返回下一轮启动要重新解析的命令行参数
///
/// 重启不能再起子进程：Windows 同一控制台的输入缓冲区会被父进程留在 stdin 上的
/// 阻塞读抢走，子进程的点击和按键全收不到
#[allow(unsafe_code)]
fn apply_launch(launch: config::startup::KernelLaunch) -> Result<Vec<String>, Box<dyn Error>> {
    if let Some(cwd) = &launch.cwd {
        env::set_current_dir(cwd)
            .map_err(|error| format!("cannot switch to {}: {error}", cwd.display()))?;
    }
    // 终端已由上一轮恢复，上一轮的会话线程都已收束；此刻只剩阻塞读 stdin 的
    // 输入泵线程，不读环境变量
    for (key, value) in &launch.env {
        if key.is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
            return Err(format!("invalid environment variable `{key}` in startup profile").into());
        }
        unsafe { env::set_var(key, value) };
    }
    Ok(launch.args)
}
