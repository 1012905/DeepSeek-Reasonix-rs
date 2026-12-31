//! The operation-scoped question registry a remote dial stops for (Go
//! ask.go's `AskBroker`): a link-layer ask blocks the operation that raised it
//! until a person answers it over `POST /asks/{id}/answer`, the operation
//! ends, or patience elapses. Its only reader is HTTP, which is why the
//! broker lives in this crate and the dial-side prompt adapter does not.
//!
//! This file is the test-first stub: the behavior lands behind the tests in
//! `asks_tests.rs`, which fail without it.

#[cfg(test)]
#[path = "asks_tests.rs"]
mod tests;
