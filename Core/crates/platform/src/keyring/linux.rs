//! The Linux Secret Service backend: `secret-tool` (libsecret-tools) as a bounded
//! subprocess (ADR 0009).
//!
//! The oracle binds D-Bus in pure Go, so what is ported here is its *answers*
//! rather than its transport: the attribute pair it searches
//! (`service`/`username`), an empty secret read as absence, and a service failure
//! read as unavailability. `secret-tool` distinguishes those two without an exit
//! code, by whether it wrote anything to stderr, which is what `libsecret`'s own
//! tool source does.

use super::{CredentialRunner, Invocation, KeyringState, ToolReply, tool_env};

const SECRET_TOOL: &str = "secret-tool";
/// The attribute names the oracle stores Reasonix secrets under.
const SERVICE_ATTRIBUTE: &str = "service";
const USERNAME_ATTRIBUTE: &str = "username";

/// Probes one Secret Service item for an env key.
pub fn probe(runner: &dyn CredentialRunner, service: &str, account: &str) -> KeyringState {
    let call = read_call(&reasonix_core::secrets::process_env(), service, account);
    match runner.run(&call) {
        Some(reply) => classify_read(&reply),
        None => KeyringState::Unavailable,
    }
}

/// Seeds one item. The secret is stdin, which is also how the tool takes it.
pub fn store(
    runner: &dyn CredentialRunner,
    service: &str,
    account: &str,
    secret: &str,
) -> Result<(), String> {
    let call = write_call(
        &reasonix_core::secrets::process_env(),
        service,
        account,
        secret,
    );
    match runner.run(&call) {
        Some(reply) => classify_write(&reply),
        None => Err("could not start secret-tool".to_owned()),
    }
}

/// Removes every item matching the pair. A missing item is benign.
pub fn erase(runner: &dyn CredentialRunner, service: &str, account: &str) -> KeyringState {
    let call = erase_call(&reasonix_core::secrets::process_env(), service, account);
    match runner.run(&call) {
        Some(reply) => classify_erase(&reply),
        None => KeyringState::Unavailable,
    }
}

/// The read: the same two attribute pairs the oracle's search map carries.
pub fn read_call(ambient: &[String], service: &str, account: &str) -> Invocation {
    Invocation {
        program: SECRET_TOOL,
        argv: attributes("lookup", service, account),
        env: tool_env(ambient),
        stdin: None,
    }
}

/// The write. The label is what a password manager shows a person, so it names
/// the key rather than the secret.
pub fn write_call(ambient: &[String], service: &str, account: &str, secret: &str) -> Invocation {
    let mut argv = vec!["store".to_owned(), format!("--label=Reasonix {account}")];
    argv.extend(attribute_pairs(service, account));
    Invocation {
        program: SECRET_TOOL,
        argv,
        env: tool_env(ambient),
        // The tool reads the secret to EOF and stores every byte of it, so no
        // newline may be appended here.
        stdin: Some(secret.as_bytes().to_vec()),
    }
}

/// The erase, with the same operands as the read.
pub fn erase_call(ambient: &[String], service: &str, account: &str) -> Invocation {
    Invocation {
        program: SECRET_TOOL,
        argv: attributes("clear", service, account),
        env: tool_env(ambient),
        stdin: None,
    }
}

fn attributes(command: &str, service: &str, account: &str) -> Vec<String> {
    let mut argv = vec![command.to_owned()];
    argv.extend(attribute_pairs(service, account));
    argv
}

fn attribute_pairs(service: &str, account: &str) -> Vec<String> {
    vec![
        SERVICE_ATTRIBUTE.to_owned(),
        service.to_owned(),
        USERNAME_ATTRIBUTE.to_owned(),
        account.to_owned(),
    ]
}

/// The read's verdict. A non-zero answer is only an absence when the tool said
/// nothing: libsecret returns 1 both for "no such item" and for a service error,
/// and writes to stderr for the second case alone.
pub fn classify_read(reply: &ToolReply) -> KeyringState {
    if reply.stopped || !reply.stderr.is_empty() {
        return KeyringState::Unavailable;
    }
    match reply.code {
        Some(0) => {
            if reply.stdout.is_empty() {
                return KeyringState::Absent;
            }
            match String::from_utf8(reply.stdout.clone()) {
                Ok(value) if !value.trim().is_empty() => KeyringState::Found(value),
                Ok(_) => KeyringState::Absent,
                // A secret this port cannot hand to an env var is unreadable.
                Err(_) => KeyringState::Unavailable,
            }
        }
        Some(1) => KeyringState::Absent,
        _ => KeyringState::Unavailable,
    }
}

/// The write's verdict: 0 stored, anything else refused.
pub fn classify_write(reply: &ToolReply) -> Result<(), String> {
    if !reply.stopped && reply.code == Some(0) {
        Ok(())
    } else {
        Err(format!(
            "the secret service refused the store: {:?}",
            reply.code
        ))
    }
}

/// The erase's verdict. Clearing nothing is clearing succeeded.
pub fn classify_erase(reply: &ToolReply) -> KeyringState {
    if reply.stopped || !reply.stderr.is_empty() {
        return KeyringState::Unavailable;
    }
    if matches!(reply.code, Some(0) | Some(1)) {
        KeyringState::Absent
    } else {
        KeyringState::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyring::SERVICE;
    use std::sync::{Mutex, PoisonError};

    struct Canned {
        reply: ToolReply,
        calls: Mutex<Vec<Invocation>>,
    }

    impl Canned {
        fn new(reply: ToolReply) -> Self {
            Self {
                reply,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn env(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .flat_map(|call| call.env.iter().cloned())
                .collect()
        }
    }

    impl CredentialRunner for Canned {
        fn run(&self, call: &Invocation) -> Option<ToolReply> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(call.clone());
            Some(self.reply.clone())
        }
    }

    fn answered(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> ToolReply {
        ToolReply {
            code,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
            stopped: false,
        }
    }

    fn probe_with(reply: ToolReply) -> KeyringState {
        probe(&Canned::new(reply), SERVICE, "RELAY_KEY")
    }

    const AMBIENT: &[String] = &[];

    #[test]
    fn a_service_hit_is_found_with_the_bytes_it_stored() {
        assert_eq!(
            probe_with(answered(Some(0), b"sk-live-key", b"")),
            KeyringState::Found("sk-live-key".to_owned())
        );
        // The tool adds a newline only on a tty, so a stored trailing newline is
        // part of the secret and must survive the read.
        assert_eq!(
            probe_with(answered(Some(0), b"sk-key\n", b"")),
            KeyringState::Found("sk-key\n".to_owned())
        );
    }

    #[test]
    fn the_two_not_found_shapes_are_the_only_absent_verdicts() {
        // Nothing matched: exit 1 with no complaint. An empty item: exit 0 with
        // no bytes. Both are the oracle's own absent answers.
        assert_eq!(
            probe_with(answered(Some(1), b"", b"")),
            KeyringState::Absent
        );
        assert_eq!(
            probe_with(answered(Some(0), b"", b"")),
            KeyringState::Absent
        );
        assert_eq!(
            erase(
                &Canned::new(answered(Some(1), b"", b"")),
                SERVICE,
                "RELAY_KEY"
            ),
            KeyringState::Absent
        );
    }

    #[test]
    fn a_service_that_complained_is_never_an_absence() {
        for refusal in [
            answered(Some(1), b"", b"secret-tool: Could not connect"),
            answered(Some(1), b"sk-maybe", b"secret-tool: locked"),
            answered(Some(2), b"", b"usage: secret-tool lookup ..."),
            answered(Some(0), b"", b"secret-tool: warning"),
            answered(None, b"", b""),
        ] {
            assert_eq!(probe_with(refusal), KeyringState::Unavailable);
        }
        assert_eq!(
            probe_with(answered(Some(0), b"\xff\xfe", b"")),
            KeyringState::Unavailable
        );
    }

    #[test]
    fn a_stopped_child_is_never_an_absence() {
        let reply = ToolReply {
            code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stopped: true,
        };
        assert_eq!(probe_with(reply.clone()), KeyringState::Unavailable);
        assert_eq!(classify_erase(&reply), KeyringState::Unavailable);
        assert!(classify_write(&reply).is_err());
    }

    #[test]
    fn no_secret_material_crosses_the_argv_boundary() {
        const SECRET: &str = "sk-probe-secret-DO-NOT-LEAK";
        let runner = Canned::new(answered(Some(0), b"", b""));
        store(&runner, SERVICE, "RELAY_KEY", SECRET).unwrap();
        let calls = runner.calls.lock().unwrap_or_else(PoisonError::into_inner);
        let call = &calls[0];
        assert!(
            call.argv.iter().all(|arg| !arg.contains(SECRET)),
            "secret reached argv: {:?}",
            call.argv
        );
        assert_eq!(call.stdin.as_deref(), Some(SECRET.as_bytes()));
    }

    /// What the child is actually handed, read back from the recorded call: the
    /// projection, never the process environment it came from.
    #[test]
    fn the_recorded_child_environment_is_the_allow_listed_projection() {
        const ALLOWED: [&str; 5] = [
            "DBUS_SESSION_BUS_ADDRESS",
            "DISPLAY",
            "HOME",
            "XDG_RUNTIME_DIR",
            "LC_ALL",
        ];
        let runner = Canned::new(answered(Some(0), b"sk-x", b""));
        probe(&runner, SERVICE, "RELAY_KEY");
        let recorded = runner.env();
        assert_eq!(recorded, tool_env(&reasonix_core::secrets::process_env()));
        assert!(
            recorded
                .iter()
                .all(|entry| ALLOWED.contains(&entry.split('=').next().unwrap_or_default())),
            "an ambient name crossed the boundary: {recorded:?}"
        );
    }

    #[test]
    fn the_operands_name_the_oracles_own_attribute_pair() {
        let read = read_call(AMBIENT, SERVICE, "RELAY_KEY");
        assert_eq!(
            read.argv,
            vec!["lookup", "service", "reasonix", "username", "RELAY_KEY"]
        );
        assert_eq!(read.program, "secret-tool");
        assert_eq!(read.stdin, None);
        assert_eq!(
            erase_call(AMBIENT, SERVICE, "RELAY_KEY").argv,
            vec!["clear", "service", "reasonix", "username", "RELAY_KEY"]
        );
        assert_eq!(
            write_call(AMBIENT, SERVICE, "RELAY_KEY", "sk").argv,
            vec![
                "store",
                "--label=Reasonix RELAY_KEY",
                "service",
                "reasonix",
                "username",
                "RELAY_KEY"
            ]
        );
    }

    #[test]
    fn the_credential_child_gets_locators_and_no_provider_key() {
        let ambient: Vec<String> = [
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("HOME", "/home/rx"),
            ("DEEPSEEK_API_KEY", "sk-leaked"),
            ("REASONIX_AGENT_CHILD", "1"),
        ]
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
        assert_eq!(
            read_call(&ambient, SERVICE, "RELAY_KEY").env,
            vec![
                "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus".to_owned(),
                "XDG_RUNTIME_DIR=/run/user/1000".to_owned(),
                "HOME=/home/rx".to_owned(),
                "LC_ALL=C".to_owned(),
            ]
        );
        assert!(
            write_call(&ambient, SERVICE, "RELAY_KEY", "sk-leaked")
                .env
                .iter()
                .all(|entry| !entry.contains("sk-leaked"))
        );
    }

    /// Talks to the session's real Secret Service. A box with no bus, or with no
    /// `secret-tool` installed, is a skipped test rather than a red one.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_session_bus_round_trip_skips_when_it_refuses() {
        use crate::keyring::SystemRunner;
        let account = format!("reasonix-probe-test-{}", std::process::id());
        erase(&SystemRunner, SERVICE, &account);
        if store(&SystemRunner, SERVICE, &account, "probe-secret").is_err() {
            eprintln!("skipping the Secret Service roundtrip");
            return;
        }
        assert_eq!(
            probe(&SystemRunner, SERVICE, &account),
            KeyringState::Found("probe-secret".to_owned())
        );
        erase(&SystemRunner, SERVICE, &account);
        assert_eq!(
            probe(&SystemRunner, SERVICE, &account),
            KeyringState::Absent
        );
    }
}
