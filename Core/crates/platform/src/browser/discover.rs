//! Finding a Chromium-family browser already installed here (Go `discover.go`). The candidate
//! list is a pure function of an OS name and an environment getter, so every arm is pinnable on
//! any host; only the executability check touches the filesystem.

use std::fs;
use std::path::Path;

use super::fail::BrowserError;

/// The bundle interiors Go looks for, in preference order.
const MAC_APPS: [&str; 3] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "Chromium.app/Contents/MacOS/Chromium",
];

/// The install layouts Go looks under each Windows root, in preference order.
const WINDOWS_APPS: [&str; 2] = [
    r"Google\Chrome\Application\chrome.exe",
    r"Microsoft\Edge\Application\msedge.exe",
];

/// The environment variables holding a Windows install root, in preference order.
const WINDOWS_ROOTS: [&str; 3] = ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"];

/// The package names Go asks `PATH` for, Chrome then Edge then Chromium.
const LINUX_NAMES: [&str; 6] = [
    "google-chrome",
    "google-chrome-stable",
    "microsoft-edge",
    "microsoft-edge-stable",
    "chromium",
    "chromium-browser",
];

fn missing(detail: String) -> BrowserError {
    BrowserError::EngineMissing { detail }
}

/// Go's `Discover`: a configured path is used as given and is the only candidate,
/// otherwise the installed list is walked in order. It never downloads one.
pub fn discover(configured: &str) -> Result<String, BrowserError> {
    if !configured.is_empty() {
        if is_executable_file(Path::new(configured)) {
            return Ok(configured.to_string());
        }
        return Err(missing(format!(
            "the configured browser {configured:?} is not an executable file"
        )));
    }
    let getenv = |key: &str| std::env::var(key).unwrap_or_default();
    for candidate in installed_candidates(std::env::consts::OS, &getenv) {
        if Path::new(&candidate).is_absolute() {
            if is_executable_file(Path::new(&candidate)) {
                return Ok(candidate);
            }
            continue;
        }
        if let Some(found) = search_path(&candidate) {
            return Ok(found);
        }
    }
    Err(missing(
        "no Chrome, Edge or Chromium is installed; install one, or set the browser \
         executable to its path — which is read when a session starts, so it takes a new one"
            .to_string(),
    ))
}

/// Go's `installedCandidates`, with the OS name in the crate's `consts::OS` spelling and the
/// environment getter given rather than read, so no arm is reached only on its own platform.
pub fn installed_candidates(goos: &str, getenv: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match goos {
        "macos" => {
            let home = getenv("HOME");
            for app in MAC_APPS {
                out.push(join_slash("/Applications", app));
                if !home.is_empty() {
                    out.push(join_slash(&home, &format!("Applications/{app}")));
                }
            }
        }
        "windows" => {
            for root in WINDOWS_ROOTS {
                let base = getenv(root);
                if base.is_empty() {
                    continue;
                }
                for app in WINDOWS_APPS {
                    out.push(join_backslash(&base, app));
                }
            }
        }
        _ => out.extend(LINUX_NAMES.iter().map(|name| (*name).to_string())),
    }
    out
}

/// Go's `isExecutableFile`: a file, not a directory, and on unix one carrying an
/// execute bit. Windows has no such bit, so there being a file is the whole test.
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        return meta.permissions().mode() & 0o111 != 0;
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Go's `filepath.Join` over a backslash tail, done as text so the Windows arm names
/// the same paths whatever host compiled the test.
fn join_backslash(base: &str, tail: &str) -> String {
    format!("{}\\{}", base.trim_end_matches(['\\', '/']), tail)
}

/// Go's `path.Join`, likewise: one separator and no doubled slash.
fn join_slash(base: &str, tail: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), tail)
}

/// Go's `exec.LookPath` for a bare candidate: walk `PATH` and apply the same
/// executability test. The Windows arm yields absolute candidates only, so the
/// `PATHEXT` leg of Go's lookup is never reached.
fn search_path(name: &str) -> Option<String> {
    let raw = std::env::var_os("PATH")?;
    std::env::split_paths(&raw)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|joined| is_executable_file(joined))
        .map(|joined| joined.to_string_lossy().into_owned())
}
