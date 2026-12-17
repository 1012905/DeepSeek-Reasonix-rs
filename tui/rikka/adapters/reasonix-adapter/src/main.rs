use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use reasonix_adapter::config::Config;
use reasonix_adapter::transport;

const HELP: &str = "reasonix-adapter\n\nUsage: reasonix-adapter --host-bin <PATH> [OPTIONS]\n\nSpawns the Studio host program and speaks rikka-tui's JSON-RPC over stdio.\nThe host prints its origin and credential on the first stdout line.\n\nOptions:\n      --host-bin <PATH>   reasonix-studio-host executable (required; nothing is searched for)\n      --host-home <DIR>   Data directory for the host (default: the host's own default, shared with Studio)\n      --no-gui-hook       Do not attach to a running Studio; always spawn a host\n  -h, --help              Print help\n  -V, --version           Print version\n";

enum Cli {
    Run(Config),
    Help,
    Version,
}

fn parse_args() -> Result<Cli, String> {
    let mut host_bin = None;
    let mut host_home = None;
    let mut no_gui_hook = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--host-bin" => {
                host_bin = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--host-bin requires a path".to_string())?,
                ));
            }
            "--host-home" => {
                host_home =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        "--host-home requires a directory".to_string()
                    })?));
            }
            "--no-gui-hook" => no_gui_hook = true,
            "-h" | "--help" => return Ok(Cli::Help),
            "-V" | "--version" => return Ok(Cli::Version),
            _ => return Err(format!("unknown argument `{arg}`")),
        }
    }
    let config = Config {
        host_bin: host_bin.ok_or_else(|| {
            "--host-bin is required: pass the reasonix-studio-host executable".to_string()
        })?,
        host_home,
        no_gui_hook,
    };
    config.validate()?;
    Ok(Cli::Run(config))
}

fn main() -> ExitCode {
    let config = match parse_args() {
        Ok(Cli::Run(config)) => config,
        Ok(Cli::Help) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(Cli::Version) => {
            println!("reasonix-adapter {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("reasonix-adapter: {error}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };

    tracing_subscriber::fmt()
        .with_env_filter(env::var("REASONIX_ADAPTER_LOG").unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .without_time()
        .init();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("reasonix-adapter: cannot start runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(transport::serve(config)) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("reasonix-adapter: {error}");
            ExitCode::FAILURE
        }
    }
}
