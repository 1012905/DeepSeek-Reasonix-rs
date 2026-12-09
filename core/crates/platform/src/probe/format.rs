//! The model-facing `## Environment` section (paths.md §10.7).
//!
//! Parity target: `internal/platform/environment/probe.go` (`FormatSection`).
//!
//! The section renders machine-wide facts only. A workspace's version control
//! varies per project while this text sits ahead of the whole prompt, so
//! stating it here would diverge the cached prefix between any two projects
//! that disagree; it rides the turn block instead.

use std::collections::BTreeMap;

use crate::probe::resolve::redact_home;
use crate::probe::result::{ProbeResult, sort_results};
use crate::probe::{MAX_RENDERED_TOOLS, NOT_FOUND_TEXT, ProbeHost, default_os_name};

/// Renders the section, or the empty string when there is nothing to say.
pub fn format_section(
    results: &[ProbeResult],
    os_name: &str,
    shell_path: &str,
    overrides: &BTreeMap<String, String>,
    host: &ProbeHost,
) -> String {
    if results.is_empty() && overrides.is_empty() && os_name.is_empty() && shell_path.is_empty() {
        return String::new();
    }
    let mut results = results.to_vec();
    sort_results(&mut results);
    let mut out = String::from("## Environment\n\n");
    let os_name = match os_name {
        "" => &default_os_name(),
        other => other,
    };
    out.push_str(&format!("- OS: {os_name}\n"));
    if !shell_path.is_empty() {
        out.push_str(&format!(
            "- Shell used by the bash tool: {}\n",
            redact_home(shell_path, host)
        ));
    }
    let names: Vec<&String> = overrides
        .keys()
        .filter(|key| !key.trim().is_empty())
        .collect();
    if !names.is_empty() {
        out.push_str("\nConfigured tools:\n");
        let shown = names.len().min(MAX_RENDERED_TOOLS);
        for name in names.iter().take(shown) {
            out.push_str(&format!(
                "- {name}: {}\n",
                redact_home(&overrides[*name], host)
            ));
        }
        push_omitted(
            &mut out,
            names.len() - shown,
            " more configured tools omitted",
        );
    }
    if !results.is_empty() {
        out.push_str("\nDetected tools:\n");
        let found: Vec<&ProbeResult> = results.iter().filter(|r| r.found).collect();
        let shown = found.len().min(MAX_RENDERED_TOOLS);
        for result in found.iter().take(shown) {
            let output = match result.output.as_str() {
                "" => "available",
                other => other,
            };
            out.push_str(&format!("- {}: {output}\n", result.binary));
        }
        push_omitted(
            &mut out,
            found.len() - shown,
            " more detected tools omitted",
        );

        out.push_str("\nNot found or unavailable:\n");
        let missing: Vec<&ProbeResult> = results.iter().filter(|r| !r.found).collect();
        let shown = missing.len().min(MAX_RENDERED_TOOLS);
        for result in missing.iter().take(shown) {
            let reason = result
                .error
                .as_ref()
                .map(|error| error.as_text())
                .unwrap_or_else(|| NOT_FOUND_TEXT.to_owned());
            out.push_str(&format!("- {}: {reason}\n", result.binary));
        }
        push_omitted(
            &mut out,
            missing.len() - shown,
            " more unavailable tools omitted",
        );
    }
    out.push_str(
        "\nUse detected tools when appropriate. Do not try unavailable tools unless the user installs or configures them.\n",
    );
    out.trim_end_matches('\n').to_owned()
}

fn push_omitted(out: &mut String, omitted: usize, suffix: &str) {
    if omitted > 0 {
        out.push_str(&format!("- ... {omitted}{suffix}\n"));
    }
}
