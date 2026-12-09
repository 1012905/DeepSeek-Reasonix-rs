//! The two update handoffs' own argv, and the process they hand over to
//! (docs/contracts/host.md §1.1, §8.3).
//!
//! A macOS bundle swap re-executes this binary carrying the update's argv, and
//! a staged-tree swap starts a copy of it beside its plan. Both are claimed
//! before `flag.Parse` sees anything, and each reads its own flag set: a
//! handoff argv never reaches the host's flags, and a malformed handoff fails
//! here instead of there. The swap bodies are the update platform slice's; the
//! precedence slot, the argv, and the relaunch are this binary's.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::precedence::{MAC_HANDOFF_ARG, TREE_HANDOFF_ARG};

/// A handoff child that refused its argv (Go `parseMacUpdateHandoffArgs`).
const EXIT_REFUSED: u8 = 2;
/// A handoff child that ran and could not finish the swap (Go `ApplyTree`).
const EXIT_FAILED: u8 = 1;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HandoffError {
    #[error("flag provided but not defined: -{0}")]
    UndefinedFlag(String),
    #[error("flag needs an argument: -{0}")]
    MissingValue(String),
    #[error("invalid value \"{1}\" for -{0}")]
    BadValue(String, String),
    #[error("unexpected handoff arguments")]
    UnexpectedArguments,
    #[error("missing required handoff arguments")]
    MissingArguments,
    #[error("invalid handoff pipe arguments")]
    InvalidPipes,
    #[error("{0}")]
    Plan(String),
}

/// A reader over one handoff argv, with Go `flag`'s shape: one or two dashes,
/// `-name value` or `-name=value`, and parsing stops at the first token that
/// is not a flag.
struct Argv<'a> {
    args: &'a [String],
    at: usize,
}

impl<'a> Argv<'a> {
    fn new(args: &'a [String]) -> Self {
        Self { args, at: 0 }
    }

    /// The next flag, or `None` at a positional and after `--`. `--` is consumed
    /// so what follows can be counted as the positional arguments Go refuses.
    fn flag(&mut self) -> Option<(&'a str, Option<&'a str>)> {
        let raw = self.args.get(self.at)?;
        if raw == "--" {
            self.at += 1;
            return None;
        }
        let body = raw.strip_prefix("--").or_else(|| raw.strip_prefix('-'))?;
        if body.is_empty() || body.starts_with('-') {
            return None;
        }
        self.at += 1;
        Some(match body.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        })
    }

    fn value(&mut self, name: &str, inline: Option<&'a str>) -> Result<&'a str, HandoffError> {
        if let Some(value) = inline {
            return Ok(value);
        }
        let value = self
            .args
            .get(self.at)
            .ok_or_else(|| HandoffError::MissingValue(name.to_string()))?;
        self.at += 1;
        Ok(value)
    }

    fn positional(&self) -> usize {
        self.args.len().saturating_sub(self.at)
    }
}

fn int_value(name: &str, text: &str) -> Result<i32, HandoffError> {
    crate::goflag::parse_int(text)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| HandoffError::BadValue(name.to_string(), text.to_string()))
}

/// The macOS bundle-swap child (Go `macUpdateHandoffConfig`). The parent names
/// the update; the child verifies every field against the pending transaction
/// rather than reading an identity back out of the bundle it replaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacHandoff {
    pub to_version: String,
    pub created_at: String,
    pub transaction_id: String,
    pub bundle_id: String,
    pub ready_fd: i32,
    pub proceed_fd: i32,
}

impl MacHandoff {
    /// Parses the child's argv with the handoff's own flag set, so a legacy
    /// argument (a bundle path) is undefined here rather than silently ignored.
    pub fn parse(args: &[String]) -> Result<Self, HandoffError> {
        let tail = strip_handoff(args, MAC_HANDOFF_ARG);
        let mut handoff = Self::default();
        let mut argv = Argv::new(tail);
        while let Some((name, inline)) = argv.flag() {
            match name {
                "to-version" => handoff.to_version = argv.value(name, inline)?.to_owned(),
                "created-at" => handoff.created_at = argv.value(name, inline)?.to_owned(),
                "transaction-id" => handoff.transaction_id = argv.value(name, inline)?.to_owned(),
                "bundle-id" => handoff.bundle_id = argv.value(name, inline)?.to_owned(),
                "ready-fd" => handoff.ready_fd = int_value(name, argv.value(name, inline)?)?,
                "proceed-fd" => handoff.proceed_fd = int_value(name, argv.value(name, inline)?)?,
                other => return Err(HandoffError::UndefinedFlag(other.to_string())),
            }
        }
        if argv.positional() != 0 {
            return Err(HandoffError::UnexpectedArguments);
        }
        for field in [
            &mut handoff.to_version,
            &mut handoff.created_at,
            &mut handoff.transaction_id,
            &mut handoff.bundle_id,
        ] {
            *field = field.trim().to_owned();
            if field.is_empty() {
                return Err(HandoffError::MissingArguments);
            }
        }
        // A pair is both pipes or neither, both above stdio, and never the same
        // descriptor: one pipe carrying readiness and proceed cannot be told
        // apart by the parent reading it.
        let (ready, proceed) = (handoff.ready_fd, handoff.proceed_fd);
        if (ready == 0) != (proceed == 0)
            || (ready != 0 && (ready < 3 || proceed < 3 || ready == proceed))
        {
            return Err(HandoffError::InvalidPipes);
        }
        Ok(handoff)
    }

    /// The argv this child was started with, spelled the way the parent writes
    /// it. A round trip through `parse` is the shape the parent depends on.
    #[cfg(test)]
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec![MAC_HANDOFF_ARG.to_owned()];
        for (name, value) in [
            ("to-version", &self.to_version),
            ("created-at", &self.created_at),
            ("transaction-id", &self.transaction_id),
            ("bundle-id", &self.bundle_id),
        ] {
            argv.push(format!("-{name}"));
            argv.push(value.clone());
        }
        if self.ready_fd != 0 {
            argv.push("-ready-fd".to_owned());
            argv.push(self.ready_fd.to_string());
            argv.push("-proceed-fd".to_owned());
            argv.push(self.proceed_fd.to_string());
        }
        argv
    }
}

/// One file of a staged tree, slash-separated and relative (Go `StagedFile`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct StagedFile {
    pub path: String,
    pub sha256: String,
}

/// Everything a staged-tree swap needs once the application is gone (Go
/// `TreeHandoff`). The helper trusts nothing it was not told in this one file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeHandoffPlan {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub install_dir: PathBuf,
    #[serde(default)]
    pub staging_dir: PathBuf,
    #[serde(default)]
    pub backup_dir: PathBuf,
    #[serde(default)]
    pub files: Vec<StagedFile>,
    #[serde(default)]
    pub relaunch: String,
    #[serde(default)]
    pub wait_pids: Vec<i64>,
    /// Where a failed swap leaves its reason for the restored build's next launch.
    #[serde(default)]
    pub outcome: Option<PathBuf>,
}

impl TreeHandoffPlan {
    /// Reads the plan beside the staged tree. Anything it cannot name is a
    /// refusal: a swap that guesses an install directory moves the wrong files.
    pub fn read(path: &Path) -> Result<Self, HandoffError> {
        let body = std::fs::read_to_string(path)
            .map_err(|error| HandoffError::Plan(format!("{}: {error}", path.display())))?;
        let plan: Self = serde_json::from_str(&body)
            .map_err(|error| HandoffError::Plan(format!("{}: {error}", path.display())))?;
        if plan.install_dir.as_os_str().is_empty()
            || plan.staging_dir.as_os_str().is_empty()
            || plan.backup_dir.as_os_str().is_empty()
            || plan.files.is_empty()
        {
            return Err(HandoffError::Plan(format!(
                "{} is incomplete",
                path.display()
            )));
        }
        Ok(plan)
    }

    /// The argv a swap helper is started with (Go `StartTreeHandoff`).
    #[cfg(test)]
    pub fn argv(path: &Path) -> Vec<String> {
        vec![
            TREE_HANDOFF_ARG.to_owned(),
            path.to_string_lossy().into_owned(),
        ]
    }
}

/// Runs the macOS handoff child and answers its exit status.
pub fn run_mac(args: &[String], err: &mut dyn Write) -> u8 {
    let handoff = match MacHandoff::parse(args) {
        Ok(handoff) => handoff,
        Err(error) => {
            let _ = writeln!(err, "macOS update handoff: {error}");
            return EXIT_REFUSED;
        }
    };
    let _ = writeln!(err, "macOS update handoff: {}", swap_answer(&handoff));
    EXIT_REFUSED
}

#[cfg(target_os = "macos")]
fn swap_answer(handoff: &MacHandoff) -> String {
    // The swap itself — the pending transaction, the signature check, the
    // rename and the reopened bundle — is the update platform slice's (§8.3).
    format!(
        "the bundle swap to {} belongs to the update platform slice and is not ported",
        handoff.to_version
    )
}

#[cfg(not(target_os = "macos"))]
fn swap_answer(handoff: &MacHandoff) -> String {
    format!(
        "this host build is not macOS, so the {} bundle swap cannot run",
        handoff.to_version
    )
}

/// Runs the staged-tree handoff child and answers its exit status.
pub fn run_tree(args: &[String], err: &mut dyn Write) -> u8 {
    let Some(path) = single_plan(args) else {
        let _ = writeln!(err, "usage: reasonix-studio-host {TREE_HANDOFF_ARG} <plan>");
        return EXIT_REFUSED;
    };
    let plan = match TreeHandoffPlan::read(path) {
        Ok(plan) => plan,
        Err(error) => {
            let _ = writeln!(err, "tree handoff: {error}");
            return EXIT_REFUSED;
        }
    };
    // Moving the staged tree in is the update platform slice's (§8.3); what a
    // helper must never do is leave the user without the application the plan
    // names, so the installed build is started again on every path out.
    let _ = writeln!(
        err,
        "tree handoff: the staged-tree swap is not ported in this build"
    );
    if let Err(error) = relaunch(Path::new(&plan.relaunch)) {
        let _ = writeln!(err, "tree handoff: relaunch: {error}");
    }
    EXIT_FAILED
}

fn single_plan(args: &[String]) -> Option<&Path> {
    let tail = strip_handoff(args, TREE_HANDOFF_ARG);
    match tail {
        [path] if !path.trim().is_empty() => Some(Path::new(path)),
        _ => None,
    }
}

/// The arguments after the handoff token. A caller hands over the argv the
/// process was started with, so the token being there is the normal shape.
fn strip_handoff<'a>(args: &'a [String], arg: &str) -> &'a [String] {
    match args.split_first() {
        Some((first, rest)) if first == arg => rest,
        _ => args,
    }
}

/// Starts the application a plan names, detached: the helper ends right after,
/// and the app must outlive it. An empty path is a plan with nothing to start.
pub fn relaunch(path: &Path) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let mut command = Command::new(path);
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Go `tree_handoff_windows.go`: the app gets its own process group and
        // no console of the helper's, so the helper's exit is not the app's.
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let child = command.spawn()?;
    drop(child);
    Ok(())
}

#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn a_handoff() -> MacHandoff {
        MacHandoff {
            to_version: "v2".to_owned(),
            created_at: "2026-07-28T00:00:00Z".to_owned(),
            transaction_id: "a".repeat(64),
            bundle_id: "com.esengine.reasonix-studio".to_owned(),
            ready_fd: 3,
            proceed_fd: 4,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/tmp/host-handoff")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn the_mac_handoff_argv_round_trips_through_its_parser() {
        let handoff = a_handoff();
        assert_eq!(MacHandoff::parse(&handoff.argv()), Ok(handoff));
    }

    #[test]
    fn a_handoff_without_pipes_keeps_only_its_named_fields() {
        let handoff = MacHandoff {
            ready_fd: 0,
            proceed_fd: 0,
            ..a_handoff()
        };
        assert_eq!(MacHandoff::parse(&handoff.argv()), Ok(handoff));
    }

    #[test]
    fn the_mac_handoff_parser_refuses_a_legacy_path_argument() {
        let mut args = a_handoff().argv();
        args.push("-old-app".to_owned());
        args.push("/tmp/Unrelated.app".to_owned());
        assert_eq!(
            MacHandoff::parse(&args),
            Err(HandoffError::UndefinedFlag("old-app".to_owned()))
        );
    }

    #[test]
    fn the_mac_handoff_parser_requires_every_named_field() {
        for field in [
            "-to-version",
            "-created-at",
            "-transaction-id",
            "-bundle-id",
        ] {
            let mut args = a_handoff().argv();
            let index = args.iter().position(|arg| arg == field).expect("field");
            args[index + 1] = "   ".to_owned();
            assert_eq!(
                MacHandoff::parse(&args),
                Err(HandoffError::MissingArguments),
                "{field}"
            );
        }
        assert_eq!(
            MacHandoff::parse(&argv(&[MAC_HANDOFF_ARG])),
            Err(HandoffError::MissingArguments)
        );
    }

    #[test]
    fn the_mac_handoff_parser_requires_a_complete_pipe_pair() {
        for (ready, proceed) in [(3, 0), (2, 4), (3, 3), (3, 2)] {
            let handoff = MacHandoff {
                ready_fd: ready,
                proceed_fd: proceed,
                ..a_handoff()
            };
            assert_eq!(
                MacHandoff::parse(&handoff.argv()),
                Err(HandoffError::InvalidPipes),
                "ready={ready} proceed={proceed}"
            );
        }
        // A proceed pipe without a ready pipe is the pair the parent cannot
        // read: the writer never emits it, so it is spelled out here.
        let args = argv(&[
            MAC_HANDOFF_ARG,
            "-to-version",
            "v2",
            "-created-at",
            "2026-07-28T00:00:00Z",
            "-transaction-id",
            &"a".repeat(64),
            "-bundle-id",
            "com.esengine.reasonix-studio",
            "-proceed-fd",
            "5",
        ]);
        assert_eq!(MacHandoff::parse(&args), Err(HandoffError::InvalidPipes));
    }

    #[test]
    fn a_positional_argument_is_not_a_handoff_field() {
        let mut args = a_handoff().argv();
        args.push("extra".to_owned());
        assert_eq!(
            MacHandoff::parse(&args),
            Err(HandoffError::UnexpectedArguments)
        );
    }

    #[test]
    fn a_value_that_is_not_a_descriptor_is_named_in_the_refusal() {
        let mut args = a_handoff().argv();
        let index = args.iter().position(|arg| arg == "-ready-fd").unwrap();
        args[index + 1] = "zero".to_owned();
        assert_eq!(
            MacHandoff::parse(&args),
            Err(HandoffError::BadValue(
                "ready-fd".to_owned(),
                "zero".to_owned()
            ))
        );
    }

    #[test]
    fn a_missing_value_never_falls_through_to_the_next_field() {
        // Go's flag package takes the next token as the value, so a field whose
        // value was forgotten is caught by the required-field check instead.
        let args = argv(&[MAC_HANDOFF_ARG, "-to-version", "-created-at"]);
        assert_eq!(
            MacHandoff::parse(&args).unwrap_err(),
            HandoffError::MissingArguments
        );
    }

    #[test]
    fn a_tree_handoff_names_exactly_one_plan() {
        assert!(single_plan(&argv(&[TREE_HANDOFF_ARG, "plan.json"])).is_some());
        assert!(single_plan(&argv(&[TREE_HANDOFF_ARG])).is_none());
        assert!(single_plan(&argv(&[TREE_HANDOFF_ARG, "a", "b"])).is_none());
        assert!(single_plan(&argv(&[TREE_HANDOFF_ARG, "  "])).is_none());
    }

    #[test]
    fn the_tree_plan_reads_back_the_fields_the_helper_trusts() {
        let dir = scratch("plan");
        let path = dir.join("stage.handoff.json");
        std::fs::write(
            &path,
            serde_json::json!({
                "version": "v2",
                "installDir": "C:/Studio",
                "stagingDir": "C:/stage",
                "backupDir": "C:/Studio/.reasonix-update",
                "files": [{"path": "resources/host.exe", "sha256": "ab"}],
                "relaunch": "C:/Studio/Reasonix Studio.exe",
                "waitPids": [42],
                "outcome": "C:/state/swap-outcome.txt",
            })
            .to_string(),
        )
        .unwrap();
        let plan = TreeHandoffPlan::read(&path).expect("read the plan");
        assert_eq!(plan.version, "v2");
        assert_eq!(plan.install_dir, PathBuf::from("C:/Studio"));
        assert_eq!(plan.staging_dir, PathBuf::from("C:/stage"));
        assert_eq!(plan.backup_dir, PathBuf::from("C:/Studio/.reasonix-update"));
        assert_eq!(plan.files[0].path, "resources/host.exe");
        assert_eq!(plan.wait_pids, vec![42]);
        assert_eq!(plan.relaunch, "C:/Studio/Reasonix Studio.exe");
        assert_eq!(
            plan.outcome.as_deref(),
            Some(Path::new("C:/state/swap-outcome.txt"))
        );
        assert_eq!(
            TreeHandoffPlan::argv(&path),
            argv(&[TREE_HANDOFF_ARG, &path.to_string_lossy()])
        );
    }

    #[test]
    fn a_plan_that_names_no_tree_is_incomplete() {
        let dir = scratch("incomplete");
        let path = dir.join("stage.handoff.json");
        std::fs::write(&path, "{}").unwrap();
        let error = TreeHandoffPlan::read(&path).unwrap_err();
        assert!(
            matches!(&error, HandoffError::Plan(message) if message.contains("is incomplete")),
            "{error}"
        );
    }

    #[test]
    fn a_plan_that_is_not_json_is_refused_by_its_path() {
        let dir = scratch("not-json");
        let path = dir.join("stage.handoff.json");
        std::fs::write(&path, "not a plan").unwrap();
        let error = TreeHandoffPlan::read(&path).unwrap_err();
        assert!(
            matches!(&error, HandoffError::Plan(message) if message.contains("stage.handoff.json")),
            "{error}"
        );
    }

    #[test]
    fn a_tree_handoff_answers_for_a_plan_it_could_read() {
        let dir = scratch("answers");
        let path = dir.join("stage.handoff.json");
        std::fs::write(
            &path,
            serde_json::json!({
                "installDir": "C:/Studio",
                "stagingDir": "C:/stage",
                "backupDir": "C:/Studio/.reasonix-update",
                "files": [{"path": "app.exe", "sha256": "aa"}],
                "relaunch": "",
            })
            .to_string(),
        )
        .unwrap();
        let mut err = Vec::new();
        let code = run_tree(
            &argv(&[TREE_HANDOFF_ARG, &path.to_string_lossy()]),
            &mut err,
        );
        assert_eq!(code, EXIT_FAILED);
        let text = String::from_utf8(err).unwrap();
        assert!(
            text.contains("the staged-tree swap is not ported"),
            "{text}"
        );
        assert!(!text.contains("relaunch:"), "{text}");
    }

    #[test]
    fn a_tree_handoff_without_a_plan_answers_with_usage() {
        let mut err = Vec::new();
        let code = run_tree(&argv(&[TREE_HANDOFF_ARG]), &mut err);
        assert_eq!(code, EXIT_REFUSED);
        let text = String::from_utf8(err).unwrap();
        assert!(text.contains("usage: reasonix-studio-host"), "{text}");
    }

    #[test]
    fn a_tree_handoff_that_cannot_relaunch_names_the_step() {
        let dir = scratch("relaunch");
        let path = dir.join("stage.handoff.json");
        std::fs::write(
            &path,
            serde_json::json!({
                "installDir": "C:/Studio",
                "stagingDir": "C:/stage",
                "backupDir": "C:/Studio/.reasonix-update",
                "files": [{"path": "app.exe", "sha256": "aa"}],
                "relaunch": "C:/no-such-install/Reasonix Studio.exe",
            })
            .to_string(),
        )
        .unwrap();
        let mut err = Vec::new();
        let code = run_tree(
            &argv(&[TREE_HANDOFF_ARG, &path.to_string_lossy()]),
            &mut err,
        );
        assert_eq!(code, EXIT_FAILED);
        assert!(String::from_utf8(err).unwrap().contains("relaunch:"));
    }

    #[test]
    fn the_mac_handoff_answers_for_each_platform_it_was_built_on() {
        let handoff = a_handoff();
        let mut err = Vec::new();
        let code = run_mac(&handoff.argv(), &mut err);
        assert_eq!(code, EXIT_REFUSED);
        let text = String::from_utf8(err).unwrap();
        let expected = if cfg!(target_os = "macos") {
            "belongs to the update platform slice"
        } else {
            "this host build is not macOS"
        };
        assert!(text.contains(expected), "{text}");
    }

    #[test]
    fn the_mac_handoff_answers_a_malformed_argv_before_anything_else() {
        let mut err = Vec::new();
        let code = run_mac(&argv(&[MAC_HANDOFF_ARG, "-to-version", "v2"]), &mut err);
        assert_eq!(code, EXIT_REFUSED);
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("missing required handoff arguments")
        );
    }

    #[test]
    fn a_relaunch_naming_nothing_is_a_no_op() {
        assert!(relaunch(Path::new("")).is_ok());
    }

    #[test]
    fn a_relaunch_that_cannot_start_is_an_error_not_a_silent_exit() {
        assert!(relaunch(Path::new("C:/no-such-install/absent.exe")).is_err());
    }
}
