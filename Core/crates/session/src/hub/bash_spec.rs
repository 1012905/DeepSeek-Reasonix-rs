//! The `[sandbox]`/`[tools.shell]` projection (HOST-103): the confinement facts a
//! stored configuration carries onto the spec one bash launch runs under, so
//! every frontend's shell tool is confined by the same declared roots rather
//! than each composing its own. Plain values in, spec out: this crate may not
//! reach the config crate, so the composition root reads its own sections.

use std::collections::BTreeMap;

use reasonix_safety::sandbox::{Spec, default_engine};

/// The stored facts one bash spec is built from (Go `resolveToolEnvironment`'s
/// inputs, `assembly/boot/tool_environment.go:75`).
pub struct BashSpecFacts<'a> {
    /// `[sandbox] bash`, normalized: `enforce` wraps launches, anything else
    /// runs them unwrapped.
    pub mode: &'a str,
    /// The directories a confined command may write (Go `WriteRootsForRoot`).
    pub write_roots: &'a [String],
    /// Paths a confined command may not read (Go `RuntimeForbidReadRoots`).
    pub forbid_read_roots: &'a [String],
    /// Device-node globs a confined command may reach (`[sandbox] allow_devices`).
    pub allow_devices: &'a [String],
    /// `[sandbox] network`: whether external egress is allowed at all.
    pub network: bool,
    /// `[tools.shell] env`, inherited by every command the tool launches.
    pub shell_env: &'a BTreeMap<String, String>,
}

/// The launch spec this configuration describes. The engine is the platform's
/// ported backend — Go's per-`GOOS` build-tag selection read as a value — so
/// where none is ported the field stays `None` and an enforcing spec fails closed
/// at the seam rather than running unconfined. The interpreter is absent: the
/// `[tools.shell]` pin is that fact's one carrier.
pub fn declared_bash_spec(facts: BashSpecFacts) -> Spec {
    Spec {
        mode: facts.mode.to_owned(),
        write_roots: facts.write_roots.to_vec(),
        forbid_read_roots: facts.forbid_read_roots.to_vec(),
        allow_devices: facts.allow_devices.to_vec(),
        network: facts.network,
        shell_env: facts.shell_env.clone(),
        engine: default_engine(),
        ..Spec::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_safety::sandbox::{MODE_ENFORCE, Shell, ShellKind, command};

    /// The projection with only the mode and the roots declared: the other facts
    /// are empty, which is what a config that names no `[sandbox]` carries.
    fn facts(mode: &str, write_roots: &[String]) -> Spec {
        declared_bash_spec(BashSpecFacts {
            mode,
            write_roots,
            forbid_read_roots: &[],
            allow_devices: &[],
            network: true,
            shell_env: &BTreeMap::new(),
        })
    }

    fn bash() -> Shell {
        Shell {
            kind: ShellKind::Bash,
            path: String::from("/bin/bash"),
            ..Shell::default()
        }
    }

    #[test]
    fn every_declared_fact_reaches_the_spec_it_constrains() {
        let mut shell_env = BTreeMap::new();
        shell_env.insert("LANG".to_owned(), "C".to_owned());
        let roots = vec![String::from("/srv/project")];
        let denied = vec![String::from("/home/user/.ssh")];
        let devices = vec![String::from("/dev/null")];
        let spec = declared_bash_spec(BashSpecFacts {
            mode: MODE_ENFORCE,
            write_roots: &roots,
            forbid_read_roots: &denied,
            allow_devices: &devices,
            network: false,
            shell_env: &shell_env,
        });
        assert!(spec.enforce());
        assert_eq!(spec.write_roots, roots);
        assert_eq!(spec.forbid_read_roots, denied);
        assert_eq!(spec.allow_devices, devices);
        assert!(!spec.network, "a shut network stays shut");
        assert_eq!(spec.shell_env, shell_env);
        assert!(
            spec.shell.path.is_empty(),
            "the interpreter has one carrier: the shell pin"
        );
    }

    /// The invariant the whole row turns on. A spec projected as enforcing must
    /// still be refused where nothing can wrap it: installing the platform's
    /// engine hands the wrap decision to a backend that answers with the launch
    /// unwrapped when it cannot confine, never with a silent unconfined run.
    #[test]
    fn an_enforcing_spec_confines_or_hands_the_refusal_back_never_both() {
        let spec = facts(MODE_ENFORCE, &[String::from("/srv/project")]);
        let installed = cfg!(any(target_os = "linux", target_os = "macos"));
        assert_eq!(
            spec.engine.is_some(),
            installed,
            "the engine is the backend this platform has, and no other"
        );
        let (argv, wrapped) = command(&spec, &bash(), "echo hi");
        if wrapped {
            assert_ne!(
                argv,
                bash().argv("echo hi"),
                "a wrapped launch is not the bare interpreter argv"
            );
        } else {
            assert_eq!(
                argv,
                bash().argv("echo hi"),
                "unwrapped leaves the caller's fail-closed rule to apply"
            );
        }
    }

    #[test]
    fn an_off_configuration_asks_for_no_confinement() {
        let roots = [String::from("/srv/project")];
        let spec = facts("off", &roots);
        assert!(!spec.enforce(), "off is not enforce under another name");
        // The roots are still carried: they describe the session, and the mode
        // alone decides whether anything binds them.
        assert_eq!(spec.write_roots, roots);
        let (argv, wrapped) = command(&spec, &bash(), "echo hi");
        assert!(!wrapped, "an off spec never consults the engine");
        assert_eq!(argv, bash().argv("echo hi"));
    }
}
