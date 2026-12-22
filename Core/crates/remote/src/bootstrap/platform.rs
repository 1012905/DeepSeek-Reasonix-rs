//! Which machine the far side is, and how old a kernel there is. Both answers
//! come from text a shell printed, so the parsing is the whole contract: a
//! Windows host running a POSIX layer answers `uname` with `MSYS_NT`, and a
//! source build answers `--version` with `dev`.

use super::error::UnsupportedRemote;

/// The oldest kernel a pane can be driven by: a pane drives the hub surface
/// under `/runtimes`, which landed in the 2.x line.
// Go: bootstrap/bootstrap.go:56 MinPaneVersion.
pub const MIN_PANE_VERSION: &str = "2.0.0";
/// The oldest kernel a pane whose models resolve through the broker can use.
// Go: bootstrap/bootstrap.go:61 MinBrokeredPaneVersion.
pub const MIN_BROKERED_PANE_VERSION: &str = "2.18.1";

/// The version floor for a pane's kernel, by whether the connect publishes a
/// broker. A connect and a probe of it both read it here, so neither can call
/// usable a kernel the other would replace.
// Go: bootstrap/bootstrap.go:66 PaneFloor.
pub fn pane_floor(brokered: bool) -> &'static str {
    if brokered {
        MIN_BROKERED_PANE_VERSION
    } else {
        MIN_PANE_VERSION
    }
}

/// Maps `uname -sm` output to a target triple. Windows is identified separately,
/// so a POSIX layer running on it is refused rather than mistaken for either.
// Go: bootstrap/platform.go:17 ParseUname.
pub fn parse_uname(out: &str) -> Result<(String, String), UnsupportedRemote> {
    let fields: Vec<&str> = out.split_whitespace().collect();
    let refused = |reason: String| Err(UnsupportedRemote { reason });
    if fields.len() < 2 {
        // A machine with no uname answers with its shell's complaint, which is
        // exactly as unsupported as one that answered with the wrong OS.
        return refused(format!(
            "`uname -sm` answered {:?}",
            out.trim()
        ));
    }
    let goos = match fields[0].to_ascii_lowercase().as_str() {
        "linux" => "linux",
        "darwin" => "darwin",
        other => return refused(format!("OS {other:?}")),
    };
    let goarch = match fields[1].to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "armv7l" | "armv6l" | "arm" => "arm",
        other => return refused(format!("architecture {other:?}")),
    };
    Ok((goos.to_string(), goarch.to_string()))
}

/// Reads the `OS` and `PROCESSOR_ARCHITECTURE` variables, space separated.
/// Anything else — including a shell that ran nothing — is not a platform.
// Go: bootstrap/remoteos.go:91 ParseWindowsEnv.
pub fn parse_windows_env(out: &str) -> Result<(String, String), UnsupportedRemote> {
    let fields: Vec<&str> = out.split_whitespace().collect();
    if fields.len() < 2 || !fields[0].eq_ignore_ascii_case("Windows_NT") {
        return Err(UnsupportedRemote {
            reason: format!(
                "Windows identity probe answered {:?}",
                out.trim()
            ),
        });
    }
    match fields[1].to_ascii_uppercase().as_str() {
        "AMD64" => Ok(("windows".to_string(), "amd64".to_string())),
        "ARM64" => Ok(("windows".to_string(), "arm64".to_string())),
        other => Err(UnsupportedRemote {
            reason: format!("architecture {other:?}"),
        }),
    }
}

/// Whether `found` clears the floor. A version nothing could read clears it: a
/// source build calls itself "dev", and refusing those would take the bootstrap
/// away from everyone developing against it.
// Go: bootstrap/platform.go:70 meetsMinVersion.
pub fn meets_min_version(found: &str, min: &str) -> bool {
    if min.is_empty() || found.is_empty() {
        return true;
    }
    compare_versions(found, min) != std::cmp::Ordering::Less
}

/// Extracts a semver-ish string from `reasonix --version` output such as
/// "reasonix v1.9.0" or "1.9.0".
// Go: bootstrap/platform.go:79 ParseVersion.
pub fn parse_version(out: &str) -> Option<String> {
    out.split_whitespace().find_map(|field| {
        let candidate = field.strip_prefix('v').unwrap_or(field);
        looks_like_semver(candidate).then(|| candidate.to_string())
    })
}

fn looks_like_semver(v: &str) -> bool {
    let base = v.split('-').next().unwrap_or(v);
    let segments: Vec<&str> = base.split('.').collect();
    segments.len() >= 2 && segments.iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Compares dotted numeric versions. Pre-release suffixes are ignored for
/// ordering, and a non-numeric or missing segment compares as zero.
// Go: bootstrap/platform.go:111 CompareVersions.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let left = version_segments(a);
    let right = version_segments(b);
    for index in 0..left.len().max(right.len()) {
        let l = left.get(index).copied().unwrap_or(0);
        let r = right.get(index).copied().unwrap_or(0);
        if l != r {
            return l.cmp(&r);
        }
    }
    std::cmp::Ordering::Equal
}

fn version_segments(v: &str) -> Vec<u64> {
    let trimmed = v.trim().strip_prefix('v').unwrap_or(v.trim());
    let base = trimmed.split('-').next().unwrap_or(trimmed);
    base.split('.')
        .map(|part| {
            if part.bytes().all(|b| b.is_ascii_digit()) {
                part.parse::<u64>().unwrap_or(0)
            } else {
                0
            }
        })
        .collect()
}
