//! Host flags with Go `flag`-package semantics for the frozen flag set
//! (docs/contracts/host.md §1.2): `-name value`, `-name=value`, bool flags
//! that never consume the next token, base-prefixed integers, and exit 2 on an
//! undefined flag.

use std::path::PathBuf;

const BIN: &str = "reasonix-studio-host";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub page: PathBuf,
    pub instance_id: bool,
    pub studio_version: String,
    pub studio_app: PathBuf,
    pub studio_app_pid: i64,
    pub cua_driver: PathBuf,
    pub computer_abort_socket: String,
    pub computer_socket: String,
    pub crash_dir: PathBuf,
    pub strip_package_grants: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Bool,
    Int,
}

/// One flag of the frozen set, in the order Go declares them. The table is the
/// single statement of the set: the parser, the usage line, and the parity test
/// all read it, so a flag added in one place cannot be missing from another.
pub struct Flag {
    pub name: &'static str,
    pub kind: Kind,
    pub usage: &'static str,
}

pub const FLAGS: &[Flag] = &[
    Flag {
        name: "page",
        kind: Kind::Text,
        usage: "directory holding the built Studio page",
    },
    Flag {
        name: "instance-id",
        kind: Kind::Bool,
        usage: "print the Studio instance this data home belongs to, and exit",
    },
    Flag {
        name: "studio-version",
        kind: Kind::Text,
        usage: "the Studio build this host is serving",
    },
    Flag {
        name: "studio-app",
        kind: Kind::Text,
        usage: "the application executable this host runs inside",
    },
    Flag {
        name: "studio-app-pid",
        kind: Kind::Int,
        usage: "the process id of that application",
    },
    Flag {
        name: "cua-driver",
        kind: Kind::Text,
        usage: "the pinned CUA Driver executable",
    },
    Flag {
        name: "computer-abort-socket",
        kind: Kind::Text,
        usage: "the private Studio CUA interruption endpoint",
    },
    Flag {
        name: "computer-socket",
        kind: Kind::Text,
        usage: "the private embedded CUA socket owned by Studio",
    },
    Flag {
        name: "crash-dir",
        kind: Kind::Text,
        usage: "the directory a fatal runtime error is written to",
    },
    Flag {
        name: "strip-package-grants",
        kind: Kind::Bool,
        usage: "remove app-package grants from the directory -studio-app runs from, \
                print what changed, and exit",
    },
];

/// The usage line, built from the same table the parser reads: one synopsis
/// line, then what each flag means.
pub fn usage() -> String {
    let mut line = format!("usage: {BIN}");
    for flag in FLAGS {
        match flag.kind {
            Kind::Bool => line.push_str(&format!(" [-{}]", flag.name)),
            Kind::Text | Kind::Int => line.push_str(&format!(" [-{} value]", flag.name)),
        }
    }
    for flag in FLAGS {
        match flag.kind {
            Kind::Bool => line.push_str(&format!("\n  -{}  {}", flag.name, flag.usage)),
            Kind::Text | Kind::Int => {
                line.push_str(&format!("\n  -{} value  {}", flag.name, flag.usage))
            }
        }
    }
    line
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

/// Parses argv the way Go's flag package does for this set: one or two leading
/// dashes, parsing stops at the first non-flag argument, `--` ends the flags.
pub fn parse<I: IntoIterator<Item = String>>(argv: I) -> Result<Args, ParseError> {
    let mut args = Args::default();
    let mut it = argv.into_iter().peekable();
    while let Some(raw) = it.next() {
        if raw == "--" {
            break;
        }
        // Go's flag package: one or two dashes introduce a flag; a bare "-" or
        // anything with a third dash is a positional argument that stops parsing.
        let stripped = raw.strip_prefix("--").or_else(|| raw.strip_prefix('-'));
        let body = match stripped {
            Some(b) if !b.is_empty() && !b.starts_with('-') => b,
            _ => break,
        };
        let (name, inline) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (body, None),
        };
        let Some(flag) = FLAGS.iter().find(|flag| flag.name == name) else {
            return Err(ParseError::Undefined(name.to_string()));
        };
        let value = match flag.kind {
            Kind::Bool => FlagValue::Bool(bool_value(name, inline)?),
            Kind::Text => FlagValue::Text(text_value(name, inline, &mut it)?),
            Kind::Int => FlagValue::Int(int_value(name, inline, &mut it)?),
        };
        assign(&mut args, name, value)?;
    }
    Ok(args)
}

/// A parsed flag value in the shape its declared `Kind` names.
enum FlagValue {
    Bool(bool),
    Text(String),
    Int(i64),
}

/// Writes one flag onto the field its name selects. The names are unique across
/// `FLAGS`, so this one table replaces a per-`Kind` one.
fn assign(args: &mut Args, name: &str, value: FlagValue) -> Result<(), ParseError> {
    match (name, value) {
        ("page", FlagValue::Text(v)) => args.page = PathBuf::from(v),
        ("instance-id", FlagValue::Bool(v)) => args.instance_id = v,
        ("studio-version", FlagValue::Text(v)) => args.studio_version = v,
        ("studio-app", FlagValue::Text(v)) => args.studio_app = PathBuf::from(v),
        ("studio-app-pid", FlagValue::Int(v)) => args.studio_app_pid = v,
        ("cua-driver", FlagValue::Text(v)) => args.cua_driver = PathBuf::from(v),
        ("computer-abort-socket", FlagValue::Text(v)) => args.computer_abort_socket = v,
        ("computer-socket", FlagValue::Text(v)) => args.computer_socket = v,
        ("crash-dir", FlagValue::Text(v)) => args.crash_dir = PathBuf::from(v),
        ("strip-package-grants", FlagValue::Bool(v)) => args.strip_package_grants = v,
        _ => return Err(ParseError::Undefined(name.to_string())),
    }
    Ok(())
}

fn bool_value(name: &str, inline: Option<String>) -> Result<bool, ParseError> {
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

fn int_value<I: Iterator<Item = String>>(
    name: &str,
    inline: Option<String>,
    it: &mut I,
) -> Result<i64, ParseError> {
    let text = text_value(name, inline, it)?;
    crate::goflag::parse_int(&text).ok_or_else(|| ParseError::BadValue(name.to_string(), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// The reference set, copied from `cmd/reasonix-studio-host/main.go` at
    /// studio-v0.9.0: name, kind, and the usage string Go's `flag` prints.
    const REFERENCE: &[(&str, Kind, &str)] = &[
        (
            "page",
            Kind::Text,
            "directory holding the built Studio page",
        ),
        (
            "instance-id",
            Kind::Bool,
            "print the Studio instance this data home belongs to, and exit",
        ),
        (
            "studio-version",
            Kind::Text,
            "the Studio build this host is serving",
        ),
        (
            "studio-app",
            Kind::Text,
            "the application executable this host runs inside",
        ),
        (
            "studio-app-pid",
            Kind::Int,
            "the process id of that application",
        ),
        ("cua-driver", Kind::Text, "the pinned CUA Driver executable"),
        (
            "computer-abort-socket",
            Kind::Text,
            "the private Studio CUA interruption endpoint",
        ),
        (
            "computer-socket",
            Kind::Text,
            "the private embedded CUA socket owned by Studio",
        ),
        (
            "crash-dir",
            Kind::Text,
            "the directory a fatal runtime error is written to",
        ),
        (
            "strip-package-grants",
            Kind::Bool,
            "remove app-package grants from the directory -studio-app runs from, \
             print what changed, and exit",
        ),
    ];

    #[test]
    fn the_flag_set_is_the_reference_table() {
        assert_eq!(
            FLAGS.len(),
            REFERENCE.len(),
            "the set gained or lost a flag"
        );
        for (flag, (name, kind, usage)) in FLAGS.iter().zip(REFERENCE) {
            assert_eq!(flag.name, *name);
            assert_eq!(flag.kind, *kind, "{name}");
            assert_eq!(flag.usage, *usage, "{name}");
        }
    }

    #[test]
    fn every_declared_flag_is_live() {
        // A table entry with no setter would parse without changing anything;
        // comparing `Args::default()` after one flag is what catches it.
        for flag in FLAGS {
            let value = match flag.kind {
                Kind::Bool => "true",
                Kind::Int => "1",
                Kind::Text => "value",
            };
            let parsed = parse(argv(&[&format!("-{}", flag.name), value])).unwrap();
            assert_ne!(parsed, Args::default(), "flag {} is inert", flag.name);
        }
    }

    #[test]
    fn the_usage_line_names_every_flag() {
        let line = usage();
        assert!(line.starts_with("usage: reasonix-studio-host"));
        for flag in FLAGS {
            assert!(line.contains(&format!("-{}", flag.name)), "{line}");
        }
    }

    #[test]
    fn parses_dash_dash_and_space_forms() {
        let a = parse(argv(&["-page", "dist", "--studio-version", "2.10.0"])).unwrap();
        assert_eq!(a.page, PathBuf::from("dist"));
        assert_eq!(a.studio_version, "2.10.0");
    }

    #[test]
    fn parses_inline_values() {
        let a = parse(argv(&["-page=dist", "-studio-app-pid=42"])).unwrap();
        assert_eq!(a.page, PathBuf::from("dist"));
        assert_eq!(a.studio_app_pid, 42);
    }

    #[test]
    fn an_integer_is_read_like_go_with_its_base_prefix() {
        for (text, want) in [
            ("42", 42),
            ("0x10", 16),
            ("010", 8),
            ("0b101", 5),
            ("+7", 7),
        ] {
            let a = parse(argv(&["-studio-app-pid", text])).unwrap();
            assert_eq!(a.studio_app_pid, want, "{text}");
        }
        for text in ["zero", "0x", "1.5"] {
            assert_eq!(
                parse(argv(&["-studio-app-pid", text])).unwrap_err(),
                ParseError::BadValue("studio-app-pid".to_owned(), text.to_owned())
            );
        }
    }

    #[test]
    fn bool_flags_never_consume_the_next_token() {
        let a = parse(argv(&["-instance-id", "-page", "dist"])).unwrap();
        assert!(a.instance_id);
        assert_eq!(a.page, PathBuf::from("dist"));
        let b = parse(argv(&["-strip-package-grants=false"])).unwrap();
        assert!(!b.strip_package_grants);
    }

    #[test]
    fn undefined_flag_is_the_exit_two_shape() {
        assert_eq!(
            parse(argv(&["-bogus"])),
            Err(ParseError::Undefined("bogus".to_string()))
        );
    }

    #[test]
    fn missing_value_is_an_error() {
        assert_eq!(
            parse(argv(&["-page"])),
            Err(ParseError::MissingValue("page".to_string()))
        );
    }

    #[test]
    fn a_positional_argument_stops_flag_parsing() {
        let a = parse(argv(&["schedule", "exec", "-page", "x"])).unwrap();
        assert_eq!(a, Args::default());
        let b = parse(argv(&["-page", "x", "trailing", "-bogus"])).unwrap();
        assert_eq!(b.page, PathBuf::from("x"));
    }

    #[test]
    fn a_bare_dash_is_a_positional_and_double_dash_ends_the_flags() {
        assert_eq!(parse(argv(&["-"])).unwrap(), Args::default());
        assert_eq!(parse(argv(&["--", "-page", "x"])).unwrap(), Args::default());
        let a = parse(argv(&["-page", "x", "--", "-bogus"])).unwrap();
        assert_eq!(a.page, PathBuf::from("x"));
    }
}
