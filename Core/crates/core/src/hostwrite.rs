//! The host directories a jailed command may write (reference:
//! internal/base/hostwrite).
//!
//! One list, two readers: the jail that grants these directories and the
//! checks that must not trust what lies in them. They are different questions —
//! a host that jails nothing grants nothing, yet its toolchain caches are
//! still writable by an ordinary build and still poison the next one.
//!
//! The per-platform tables are functions of an injected operating system,
//! temp directory, and home, so every branch is reachable from any host.

use crate::filepath::join;

/// Go `hostwrite.Dirs` for the build target: the directories a jailed command
/// may write besides its own write roots. Windows jails no command, so the
/// list there is empty.
pub fn dirs() -> Vec<String> {
    dirs_for(
        current_os(),
        &std::env::temp_dir().to_string_lossy(),
        home().as_deref(),
    )
}

/// Go `hostwrite.Caches`: the toolchain caches a build writes through, on every
/// platform, whether or not anything jails it.
pub fn caches() -> Vec<String> {
    caches_for(current_os(), home().as_deref())
}

fn current_os() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// Go `os.UserHomeDir`: undefined is an error, not an empty directory, so
/// nothing under a blank home is granted.
fn home() -> Option<String> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    match std::env::var(key) {
        Ok(v) if !v.is_empty() => Some(v),
        _ => None,
    }
}

/// The jailable-directory table (Go `dirsFor`). `temp_dir` is Go's
/// `os.TempDir`, passed in so the darwin and linux branches are testable
/// apart from the host running the test.
pub fn dirs_for(os: &str, temp_dir: &str, home: Option<&str>) -> Vec<String> {
    match os {
        "windows" => Vec::new(),
        "darwin" => {
            let mut out = vec![
                String::from("/tmp"),
                String::from("/private/tmp"),
                String::from("/private/var/folders"),
                temp_dir.to_owned(),
            ];
            if let Some(home) = home {
                for sub in ["Library/Caches", ".cache", ".npm", ".cargo", "go"] {
                    out.push(join(&[home, sub]));
                }
            }
            out
        }
        _ => {
            let mut out = Vec::new();
            if !temp_dir.is_empty() && temp_dir != "/tmp" {
                out.push(temp_dir.to_owned());
            }
            if let Some(home) = home {
                for sub in [".cache", ".cargo", ".npm", "go"] {
                    out.push(join(&[home, sub]));
                }
            }
            out
        }
    }
}

/// The cache table (Go `cachesFor`): the same caches on every platform, with
/// `Library/Caches` added where go and clang write there instead.
pub fn caches_for(os: &str, home: Option<&str>) -> Vec<String> {
    let Some(home) = home else {
        return Vec::new();
    };
    let mut subs = vec![".cargo", ".npm", "go"];
    if os == "darwin" {
        subs.push("Library/Caches");
    }
    let mut out = Vec::with_capacity(subs.len() + 1);
    out.push(join(&[home, ".cache"]));
    for sub in subs {
        out.push(join(&[home, sub]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_path() -> &'static str {
        if cfg!(windows) {
            r"C:\Users\tester"
        } else {
            "/home/tester"
        }
    }

    #[test]
    fn windows_grants_no_directory_to_a_jail() {
        assert!(
            dirs_for(
                "windows",
                r"C:\Users\tester\AppData\Local\Temp",
                Some("/home/x")
            )
            .is_empty()
        );
    }

    #[test]
    fn darwin_grants_the_system_tmp_roots_and_the_home_caches() {
        let dirs = dirs_for("darwin", "/var/folders/zz/T", Some(home_path()));
        assert_eq!(dirs.len(), 4 + 5);
        for expected in [
            "/tmp",
            "/private/tmp",
            "/private/var/folders",
            "/var/folders/zz/T",
        ] {
            assert!(dirs.contains(&expected.to_owned()), "{expected} is granted");
        }
        for sub in ["Library/Caches", ".cache", ".npm", ".cargo", "go"] {
            assert!(
                dirs.contains(&join(&[home_path(), sub])),
                "the home cache {sub} is granted"
            );
        }
    }

    #[test]
    fn darwin_grants_the_temp_dir_even_when_it_is_the_tmp_it_already_lists() {
        let dirs = dirs_for("darwin", "/tmp", Some(home_path()));
        assert_eq!(
            dirs.iter().filter(|d| *d == "/tmp").count(),
            2,
            "Go appends os.TempDir unconditionally on darwin"
        );
    }

    #[test]
    fn linux_skips_a_temp_dir_that_is_already_the_tmp_root() {
        let with_tmp = dirs_for("linux", "/tmp", Some(home_path()));
        assert!(!with_tmp.contains(&String::from("/tmp")));
        let elsewhere = dirs_for("linux", "/run/user/1000/tmp", Some(home_path()));
        assert!(elsewhere.contains(&String::from("/run/user/1000/tmp")));
        assert!(
            dirs_for("linux", "", Some(home_path()))
                .iter()
                .all(|d| !d.is_empty())
        );
        for sub in [".cache", ".cargo", ".npm", "go"] {
            assert!(
                with_tmp.contains(&join(&[home_path(), sub])),
                "the home cache {sub} is granted"
            );
        }
        assert!(
            !with_tmp.contains(&join(&[home_path(), "Library/Caches"])),
            "Library/Caches is a darwin location"
        );
    }

    #[test]
    fn an_undefined_home_grants_no_home_directory() {
        assert_eq!(dirs_for("darwin", "/tmp", None).len(), 4);
        assert_eq!(
            dirs_for("linux", "/var/tmp", None),
            vec!["/var/tmp".to_owned()]
        );
        assert!(dirs_for("linux", "/tmp", None).is_empty());
        assert!(caches_for("linux", None).is_empty());
        for dir in dirs_for("darwin", "/tmp", None) {
            assert!(!dir.starts_with("/home"), "no home, no home directory");
        }
    }

    #[test]
    fn caches_name_the_same_tools_on_every_platform() {
        let linux = caches_for("linux", Some(home_path()));
        let windows = caches_for("windows", Some(home_path()));
        assert_eq!(linux, windows, "a cache is a cache wherever the build runs");
        let darwin = caches_for("darwin", Some(home_path()));
        assert_eq!(darwin.len(), linux.len() + 1);
        assert!(darwin.contains(&join(&[home_path(), "Library/Caches"])));
        assert_eq!(
            linux,
            vec![
                join(&[home_path(), ".cache"]),
                join(&[home_path(), ".cargo"]),
                join(&[home_path(), ".npm"]),
                join(&[home_path(), "go"]),
            ],
            ".cache leads and nothing is deduped away"
        );
    }

    #[test]
    fn the_process_view_asks_the_running_platform() {
        let granted = dirs_for(
            current_os(),
            &std::env::temp_dir().to_string_lossy(),
            home().as_deref(),
        );
        assert_eq!(dirs(), granted, "Dirs is the table for this host");
        assert_eq!(caches(), caches_for(current_os(), home().as_deref()));
        if cfg!(windows) {
            assert!(dirs().is_empty(), "this host jails no command");
        } else {
            assert!(!caches().is_empty(), "a cache exists on every unix host");
        }
    }
}
