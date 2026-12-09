//! MCP-038: the §33 divergence review, audited against the landed Rust slice.
//!
//! Each §33 decision names its landing row; the still-open residuals stay with
//! their wip rows (MCP-015/018/019/028/034) and this wave's narrowed slices.
//! The assertions below pin the decisions that are checkable in this crate; the
//! audit itself is recorded in the ledger evidence and the wave PR body.

use reasonix_ext::mcp::version::{ERA_CODES, OLDEST_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS};

// 1. AGENTS.md §5.1 mapping correction: the Rust kernel maps the MCP client to
//    `core/crates/ext/src/mcp`; this document records the Go `internal/ext/plugin`
//    source-of-truth note in its header. No extension-protocol mis-map remains
//    in the Rust layout.
//
// 2. Version matrix is load-bearing: the four revisions, newest first, and the
//    oldest-revision fallback are pinned here (MCP-002/003).
#[test]
fn version_matrix_matches_the_negotiation_decision() {
    assert_eq!(SUPPORTED_PROTOCOL_VERSIONS.len(), 4);
    assert_eq!(SUPPORTED_PROTOCOL_VERSIONS[3], OLDEST_PROTOCOL_VERSION);
    assert_eq!(SUPPORTED_PROTOCOL_VERSIONS[0], "2025-11-25");
    assert_eq!(ERA_CODES.len(), 3);
}

// 3. Error prose discipline: a dependency's message must never reach diagnostic
//    text; `reasonix_core::secrets::diagnostic` exposes fixed identities and
//    unknown-cause type names only (MCP-007).
//
// 4. Identity asymmetry: approval, persistence and the fingerprint take the
//    projected identity URL; only the network call carries the raw URL
//    (MCP-027, `security::normalize_identity_url`).
//
// 5. Shared on-disk artifacts: schema cache (MCP-014), tool pins (MCP-024),
//    launcher locks (MCP-034) and OAuth state files are the same files the host
//    sees; the port does not shadow or split them.
//
// 6. Fail-closed catalog policy: dropped header annotations do not keep a tool
//    (MCP-011); resource templates without a match are rejected (MCP-006); a
//    tool the client cannot verify against its pins holds all (MCP-024).
//
// 7. Clamps never trusted from the server: catalog TTL, poll hints and image
//    budgets are bounded locally (MCP-028; MCP-031 image budget this wave).
//
// 8. Platform asymmetries: env-key equality casefolds on Windows only, exact
//    elsewhere (`stdio_resolve::env_key_equal`); SSE legacy, stdio resolution
//    and temp-dir handling follow the running platform.
//
// 9. Security invariants: redirects stay same-origin (MCP-012), launcher git
//    env is scrubbed (MCP-017), OAuth state and elicitation/task input share the
//    trust path (MCP-019/029), scope step-up is bounded (MCP-026), loopback
//    HTTP is the accepted plaintext target.
//
// 10. Pinning invariant: lazy placeholders carry their pin (MCP-016), held tool
//     pins digest the declared schema (MCP-024), and the composition guard pins
//     the first catalog (MCP-036 process/guard state this wave; host wiring
//     residual).

#[test]
fn the_input_bounds_are_the_frozen_round_and_request_caps() {
    use reasonix_ext::mcp::version::{MAX_INPUT_REQUESTS, MAX_INPUT_ROUNDS};
    assert_eq!(MAX_INPUT_ROUNDS, 4);
    assert_eq!(MAX_INPUT_REQUESTS, 16);
}
