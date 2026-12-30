//! The `[secrets] protect_sensitive_files` toggle has one process-global, and
//! it is the one the read deny list acts on (PATHS-022).

#[test]
fn the_protect_toggle_defaults_closed_and_round_trips() {
    assert!(
        !reasonix_tools::builtin::protect_sensitive_files(),
        "the inherited default is off"
    );

    let was = reasonix_tools::builtin::protect_sensitive_files();
    reasonix_tools::builtin::set_protect_sensitive_files(!was);
    assert_eq!(reasonix_tools::builtin::protect_sensitive_files(), !was);
    reasonix_tools::builtin::set_protect_sensitive_files(was);
    assert_eq!(reasonix_tools::builtin::protect_sensitive_files(), was);
}
