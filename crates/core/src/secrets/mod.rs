//! Secrets projection helpers shared across the kernel: redaction of
//! credentials from endpoints, configuration values and command
//! arguments (reference: internal/base/secrets).

mod credpaths;
mod diagnostic;
mod endpoint;
mod hostsecrets;
mod url;

pub use credpaths::{
    CredentialRoots, SSH_PUBLIC_NAMES, credential_dirs, credential_file_paths,
    credential_read_path, fold_paths, forbidden_read_paths, protect_credential_files,
    sensitive_file_name, sensitive_home_dirs, set_protect_credential_files,
};
pub use diagnostic::{
    Cancelled, DeadlineExceeded, DependencyIdentity, DiagnosticError, DiagnosticKind, Eof,
    UnexpectedEof, omitted_text,
};
pub use endpoint::{
    ENDPOINT_REDACTED, credential_key, credential_value, redact_args, redact_config_map,
    redact_config_value, redact_endpoint,
};
pub use hostsecrets::{host_secret_paths, register_host_secret_path};
