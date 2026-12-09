//! Structured surface payloads: one typed document per published kind.
//!
//! Every field a frontend will render travels here, so the shapes are the
//! contract: a kind's payload cannot carry a primitive another kind owns.

use crate::enums::{UIFieldKind, UISeverity};
use crate::ui::UIPayloadError;
use crate::ui::view::UIViewPayload;
use serde::{Deserialize, Serialize};

/// One published surface, tagged by the kind it was published as.
#[derive(Debug, Clone, PartialEq)]
pub enum SurfacePayload {
    Status(UIStatusPayload),
    Card(UICardPayload),
    Form(UIFormPayload),
    Notification(UINotificationPayload),
    Panel(UIPanelPayload),
    View(UIViewPayload),
}

impl SurfacePayload {
    /// Enforces the envelope rules the surface kinds share.
    pub fn validate(&self) -> Result<(), UIPayloadError> {
        match self {
            SurfacePayload::Status(p) => p.validate(),
            SurfacePayload::Card(p) => p.validate(),
            SurfacePayload::Form(p) => p.validate(),
            SurfacePayload::Notification(p) => p.validate(),
            SurfacePayload::Panel(p) => p.validate(),
            SurfacePayload::View(p) => p.validate(),
        }
    }
}

/// A one-line status contribution.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIStatusPayload {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<UISeverity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
}

impl UIStatusPayload {
    fn validate(&self) -> Result<(), UIPayloadError> {
        require_text(&self.label, "status label is required")
    }
}

/// One labelled value row in a card or panel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIKeyValue {
    pub key: String,
    pub value: String,
}

/// A button that invokes a declared action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIActionRef {
    #[serde(rename = "actionId")]
    pub action_id: String,
    pub label: String,
}

/// A rich read-only surface: Markdown body, key/value rows, actions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UICardPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub markdown: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<UIKeyValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<UIActionRef>,
}

impl UICardPayload {
    fn validate(&self) -> Result<(), UIPayloadError> {
        validate_rows(&self.fields, &self.actions)
    }
}

/// A standing surface: it holds a place in the side rail instead of scrolling
/// past, and carries no Markdown because the rail is a narrow column.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIPanelPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<UIKeyValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<UIActionRef>,
}

impl UIPanelPayload {
    fn validate(&self) -> Result<(), UIPayloadError> {
        validate_rows(&self.fields, &self.actions)
    }
}

/// One input row of a form surface.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIFormField {
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub kind: UIFieldKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
}

/// An editable surface; submissions return through `extension/ui/submit`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIFormPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default)]
    pub fields: Vec<UIFormField>,
}

impl UIFormPayload {
    /// Enforces the row identities a submission is keyed by.
    pub fn validate(&self) -> Result<(), UIPayloadError> {
        for field in &self.fields {
            require_text(&field.key, "form field key is required")?;
        }
        Ok(())
    }
}

/// A transient toast-style message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UINotificationPayload {
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<UISeverity>,
}

impl UINotificationPayload {
    fn validate(&self) -> Result<(), UIPayloadError> {
        require_text(&self.title, "notification title is required")
    }
}

fn validate_rows(fields: &[UIKeyValue], actions: &[UIActionRef]) -> Result<(), UIPayloadError> {
    for field in fields {
        require_text(&field.key, "field key is required")?;
    }
    for action in actions {
        require_text(&action.action_id, "action id is required")?;
        require_text(&action.label, "action label is required")?;
    }
    Ok(())
}

fn require_text(text: &str, why: &str) -> Result<(), UIPayloadError> {
    if text.trim().is_empty() {
        return Err(UIPayloadError::invalid(why));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_requires_a_label() {
        let empty = UIStatusPayload::default();
        assert!(empty.validate().is_err());
        let filled = UIStatusPayload {
            label: "ready".into(),
            ..Default::default()
        };
        assert!(filled.validate().is_ok());
    }

    #[test]
    fn card_and_panel_rows_carry_identities() {
        let card = UICardPayload {
            actions: vec![UIActionRef {
                action_id: String::new(),
                label: "Run".into(),
            }],
            ..Default::default()
        };
        assert!(card.validate().is_err());
        let panel = UIPanelPayload {
            fields: vec![UIKeyValue {
                key: "  ".into(),
                value: "v".into(),
            }],
            ..Default::default()
        };
        assert!(panel.validate().is_err());
    }

    #[test]
    fn form_requires_field_keys() {
        let form = UIFormPayload {
            fields: vec![UIFormField {
                kind: UIFieldKind::Confirm,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(form.validate().is_err());
    }
}
