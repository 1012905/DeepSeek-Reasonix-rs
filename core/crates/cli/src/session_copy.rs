//! `--copy`: the guard, the copy plan, and which stream the copy notice goes
//! to (CLI-024).
//!
//! Parity target: `internal/frontend/cli/cli.go:310-335` (`applyRunCopy`) and
//! `session_lease.go:50-87` for the label and title the copy carries. Reading
//! and writing the transcript is the session store's; this module decides when
//! a copy happens, what it is called, and where the person is told about it.

use crate::text::COPY_REQUIRES_RESUME;

/// Why `--copy` did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyError {
    /// `--copy` with no session to duplicate and no fresh start to hide it.
    RequiresSession,
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CopyError::RequiresSession => write!(f, "{COPY_REQUIRES_RESUME}"),
        }
    }
}

/// Where the human copy notice is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeStream {
    Stdout,
    Stderr,
}

/// `applyRunCopy`: a structured payload (`json`, `stream-json`) or `--print`
/// keeps stdout machine-readable, so the notice goes to stderr; a plain text
/// run keeps it on stdout, where callers scrape the copied path.
pub fn copy_notice_stream(output_format: &str, print_only: bool) -> NoticeStream {
    if output_format == "text" && !print_only {
        NoticeStream::Stdout
    } else {
        NoticeStream::Stderr
    }
}

/// The notice line itself.
pub fn copy_notice_line(copied: &str) -> String {
    format!("continuing in a session copy: {copied}\n")
}

/// What the copy is called, from the source session's metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyPlan {
    /// Transcript label: the model that wrote it, else `session`.
    pub label: String,
    /// Sidecar title; a named session's copy is marked as one.
    pub title: Option<String>,
}

/// `copySessionForWriting`'s naming: the label comes from the source model and
/// the copy's title is the source title with " (copy)" appended.
pub fn copy_plan(model: Option<&str>, custom_title: &str, topic_title: &str) -> CopyPlan {
    let model = model.unwrap_or("").trim();
    let label = if model.is_empty() {
        "session".to_owned()
    } else {
        model.to_owned()
    };
    let title = [custom_title.trim(), topic_title.trim()]
        .into_iter()
        .find(|title| !title.is_empty())
        .map(|title| format!("{title} (copy)"));
    CopyPlan { label, title }
}

/// What a run does about `--copy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyDecision {
    /// Continue in the resolved path untouched.
    Keep(String),
    /// Duplicate the source first and continue in the copy.
    Copy {
        source: String,
        plan: CopyPlan,
        notice: NoticeStream,
    },
}

/// `applyRunCopy`'s decision. `started_fresh` means `--continue` found no
/// session, so there is nothing to duplicate and nothing to complain about.
pub fn decide_copy(
    resume_path: &str,
    started_fresh: bool,
    copy: bool,
    output_format: &str,
    print_only: bool,
    plan: CopyPlan,
) -> Result<CopyDecision, CopyError> {
    if !copy || resume_path.is_empty() {
        if copy && !started_fresh {
            return Err(CopyError::RequiresSession);
        }
        return Ok(CopyDecision::Keep(resume_path.to_owned()));
    }
    Ok(CopyDecision::Copy {
        source: resume_path.to_owned(),
        plan,
        notice: copy_notice_stream(output_format, print_only),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> CopyPlan {
        copy_plan(Some("mimo-pro"), "", "")
    }

    #[test]
    fn copy_without_a_session_is_the_quoted_usage_error() {
        assert_eq!(
            decide_copy("", false, true, "text", false, plan()),
            Err(CopyError::RequiresSession)
        );
        assert_eq!(
            CopyError::RequiresSession.to_string(),
            "--copy requires --resume or --continue"
        );
    }

    #[test]
    fn a_fresh_continue_skips_the_copy() {
        assert_eq!(
            decide_copy("", true, true, "text", false, plan()),
            Ok(CopyDecision::Keep(String::new()))
        );
    }

    #[test]
    fn no_copy_flag_keeps_the_resolved_path() {
        assert_eq!(
            decide_copy("/s/a.jsonl", false, false, "text", false, plan()),
            Ok(CopyDecision::Keep("/s/a.jsonl".to_owned()))
        );
    }

    #[test]
    fn the_notice_keeps_stdout_for_plain_text_runs_only() {
        assert_eq!(copy_notice_stream("text", false), NoticeStream::Stdout);
        for format in ["text", "json", "stream-json"] {
            assert_eq!(copy_notice_stream(format, true), NoticeStream::Stderr);
        }
        assert_eq!(copy_notice_stream("json", false), NoticeStream::Stderr);
        assert_eq!(
            copy_notice_stream("stream-json", false),
            NoticeStream::Stderr
        );
    }

    #[test]
    fn a_copy_request_carries_its_source_plan_and_stream() {
        let decision = decide_copy(
            "/s/a.jsonl",
            false,
            true,
            "json",
            false,
            copy_plan(None, "Refactor", "old topic"),
        )
        .unwrap();
        assert_eq!(
            decision,
            CopyDecision::Copy {
                source: "/s/a.jsonl".to_owned(),
                plan: CopyPlan {
                    label: "session".to_owned(),
                    title: Some("Refactor (copy)".to_owned()),
                },
                notice: NoticeStream::Stderr,
            }
        );
        assert_eq!(
            copy_notice_line("/s/b.jsonl"),
            "continuing in a session copy: /s/b.jsonl\n"
        );
    }

    #[test]
    fn the_plan_falls_back_from_custom_title_to_topic() {
        assert_eq!(
            copy_plan(Some("m"), "", "topic"),
            CopyPlan {
                label: "m".to_owned(),
                title: Some("topic (copy)".to_owned()),
            }
        );
        assert_eq!(
            copy_plan(Some("  "), "  ", "  "),
            CopyPlan {
                label: "session".to_owned(),
                title: None,
            }
        );
    }
}
