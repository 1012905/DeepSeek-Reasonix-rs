//! Composed views: a tree of host primitives, bounded so every frontend can
//! render one synchronously.
//!
//! Nothing here describes size, position, or colour — an extension says what a
//! thing is, never how big or which colour.

use crate::enums::{UINodeKind, UITone};
use crate::ui::UIPayloadError;
use serde::{Deserialize, Serialize};

/// The only anchor prefix there is: only a tool call can be redrawn.
pub const ANCHOR_TOOL: &str = "tool:";

/// Upper bounds of one published view tree.
pub const MAX_VIEW_NODES: usize = 200;
/// Maximum nesting depth of a view tree.
pub const MAX_VIEW_DEPTH: usize = 8;
/// Maximum text length of one node's value.
pub const MAX_VIEW_TEXT: usize = 4000;
/// Maximum length of one node's key or label.
pub const MAX_VIEW_LABEL: usize = 200;
/// Maximum length of a view's slot name.
pub const MAX_VIEW_SLOT_ID: usize = 64;
/// Maximum length of a view's anchor identity.
pub const MAX_ANCHOR_LEN: usize = 128;

/// A surface composed out of the host's own primitives.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UIViewPayload {
    /// A name, not a position; an unknown one degrades to the host's default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slot: String,
    /// `tool:<callId>`: the card whose body this view replaces.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor: String,
    pub body: Vec<UINode>,
}

impl UIViewPayload {
    /// Walks the tree once, enforcing the bounds and each kind's fields.
    pub fn validate(&self) -> Result<(), UIPayloadError> {
        if self.slot.len() > MAX_VIEW_SLOT_ID {
            return Err(UIPayloadError::invalid(format!(
                "view slot is longer than {MAX_VIEW_SLOT_ID} characters"
            )));
        }
        if !self.anchor.is_empty() {
            if self.anchor.len() > MAX_ANCHOR_LEN {
                return Err(UIPayloadError::invalid(format!(
                    "view anchor is longer than {MAX_ANCHOR_LEN} characters"
                )));
            }
            if !self.anchor.starts_with(ANCHOR_TOOL) || self.anchor == ANCHOR_TOOL {
                return Err(UIPayloadError::invalid(
                    "view anchor must name a tool call as \"tool:<callId>\"",
                ));
            }
            if !self.slot.is_empty() {
                return Err(UIPayloadError::invalid(
                    "a view cannot both stand in a slot and replace a card",
                ));
            }
        }
        if self.body.is_empty() {
            return Err(UIPayloadError::invalid("view body is empty"));
        }
        let mut budget = MAX_VIEW_NODES;
        for node in &self.body {
            validate_node(node, 1, &mut budget)?;
        }
        Ok(())
    }
}

/// One primitive of a view tree. The shape is flat rather than a union because
/// every consumer handles a discriminated struct the same way.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UINode {
    pub kind: UINodeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<UITone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(rename = "actionId", default, skip_serializing_if = "String::is_empty")]
    pub action_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UINode>,
}

fn validate_node(n: &UINode, depth: usize, budget: &mut usize) -> Result<(), UIPayloadError> {
    if depth > MAX_VIEW_DEPTH {
        return Err(UIPayloadError::invalid(format!(
            "view nests deeper than {MAX_VIEW_DEPTH} levels"
        )));
    }
    *budget = budget.checked_sub(1).ok_or_else(|| {
        UIPayloadError::invalid(format!("view holds more than {MAX_VIEW_NODES} nodes"))
    })?;
    if n.value.len() > MAX_VIEW_TEXT
        || n.key.len() > MAX_VIEW_LABEL
        || n.label.len() > MAX_VIEW_LABEL
    {
        return Err(UIPayloadError::invalid(format!(
            "view node {:?} carries more text than a surface can show",
            n.kind
        )));
    }
    match n.kind {
        UINodeKind::Text => require_leaf(n, !n.value.is_empty(), "text needs a value"),
        UINodeKind::Markdown => require_leaf(n, !n.value.is_empty(), "markdown needs a value"),
        UINodeKind::Kv => require_leaf(n, !n.key.is_empty(), "kv needs a key"),
        UINodeKind::Pip => require_leaf(n, n.tone.is_some(), "pip needs a tone to mean anything"),
        UINodeKind::Button => require_leaf(
            n,
            !n.action_id.is_empty() && !n.label.is_empty(),
            "button needs an actionId and a label",
        ),
        UINodeKind::Meter => {
            if !matches!(n.progress, Some(p) if (0.0..=1.0).contains(&p)) {
                return Err(UIPayloadError::invalid(
                    "meter needs a progress between 0 and 1",
                ));
            }
            require_leaf(n, true, "")
        }
        UINodeKind::Divider => require_leaf(n, true, ""),
        UINodeKind::Row | UINodeKind::Stack => {
            if n.children.is_empty() {
                return Err(UIPayloadError::invalid(format!(
                    "{:?} has no children",
                    n.kind
                )));
            }
            for child in &n.children {
                validate_node(child, depth + 1, budget)?;
            }
            Ok(())
        }
    }
}

/// A leaf carries its kind's fields and no children: a text node with children
/// would render as text on one host and as a container on the next.
fn require_leaf(n: &UINode, ok: bool, why: &str) -> Result<(), UIPayloadError> {
    if !ok {
        return Err(UIPayloadError::invalid(why));
    }
    if !n.children.is_empty() {
        return Err(UIPayloadError::invalid(format!(
            "view node {:?} cannot have children",
            n.kind
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> UINode {
        UINode {
            kind: UINodeKind::Text,
            value: value.into(),
            ..Default::default()
        }
    }

    fn view(body: Vec<UINode>) -> UIViewPayload {
        UIViewPayload {
            body,
            ..Default::default()
        }
    }

    #[test]
    fn leaf_kinds_require_their_own_fields() {
        assert!(view(vec![text("hello")]).validate().is_ok());
        assert!(view(vec![UINode::default()]).validate().is_err());
        assert!(
            view(vec![UINode {
                kind: UINodeKind::Meter,
                progress: Some(1.5),
                ..Default::default()
            }])
            .validate()
            .is_err()
        );
        assert!(
            view(vec![UINode {
                kind: UINodeKind::Button,
                label: "Run".into(),
                ..Default::default()
            }])
            .validate()
            .is_err()
        );
    }

    #[test]
    fn leaves_refuse_children() {
        let mut node = text("hello");
        node.children = vec![text("inner")];
        assert!(view(vec![node]).validate().is_err());
    }

    #[test]
    fn container_needs_children_and_depth_is_bounded() {
        assert!(
            view(vec![UINode {
                kind: UINodeKind::Row,
                ..Default::default()
            }])
            .validate()
            .is_err()
        );
        let mut node = text("leaf");
        for _ in 0..MAX_VIEW_DEPTH {
            node = UINode {
                kind: UINodeKind::Stack,
                children: vec![node],
                ..Default::default()
            };
        }
        assert!(view(vec![node]).validate().is_err());
    }

    #[test]
    fn node_count_is_bounded() {
        let body = (0..=MAX_VIEW_NODES)
            .map(|i| text(&format!("n{i}")))
            .collect::<Vec<_>>();
        assert!(view(body).validate().is_err());
    }

    #[test]
    fn anchors_name_a_tool_call_only() {
        let anchored = UIViewPayload {
            anchor: "tool:call-1".into(),
            body: vec![text("x")],
            ..Default::default()
        };
        assert!(anchored.validate().is_ok());
        let prefix_only = UIViewPayload {
            anchor: ANCHOR_TOOL.into(),
            ..anchored.clone()
        };
        assert!(prefix_only.validate().is_err());
        let elsewhere = UIViewPayload {
            anchor: "message:1".into(),
            ..anchored.clone()
        };
        assert!(elsewhere.validate().is_err());
        let both = UIViewPayload {
            slot: "rail".into(),
            ..anchored
        };
        assert!(both.validate().is_err());
    }

    #[test]
    fn text_budgets_are_enforced() {
        let long = "x".repeat(MAX_VIEW_TEXT + 1);
        assert!(view(vec![text(&long)]).validate().is_err());
        let label = "y".repeat(MAX_VIEW_LABEL + 1);
        assert!(
            view(vec![UINode {
                kind: UINodeKind::Kv,
                key: "k".into(),
                label,
                ..Default::default()
            }])
            .validate()
            .is_err()
        );
    }
}
