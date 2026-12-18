//! Structured UI wire types and strict decoders (contract §6, §12.11).
//!
//! An extension publishes typed surfaces and asks typed questions; nothing here
//! can carry HTML, CSS, JavaScript, or a URL. Payload documents are decoded
//! strictly by kind before a host renders them.

pub mod surface;
pub mod view;

use crate::error::ProtocolFault;
use crate::rawjson::RawJson;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use surface::{
    SurfacePayload, UIActionRef, UICardPayload, UIFormField, UIFormPayload, UIKeyValue,
    UINotificationPayload, UIPanelPayload, UIStatusPayload,
};
pub use view::{
    ANCHOR_TOOL, MAX_ANCHOR_LEN, MAX_VIEW_DEPTH, MAX_VIEW_LABEL, MAX_VIEW_NODES, MAX_VIEW_SLOT_ID,
    MAX_VIEW_TEXT, UINode, UIViewPayload,
};

use crate::enums::{UIRequestKind, UISurfaceKind};

/// One namespaced UI action an extension declares at initialize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIActionDecl {
    #[serde(rename = "actionId")]
    pub action_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

/// Invokes one action declared at initialize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIActionParams {
    #[serde(rename = "actionId")]
    pub action_id: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
}

/// The extension's answer to one action invocation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIActionResult {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

/// Delivers a published form's values back to the extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UISubmitParams {
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub generation: u64,
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Acknowledges one form submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UISubmitResult {
    pub accepted: bool,
}

/// Publishes or replaces one structured surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIPublishParams {
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub generation: u64,
    pub kind: UISurfaceKind,
    pub payload: RawJson,
}

/// Acknowledges one publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIPublishResult {
    pub accepted: bool,
}

/// Asks the host to block on one structured prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIRequestParams {
    #[serde(rename = "surfaceId")]
    pub surface_id: String,
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub generation: u64,
    pub kind: UIRequestKind,
    pub payload: RawJson,
}

/// One prompt's answer; `cancelled` distinguishes dismissal from an empty set.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIRequestResult {
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Why a payload document failed strict decoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UIPayloadError {
    #[error("{0}")]
    Invalid(String),
}

impl UIPayloadError {
    /// Builds an invalid-payload error carrying the decoder's detail.
    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::Invalid(detail.into())
    }
}

/// Strictly decodes the payload of one `host/ui/publish` call.
///
/// Unknown fields, an enum value the kind does not declare, and a violation of
/// the kind's own rules are all rejected, so the extension is told what to fix
/// instead of having the surface dropped silently.
pub fn decode_ui_publish_payload(
    kind: UISurfaceKind,
    raw: &RawJson,
) -> Result<SurfacePayload, UIPayloadError> {
    let payload = match kind {
        UISurfaceKind::Status => SurfacePayload::Status(decode_payload(raw)?),
        UISurfaceKind::Card => SurfacePayload::Card(decode_payload(raw)?),
        UISurfaceKind::Form => SurfacePayload::Form(decode_payload(raw)?),
        UISurfaceKind::Notification => SurfacePayload::Notification(decode_payload(raw)?),
        UISurfaceKind::Panel => SurfacePayload::Panel(decode_payload(raw)?),
        UISurfaceKind::View => SurfacePayload::View(decode_payload(raw)?),
    };
    payload.validate()?;
    Ok(payload)
}

/// Strictly decodes the payload of one `host/ui/request` call.
///
/// Every request kind carries a form-shaped document: a confirm is a form with
/// one confirm field (or a bare message), and the others compose the matching
/// field kind.
pub fn decode_ui_request_payload(
    kind: UIRequestKind,
    raw: &RawJson,
) -> Result<UIFormPayload, UIPayloadError> {
    match kind {
        UIRequestKind::Confirm
        | UIRequestKind::Input
        | UIRequestKind::Select
        | UIRequestKind::Multiselect => {
            let form: UIFormPayload = decode_payload(raw)?;
            form.validate()?;
            Ok(form)
        }
    }
}

fn decode_payload<T>(raw: &RawJson) -> Result<T, UIPayloadError>
where
    T: for<'de> Deserialize<'de>,
{
    if raw.get().trim().is_empty() {
        return Err(UIPayloadError::invalid("payload is empty"));
    }
    serde_json::from_str(raw.get())
        .map_err(|err| UIPayloadError::invalid(format!("payload does not match its shape: {err}")))
}

/// Turns a decode failure into the host's `invalid_params` identity.
pub fn invalid_payload_fault(kind: &str, err: &UIPayloadError) -> ProtocolFault {
    ProtocolFault::new(
        crate::error::ErrorReason::InvalidParams,
        format!("invalid {kind} surface payload: {err}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::{UIFieldKind, UISeverity};

    fn raw(text: &str) -> RawJson {
        RawJson::parse(text).unwrap()
    }

    #[test]
    fn action_decl_round_trips() {
        let decl = UIActionDecl {
            action_id: "acme.refresh".into(),
            label: "Refresh".into(),
        };
        let json = serde_json::to_string(&decl).unwrap();
        assert_eq!(
            json,
            "{\"actionId\":\"acme.refresh\",\"label\":\"Refresh\"}"
        );
        assert_eq!(serde_json::from_str::<UIActionDecl>(&json).unwrap(), decl);
    }

    #[test]
    fn status_and_card_decode_by_kind() {
        let status = decode_ui_publish_payload(
            UISurfaceKind::Status,
            &raw("{\"label\":\"syncing\",\"severity\":\"warn\",\"progress\":0.5}"),
        )
        .unwrap();
        let SurfacePayload::Status(status) = status else {
            panic!("expected status payload");
        };
        assert_eq!(status.label, "syncing");
        assert_eq!(status.severity, Some(UISeverity::Warn));

        let card = decode_ui_publish_payload(
            UISurfaceKind::Card,
            &raw(
                "{\"title\":\"Plan\",\"fields\":[{\"key\":\"steps\",\"value\":\"3\"}],\
                  \"actions\":[{\"actionId\":\"run\",\"label\":\"Run\"}]}",
            ),
        )
        .unwrap();
        let SurfacePayload::Card(card) = card else {
            panic!("expected card payload");
        };
        assert_eq!(card.fields[0].key, "steps");
        assert_eq!(card.actions[0].action_id, "run");
    }

    #[test]
    fn surface_decoders_reject_unknown_fields_and_empty_required_text() {
        assert!(
            decode_ui_publish_payload(
                UISurfaceKind::Status,
                &raw("{\"label\":\"x\",\"html\":\"<b>\"}")
            )
            .is_err()
        );
        assert!(
            decode_ui_publish_payload(UISurfaceKind::Status, &raw("{\"label\":\"\"}")).is_err()
        );
        assert!(
            decode_ui_publish_payload(
                UISurfaceKind::Card,
                &raw("{\"fields\":[{\"key\":\"\",\"value\":\"v\"}]}")
            )
            .is_err()
        );
        assert!(
            decode_ui_publish_payload(UISurfaceKind::Notification, &raw("{\"body\":\"b\"}"))
                .is_err()
        );
    }

    #[test]
    fn request_payloads_are_form_shaped_for_every_kind() {
        for kind in [
            UIRequestKind::Confirm,
            UIRequestKind::Input,
            UIRequestKind::Select,
            UIRequestKind::Multiselect,
        ] {
            let form =
                decode_ui_request_payload(kind, &raw("{\"message\":\"Proceed?\",\"fields\":[]}"))
                    .unwrap();
            assert_eq!(form.message, "Proceed?");
        }
        assert!(
            decode_ui_request_payload(
                UIRequestKind::Confirm,
                &raw("{\"fields\":[{\"key\":\"\",\"kind\":\"confirm\"}]}")
            )
            .is_err()
        );
    }

    #[test]
    fn form_fields_keep_typed_options_and_defaults() {
        let form = decode_ui_request_payload(
            UIRequestKind::Select,
            &raw(
                "{\"fields\":[{\"key\":\"pick\",\"label\":\"Pick one\",\"kind\":\"select\",\
                  \"options\":[\"a\",\"b\"],\"default\":\"a\",\"required\":true}]}",
            ),
        )
        .unwrap();
        assert_eq!(form.fields[0].kind, UIFieldKind::Select);
        assert_eq!(form.fields[0].options, vec!["a", "b"]);
        assert_eq!(form.fields[0].default, Some(serde_json::json!("a")));
        assert!(form.fields[0].required);
        assert!(
            decode_ui_request_payload(
                UIRequestKind::Select,
                &raw("{\"fields\":[{\"key\":\"pick\",\"kind\":\"dropdown\"}]}")
            )
            .is_err()
        );
    }

    #[test]
    fn publish_and_request_results_omit_empty_maps() {
        let result = UIRequestResult {
            cancelled: true,
            values: BTreeMap::new(),
        };
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            "{\"cancelled\":true}"
        );
        let mut values = BTreeMap::new();
        values.insert("ok".to_owned(), serde_json::json!(true));
        let result = UIRequestResult {
            cancelled: false,
            values,
        };
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            "{\"cancelled\":false,\"values\":{\"ok\":true}}"
        );
    }

    #[test]
    fn action_and_submit_params_carry_session_identity() {
        let mut args = BTreeMap::new();
        args.insert("target".to_owned(), "acme".to_owned());
        let params = UIActionParams {
            action_id: "run".into(),
            session_id: "s-1".into(),
            generation: 3,
            args,
        };
        let json = serde_json::to_string(&params).unwrap();
        assert_eq!(
            json,
            "{\"actionId\":\"run\",\"sessionId\":\"s-1\",\"generation\":3,\"args\":{\"target\":\"acme\"}}"
        );
        let submit = UISubmitParams {
            surface_id: "form-1".into(),
            session_id: "s-1".into(),
            generation: 3,
            values: BTreeMap::new(),
        };
        assert_eq!(
            serde_json::to_string(&submit).unwrap(),
            "{\"surfaceId\":\"form-1\",\"sessionId\":\"s-1\",\"generation\":3,\"values\":{}}"
        );
    }

    #[test]
    fn invalid_payload_fault_keeps_reason_identity() {
        let fault = invalid_payload_fault("status", &UIPayloadError::invalid("label is required"));
        assert_eq!(fault.reason, crate::error::ErrorReason::InvalidParams);
        assert!(fault.message.starts_with("invalid status surface payload:"));
        assert_eq!(fault.code(), -32602);
    }
}
