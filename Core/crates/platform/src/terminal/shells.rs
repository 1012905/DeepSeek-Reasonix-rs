//! The interpreters this machine has, with injectable lookup so a test can
//! pin the ordering without a filesystem (shells.go).

use std::path::Path;

/// An interpreter a terminal can start. `kind` is the short tag the frontend
/// sends back to pick it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellChoice {
    pub name: String,
    pub kind: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
}

/// The interpreters found on this machine, best first. Only what is really
/// there is listed: a row for a shell that is missing is a button that fails.
pub fn shells() -> Vec<ShellChoice> {
    shells_on(
        std::env::consts::OS,
        &|k| std::env::var(k).ok(),
        &look_path,
        &file_exists,
    )
}

fn file_exists(p: &str) -> bool {
    Path::new(p)
        .metadata()
        .map(|md| md.is_file())
        .unwrap_or(false)
}

/// A `PATH` scan standing in for Go's `exec.LookPath`. Windows honours
/// `PATHEXT` because a bare name there rarely carries an extension.
pub(crate) fn look_path(name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .map(|e| e.to_lowercase())
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&path_var) {
        let base = dir.join(name);
        if executable(&base) {
            return base.into_os_string().into_string().ok();
        }
        if cfg!(windows) {
            for ext in &exts {
                let cand = base.with_extension(ext.trim_start_matches('.'));
                if executable(&cand) {
                    return cand.into_os_string().into_string().ok();
                }
            }
        }
    }
    None
}

fn executable(p: &Path) -> bool {
    let Ok(md) = p.metadata() else {
        return false;
    };
    if !md.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

type Getenv<'a> = &'a dyn Fn(&str) -> Option<String>;
type Look<'a> = &'a dyn Fn(&str) -> Option<String>;
type Exists<'a> = &'a dyn Fn(&str) -> bool;

/// The listing for one OS's view of the machine, so a test can pin the
/// Windows set while the host runs Linux, as Go's `shellsOn` does.
pub(crate) fn shells_on(
    os: &str,
    getenv: Getenv<'_>,
    look: Look<'_>,
    exists: Exists<'_>,
) -> Vec<ShellChoice> {
    let mut out: Vec<ShellChoice> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut add = |name: &str, kind: &str, p: String, args: Vec<String>| {
        let key = p.to_lowercase();
        if p.is_empty() || seen.contains(&key) {
            return;
        }
        seen.push(key);
        out.push(ShellChoice {
            name: name.to_string(),
            kind: kind.to_string(),
            path: p,
            args: (!args.is_empty()).then_some(args),
        });
    };
    let env_or = |k: &str| getenv(k).unwrap_or_default();
    if os == "windows" {
        for root in [
            env_or("ProgramFiles"),
            env_or("ProgramFiles(x86)"),
            join_for(os, &[&env_or("LOCALAPPDATA"), "Programs"]),
        ] {
            if root.is_empty() {
                continue;
            }
            let p = join_for(os, &[&root, "Git", "bin", "bash.exe"]);
            if exists(&p) {
                add("Git Bash", "bash", p, vec!["--login".into(), "-i".into()]);
            }
        }
        if let Some(p) = look("pwsh") {
            add("PowerShell", "pwsh", p, vec!["-NoLogo".into()]);
        }
        if let Some(p) = look("powershell") {
            add(
                "Windows PowerShell",
                "powershell",
                p,
                vec!["-NoLogo".into()],
            );
        }
        if let Some(p) = look("cmd") {
            add("命令提示符", "cmd", p, vec![]);
        }
        if let Some(p) = look("wsl") {
            add("WSL", "wsl", p, vec![]);
        }
        return out;
    }
    let shell = env_or("SHELL");
    if !shell.is_empty() && exists(&shell) {
        let base = base_name(&shell).to_string();
        add(&base.clone(), &base, shell, vec!["-l".into()]);
    }
    for name in ["bash", "zsh", "fish", "sh"] {
        if let Some(p) = look(name) {
            add(name, name, p, vec![]);
        }
    }
    out
}

fn base_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// Joins path parts the way the named OS does, so a listing computed for
/// another OS than the host's still names paths that OS would accept.
fn join_for(os: &str, parts: &[&str]) -> String {
    let sep = if os == "windows" { '\\' } else { '/' };
    let absolute = os != "windows" && parts.first().is_some_and(|p| p.starts_with('/'));
    let kept: Vec<&str> = parts
        .iter()
        .map(|p| p.trim_start_matches('/').trim_end_matches(['/', '\\']))
        .filter(|p| !p.is_empty())
        .collect();
    let joined = kept.join(&sep.to_string());
    if absolute && !joined.is_empty() {
        return format!("{sep}{joined}");
    }
    if absolute {
        return sep.to_string();
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_lists_only_what_is_there_best_first() {
        let look = &|name: &str| match name {
            "pwsh" | "cmd" => Some(format!(r"C:\bin\{name}.exe")),
            _ => None,
        };
        let exists =
            &|p: &str| p.ends_with(r"Git\bin\bash.exe") && p.starts_with(r"C:\Program Files");
        let getenv = &|k: &str| {
            if k == "ProgramFiles" {
                Some(r"C:\Program Files".to_string())
            } else {
                None
            }
        };
        let got = shells_on("windows", getenv, look, exists);
        let kinds: Vec<&str> = got.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, ["bash", "pwsh", "cmd"]);
        assert_eq!(got[0].name, "Git Bash");
        assert_eq!(
            got[0].args.as_deref(),
            Some(&["--login".to_string(), "-i".to_string()][..])
        );
        assert_eq!(got[2].name, "命令提示符");
    }

    #[test]
    fn unix_starts_with_the_persons_own_shell() {
        let look = &|name: &str| Some(format!("/usr/bin/{name}"));
        let getenv = &|k: &str| (k == "SHELL").then(|| "/usr/bin/zsh".to_string());
        let got = shells_on("linux", getenv, look, &|_| true);
        assert_eq!(got[0].kind, "zsh");
        assert_eq!(got[0].args.as_deref(), Some(&["-l".to_string()][..]));
        let mut paths: Vec<&str> = got.iter().map(|s| s.path.as_str()).collect();
        let dedup_len = {
            paths.sort_unstable();
            paths.dedup();
            paths.len()
        };
        assert_eq!(dedup_len, paths.len(), "a path listed twice");
    }

    #[test]
    fn a_second_root_holding_the_same_bash_is_listed_once() {
        let same = r"C:\Program Files\Git\bin\bash.exe";
        let exists = &|p: &str| p == same;
        let getenv = &|k: &str| match k {
            "ProgramFiles" | "ProgramFiles(x86)" => Some(r"C:\Program Files".to_string()),
            _ => None,
        };
        let got = shells_on("windows", getenv, &|_| None, exists);
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn join_for_windows_trims_the_separators_it_repeats() {
        assert_eq!(
            join_for("windows", &["C:\\Users\\a\\", "Programs"]),
            "C:\\Users\\a\\Programs"
        );
        assert_eq!(join_for("linux", &["/srv/", "bin"]), "/srv/bin");
    }
}
