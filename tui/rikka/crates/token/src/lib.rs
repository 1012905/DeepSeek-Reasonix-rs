//! Heuristic token estimation for plain text, code and structured output.
//!
//! The estimator is dependency-free and does not load any tokenizer vocabulary.
//! It classifies characters into words, numbers, whitespace, punctuation, CJK,
//! emoji, dense identifiers and other scripts, then applies content-specific
//! coefficients. It is meant for budgets and rough accounting, not for
//! reproducing a provider tokenizer exactly.
//!
//! # Scope
//!
//! This crate is a pure library. It does not implement BPE or SentencePiece,
//! and it does not model chat templates, tool definitions, images or model
//! families. Text is processed in a single pass with bounded memory; the same
//! input always produces the same result on every platform.
//!
//! # Content detection
//!
//! [`estimate`] detects one of six shapes, in this order:
//! diff, JSON, Markdown, log, code and prose. Detection is deliberately
//! conservative for mixed documents. When the caller already knows the shape,
//! [`estimate_as`] skips detection and uses the requested rule.
//!
//! # Accuracy
//!
//! Coefficients are fixed-point approximations of modern general-purpose BPE
//! tokenizers. Natural-language text is typically within roughly ±20%,
//! structured text within ±25%, and logs or dense identifiers within ±30%.
//! Short strings, unusual tokenizer families, and long runs of punctuation or
//! digits are the main outliers. There is no calibration data in the crate.
//!
//! Control characters and ANSI escape sequences are counted as raw text. If
//! the caller wants to estimate the text a model actually sees, strip terminal
//! control sequences before calling the estimator.
//!
//! # Examples
//!
//! ```
//! use tui_token::{Content, classify, estimate, estimate_as};
//!
//! assert_eq!(estimate("hello world"), 2);
//! assert_eq!(estimate_as("hello world", Content::Prose), 2);
//!
//! assert_eq!(classify(r#"{"ok":true}"#), Content::Json);
//! assert!(estimate(r#"{"ok":true}"#) > 0);
//!
//! let code = "fn main() {\n    println!(\"hi\");\n}";
//! assert!(estimate_as(code, Content::Code) > 0);
//! ```

mod cost;
mod detect;
mod rules;
mod scan;

/// The content shape used to select estimation rules.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum Content {
    /// Natural-language prose, comments and free-form text.
    Prose,
    /// Source code, configuration and markup-like text.
    Code,
    /// JSON objects and arrays, including minified and pretty-printed forms.
    Json,
    /// Timestamped application or service logs.
    Log,
    /// Markdown documents, including fenced and inline code.
    Markdown,
    /// Unified diffs and patch files.
    Diff,
}

/// Estimates the number of tokens in `text`, detecting its content shape.
///
/// The result is a heuristic for modern general-purpose BPE tokenizers. Empty
/// input returns 0; any non-empty input returns at least 1.
///
/// # Examples
///
/// ```
/// assert_eq!(tui_token::estimate("hello world"), 2);
/// assert_eq!(tui_token::estimate(""), 0);
/// ```
#[must_use]
pub fn estimate(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    estimate_as(text, detect::classify(text))
}

/// Estimates `text` with a specific content rule, without detection.
///
/// Use this when the caller already knows the content shape. Passing
/// [`Content::Json`] for malformed JSON falls back to prose estimation rather
/// than failing.
///
/// # Examples
///
/// ```
/// use tui_token::{Content, estimate_as};
///
/// assert_eq!(estimate_as("hello world", Content::Prose), 2);
/// assert!(estimate_as(r#"{"ok":true}"#, Content::Json) > 0);
/// ```
#[must_use]
pub fn estimate_as(text: &str, content: Content) -> u64 {
    if text.is_empty() {
        return 0;
    }
    match content {
        Content::Prose => rules::prose::estimate(text),
        Content::Code => rules::code::estimate(text),
        Content::Json => rules::json::estimate(text),
        Content::Log => rules::log::estimate(text),
        Content::Markdown => rules::markdown::estimate(text),
        Content::Diff => rules::diff::estimate(text),
    }
}

/// Returns the detected content shape for `text`.
///
/// Detection is heuristic and never returns an `Auto` variant; ambiguous text
/// falls back to [`Content::Prose`]. Empty or whitespace-only input also
/// returns [`Content::Prose`].
///
/// # Examples
///
/// ```
/// use tui_token::{Content, classify};
///
/// assert_eq!(classify(r#"{"ok":true}"#), Content::Json);
/// assert_eq!(classify("# Notes\n\nA paragraph."), Content::Markdown);
/// assert_eq!(classify("plain prose"), Content::Prose);
/// ```
#[must_use]
pub fn classify(text: &str) -> Content {
    detect::classify(text)
}
