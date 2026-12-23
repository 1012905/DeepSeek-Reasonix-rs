//! Command reasonix is a config- and plugin-driven coding agent CLI.
//!
//! Rust rewrite of `reference/.../cmd/reasonix`: like the reference entry, this
//! one drives the CLI frontend directly rather than through the composition
//! root, so the kernel host — which ships no CLI verbs at all — never links
//! them (ADR-0001, host.md §6.8).

#![forbid(unsafe_code)]

mod serve_host;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = reasonix_cli::run_with_crash_capture(
        &args,
        reasonix_cli::BuildInfo::from_build(),
        &serve_host::AssemblyHost,
    );
    std::process::ExitCode::from(code.clamp(0, 255) as u8)
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_routes_through_the_cli_frontend() {
        let args = ["--version".to_string()];
        let code = reasonix_cli::run_with_build_info(&args, reasonix_cli::BuildInfo::from_build());
        assert_eq!(code, 0);
    }
}
