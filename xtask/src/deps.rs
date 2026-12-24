//! Crate dependency-direction enforcement (AGENTS.md 4.2, ADR-0001).
//!
//! "cargo xtask deps --check" walks every member manifest under "Core/crates/",
//! "Core/apps/" and "GUI/apps/", then verifies each internal edge against the
//! allowed graph.
//! It fails closed: a workspace package missing from the allowed map is an
//! error, so new crates must be registered here and in ADR-0001 first.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::manifest::{self, Manifest};

/// The test-only kit; exempt from direction rules and allowed as a
/// dev-dependency (or build-dependency) of any crate.
const TESTKIT: &str = "reasonix-testkit";

/// Every package registered in the ADR-0001 dependency graph. A dependency
/// on any of these names counts as internal even if the target manifest is
/// not part of the walked workspace, so removing a member cannot silently
/// downgrade its edges to "external".
pub const REGISTERED: &[&str] = &[
    "reasonix-core",
    "reasonix-contract",
    "reasonix-platform",
    "reasonix-config",
    "reasonix-safety",
    "reasonix-state",
    "reasonix-provider",
    "reasonix-tools",
    "reasonix-ext",
    "reasonix-remote",
    "reasonix-agent",
    "reasonix-session",
    "reasonix-cli",
    "reasonix-tui",
    "reasonix-serve",
    "reasonix-acp",
    "reasonix-assembly",
    "reasonix-rs",
    "reasonix-studio-host",
    "reasonix-studio-bootstrap",
    TESTKIT,
];

/// Dependency policy for one workspace package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Only these internal crates may be depended on.
    Allowed(&'static [&'static str]),
    /// Exempt from direction rules.
    Exempt,
    /// Not registered in the ADR-0001 graph.
    Unknown,
}

/// The allowed internal-dependency graph (ADR-0001). Keep in sync with
/// docs/adr/0001-crate-layout.md; xtask fails closed on unregistered names.
pub fn policy(name: &str) -> Policy {
    match name {
        // Layer 0: nothing below.
        "reasonix-core" => Policy::Allowed(&[]),
        // Layer 1: contracts sit on core.
        "reasonix-contract" => Policy::Allowed(&["reasonix-core"]),
        // Layer 2: platform and configuration.
        "reasonix-platform" => Policy::Allowed(&["reasonix-contract", "reasonix-core"]),
        "reasonix-config" => {
            Policy::Allowed(&["reasonix-contract", "reasonix-core", "reasonix-platform"])
        }
        // Layer 3: safety and state.
        "reasonix-safety" => {
            Policy::Allowed(&["reasonix-contract", "reasonix-core", "reasonix-platform"])
        }
        "reasonix-state" => {
            Policy::Allowed(&["reasonix-contract", "reasonix-core", "reasonix-platform"])
        }
        // Layer 4: providers, tools, extensions.
        "reasonix-provider" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-platform",
            "reasonix-safety",
        ]),
        "reasonix-tools" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-platform",
            "reasonix-safety",
        ]),
        // ext reaches provider only for the host value model the §16.4 adapter
        // maps onto: the request (`ChatCompletionRequest`/`ToolSchema`),
        // `Usage`, the streamed `Chunk`, and the catalog descriptor. It never
        // touches the HTTP client, transport, or vendor dialects. provider
        // depends only on contract/core/platform/safety and never references
        // ext, so this edge has no reverse link and forms no cycle.
        "reasonix-ext" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-platform",
            "reasonix-state",
            "reasonix-provider",
        ]),
        // ADR 0006: the SSH transport reads the [remote] host book, so it is the one
        // layer-4 crate allowed on reasonix-config. Its safety edge is admitted but
        // unused — no egress ask runs before the dial — and the crate branches on OS.
        "reasonix-remote" => Policy::Allowed(&[
            "reasonix-config",
            "reasonix-contract",
            "reasonix-core",
            "reasonix-platform",
            "reasonix-safety",
        ]),
        // Layer 5: the agent loop.
        "reasonix-agent" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-platform",
            "reasonix-safety",
            "reasonix-state",
            "reasonix-tools",
            "reasonix-provider",
        ]),
        // Layer 6: session orchestration.
        "reasonix-session" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-platform",
            "reasonix-safety",
            "reasonix-state",
            "reasonix-tools",
            "reasonix-provider",
            "reasonix-agent",
        ]),
        // Layer 7: frontends; cli dispatches to its siblings.
        "reasonix-cli" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-config",
            "reasonix-platform",
            "reasonix-safety",
            "reasonix-state",
            "reasonix-provider",
            "reasonix-tools",
            "reasonix-ext",
            "reasonix-agent",
            "reasonix-session",
            "reasonix-tui",
            "reasonix-serve",
            "reasonix-acp",
        ]),
        "reasonix-tui" | "reasonix-serve" | "reasonix-acp" => Policy::Allowed(&[
            "reasonix-contract",
            "reasonix-core",
            "reasonix-config",
            "reasonix-platform",
            "reasonix-safety",
            "reasonix-state",
            "reasonix-provider",
            "reasonix-tools",
            "reasonix-ext",
            "reasonix-agent",
            "reasonix-session",
        ]),
        // Layer 8: composition root (AGENTS.md 4.2). The CLI frontend sits
        // beside it: `cmd/reasonix` drives the CLI directly, and the kernel
        // host reaches the kernel only through this crate, so no assembly edge
        // may pull the command line back in (host.md §6.8).
        "reasonix-assembly" => Policy::Allowed(&[
            "reasonix-core",
            "reasonix-tui",
            "reasonix-serve",
            "reasonix-acp",
            "reasonix-session",
            "reasonix-agent",
            "reasonix-ext",
            "reasonix-platform",
            // The SSH transport enters the graph only here (ADR-0001 key choice 8).
            "reasonix-remote",
        ]),
        // Layer 9: binaries go through assembly; only the CLI binary names the
        // CLI frontend.
        "reasonix-rs" => Policy::Allowed(&["reasonix-assembly", "reasonix-cli"]),
        "reasonix-studio-host" => Policy::Allowed(&["reasonix-assembly"]),
        // Migration-tool binary: it drives installers and the import CLI over
        // process boundaries and links no kernel crate.
        "reasonix-studio-bootstrap" => Policy::Allowed(&[]),
        // Test-only kit.
        TESTKIT => Policy::Exempt,
        _ => Policy::Unknown,
    }
}

/// A package that must not reach a crate, however many hops its declared
/// dependencies take it there. `reasonix-studio-host` ships no CLI verbs: the
/// scheduled child runs through the scheduler entry instead (host.md §6.8), and
/// importing the command line for one entry point would bring back every
/// command it carries.
pub const FORBIDDEN_REACH: &[(&str, &str)] = &[("reasonix-studio-host", "reasonix-cli")];

/// The internal crates one package links, transitively. Only ordinary
/// dependencies count: dev and build dependencies never reach the binary.
pub fn reachable<'a>(edges: &BTreeMap<&'a str, Vec<&'a str>>, from: &str) -> HashSet<&'a str> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut queue: Vec<&str> = edges.get(from).cloned().unwrap_or_default();
    while let Some(name) = queue.pop() {
        if !seen.insert(name) {
            continue;
        }
        if let Some(next) = edges.get(name) {
            queue.extend(next.iter().copied());
        }
    }
    seen
}

/// The declared internal dependency edges of every manifest, ordinary sections
/// only.
fn link_edges<'m>(
    manifests: &'m [(PathBuf, Manifest)],
    members: &HashSet<&str>,
) -> BTreeMap<&'m str, Vec<&'m str>> {
    let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (_, manifest) in manifests {
        let mut internal: Vec<&str> = manifest
            .deps
            .iter()
            .filter(|(section, _)| section == "dependencies")
            .flat_map(|(_, deps)| deps.iter())
            .map(|dep| dep.as_str())
            .filter(|dep| members.contains(dep))
            .collect();
        internal.sort_unstable();
        internal.dedup();
        edges.insert(manifest.name.as_str(), internal);
    }
    edges
}

/// Result of checking a workspace: violations and the internal edge count.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CheckResult {
    pub violations: Vec<String>,
    pub edges: usize,
}

/// Checks the internal dependency edges of every member manifest.
pub fn check(manifests: &[(PathBuf, Manifest)]) -> CheckResult {
    let member_names: HashSet<&str> = manifests.iter().map(|(_, m)| m.name.as_str()).collect();
    let edges = link_edges(manifests, &member_names);
    let mut result = CheckResult::default();
    for (from, forbidden) in FORBIDDEN_REACH {
        if !member_names.contains(from) {
            continue;
        }
        if reachable(&edges, from).contains(forbidden) {
            result.violations.push(format!(
                "{} may not reach {} through its declared dependencies",
                from, forbidden
            ));
        }
    }
    for (path, manifest) in manifests {
        match policy(&manifest.name) {
            Policy::Exempt => {}
            Policy::Unknown => result.violations.push(format!(
                "{}: package {} is not in the ADR-0001 dependency graph; \
                 register it in xtask/src/deps.rs and docs/adr/0001-crate-layout.md",
                path.display(),
                manifest.name
            )),
            Policy::Allowed(allowed) => {
                for (section, deps) in &manifest.deps {
                    for dep in deps {
                        if !member_names.contains(dep.as_str())
                            && !REGISTERED.contains(&dep.as_str())
                        {
                            continue; // external crate: not our graph
                        }
                        if dep == TESTKIT {
                            if section == "dev-dependencies" || section == "build-dependencies" {
                                continue; // test-only kit, always allowed here
                            }
                            result.violations.push(format!(
                                "{}: {} may depend on {} only as a dev-dependency (found in {})",
                                path.display(),
                                manifest.name,
                                TESTKIT,
                                section
                            ));
                            continue;
                        }
                        result.edges += 1;
                        if !allowed.contains(&dep.as_str()) {
                            result.violations.push(format!(
                                "{}: {} may not depend on {} (section {}); allowed: {}",
                                path.display(),
                                manifest.name,
                                dep,
                                section,
                                allowed.join(", ")
                            ));
                        }
                    }
                }
            }
        }
    }
    result
}

/// Runs the dependency-direction gate over the repository workspace.
pub fn run(args: &[String]) -> ExitCode {
    match args {
        [] => {}
        [flag] if flag == "--check" => {}
        other => {
            eprintln!("xtask deps: unknown arguments: {}", other.join(" "));
            return ExitCode::from(2);
        }
    }
    let root = manifest::repo_root();
    let manifests = match manifest::workspace_manifests(&root) {
        Ok(manifests) => manifests,
        Err(err) => {
            eprintln!("xtask deps: {err}");
            return ExitCode::FAILURE;
        }
    };
    let result = check(&manifests);
    if result.violations.is_empty() {
        println!(
            "xtask deps: OK ({} manifests, {} internal edges)",
            manifests.len(),
            result.edges
        );
        ExitCode::SUCCESS
    } else {
        for violation in &result.violations {
            eprintln!("xtask deps: {violation}");
        }
        eprintln!(
            "xtask deps: FAILED ({} violation(s) over {} manifests)",
            result.violations.len(),
            manifests.len()
        );
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(name: &str, deps: &[(&str, Vec<&str>)]) -> (PathBuf, Manifest) {
        (
            PathBuf::from(format!("Cargo-{name}.toml")),
            Manifest {
                name: name.to_owned(),
                deps: deps
                    .iter()
                    .map(|(section, names)| {
                        (
                            (*section).to_owned(),
                            names.iter().map(|n| (*n).to_owned()).collect(),
                        )
                    })
                    .collect(),
            },
        )
    }

    #[test]
    fn core_depends_on_nothing() {
        let result = check(&[manifest("reasonix-core", &[])]);
        assert_eq!(result, CheckResult::default());
    }

    #[test]
    fn allowed_edges_pass() {
        let manifests = vec![
            manifest("reasonix-core", &[]),
            manifest(
                "reasonix-contract",
                &[("dependencies", vec!["reasonix-core"])],
            ),
        ];
        let result = check(&manifests);
        assert!(result.violations.is_empty());
        assert_eq!(result.edges, 1);
    }

    #[test]
    fn disallowed_edges_fail() {
        let manifests = vec![
            manifest("reasonix-core", &[]),
            manifest(
                "reasonix-contract",
                &[("dependencies", vec!["reasonix-agent"])],
            ),
        ];
        let result = check(&manifests);
        assert_eq!(result.violations.len(), 1);
        assert!(result.violations[0].contains("may not depend on reasonix-agent"));
    }

    #[test]
    fn cli_may_use_sibling_frontends() {
        let result = check(&[manifest(
            "reasonix-cli",
            &[(
                "dependencies",
                vec!["reasonix-tui", "reasonix-serve", "reasonix-acp"],
            )],
        )]);
        assert!(result.violations.is_empty());
    }

    #[test]
    fn frontends_may_not_use_cli() {
        let result = check(&[manifest(
            "reasonix-tui",
            &[("dependencies", vec!["reasonix-cli"])],
        )]);
        assert_eq!(result.violations.len(), 1);
    }

    #[test]
    fn ext_may_reach_provider_but_not_the_sibling_layers() {
        let ok = check(&[manifest(
            "reasonix-ext",
            &[("dependencies", vec!["reasonix-provider"])],
        )]);
        assert!(ok.violations.is_empty());
        for forbidden in ["reasonix-tools", "reasonix-session", "reasonix-studio-host"] {
            let bad = check(&[manifest(
                "reasonix-ext",
                &[("dependencies", vec![forbidden])],
            )]);
            assert_eq!(bad.violations.len(), 1, "{forbidden} slipped past");
        }
    }

    #[test]
    fn assembly_may_not_reach_config() {
        let result = check(&[manifest(
            "reasonix-assembly",
            &[("dependencies", vec!["reasonix-config"])],
        )]);
        assert_eq!(result.violations.len(), 1);
    }

    #[test]
    fn binaries_go_through_assembly_only() {
        let ok = check(&[manifest(
            "reasonix-rs",
            &[("dependencies", vec!["reasonix-assembly", "reasonix-cli"])],
        )]);
        assert!(ok.violations.is_empty());
        let bad = check(&[manifest(
            "reasonix-studio-host",
            &[("dependencies", vec!["reasonix-cli"])],
        )]);
        assert_eq!(bad.violations.len(), 1);
    }

    #[test]
    fn testkit_is_dev_dep_only() {
        let ok = check(&[manifest(
            "reasonix-state",
            &[("dev-dependencies", vec!["reasonix-testkit"])],
        )]);
        assert!(ok.violations.is_empty());
        let bad = check(&[manifest(
            "reasonix-state",
            &[("dependencies", vec!["reasonix-testkit"])],
        )]);
        assert_eq!(bad.violations.len(), 1);
    }

    #[test]
    fn unknown_packages_fail_closed() {
        let result = check(&[manifest("reasonix-mystery", &[])]);
        assert_eq!(result.violations.len(), 1);
        assert!(result.violations[0].contains("not in the ADR-0001 dependency graph"));
    }

    #[test]
    fn external_dependencies_are_ignored() {
        let result = check(&[manifest(
            "reasonix-core",
            &[("dependencies", vec!["serde"])],
        )]);
        assert!(result.violations.is_empty());
        assert_eq!(result.edges, 0);
    }

    #[test]
    fn no_package_depends_on_itself() {
        for name in REGISTERED {
            if let Policy::Allowed(allowed) = policy(name) {
                assert!(!allowed.contains(name), "{name} depends on itself");
            }
        }
    }

    #[test]
    fn the_host_may_not_reach_the_command_line_over_any_path() {
        let direct = check(&[
            manifest(
                "reasonix-studio-host",
                &[("dependencies", vec!["reasonix-cli"])],
            ),
            manifest("reasonix-cli", &[]),
        ]);
        assert!(
            direct
                .violations
                .iter()
                .any(|v| v.contains("may not reach reasonix-cli")),
            "a direct edge slipped past: {direct:?}"
        );
        let over_one_hop = check(&[
            manifest(
                "reasonix-studio-host",
                &[("dependencies", vec!["reasonix-assembly"])],
            ),
            manifest(
                "reasonix-assembly",
                &[("dependencies", vec!["reasonix-cli"])],
            ),
            manifest("reasonix-cli", &[]),
        ]);
        assert!(
            over_one_hop
                .violations
                .iter()
                .any(|v| v.contains("may not reach reasonix-cli")),
            "a transitive edge slipped past: {over_one_hop:?}"
        );
        let clean = check(&[
            manifest(
                "reasonix-studio-host",
                &[("dependencies", vec!["reasonix-assembly"])],
            ),
            manifest(
                "reasonix-assembly",
                &[("dependencies", vec!["reasonix-serve"])],
            ),
            manifest("reasonix-serve", &[]),
        ]);
        assert!(clean.violations.is_empty(), "{clean:?}");
    }

    #[test]
    fn the_reach_walk_follows_only_ordinary_edges() {
        let manifests = [
            manifest(
                "reasonix-studio-host",
                &[("dependencies", vec!["reasonix-assembly"])],
            ),
            manifest(
                "reasonix-assembly",
                &[("dev-dependencies", vec!["reasonix-cli"])],
            ),
            manifest("reasonix-cli", &[]),
        ];
        let members: HashSet<&str> = manifests.iter().map(|(_, m)| m.name.as_str()).collect();
        let edges = link_edges(&manifests, &members);
        assert_eq!(edges["reasonix-assembly"], Vec::<&str>::new());
        assert!(
            !reachable(&edges, "reasonix-studio-host").contains("reasonix-cli"),
            "a dev edge never links into the binary"
        );
    }

    #[test]
    fn the_shipped_workspace_keeps_the_host_off_the_command_line() {
        let root = crate::manifest::repo_root();
        let manifests = crate::manifest::workspace_manifests(&root).expect("read the workspace");
        let result = check(&manifests);
        assert!(
            result.violations.is_empty(),
            "declared edges: {:?}",
            result.violations
        );
        let members: HashSet<&str> = manifests.iter().map(|(_, m)| m.name.as_str()).collect();
        let edges = link_edges(&manifests, &members);
        let reached = reachable(&edges, "reasonix-studio-host");
        assert!(
            !reached.contains("reasonix-cli"),
            "the host links the command line: {reached:?}"
        );
        assert!(
            reached.contains("reasonix-assembly"),
            "the host no longer reaches the kernel: {reached:?}"
        );
    }
}
