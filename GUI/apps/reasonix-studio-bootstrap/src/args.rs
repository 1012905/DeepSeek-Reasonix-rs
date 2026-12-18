//! Bootstrap flags with Go `flag`-package semantics: `-name value`,
//! `-name=value`, bool flags that never consume the next token, exit 2 on an
//! undefined flag. `/S` is accepted as the NSIS-style silent switch.

use std::path::PathBuf;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    /// Leave legacy installs in place; only back up and install alongside.
    pub keep_old: bool,
    /// Skip the post-install data import.
    pub no_import: bool,
    /// Detect and back up only: no uninstall, install, import, or launch.
    pub dry_run: bool,
    /// Silent mode: no prompts; child installers/uninstallers run unattended.
    pub silent: bool,
    /// Permit removing the upstream esengine install; it is untouched otherwise.
    pub remove_upstream: bool,
    /// Do not start the target app after a successful install.
    pub no_launch: bool,
    /// Keep the backup directory even when the deletion gate passes.
    pub keep_backup: bool,
    /// Skip the interactive overwrite confirmation (CI and unattended runs).
    pub yes: bool,
    /// Explicit path to the Rust bundle; defaults to the sibling installer.
    pub installer: Option<PathBuf>,
    /// Override the home directory (tests and isolated runs).
    pub home: Option<PathBuf>,
    /// Print the compiled-in build identity and exit, without touching the machine.
    pub build_info: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("flag provided but not defined: -{0}")]
    Undefined(String),
    #[error("flag needs an argument: -{0}")]
    MissingValue(String),
    #[error("invalid value \"{1}\" for -{0}")]
    BadValue(String, String),
}

pub const USAGE: &str = "usage: reasonix-studio-bootstrap [--keep-old] [--no-import] \
[--dry-run] [/S] [--remove-upstream] [--no-launch] [--keep-backup] [--yes] \
[--installer path] [--home dir]";

pub fn parse<I: IntoIterator<Item = String>>(argv: I) -> Result<Args, ParseError> {
    let mut args = Args::default();
    let mut it = argv.into_iter().peekable();
    while let Some(raw) = it.next() {
        if raw == "--" {
            break;
        }
        let normalized = raw
            .strip_prefix('/')
            .map(|rest| format!("-{rest}"))
            .unwrap_or_else(|| raw.clone());
        let stripped = normalized
            .strip_prefix("--")
            .or_else(|| normalized.strip_prefix('-'));
        let body = match stripped {
            Some(b) if !b.is_empty() && !b.starts_with('-') => b,
            _ => break,
        };
        let (name, inline) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (body, None),
        };
        match name {
            "keep-old" => args.keep_old = bool_value(name, inline, &mut it)?,
            "no-import" => args.no_import = bool_value(name, inline, &mut it)?,
            "dry-run" => args.dry_run = bool_value(name, inline, &mut it)?,
            "S" | "silent" => args.silent = bool_value(name, inline, &mut it)?,
            "remove-upstream" => args.remove_upstream = bool_value(name, inline, &mut it)?,
            "no-launch" => args.no_launch = bool_value(name, inline, &mut it)?,
            "keep-backup" => args.keep_backup = bool_value(name, inline, &mut it)?,
            "yes" => args.yes = bool_value(name, inline, &mut it)?,
            "installer" => args.installer = Some(PathBuf::from(text_value(name, inline, &mut it)?)),
            "home" => args.home = Some(PathBuf::from(text_value(name, inline, &mut it)?)),
            "build-info" | "version" | "V" => args.build_info = bool_value(name, inline, &mut it)?,
            _ => return Err(ParseError::Undefined(name.to_string())),
        }
    }
    Ok(args)
}

fn bool_value<I: Iterator<Item = String>>(
    name: &str,
    inline: Option<String>,
    _it: &mut I,
) -> Result<bool, ParseError> {
    match inline {
        Some(v) => match v.as_str() {
            "true" | "1" | "t" | "T" | "TRUE" | "True" => Ok(true),
            "false" | "0" | "f" | "F" | "FALSE" | "False" => Ok(false),
            _ => Err(ParseError::BadValue(name.to_string(), v)),
        },
        None => Ok(true),
    }
}

fn text_value<I: Iterator<Item = String>>(
    name: &str,
    inline: Option<String>,
    it: &mut I,
) -> Result<String, ParseError> {
    match inline {
        Some(v) => Ok(v),
        None => it
            .next()
            .ok_or_else(|| ParseError::MissingValue(name.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_bools_and_values() {
        let a = parse(argv(&[
            "--keep-old",
            "--no-import",
            "--dry-run",
            "--installer",
            "setup.exe",
            "--home",
            "home-dir",
        ]))
        .unwrap();
        assert!(a.keep_old && a.no_import && a.dry_run);
        assert_eq!(a.installer, Some(PathBuf::from("setup.exe")));
        assert_eq!(a.home, Some(PathBuf::from("home-dir")));
    }

    #[test]
    fn accepts_slash_silent_switch() {
        let a = parse(argv(&["/S"])).unwrap();
        assert!(a.silent);
        let b = parse(argv(&["--silent"])).unwrap();
        assert!(b.silent);
    }

    #[test]
    fn inline_value_form() {
        let a = parse(argv(&["--installer=setup.exe", "--no-launch=false"])).unwrap();
        assert_eq!(a.installer, Some(PathBuf::from("setup.exe")));
        assert!(!a.no_launch);
    }

    #[test]
    fn undefined_flag_fails_with_exit_two_shape() {
        assert_eq!(
            parse(argv(&["--bogus"])),
            Err(ParseError::Undefined("bogus".to_string()))
        );
    }

    #[test]
    fn missing_value_fails() {
        assert_eq!(
            parse(argv(&["--installer"])),
            Err(ParseError::MissingValue("installer".to_string()))
        );
    }
}
