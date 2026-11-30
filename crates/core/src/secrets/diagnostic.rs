//! Diagnostic errors: keep the identity of a dependency failure, drop its
//! prose (reference: internal/base/secrets/diagnostic.go).
//!
//! A dependency's message may quote anything it read — a server response, a
//! file, a path the user never named. A diagnostic therefore names the class
//! of failure and never repeats the words that came with it.

use std::error::Error;
use std::fmt;

use crate::secrets::redact_endpoint;

/// The fixed identities a dependency failure may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyIdentity {
    /// The call was cancelled.
    Cancelled,
    /// A deadline expired.
    DeadlineExceeded,
    /// The dependency ended without a result.
    Eof,
    /// The dependency ended in the middle of one.
    UnexpectedEof,
}

impl DependencyIdentity {
    /// The wording this identity carries; a diagnostic quotes it verbatim.
    pub fn message(self) -> &'static str {
        match self {
            Self::Cancelled => "context canceled",
            Self::DeadlineExceeded => "context deadline exceeded",
            Self::Eof => "EOF",
            Self::UnexpectedEof => "unexpected EOF",
        }
    }
}

/// The cancellation identity, for a producer that knows the call was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(DependencyIdentity::Cancelled.message())
    }
}

impl Error for Cancelled {}

/// The expired-deadline identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadlineExceeded;

impl fmt::Display for DeadlineExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(DependencyIdentity::DeadlineExceeded.message())
    }
}

impl Error for DeadlineExceeded {}

/// The ended-without-a-result identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Eof;

impl fmt::Display for Eof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(DependencyIdentity::Eof.message())
    }
}

impl Error for Eof {}

/// The ended-mid-result identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnexpectedEof;

impl fmt::Display for UnexpectedEof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(DependencyIdentity::UnexpectedEof.message())
    }
}

impl Error for UnexpectedEof {}

/// What a diagnostic knows about the failure it reports.
#[derive(Debug)]
pub enum DiagnosticKind {
    /// The producer of the failure stated the facts itself.
    Facts(String),
    /// A request failed on a named endpoint; the endpoint is redacted.
    Request {
        /// The endpoint the request went to.
        url: String,
        /// The diagnostic of the request's own cause.
        cause: String,
    },
    /// A known identity, named without its prose.
    Identity(DependencyIdentity),
    /// An opaque dependency failure, named only by its type.
    Dependency {
        /// The type of the underlying error.
        type_name: String,
    },
}

/// An error that keeps a dependency failure's identity and drops its prose.
#[derive(Debug)]
pub struct DiagnosticError {
    kind: DiagnosticKind,
    cause: Option<Box<dyn Error + Send + Sync + 'static>>,
}

impl DiagnosticError {
    /// Wraps a cause whose class this constructor can determine: a known
    /// identity when the chain carries one, otherwise the opaque class.
    pub fn new<E>(cause: E) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        let kind = match known_identity(&cause) {
            Some(identity) => DiagnosticKind::Identity(identity),
            None => DiagnosticKind::Dependency {
                type_name: std::any::type_name::<E>().to_string(),
            },
        };
        Self {
            kind,
            cause: Some(Box::new(cause)),
        }
    }

    /// Wraps a cause whose facts the producer knows: the facts win over
    /// every other reading, because the producer is the only one that can
    /// tell why the operation failed.
    pub fn with_facts<E>(cause: E, facts: impl Into<String>) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        Self {
            kind: DiagnosticKind::Facts(facts.into()),
            cause: Some(Box::new(cause)),
        }
    }

    /// Wraps a request failure: the endpoint is redacted and the cause is
    /// diagnosed in its own right.
    pub fn request<E>(url: impl Into<String>, cause: E) -> Self
    where
        E: Error + Send + Sync + 'static,
    {
        let cause_message = DiagnosticError::new(cause).message();
        Self {
            kind: DiagnosticKind::Request {
                url: url.into(),
                cause: cause_message,
            },
            cause: None,
        }
    }

    /// What this diagnostic knows about the failure.
    pub fn kind(&self) -> &DiagnosticKind {
        &self.kind
    }

    /// The diagnostic text: the identity, without the dependency's prose.
    pub fn message(&self) -> String {
        match &self.kind {
            DiagnosticKind::Facts(facts) => facts.clone(),
            DiagnosticKind::Request { url, cause } => {
                format!("request failed: {}: {}", redact_endpoint(url), cause)
            }
            DiagnosticKind::Identity(identity) => identity.message().to_string(),
            DiagnosticKind::Dependency { type_name } => format!("dependency failure ({type_name})"),
        }
    }
}

impl fmt::Display for DiagnosticError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl Error for DiagnosticError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.cause
            .as_ref()
            .map(|c| c.as_ref() as &(dyn Error + 'static))
    }
}

/// Finds a known identity in the cause chain, the way the reference matches
/// its sentinels.
fn known_identity<E>(cause: &E) -> Option<DependencyIdentity>
where
    E: Error + Send + Sync + 'static,
{
    let mut current: Option<&(dyn Error + 'static)> = Some(cause);
    while let Some(err) = current {
        if err.is::<Cancelled>() {
            return Some(DependencyIdentity::Cancelled);
        }
        if err.is::<DeadlineExceeded>() {
            return Some(DependencyIdentity::DeadlineExceeded);
        }
        if err.is::<Eof>() {
            return Some(DependencyIdentity::Eof);
        }
        if err.is::<UnexpectedEof>() {
            return Some(DependencyIdentity::UnexpectedEof);
        }
        if let Some(io_err) = err.downcast_ref::<std::io::Error>()
            && io_err.kind() == std::io::ErrorKind::UnexpectedEof
        {
            return Some(DependencyIdentity::UnexpectedEof);
        }
        current = err.source();
    }
    None
}

/// Exposes only the byte count of unstructured dependency output.
pub fn omitted_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    format!("dependency output omitted ({} bytes)", text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct DependencyError(&'static str);

    impl fmt::Display for DependencyError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl Error for DependencyError {}

    #[derive(Debug)]
    struct Wrapped(Box<dyn Error + Send + Sync + 'static>);

    impl fmt::Display for Wrapped {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("wrapped")
        }
    }

    impl Error for Wrapped {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(self.0.as_ref())
        }
    }

    #[test]
    fn facts_win_over_every_other_reading() {
        let err = DiagnosticError::with_facts(
            DependencyError("password=hunter2 leaked here"),
            "dependency rejected the credential",
        );
        assert_eq!(err.message(), "dependency rejected the credential");
        assert!(!err.message().contains("hunter2"));
    }

    #[test]
    fn known_identities_are_named_verbatim() {
        assert_eq!(
            DiagnosticError::new(Cancelled).message(),
            "context canceled"
        );
        assert_eq!(
            DiagnosticError::new(DeadlineExceeded).message(),
            "context deadline exceeded"
        );
        assert_eq!(DiagnosticError::new(Eof).message(), "EOF");
        assert_eq!(
            DiagnosticError::new(UnexpectedEof).message(),
            "unexpected EOF"
        );
    }

    #[test]
    fn identity_is_found_through_the_cause_chain() {
        let err = DiagnosticError::new(Wrapped(Box::new(Cancelled)));
        assert_eq!(err.message(), "context canceled");
    }

    #[test]
    fn unknown_dependency_is_named_by_its_type_only() {
        let err = DiagnosticError::new(DependencyError("connection refused to 10.0.0.4"));
        assert_eq!(
            err.message(),
            format!(
                "dependency failure ({})",
                std::any::type_name::<DependencyError>()
            )
        );
        assert!(!err.message().contains("10.0.0.4"));
    }

    #[test]
    fn request_failure_redacts_the_endpoint_and_diagnoses_the_cause() {
        let err = DiagnosticError::request(
            "https://user:hunter2@example.com/v1/models",
            DependencyError("server said no"),
        );
        assert!(err.message().starts_with("request failed: "));
        assert!(!err.message().contains("hunter2"));
        assert!(!err.message().contains("server said no"));
    }

    #[test]
    fn request_failure_nests_a_known_identity() {
        let err = DiagnosticError::request("https://example.com/v1", DeadlineExceeded);
        assert_eq!(
            err.message(),
            "request failed: https://example.com/v1: context deadline exceeded"
        );
    }

    #[test]
    fn omitted_text_counts_bytes_and_stays_empty_for_nothing() {
        assert_eq!(omitted_text(""), "");
        assert_eq!(omitted_text("abc"), "dependency output omitted (3 bytes)");
        assert_eq!(omitted_text("é"), "dependency output omitted (2 bytes)");
    }

    #[test]
    fn diagnostic_error_keeps_the_cause_reachable() {
        let err = DiagnosticError::new(DependencyError("inner"));
        assert!(err.source().is_some());
    }
}
