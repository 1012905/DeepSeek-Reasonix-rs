//! `reasonix serve` / `reasonix web`: flag surface, refusals, and the handoff
//! to a host frontend.
//!
//! The CLI decides what argv means and which combinations are refused before a
//! socket exists. Binding, token generation, port/pid files, and the listener
//! loop belong to the process binary, which plugs in through
//! [`HostFrontend`](crate::host::HostFrontend).

use std::path::PathBuf;

use reasonix_serve::bind::open_bind_refusal;

use crate::flags::{ParsedFlags, parse, serve_specs};
use crate::host::{ServeAuth, ServeOptions};
use crate::route::{CliOutcome, Route};
use crate::text::*;

const DEFAULT_ADDR: &str = "127.0.0.1:8787";

/// `reasonix serve` / `reasonix web`.
pub(crate) fn serve_command(
    web: bool,
    rest: &[String],
    host: Option<&dyn crate::host::HostFrontend>,
) -> CliOutcome {
    let flags = parse(&serve_specs(), rest, true);
    let route = Route::Serve {
        web,
        args: rest.to_vec(),
        flags: flags.clone(),
        options: None,
    };
    if flags.help {
        return CliOutcome::new(String::new(), String::new(), 0, route);
    }
    if let Some(err) = &flags.error {
        return refuse(err.clone(), route);
    }
    if flags.value("resume").is_some() && flags.value("session-id").is_some() {
        return refuse(SERVE_RESUME_SESSION_ID_CONFLICT, route);
    }

    let broker = flags.value("provider-broker").unwrap_or("");
    let broker_file = flags.value("provider-broker-file").unwrap_or("");
    let broker_token_file = flags.value("provider-broker-token-file").unwrap_or("");
    if !broker.is_empty() && !broker_file.is_empty() {
        return refuse(BROKER_TWICE_ERROR, route);
    }
    if !broker.is_empty() && broker_token_file.is_empty() {
        return refuse(BROKER_TOKEN_FILE_ERROR, route);
    }

    // Everything this build does not implement is refused by name, before any
    // value is interpreted: a silently ignored flag would be a lie about what
    // the running server does.
    for name in [
        "model",
        "profile",
        "preset",
        "agent-composition",
        "max-steps",
        "provider-broker",
        "provider-broker-file",
        "provider-broker-token-file",
        "password",
        "password-file",
        "hash-password",
        "allow-open-network",
        "behind-proxy",
        "public-url",
        "open",
        "resume",
        "session-id",
    ] {
        if flags.changed(name) {
            return refuse(format!("--{name} is not implemented in this build"), route);
        }
    }

    let auth = match serve_auth(&flags) {
        Ok(auth) => auth,
        Err(sentence) => return refuse(sentence, route),
    };

    let addr = flags.value("addr").unwrap_or(DEFAULT_ADDR).to_owned();
    if let Err(err) = reasonix_serve::parse_listen_addr(&addr) {
        return refuse(format!("invalid --addr {addr}: {err}"), route);
    }
    // `--auth none` off loopback stays refused: this build has no
    // `--allow-open-network` to opt in, so the sentence names the remedies it
    // does have.
    let mode = if matches!(auth, ServeAuth::None) {
        reasonix_config::serve::AuthMode::None
    } else {
        reasonix_config::serve::AuthMode::Token
    };
    if let Some(refusal) = open_bind_refusal(mode, &addr, false) {
        return refuse(refusal, route);
    }

    let options = ServeOptions {
        addr,
        auth,
        dir: flags
            .value("dir")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
        page: flags.value("page").map(PathBuf::from),
        port_file: flags.value("port-file").map(PathBuf::from),
        pid_file: flags.value("pid-file").map(PathBuf::from),
    };
    let mut route = route;
    if let Route::Serve { options: slot, .. } = &mut route {
        *slot = Some(options.clone());
    }
    match host {
        Some(host) => {
            let code = host.serve(options);
            CliOutcome::new(String::new(), String::new(), code, route)
        }
        None => CliOutcome::new(String::new(), String::new(), 0, route),
    }
}

/// The `--auth` shape this build serves: `none` carries no token, `token` names
/// it at most once, and `password` is not built here. `Err` is the refusal
/// sentence.
fn serve_auth(flags: &ParsedFlags) -> Result<ServeAuth, String> {
    match flags.value("auth").unwrap_or("token") {
        "none" => {
            if flags.changed("token") {
                return Err("--token requires --auth token".to_string());
            }
            if flags.changed("token-file") {
                return Err("--token-file requires --auth token".to_string());
            }
            Ok(ServeAuth::None)
        }
        "token" => {
            let token = flags.value("token").map(str::to_owned);
            let token_file = flags.value("token-file").map(PathBuf::from);
            if token.is_some() && token_file.is_some() {
                return Err("--token and --token-file name the token twice; give one".to_string());
            }
            Ok(ServeAuth::Token { token, token_file })
        }
        "password" => Err("password authentication is not implemented in this build".to_string()),
        other => Err(format!("invalid --auth {other}; want none or token")),
    }
}

fn refuse(message: impl AsRef<str>, route: Route) -> CliOutcome {
    CliOutcome::new(
        String::new(),
        format!("{ERROR_PREFIX} {}\n", message.as_ref()),
        2,
        route,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> ParsedFlags {
        parse(
            &serve_specs(),
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            true,
        )
    }

    #[test]
    fn every_auth_shape_is_read_or_refused_before_a_socket_exists() {
        assert!(matches!(
            serve_auth(&parsed(&["--auth", "none"])),
            Ok(ServeAuth::None)
        ));
        assert!(matches!(
            serve_auth(&parsed(&[])),
            Ok(ServeAuth::Token { .. })
        ));
        assert_eq!(
            serve_auth(&parsed(&["--token", "t"])),
            Ok(ServeAuth::Token {
                token: Some("t".to_string()),
                token_file: None,
            })
        );
        assert_eq!(
            serve_auth(&parsed(&["--auth", "none", "--token", "t"])),
            Err("--token requires --auth token".to_string())
        );
        assert_eq!(
            serve_auth(&parsed(&["--auth", "none", "--token-file", "f"])),
            Err("--token-file requires --auth token".to_string())
        );
        assert_eq!(
            serve_auth(&parsed(&["--token", "t", "--token-file", "f"])),
            Err("--token and --token-file name the token twice; give one".to_string())
        );
        assert_eq!(
            serve_auth(&parsed(&["--auth", "password"])),
            Err("password authentication is not implemented in this build".to_string())
        );
        assert_eq!(
            serve_auth(&parsed(&["--auth", "bogus"])),
            Err("invalid --auth bogus; want none or token".to_string())
        );
    }
}
