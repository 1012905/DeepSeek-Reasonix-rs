//! `--resume` query resolution: exact id/basename/path, partial title or
//! preview, opaque machine session ids, and the ambiguous listing (CLI-023).
//!
//! Parity target: `internal/frontend/cli/cli_flags.go:104-200`. The listing and
//! the machine identity live in their owners; this module resolves a query
//! against rows the caller already listed and ids the caller already derives.

use crate::flags::RESUME_PICKER_SENTINEL;
use crate::text::AMBIGUOUS_RESUME_HINT;

/// One listed session, as far as query matching and the ambiguity listing need
/// it. `branch_id` is the transcript stem (`sessionstore.BranchID`); the
/// minute is the row's last activity already formatted in local time, because
/// the zone belongs to the platform.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionCandidate {
    pub path: String,
    pub branch_id: String,
    pub custom_title: String,
    pub topic_title: String,
    pub preview: String,
    pub turns: i64,
    pub last_activity_minute: String,
    pub recovered: bool,
}

impl SessionCandidate {
    fn basename(&self) -> &str {
        path_basename(&self.path)
    }
}

/// Why a query resolved to nothing, or to more than one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionQueryError {
    /// No listed session matched the query.
    NoMatch { query: String },
    /// Several sessions matched; the listing lets the caller choose.
    Ambiguous {
        query: String,
        matches: Vec<SessionCandidate>,
    },
    /// A machine id was given but the identity key could not be derived.
    MachineIdentityUnavailable,
}

impl std::fmt::Display for SessionQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionQueryError::NoMatch { query } => write!(f, "no session matches {query:?}"),
            SessionQueryError::Ambiguous { query, matches } => write!(
                f,
                "session query {query:?} is ambiguous ({} matches)",
                matches.len()
            ),
            SessionQueryError::MachineIdentityUnavailable => {
                write!(f, "machine identity is unavailable")
            }
        }
    }
}

impl std::error::Error for SessionQueryError {}

/// Go `BranchID`: the transcript stem, extension removed.
pub fn branch_id(path: &str) -> String {
    let base = path_basename(path);
    match base.rfind('.') {
        Some(idx) if idx > 0 => base[..idx].to_owned(),
        Some(_) => String::new(),
        None => base.to_owned(),
    }
}

/// `filepath.Base` for both separators, "." for a bare name and "/" for a
/// trailing separator.
fn path_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return if path.is_empty() { "." } else { "/" };
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

/// `looksLikeMachineSessionID`: `session_` plus exactly 32 lowercase hex chars.
pub fn looks_like_machine_session_id(query: &str) -> bool {
    const PREFIX: &str = "session_";
    let Some(hex) = query.strip_prefix(PREFIX) else {
        return false;
    };
    hex.len() == 32
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `resolveSessionQuery`. `machine_id` derives the opaque id for a branch id;
/// it is only consulted for a query shaped like one, and its absence is the
/// identity-unavailable error the reference reports.
pub fn resolve_session_query(
    query: &str,
    sessions: &[SessionCandidate],
    machine_id: impl Fn(&str) -> Option<String>,
) -> Result<String, SessionQueryError> {
    let query = query.trim();
    if query.is_empty() || query == RESUME_PICKER_SENTINEL {
        return Ok(String::new());
    }
    if looks_like_machine_session_id(query) {
        for session in sessions {
            if session.path.is_empty() {
                continue;
            }
            match machine_id(&session.branch_id) {
                Some(id) if id == query => return Ok(session.path.clone()),
                Some(_) => {}
                None => return Err(SessionQueryError::MachineIdentityUnavailable),
            }
        }
        return Err(SessionQueryError::NoMatch {
            query: query.to_owned(),
        });
    }

    let lower = query.to_lowercase();
    let mut exact: Vec<&SessionCandidate> = Vec::new();
    let mut partial: Vec<&SessionCandidate> = Vec::new();
    for session in sessions {
        let id = session.branch_id.as_str();
        let base = session.basename();
        if query == id || query == base || query == session.path {
            exact.push(session);
            continue;
        }
        let haystack = [
            id,
            base,
            &session.custom_title,
            &session.topic_title,
            &session.preview,
        ]
        .join("\n")
        .to_lowercase();
        if haystack.contains(&lower) {
            partial.push(session);
        }
    }
    let matches = if exact.is_empty() { partial } else { exact };
    match matches.len() {
        0 => Err(SessionQueryError::NoMatch {
            query: query.to_owned(),
        }),
        1 => Ok(matches[0].path.clone()),
        _ => Err(SessionQueryError::Ambiguous {
            query: query.to_owned(),
            matches: matches.into_iter().cloned().collect(),
        }),
    }
}

/// `sessionPickerLabel`: turn count and the first title the row carries,
/// truncated for the listing.
pub fn picker_label(session: &SessionCandidate) -> String {
    let preview = first_non_empty([
        &session.custom_title,
        &session.topic_title,
        &session.preview,
    ]);
    let preview = if preview.is_empty() {
        "(no user message yet)".to_owned()
    } else {
        truncate_chars(&preview, 60)
    };
    let badge = if session.recovered {
        "recovered · "
    } else {
        ""
    };
    format!("{badge}{} turns · {preview}", session.turns)
}

fn first_non_empty<const N: usize>(values: [&String; N]) -> String {
    values
        .into_iter()
        .map(String::as_str)
        .find(|v| !v.is_empty())
        .unwrap_or("")
        .to_owned()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// `reportResumeQueryError`: the error line and, for an ambiguous query, one
/// line per match by the id `--resume` accepts plus the rerun hint.
pub fn report_session_query_error(err: &SessionQueryError) -> String {
    let mut out = format!("error: {err}\n");
    if let SessionQueryError::Ambiguous { matches, .. } = err {
        for session in matches {
            out.push_str(&format!(
                "  {}  {}  {}\n",
                session.last_activity_minute,
                session.branch_id,
                picker_label(session)
            ));
        }
        out.push_str(AMBIGUOUS_RESUME_HINT);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(path: &str, custom: &str, topic: &str, preview: &str) -> SessionCandidate {
        SessionCandidate {
            path: path.to_owned(),
            branch_id: branch_id(path),
            custom_title: custom.to_owned(),
            topic_title: topic.to_owned(),
            preview: preview.to_owned(),
            turns: 3,
            last_activity_minute: "2026-11-17 09:41".to_owned(),
            recovered: false,
        }
    }

    fn no_machine_id(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn empty_and_sentinel_queries_keep_the_default() {
        assert_eq!(
            resolve_session_query("  ", &[], no_machine_id),
            Ok(String::new())
        );
        assert_eq!(
            resolve_session_query(RESUME_PICKER_SENTINEL, &[], no_machine_id),
            Ok(String::new())
        );
    }

    #[test]
    fn exact_id_basename_and_path_win_over_partial() {
        let rows = vec![
            session("/s/abc-1.jsonl", "", "", "fix the parser bug"),
            session("/s/def.jsonl", "parser rewrite", "", ""),
        ];
        for query in ["abc-1", "abc-1.jsonl", "/s/abc-1.jsonl"] {
            assert_eq!(
                resolve_session_query(query, &rows, no_machine_id),
                Ok("/s/abc-1.jsonl".to_owned()),
                "{query}"
            );
        }
        assert_eq!(
            resolve_session_query("rewrite", &rows, no_machine_id),
            Ok("/s/def.jsonl".to_owned())
        );
        assert!(matches!(
            resolve_session_query("parser", &rows, no_machine_id),
            Err(SessionQueryError::Ambiguous { .. })
        ));
    }

    #[test]
    fn partial_matches_cover_titles_and_preview() {
        let rows = vec![
            session("/s/a.jsonl", "", "", "unrelated"),
            session("/s/b.jsonl", "", "Migrate the ledger", ""),
        ];
        assert_eq!(
            resolve_session_query("ledger", &rows, no_machine_id),
            Ok("/s/b.jsonl".to_owned())
        );
        assert_eq!(
            resolve_session_query("UNRELATED", &rows, no_machine_id),
            Ok("/s/a.jsonl".to_owned())
        );
    }

    #[test]
    fn no_match_and_ambiguous_are_typed() {
        let rows = vec![
            session("/s/a.jsonl", "", "", "same words"),
            session("/s/b.jsonl", "", "", "same words"),
        ];
        assert_eq!(
            resolve_session_query("absent", &rows, no_machine_id),
            Err(SessionQueryError::NoMatch {
                query: "absent".to_owned()
            })
        );
        let err = resolve_session_query("same", &rows, no_machine_id).unwrap_err();
        match &err {
            SessionQueryError::Ambiguous { matches, .. } => assert_eq!(matches.len(), 2),
            other => panic!("expected ambiguous, got {other:?}"),
        }
        assert_eq!(
            report_session_query_error(&err),
            format!(
                "error: session query \"same\" is ambiguous (2 matches)\n  \
                 2026-11-17 09:41  a  3 turns · same words\n  \
                 2026-11-17 09:41  b  3 turns · same words\n{AMBIGUOUS_RESUME_HINT}\n"
            )
        );
    }

    #[test]
    fn machine_ids_resolve_by_identity_and_never_by_title() {
        let rows = vec![session("/s/branch.jsonl", "session matches", "", "")];
        let machine = "session_0123456789abcdef0123456789abcdef";
        assert!(looks_like_machine_session_id(machine));
        assert!(!looks_like_machine_session_id(
            "session_0123456789ABCDEF0123456789abcdef"
        ));
        assert!(!looks_like_machine_session_id("session_0123"));
        assert_eq!(
            resolve_session_query(machine, &rows, |id| {
                assert_eq!(id, "branch");
                Some(machine.to_owned())
            }),
            Ok("/s/branch.jsonl".to_owned())
        );
        assert_eq!(
            resolve_session_query(machine, &rows, no_machine_id),
            Err(SessionQueryError::MachineIdentityUnavailable)
        );
        assert_eq!(
            resolve_session_query("session_ffffffffffffffffffffffffffffffff", &rows, |_| {
                Some(machine.to_owned())
            }),
            Err(SessionQueryError::NoMatch {
                query: "session_ffffffffffffffffffffffffffffffff".to_owned()
            })
        );
    }

    #[test]
    fn picker_label_truncates_and_marks_recovery() {
        let mut row = session("/s/a.jsonl", "", "", &"x".repeat(70));
        assert_eq!(picker_label(&row), format!("3 turns · {}…", "x".repeat(60)));
        row.recovered = true;
        row.custom_title = "named".to_owned();
        assert_eq!(picker_label(&row), "recovered · 3 turns · named");
        row.custom_title.clear();
        row.recovered = false;
        row.preview.clear();
        assert_eq!(picker_label(&row), "3 turns · (no user message yet)");
    }

    #[test]
    fn branch_id_strips_the_extension_like_the_reference() {
        assert_eq!(branch_id(""), "");
        assert_eq!(
            branch_id(r"C:\sessions\20261117-120000.000000000-model.jsonl"),
            "20261117-120000.000000000-model"
        );
        assert_eq!(branch_id(".hidden"), "");
        assert_eq!(branch_id("a/b/c.txt"), "c");
        assert_eq!(branch_id("C:\\a\\b\\"), "b");
    }
}
