//! The confirmation token (Go `control.confirmToken`).
//!
//! The token is an **unkeyed** sha256 over exactly what the person was shown
//! except the clock, in Go's field order with Go's field names. It is not a
//! tamper proof: on a machine where anything can write the state directory,
//! anything can forge a confirmed schedule (see the state store's module doc).
//! A changed byte here is a changed wire: a preview's token must be accepted
//! by the create that follows it, byte-for-byte.

use chrono::Timelike;
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use reasonix_agent::schedule::Facts;
use reasonix_state::schedule::{CreateRequest, Trigger};

use super::views::zero_time;

/// The digested body: Go's anonymous struct, field names and order included.
#[derive(Serialize)]
struct ConfirmBody {
    #[serde(rename = "Label")]
    label: String,
    #[serde(rename = "Trigger")]
    trigger: Trigger,
    #[serde(rename = "Folder")]
    folder: String,
    #[serde(rename = "Model")]
    model: reasonix_state::schedule::Model,
    #[serde(rename = "Prompt")]
    prompt: String,
    #[serde(rename = "Budget")]
    budget: reasonix_state::schedule::Budget,
    #[serde(rename = "PerDayMax")]
    per_day_max: i64,
    #[serde(rename = "Expiry")]
    expiry: i64,
}

/// The exact bytes Go marshals for the digest, exposed so a table test can
/// pin them rather than only their hash.
pub(crate) fn confirm_body(req: &CreateRequest, f: &Facts, expiry_days: i64) -> String {
    let body = ConfirmBody {
        label: req.label.clone(),
        // Go keeps only kind, everySec, and the second-truncated UTC instant
        // of the trigger; the anchor stays the zero time Go omits.
        trigger: Trigger {
            at: f.trigger.at.with_nanosecond(0).unwrap_or(f.trigger.at),
            anchor: zero_time(),
            ..f.trigger.clone()
        },
        folder: f.folder.clone(),
        model: f.model.clone(),
        prompt: f.prompt.clone(),
        budget: f.budget.clone(),
        per_day_max: f.per_day_max,
        expiry: expiry_days,
    };
    // Go ignores the marshal error and hashes the empty body; same bytes here.
    reasonix_contract::gojson::marshal(&body).unwrap_or_default()
}

/// The hex digest Go's preview→create carry-over sends.
pub(crate) fn confirm_token(req: &CreateRequest, f: &Facts, expiry_days: i64) -> String {
    let body = confirm_body(req, f, expiry_days);
    let sum = Sha256::digest(body.as_bytes());
    let mut hex = String::with_capacity(sum.len() * 2);
    for byte in sum {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}
