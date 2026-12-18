//! The withdrawal enforcement: what an index read has to establish before a
//! release may be moved onto, and what must not be guessed in its place when the
//! read did not happen.
//!
//! The published channel keeps naming a pulled release on purpose
//! (`.github/workflows/withdraw-studio-version.yml`: `latest.json` is deliberately
//! untouched), so `studio-versions.json` is the only document that refuses a
//! withdrawn build, and the read of it is the only enforcement point. A read that
//! answered nothing used to be reported the same way as a read that answered
//! "nothing was pulled", which handed the release straight back to the channel
//! fallback. Each case below names the mutation it exists to forbid.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::Value;

use crate::updater::index::{IndexRow, WithdrawnRow};
use crate::updater::routes::withdrawal_refusal;
use crate::updater::updater_tests::{
    Mirror, host_platform_manifest, index_doc, index_row, releases, withdrawn_row,
};
use crate::updater::{CODE_WITHDRAWAL_UNCONFIRMED, CODE_WITHDRAWN, Phase, Updater, Withdrawal};

/// The build the channel manifest advertises — the name `host_platform_manifest`
/// gives its own document.
const CHANNEL: &str = "0.10.1";
/// A release the rollback index carries, which none of these cases asks to install.
const ROLLBACK: &str = "0.9.0";
/// A closed port. Connect refusal is what a dropped socket, a 429 and a TLS blip
/// all look like to the caller: a read that did not answer.
const UNREACHABLE: &str = "http://127.0.0.1:1/studio-versions.json";
/// Past the 600 s catalog/index read TTL, so the next read really goes out, and
/// inside the 900 s `INDEX_STALE_AFTER` bound, so the held copy still answers.
const HELD_USABLE: Duration = Duration::from_secs(700);
/// Past both, so the held copy is a guess about a document nobody has re-read.
const HELD_SPENT: Duration = Duration::from_secs(1_000);

/// A mirror whose channel advertises [`CHANNEL`] and whose index path answers 404
/// until a case publishes it.
async fn channel() -> Mirror {
    Mirror::open(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await
}

/// The same mirror with an index listing [`ROLLBACK`] and nothing else: read,
/// parsed, and silent about the release the channel advertises.
async fn index_listing_rollback() -> Mirror {
    let mut mirror = channel().await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                ROLLBACK,
                "2026-10-01T00:00:00Z",
                None,
            )],
            Vec::new(),
        ),
    );
    mirror
}

/// The same mirror with [`CHANNEL`] pulled after publication.
async fn index_withdrawing_channel() -> Mirror {
    let mut mirror = channel().await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                ROLLBACK,
                "2026-10-01T00:00:00Z",
                None,
            )],
            vec![withdrawn_row(
                index_row(&mirror.base, CHANNEL, "2026-12-05T00:00:00Z", None),
                "the bundle does not launch on Windows",
            )],
        ),
    );
    mirror
}

/// A body the index parser refuses: the origin answered, and what it answered is
/// not a list of releases.
fn not_an_index() -> Vec<u8> {
    b"<html>a github page, not a json list</html>".to_vec()
}

/// Waits for a spawned install to reach a phase that will not move again.
async fn settled(updater: &std::sync::Arc<Updater>) -> crate::updater::UpdateProgressBody {
    for _ in 0..250 {
        let progress = updater.progress();
        if matches!(
            progress.phase,
            Phase::Ready | Phase::Error | Phase::Cancelled
        ) {
            return progress;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    updater.progress()
}

/// The versions the hub lists, as the panel reads them.
fn rows(hub: &crate::updater::VersionHubBody) -> Vec<String> {
    hub.versions.iter().map(|row| row.version.clone()).collect()
}

/// A channel that cannot be consulted is not a channel that cleared the release.
///
/// The mutation: mapping the failed fetch to "no index" and letting
/// `manifest_for` fall through to `if same_version(&channel.version, target)`,
/// which is how a transport error installed a build the publisher had taken back.
#[tokio::test]
async fn an_unreachable_index_refuses_the_release_the_channel_still_advertises() {
    let mut mirror = channel().await;
    mirror.config.index_url = UNREACHABLE.to_owned();
    let updater = mirror.updater();

    let err = updater
        .manifest_for(CHANNEL)
        .await
        .expect_err("a withdrawal nobody checked is not a withdrawal nobody made");
    assert_eq!(
        err.code(),
        CODE_WITHDRAWAL_UNCONFIRMED,
        "the refusal carries its own identity, not the channel's: {err}"
    );
    assert_ne!(
        err.code(),
        CODE_WITHDRAWN,
        "could not tell is not the same claim as the publisher pulled it"
    );
    assert!(
        err.to_string().starts_with(CHANNEL)
            && err
                .to_string()
                .contains("could not be checked against the published index"),
        "the refusal names the release and the read that failed: {err}"
    );

    updater
        .start_install(CHANNEL, false, releases(""))
        .expect("the request is accepted and then refused by the pipeline");
    let progress = settled(&updater).await;
    assert_eq!(progress.phase, Phase::Error);
    assert_eq!(
        progress.code.as_deref(),
        Some(CODE_WITHDRAWAL_UNCONFIRMED),
        "err={:?} — a refused read must not reach the download",
        progress.err
    );
    let last = updater.health().last.expect("a recorded outcome");
    assert_eq!(
        (last.outcome.as_str(), last.code.as_deref()),
        ("failed", Some(CODE_WITHDRAWAL_UNCONFIRMED))
    );
    assert!(
        !mirror
            .dir
            .path()
            .join("current")
            .join("0.10.1.artifact")
            .exists(),
        "an unchecked release never reaches the active slot"
    );
    let staged = mirror
        .dir
        .path()
        .join("staging")
        .read_dir()
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false);
    assert!(
        !staged,
        "the refusal stopped the move before a byte was fetched"
    );
}

/// The two answers that are not a refusal, and must stay not-refusals: a channel
/// with no index document, and an index that simply does not carry the release.
///
/// The mutation: collapsing either into `Unknown` — which would refuse every
/// install on a channel that has never published an index, and every rollback
/// whose row was trimmed off the history.
#[tokio::test]
async fn an_absent_or_silent_index_is_an_answer_and_leaves_the_channel_in_charge() {
    // No index document at all: the channel branch has never published one.
    let absent = channel().await;
    let manifest = absent
        .updater()
        .manifest_for(CHANNEL)
        .await
        .expect("a channel with no index still updates");
    assert_eq!(manifest.version, CHANNEL);

    // An index that was read and names a different release.
    let silent = index_listing_rollback().await;
    let manifest = silent
        .updater()
        .manifest_for(CHANNEL)
        .await
        .expect("a release the index does not carry is not a release it pulled");
    assert_eq!(
        manifest.version, CHANNEL,
        "the channel manifest's own build"
    );

    for (what, updater) in [
        ("an absent index document", absent.updater()),
        ("an index that does not name the release", silent.updater()),
    ] {
        let hub = updater.versions_hub("").await;
        assert!(
            hub.err.is_none() && hub.err_code.is_none(),
            "{what} was read; nothing about it is a failure the panel must repeat"
        );
    }
}

/// A pulled release keeps the identity it has always had, so the new refusal
/// cannot be the one a client sees for a real withdrawal.
#[tokio::test]
async fn a_read_index_that_names_the_release_pulled_still_refuses_it_as_withdrawn() {
    let mirror = index_withdrawing_channel().await;
    let updater = mirror.updater();

    let err = updater
        .manifest_for(CHANNEL)
        .await
        .expect_err("the index names the release as pulled");
    assert_eq!(err.code(), CODE_WITHDRAWN, "message: {err}");
    let gone = updater.withdrawal_gate(CHANNEL).await;
    assert!(
        matches!(gone, Withdrawal::Withdrawn(ref row) if row.reason == "the bundle does not launch on Windows"),
        "the gate carries the publisher's reason"
    );
    // The release the index does list is untouched by its neighbour's withdrawal,
    // and the running build keeps its row even though nothing lists it.
    let hub = updater.versions_hub("").await;
    assert_eq!(
        rows(&hub),
        vec![String::from("0.10.0"), String::from(ROLLBACK)]
    );
    assert!(hub.withdrawn.is_none(), "the running build was not pulled");
}

/// A held copy the read could not refresh is still evidence — and still evidence
/// in the refusing direction, where it matters.
///
/// The mutation: declaring `Unknown` on a failed fetch without looking at the
/// cache, which would drop a withdrawal this machine read minutes earlier.
#[tokio::test]
async fn a_held_withdrawal_still_refuses_after_the_read_that_would_confirm_it_fails() {
    let mut mirror = index_withdrawing_channel().await;
    let updater = mirror.updater();
    let err = updater
        .manifest_for(CHANNEL)
        .await
        .expect_err("the index names the release as pulled");
    assert_eq!(err.code(), CODE_WITHDRAWN);

    mirror.bytes("/studio-versions.json", not_an_index());
    updater.age_index_cache(HELD_USABLE);
    let err = updater
        .manifest_for(CHANNEL)
        .await
        .expect_err("the held withdrawal still stands after a read that did not answer");
    assert_eq!(
        err.code(),
        CODE_WITHDRAWN,
        "the cache is consulted before the question is called open: {err}"
    );
}

/// A held copy inside the staleness bound answers the question a failed read
/// could not, so the install path keeps working through a channel outage.
///
/// The mutation: dropping the `INDEX_STALE_AFTER` fallback in favour of an
/// unconditional `Unknown`, which bricks updates for anyone who cannot reach the
/// index for one read.
#[tokio::test]
async fn a_held_index_inside_the_bound_answers_for_a_read_that_did_not_complete() {
    let mut mirror = index_listing_rollback().await;
    let updater = mirror.updater();
    assert_eq!(
        updater
            .manifest_for(CHANNEL)
            .await
            .expect("the channel release resolves")
            .version,
        CHANNEL
    );

    mirror.bytes("/studio-versions.json", not_an_index());
    updater.age_index_cache(HELD_USABLE);
    let manifest = updater
        .manifest_for(CHANNEL)
        .await
        .expect("a held document is knowledge, not a failure");
    assert_eq!(manifest.version, CHANNEL);
    let hub = updater.versions_hub("").await;
    assert!(
        hub.err.is_none(),
        "an answered-for read is not reported as an unconfirmed one: {hub:?}"
    );
}

/// The same copy past the bound is not evidence. The release it would have
/// cleared may have been pulled in the interval nobody read.
///
/// The mutation: trusting the cache without an age bound, which makes a client
/// that lost the network offer a release the publisher withdrew after the copy was
/// taken — the blindness the bound exists to cap.
#[tokio::test]
async fn a_held_index_past_the_bound_is_not_evidence_that_nothing_was_pulled() {
    let mut mirror = index_listing_rollback().await;
    let updater = mirror.updater();
    assert!(updater.manifest_for(CHANNEL).await.is_ok());

    mirror.bytes("/studio-versions.json", not_an_index());
    updater.age_index_cache(HELD_SPENT);
    let err = updater
        .manifest_for(CHANNEL)
        .await
        .expect_err("a copy past the bound proves nothing about a withdrawal");
    assert_eq!(err.code(), CODE_WITHDRAWAL_UNCONFIRMED, "message: {err}");
}

/// The whole channel being down is one condition, and it keeps its own identity:
/// the shell's advice for a release nobody can reach is not the advice for a
/// withdrawal list that needs re-reading.
///
/// The mutation: refusing with `update.withdrawal_unconfirmed` whenever the index
/// read failed, whatever else did, which renames an outage as a security stop.
#[tokio::test]
async fn a_channel_that_answers_nothing_is_reported_as_the_outage_it_is() {
    let mut mirror = channel().await;
    mirror.config.index_url = UNREACHABLE.to_owned();
    mirror.config.catalog_url = "http://127.0.0.1:1/latest.json".to_owned();
    let updater = mirror.updater();

    let err = updater
        .manifest_for(CHANNEL)
        .await
        .expect_err("nothing can be resolved from a channel that answers nothing");
    assert_eq!(
        err.code(),
        "update.catalog_unreachable",
        "the broader failure names the refusal: {err}"
    );
}

/// The panel reports an unreadable index instead of reporting its rows as
/// checked.
///
/// The mutation: leaving `err` and `err_code` empty when the index read failed and
/// the catalog answered, which is the same conflation as the install hole, pointed
/// at the reader.
#[tokio::test]
async fn the_hub_says_when_the_withdrawal_list_is_unconfirmed_and_keeps_what_it_holds() {
    let mut mirror = index_listing_rollback().await;
    let updater = mirror.updater();
    let healthy = updater.versions_hub("").await;
    assert!(
        healthy.err.is_none() && healthy.err_code.is_none(),
        "what a healthy read reports does not change: {healthy:?}"
    );
    assert_eq!(
        healthy.latest, ROLLBACK,
        "a read index decides the offer, not the channel"
    );
    assert!(!healthy.newer);
    assert_eq!(
        rows(&healthy),
        vec![String::from("0.10.0"), String::from(ROLLBACK)]
    );

    // A fresh reader, so the answer comes from the read and not from the copy the
    // healthy read above left behind: the case is an index that cannot be read at
    // all, with nothing held to fall back on.
    mirror.bytes("/studio-versions.json", not_an_index());
    let hub = mirror.updater().versions_hub("").await;
    assert_eq!(
        hub.err_code,
        Some(CODE_WITHDRAWAL_UNCONFIRMED),
        "a read that failed is visible rather than silent: {hub:?}"
    );
    assert!(
        hub.err
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty()),
        "the panel carries the account of the read, not only that it failed"
    );
    assert_eq!(
        hub.current, "0.10.0",
        "an unconfirmed read does not erase what this machine runs"
    );
    assert_eq!(
        rows(&hub),
        vec![String::from("0.10.0"), String::from(CHANNEL)],
        "the manifest's own two rows stand until the index is read again"
    );
    assert_eq!(hub.latest, CHANNEL);
    assert!(
        hub.withdrawn.is_none(),
        "nothing is asserted about a withdrawal in either direction"
    );
}

/// The route's two refusals, and the one answer that is not a refusal.
///
/// The mutation: mapping `Unconfirmed` to `Clear` — the hole this whole file is
/// about, at the request boundary — or giving it `update.withdrawn`, which would
/// tell a person their release was pulled when nobody could check.
#[tokio::test]
async fn the_install_route_refuses_an_unconfirmed_withdrawal_as_a_condition_that_retires() {
    assert!(
        withdrawal_refusal(CHANNEL, &Withdrawal::Clear).is_none(),
        "a cleared release is not refused at the gate"
    );

    let refusal = withdrawal_refusal(
        CHANNEL,
        &Withdrawal::Unconfirmed("the index did not answer".to_owned()),
    )
    .expect("an unchecked withdrawal refuses the start");
    assert_eq!(
        refusal.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "the read is the condition, and a later read may clear it"
    );
    let body = json_of(refusal).await;
    assert_eq!(body["code"], CODE_WITHDRAWAL_UNCONFIRMED);
    assert_eq!(
        body["params"]["detail"], body["error"],
        "the account is one text for the log and the translated shell"
    );
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|text| text.contains("the index did not answer")),
        "the refusal names the failed read: {body}"
    );

    let gone = WithdrawnRow {
        entry: IndexRow {
            version: CHANNEL.to_owned(),
            ..Default::default()
        },
        reason: "the bundle does not launch on Windows".to_owned(),
        withdrawn_at: String::new(),
    };
    let refusal = withdrawal_refusal(CHANNEL, &Withdrawal::Withdrawn(gone))
        .expect("a pulled release is refused");
    assert_eq!(refusal.status(), StatusCode::CONFLICT);
    let body = json_of(refusal).await;
    assert_eq!(body["code"], CODE_WITHDRAWN);
    assert_ne!(
        body["code"],
        Value::String(CODE_WITHDRAWAL_UNCONFIRMED.to_owned()),
        "the two claims stay two identities on the wire"
    );
}

async fn json_of(response: axum::response::Response) -> Value {
    let body = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .expect("a refusal carries a body");
    serde_json::from_slice(&body).expect("a refusal is JSON")
}

/// The code is the name the shell keys its sentence on, so it is part of the wire
/// contract and not a string to reword.
#[test]
fn the_new_identity_is_the_name_the_client_reads() {
    assert_eq!(CODE_WITHDRAWAL_UNCONFIRMED, "update.withdrawal_unconfirmed");
    assert_eq!(CODE_WITHDRAWN, "update.withdrawn");
}
