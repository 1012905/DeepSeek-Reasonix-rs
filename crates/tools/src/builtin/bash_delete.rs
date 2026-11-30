//! The destructive-delete guard (parity targets: `internal/tools/builtin/
//! bash_delete.go`, `bash_delete_interpreter.go` and the reference
//! `internal/base/shellparse/delete.go` walk): the delete calls a command
//! contains, the interpreter payloads it hides one behind, and the refusal
//! that stops a recursive delete whose target cannot be bounded.
//!
//! The reference walks a bash AST; this port reads the structured statements
//! the shell lexer produces, so a command it cannot decompose is judged as
//! unknown rather than guessed at.

#![forbid(unsafe_code)]

use reasonix_core::shellparse::WordPart;
use reasonix_core::shellparse_analysis::{DYNAMIC_ARG, lift};
use reasonix_safety::sandbox::shell::ShellKind;

use super::bash_tool::{
    CODE_ANALYSIS_UNKNOWN, CODE_DELETE_NONLITERAL, CODE_DELETE_OPTION, CODE_DELETE_SEQUENCE,
    CODE_DESTRUCTIVE_TARGET, CODE_SYNTAX_ERROR, MESSAGE_ANALYSIS_DYNAMIC_EXECUTABLE,
    MESSAGE_ANALYSIS_INTERPRETER_PAYLOAD, MESSAGE_ANALYSIS_NESTED_EXTENT,
    MESSAGE_DELETE_NONLITERAL, MESSAGE_DELETE_OPTION, MESSAGE_DELETE_SEQUENCE,
    MESSAGE_DESTRUCTIVE_TARGET, analyze_recursive_delete, delete_directory_change, delete_refusal,
    literal_delete_path, syntax_error_message, unwrap_delete_command,
};
use super::confine::{real_path, real_roots, within, within_fold};
use super::network::{network_roots, refuse_network_path};
use super::pathgo;
use crate::refusal::Refusal;

/// The deepest nesting the judge follows (Go `judgeDelete`).
const MAX_JUDGE_DEPTH: usize = 12;

/// The deepest statement nesting the analyzer follows.
const MAX_ANALYSIS_DEPTH: usize = 8;

/// One command the analyzer read (reference `shellparse.DeleteCall`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteCall {
    /// The command name; empty when the call has no name or the name is not
    /// a literal word.
    pub name: String,
    /// The literal arguments; an argument only known at run time reads empty.
    pub args: Vec<String>,
    /// The call sits where a safe target cannot be established (an
    /// assignment, a backgrounded or negated statement, or a nested block).
    pub unsafe_call: bool,
}

/// The delete calls one command contains (reference
/// `shellparse.DeleteAnalysis`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteAnalysis {
    pub standalone: bool,
    pub calls: Vec<DeleteCall>,
    pub syntax_error: String,
}

/// Analyzes the delete calls a command contains.
///
/// `Err` is a parse failure: the command's shape could not be read, so no
/// judgement about it is possible.
pub fn analyze_delete_calls(command: &str) -> Result<DeleteAnalysis, String> {
    analyze_at(command, 0)
}

fn analyze_at(command: &str, depth: usize) -> Result<DeleteAnalysis, String> {
    if depth > MAX_ANALYSIS_DEPTH {
        return Err(String::from(
            "the command nests deeper than the analyzer follows",
        ));
    }
    let lifted = lift(command).map_err(|e| e.to_string())?;
    let mut analysis = DeleteAnalysis {
        standalone: true,
        calls: Vec::new(),
        syntax_error: String::new(),
    };
    let mut covered = 0usize;
    for (index, leaf) in lifted.leaves.iter().enumerate() {
        if lifted.opaque[index].is_some() {
            analysis.calls.push(unsafe_call());
            let start = covered.min(leaf.end);
            let increment = command.get(start..leaf.end).unwrap_or("");
            covered = leaf.end;
            let inner = strip_control_keyword(increment);
            if inner.changed && !inner.text.trim().is_empty() {
                let nested = analyze_at(&inner.text, depth + 1)?;
                for mut call in nested.calls {
                    call.unsafe_call = true;
                    analysis.calls.push(call);
                }
            }
            continue;
        }
        covered = leaf.end;
        let Some(call) = read_leaf(leaf) else {
            analysis.calls.push(unsafe_call());
            continue;
        };
        analysis.calls.push(call);
        for inner in substitutions(leaf) {
            let nested = analyze_at(&inner, depth + 1)?;
            for mut call in nested.calls {
                call.unsafe_call = true;
                analysis.calls.push(call);
            }
        }
    }
    Ok(analysis)
}

/// The call a readable statement makes: its name, its literal arguments and
/// whether a safe target can be established for it.
fn read_leaf(leaf: &reasonix_core::shellparse_analysis::Leaf) -> Option<DeleteCall> {
    let mut assignment = false;
    let mut name_index = None;
    for index in 0..leaf.argv.len() {
        if is_assignment_word(leaf, index) {
            assignment = true;
            continue;
        }
        name_index = Some(index);
        break;
    }
    let name_index = name_index?;
    let name = literal(
        leaf.argv
            .get(name_index)
            .map(String::as_str)
            .unwrap_or_default(),
    );
    let mut args = Vec::new();
    for word in leaf.argv.iter().skip(name_index + 1) {
        args.push(literal(word));
    }
    Some(DeleteCall {
        name,
        args,
        unsafe_call: assignment || leaf.background || leaf.negated,
    })
}

fn unsafe_call() -> DeleteCall {
    DeleteCall {
        name: String::new(),
        args: Vec::new(),
        unsafe_call: true,
    }
}

/// A word only known at run time reads empty (Go's `StaticWord` failure).
fn literal(word: &str) -> String {
    if word == DYNAMIC_ARG {
        String::new()
    } else {
        word.to_owned()
    }
}

/// Whether the statement's word at `index` is a leading assignment.
fn is_assignment_word(leaf: &reasonix_core::shellparse_analysis::Leaf, index: usize) -> bool {
    let Some(parts) = leaf.parts.get(index) else {
        return false;
    };
    let [WordPart::Lit(text)] = &parts[..] else {
        return false;
    };
    let Some((name, _)) = text.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The command substitutions a statement carries; their contents are
/// statements of their own.
fn substitutions(leaf: &reasonix_core::shellparse_analysis::Leaf) -> Vec<String> {
    let mut out = Vec::new();
    for word in &leaf.parts {
        collect_substitutions(word, &mut out);
    }
    out
}

fn collect_substitutions(parts: &[WordPart], out: &mut Vec<String>) {
    for part in parts {
        match part {
            WordPart::CmdSubst(text) => out.push(text.clone()),
            WordPart::DblQuoted(inner) => collect_substitutions(inner, out),
            _ => {}
        }
    }
}

/// A nested block's text with the keyword that opened it dropped, so the
/// statements the block holds can be read on their own.
struct BlockText {
    text: String,
    /// Whether a keyword was dropped; text without one is the whole
    /// construct again, and reading it would not end.
    changed: bool,
}

/// Drops the separator and the keyword that open a nested block.
fn strip_control_keyword(increment: &str) -> BlockText {
    let trimmed = increment.trim_start_matches([';', '|', '&', ' ', '\t', '\n', '\r']);
    let (word, rest) = match trimmed.find(char::is_whitespace) {
        Some(at) => (&trimmed[..at], &trimmed[at..]),
        None => (trimmed, ""),
    };
    let keyword = matches!(
        word,
        "if" | "then"
            | "else"
            | "elif"
            | "do"
            | "done"
            | "fi"
            | "for"
            | "while"
            | "until"
            | "case"
            | "esac"
            | "select"
            | "{"
            | "("
            | "}"
            | ")"
    );
    if keyword {
        return BlockText {
            text: String::from(rest),
            changed: true,
        };
    }
    BlockText {
        text: String::from(trimmed),
        changed: false,
    }
}

/// The delete guard's inputs: where the command runs, what it may write, and
/// which shell reads it.
pub struct DeleteGuard<'a> {
    /// The directory the command runs in.
    pub work_dir: &'a str,
    /// The configured write roots.
    pub write_roots: &'a [String],
    /// The session's own temporary directory, writable by the guard.
    pub session_temp: Option<&'a str>,
    /// The shell that reads the command.
    pub shell_kind: ShellKind,
}

impl DeleteGuard<'_> {
    /// The directory a relative target resolves against.
    fn cwd(&self) -> String {
        if !self.work_dir.is_empty() {
            return self.work_dir.to_owned();
        }
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The roots a delete target may sit under.
    fn roots(&self) -> Vec<String> {
        let mut roots = self.write_roots.to_vec();
        if roots.is_empty() {
            roots.push(self.cwd());
        }
        if let Some(temp) = self.session_temp
            && !temp.is_empty()
        {
            roots.push(temp.to_owned());
        }
        roots
    }
}

/// What the guard learned about a command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Judgement {
    contains_delete: bool,
    dynamic_payload: bool,
}

/// Refuses a command whose recursive delete cannot be bounded.
pub fn refuse_destructive_delete(guard: &DeleteGuard, command: &str) -> Result<(), Refusal> {
    let mut seen = Judgement::default();
    let result = judge(guard, command, 0, false, &mut seen);
    if result.is_ok() && seen.contains_delete && seen.dynamic_payload {
        return Err(delete_refusal(
            CODE_ANALYSIS_UNKNOWN,
            MESSAGE_ANALYSIS_INTERPRETER_PAYLOAD,
        ));
    }
    result
}

fn judge(
    guard: &DeleteGuard,
    command: &str,
    depth: usize,
    prior_unsafe: bool,
    seen: &mut Judgement,
) -> Result<(), Refusal> {
    if depth > MAX_JUDGE_DEPTH {
        return Err(delete_refusal(
            CODE_ANALYSIS_UNKNOWN,
            MESSAGE_ANALYSIS_NESTED_EXTENT,
        ));
    }
    let analysis = match analyze_delete_calls(command) {
        Ok(analysis) => analysis,
        Err(err) => {
            return Err(delete_refusal(
                CODE_SYNTAX_ERROR,
                &syntax_error_message(&err),
            ));
        }
    };
    let powershell = guard.shell_kind == ShellKind::PowerShell;
    // The write roots are fixed once, before any directory change narrows
    // the scope: a target is measured against the roots the run was given,
    // not against the directory a preceding `cd` moved into.
    let mut effective_roots: Vec<String> = guard.write_roots.to_vec();
    if effective_roots.is_empty() {
        effective_roots.push(guard.cwd());
    }
    let mut unsafe_sequence = prior_unsafe;
    let mut directories = vec![guard.cwd()];
    for call in &analysis.calls {
        if let Some((payload, interpreter_powershell)) = delete_interpreter(call) {
            for arg in &call.args {
                if arg.is_empty() {
                    seen.dynamic_payload = true;
                }
            }
            if payload.is_empty() {
                seen.dynamic_payload = true;
            } else {
                for dir in &directories {
                    let inner = DeleteGuard {
                        work_dir: dir,
                        write_roots: &effective_roots,
                        session_temp: guard.session_temp,
                        shell_kind: if interpreter_powershell {
                            ShellKind::PowerShell
                        } else {
                            guard.shell_kind
                        },
                    };
                    judge(
                        &inner,
                        &payload,
                        depth + 1,
                        unsafe_sequence || call.unsafe_call,
                        seen,
                    )?;
                }
            }
            unsafe_sequence = true;
            continue;
        }
        if delete_directory_change(&call.name) {
            let (next, known) = infer_delete_directories(&directories, call);
            directories = next;
            unsafe_sequence = unsafe_sequence || !known;
            continue;
        }
        let extent = analyze_recursive_delete(&call.name, &call.args, powershell);
        if !extent.recursive {
            unsafe_sequence = true;
            continue;
        }
        seen.contains_delete = true;
        if call.name.is_empty() || extent.dynamic_command {
            return Err(delete_refusal(
                CODE_ANALYSIS_UNKNOWN,
                MESSAGE_ANALYSIS_DYNAMIC_EXECUTABLE,
            ));
        }
        if unsafe_sequence || call.unsafe_call {
            return Err(delete_refusal(
                CODE_DELETE_SEQUENCE,
                MESSAGE_DELETE_SEQUENCE,
            ));
        }
        if extent.unknown_option {
            return Err(delete_refusal(CODE_DELETE_OPTION, MESSAGE_DELETE_OPTION));
        }
        for target in &extent.targets {
            if !literal_delete_path(target) {
                return Err(delete_refusal(
                    CODE_DELETE_NONLITERAL,
                    MESSAGE_DELETE_NONLITERAL,
                ));
            }
            for dir in &directories {
                let scoped = DeleteGuard {
                    work_dir: dir,
                    write_roots: &effective_roots,
                    session_temp: guard.session_temp,
                    shell_kind: guard.shell_kind,
                };
                if !bounded_delete_target(&scoped, target) {
                    return Err(delete_refusal(
                        CODE_DESTRUCTIVE_TARGET,
                        MESSAGE_DESTRUCTIVE_TARGET,
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The interpreter payload a call hides a delete behind, and whether that
/// interpreter reads PowerShell.
fn delete_interpreter(call: &DeleteCall) -> Option<(String, bool)> {
    let (base, args, known) = unwrap_delete_command(&call.name, &call.args);
    if !known {
        return None;
    }
    match base.as_str() {
        "iex" | "invoke-expression" => {
            if args.len() == 1 {
                return Some((args[0].clone(), false));
            }
            if args.len() == 2 && args[0].eq_ignore_ascii_case("-command") {
                return Some((args[1].clone(), false));
            }
            Some((String::new(), false))
        }
        "powershell" | "pwsh" => {
            let (payload, ok) = powershell_interpreter_payload(&args);
            if ok { Some((payload, true)) } else { None }
        }
        "bash" | "sh" => {
            for (index, arg) in args.iter().enumerate() {
                if arg == "--" {
                    break;
                }
                if arg.starts_with('-')
                    && !arg.starts_with("--")
                    && arg[1..].contains('c')
                    && index + 1 < args.len()
                {
                    return Some((args[index + 1].clone(), false));
                }
            }
            None
        }
        _ => None,
    }
}

/// The payload a PowerShell interpreter call carries.
fn powershell_interpreter_payload(args: &[String]) -> (String, bool) {
    for (index, arg) in args.iter().enumerate() {
        match arg.to_ascii_lowercase().as_str() {
            "-command" | "-c" => {
                let parts: Vec<String> = args[index + 1..]
                    .iter()
                    .map(|p| {
                        if p.is_empty() {
                            String::from("$__reasonix_unknown")
                        } else {
                            p.clone()
                        }
                    })
                    .collect();
                return (parts.join(" "), true);
            }
            "-encodedcommand" | "-enc" => {
                if args.len() != index + 2 {
                    return (String::new(), true);
                }
                return (decode_powershell_payload(&args[index + 1]), true);
            }
            _ => {}
        }
    }
    (String::new(), false)
}

/// Decodes a base64 UTF-16LE PowerShell payload.
fn decode_powershell_payload(value: &str) -> String {
    let Some(raw) = base64_decode(value) else {
        return String::new();
    };
    if raw.len() % 2 != 0 {
        return String::new();
    }
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// The standard base64 alphabet; a payload that does not decode is empty.
fn base64_decode(value: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(value.len() / 4 * 3);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in value.bytes() {
        if byte == b'=' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let index = ALPHABET.iter().position(|c| *c == byte)? as u32;
        buffer = (buffer << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

/// The directories a delete may name after a literal directory change.
fn infer_delete_directories(directories: &[String], call: &DeleteCall) -> (Vec<String>, bool) {
    if directories.len() >= 64
        || call.unsafe_call
        || call.args.len() != 1
        || !literal_delete_path(&call.args[0])
    {
        return (directories.to_vec(), false);
    }
    let mut next = directories.to_vec();
    for dir in directories {
        let mut path = call.args[0].clone();
        if !pathgo::is_abs(&path) {
            path = join_raw(dir, &path);
        }
        next.push(path);
    }
    (next, true)
}

/// Whether a delete target stays inside the workspace or a granted write
/// root.
fn bounded_delete_target(guard: &DeleteGuard, target: &str) -> bool {
    if !literal_delete_path(target) {
        return false;
    }
    if cfg!(windows)
        && (target.starts_with('/') || (target.starts_with('\\') && !pathgo::is_abs(target)))
    {
        return false;
    }
    if target.contains(':') {
        let volume = pathgo::volume_name(target);
        let rest = target.trim_start_matches(volume.as_str());
        if !pathgo::is_abs(target) || rest.contains(':') {
            return false;
        }
    }
    let cwd = guard.cwd();
    let mut target = target.to_owned();
    if !pathgo::is_abs(&target) {
        target = join_raw(&cwd, &target);
    }
    let roots = network_roots(&cwd, &[guard.write_roots]);
    let root_refs: Vec<&str> = roots.iter().map(|r| r.as_str()).collect();
    if refuse_network_path(&target, &root_refs).is_some() {
        return false;
    }
    let Ok(resolved) = real_path(&target) else {
        return false;
    };
    let (parent, _) = pathgo::split(&resolved);
    if parent == resolved {
        return false;
    }
    for home in home_dirs() {
        let Ok(real_home) = real_path(&home) else {
            return false;
        };
        if within_fold(&resolved, &real_home) {
            return false;
        }
    }
    let workspace_path = guard
        .write_roots
        .first()
        .cloned()
        .unwrap_or_else(|| guard.cwd());
    let Ok(workspace) = real_path(&workspace_path) else {
        return false;
    };
    if within_fold(&resolved, &workspace) {
        return false;
    }
    for root in real_roots(&guard.roots()) {
        if within(&root, &resolved) && !within_fold(&resolved, &root) {
            return true;
        }
    }
    false
}

/// A path joined without cleaning: a `..` segment names the parent, and
/// cleaning it away would widen the scope the delete may reach.
fn join_raw(dir: &str, path: &str) -> String {
    format!("{dir}{}{path}", pathgo::separator())
}

/// The user's home directories (Go `os.UserHomeDir`).
fn home_dirs() -> Vec<String> {
    let mut out = Vec::new();
    for key in ["HOME", "USERPROFILE"] {
        if let Ok(value) = std::env::var(key)
            && !value.is_empty()
        {
            out.push(value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_recursive_delete_is_one_call() {
        let analysis = analyze_delete_calls("rm -rf build").unwrap();
        assert_eq!(analysis.calls.len(), 1);
        assert_eq!(analysis.calls[0].name, "rm");
        assert_eq!(analysis.calls[0].args, vec!["-rf", "build"]);
        assert!(!analysis.calls[0].unsafe_call);
    }

    #[test]
    fn an_expansion_reads_as_an_empty_argument() {
        let analysis = analyze_delete_calls("rm -rf $HOME").unwrap();
        assert_eq!(analysis.calls[0].args, vec!["-rf", ""]);
    }

    #[test]
    fn a_nested_block_contributes_its_own_calls() {
        let analysis = analyze_delete_calls("if true; then rm -rf x; fi").unwrap();
        let names: Vec<&str> = analysis.calls.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"rm"));
        assert!(analysis.calls.iter().any(|c| c.unsafe_call));
    }

    #[test]
    fn a_command_substitution_contributes_its_own_calls() {
        let analysis = analyze_delete_calls("echo \"$(cd ..; rm -rf child)\"").unwrap();
        let names: Vec<&str> = analysis.calls.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"rm"));
    }

    #[test]
    fn an_assignment_makes_the_call_unsafe() {
        let analysis = analyze_delete_calls("x=1 rm -rf y").unwrap();
        assert_eq!(analysis.calls[0].name, "rm");
        assert!(analysis.calls[0].unsafe_call);
    }

    #[test]
    fn a_wrapped_delete_keeps_its_spelling() {
        let analysis = analyze_delete_calls("command rm -rf y").unwrap();
        assert_eq!(analysis.calls[0].name, "command");
        assert_eq!(analysis.calls[0].args, vec!["rm", "-rf", "y"]);
        let extent = super::super::bash_tool::analyze_recursive_delete(
            &analysis.calls[0].name,
            &analysis.calls[0].args,
            false,
        );
        assert!(extent.recursive, "the wrapper hides a recursive delete");
    }
}
