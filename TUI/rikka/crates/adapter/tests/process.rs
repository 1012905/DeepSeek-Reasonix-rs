//! Adapter startup failures against real processes.

use std::time::Duration;

use tui_adapter::{AdapterOptions, AdapterSpec, AdapterStartError, start};

#[cfg(unix)]
fn silent_process() -> AdapterSpec {
    AdapterSpec::new("sh").with_args(["-c", "sleep 1"])
}

#[cfg(windows)]
fn silent_process() -> AdapterSpec {
    AdapterSpec::new("cmd").with_args(["/C", "ping -n 2 127.0.0.1 >nul"])
}

#[cfg(unix)]
fn noisy_process() -> AdapterSpec {
    AdapterSpec::new("sh").with_args(["-c", "echo adapter-diag >&2; sleep 2"])
}

#[cfg(windows)]
fn noisy_process() -> AdapterSpec {
    AdapterSpec::new("cmd").with_args(["/C", "echo adapter-diag 1>&2 & ping -n 3 127.0.0.1 >nul"])
}

#[test]
fn empty_command_is_rejected_before_spawn() {
    let error = start(
        &AdapterSpec::new("   "),
        AdapterOptions {
            handshake_timeout: Duration::from_millis(200),
            ..AdapterOptions::default()
        },
    )
    .err()
    .expect("invalid spec");
    assert!(error.to_string().contains("adapter command is empty"));
}

#[test]
fn a_process_without_handshake_times_out() {
    let options = AdapterOptions {
        handshake_timeout: Duration::from_millis(300),
        ..AdapterOptions::default()
    };
    let error = start(&silent_process(), options).err().expect("timeout");
    let text = error.to_string();
    assert!(text.contains("initialize timed out"), "{text}");
}

#[test]
fn handshake_failure_carries_adapter_stderr_tail() {
    let options = AdapterOptions {
        handshake_timeout: Duration::from_millis(600),
        ..AdapterOptions::default()
    };
    let error = start(&noisy_process(), options).err().expect("timeout");
    let AdapterStartError::Handshake { stderr, .. } = &error else {
        panic!("expected handshake failure, got {error}");
    };
    assert!(
        stderr.iter().any(|line| line.contains("adapter-diag")),
        "{stderr:?}"
    );
    assert!(!error.to_string().contains("adapter-diag"), "{error}");
}

#[test]
fn a_missing_program_reports_io() {
    let spec = AdapterSpec::new("definitely-not-an-executable-agent-tui");
    let error = start(&spec, AdapterOptions::default())
        .err()
        .expect("spawn failure");
    assert!(error.to_string().contains("adapter io"), "{error}");
}

#[test]
fn options_default_to_ten_second_handshake() {
    let options = AdapterOptions::default();
    assert_eq!(options.handshake_timeout, Duration::from_secs(10));
    assert_eq!(options.command_timeout, Duration::from_secs(10));
    assert_eq!(options.attach_timeout, Duration::from_secs(30));
}
