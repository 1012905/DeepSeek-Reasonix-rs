//! §20 divergence mapping (contract §20), row EXT-046.
//!
//! Each item below is a place where the prose docs, the source, and the
//! inventory disagree, or where the source encodes behavior the docs do not
//! state. No new kernel behavior is introduced here: a test asserts only what
//! this crate's own seam creates or rewrites, and an item already pinned by a
//! unit test in its own module is named in a comment instead of re-asserted.

use reasonix_ext::file_compensate::{
    DEFAULT_FILE_PRIOR_MAX_BYTES, DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES,
};
use reasonix_ext::receipt_store::{
    DEFAULT_RECEIPT_GENERATION_LIMIT, DEFAULT_RECEIPT_PER_GENERATION_LIMIT,
};
use reasonix_ext::ui::{UICardPayload, UIPanelPayload};

// §20 item 1 — the sixth `ask` decision is legal only for tighten-only runtimes
// at `permission.decision`. Already pinned by
// `dispatch::tests::tighten_only_runtimes_may_ask_and_may_not_loosen` and
// `dispatch::tests::ask_is_illegal_for_a_runtime_that_is_not_tighten_only`; the
// six-value enum is covered by `enums::InterceptDecision::WIRE_VALUES`.

// §20 item 2 — dynamic tool specs supplied at initialize beyond the
// manifest-declared names. Already pinned by
// `lifecycle::tests::dynamic_tools_are_described_at_the_handshake_not_the_manifest`,
// `lifecycle::tests::tool_specs_require_the_dynamic_tools_flag`, and
// `lifecycle::tests::duplicate_and_invalid_dynamic_tool_specs_are_refused`.

// §20 item 3 — `agent.before_start` and the session payload variants are
// under-documented in prose but frozen in the source. The 17 points are pinned
// by `intercept::tests::the_seventeen_points_are_the_frozen_set`; the session
// payload shapes decode through the dispatch payloads module and carry no
// separate observable seam in this lane.

// §20 item 5 — nil-vs-empty array semantics in provider conversion. Pinned in
// `tests/providelane_rows.rs`: request messages/tools serialize as present
// arrays, while optional message/descriptor/chunk collections are omitted when
// empty, matching the Go `omitempty` rules in dto_provider.go.

// §20 item 6 — ConflictCollect is a boot-only policy; the Builder defaults to
// ConflictFail. Already pinned by
// `builder::tests::a_disputed_id_aborts_the_build_and_collect_keeps_the_deterministic_winner`.

// §20 item 7 — message-dedup retention is coupled to receipt eviction: a
// suppression key lives exactly as long as its receipt. The guard side is
// pinned by `message_dedup::tests::a_leaving_send_receipt_forgets_the_key_it_recorded`
// and `message_dedup::tests::a_foreign_receipt_forgets_nothing`; the store's
// eviction hook is pinned by `receipt_store::tests::an_eviction_hook_sees_what_the_ledger_dropped`.
// The on-evict-to-guard wiring lives in the frozen runtime lane and has no
// standalone seam to exercise here.

// §20 item 8 — the extension session state is an additive sidecar file that
// never touches the session JSONL; a corrupt or missing store starts empty.
// Already pinned by `sessionstate::tests::a_missing_store_loads_empty_and_the_next_save_creates_it`,
// `sessionstate::tests::a_corrupt_store_starts_empty_instead_of_failing_the_load`,
// and `sessionstate::tests::an_over_cap_blob_on_disk_is_dropped_not_truncated`.

// §20 item 9 — tierRank: claude_compat(50) > codex_compat(40) > plugin(30).
// Already pinned by `source::tests::the_tier_ranks_follow_the_frozen_total_order`
// and `source::tests::compat_tiers_outrank_plugin_but_lose_to_project`.

// §20 item 4 — panel has no Markdown asymmetry: most surfaces render through the
// safe Markdown renderer, but the panel is a composed structured-primitive tree
// without a markdown field.
#[test]
fn panel_carries_no_markdown_body_while_the_card_does() {
    let panel = UIPanelPayload {
        title: "rail".into(),
        text: "status line".into(),
        ..Default::default()
    };
    let panel_json = serde_json::to_value(&panel).expect("panel serializes");
    assert!(
        panel_json.get("markdown").is_none(),
        "the panel is a structured rail and carries no markdown field"
    );

    let card = UICardPayload {
        title: "readout".into(),
        markdown: "# hi".into(),
        ..Default::default()
    };
    let card_json = serde_json::to_value(&card).expect("card serializes");
    assert!(card_json.get("markdown").is_some());
}

// §20 item 10 — retention bounds are observable process-local contract:
// 32 generations × 256 receipts, an 8 MiB entry prior and a 32 MiB owner file
// prior; eviction marks evidence truncated and recovery then refuses clean
// rollback. The eviction→truncation→refusal chain is pinned by the receipt
// store and recovery policy tests; the numeric bounds are pinned here.
#[test]
fn retention_bounds_match_the_frozen_receipt_and_file_prior_limits() {
    assert_eq!(DEFAULT_RECEIPT_GENERATION_LIMIT, 32);
    assert_eq!(DEFAULT_RECEIPT_PER_GENERATION_LIMIT, 256);
    assert_eq!(DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES, 8 << 20);
    assert_eq!(DEFAULT_FILE_PRIOR_MAX_BYTES, 32 << 20);
}
