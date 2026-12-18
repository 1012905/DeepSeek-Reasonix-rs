//! 诊断页：适配器信息与按域展开的能力树
//!
//! 一屏区分五种节点状态：生效、blocked_by、降级、planned（未实现）、unknown

use tui_model::{GROUPS, NODES, NodeStatus};
use tui_shell::AppState;

use super::LineKind;
use crate::i18n::{t, tf};

pub(super) fn doctor_lines(app: &AppState) -> Vec<(String, LineKind)> {
    let mut lines = vec![
        (t("doctor.adapter").to_owned(), LineKind::Section),
        (adapter_line(app), LineKind::Body),
        (String::new(), LineKind::Dim),
        (t("doctor.capabilities").to_owned(), LineKind::Section),
    ];
    for group in GROUPS {
        let members: Vec<_> = NODES
            .iter()
            .filter(|node| {
                node.id
                    .split_once('.')
                    .is_some_and(|(domain, _)| domain == group.id)
            })
            .collect();
        if members.is_empty() {
            continue;
        }
        lines.push((format!("  {}", group.id), LineKind::Section));
        for node in members {
            lines.push(node_line(node.id, app.resolved.status(node.id)));
        }
    }
    if !app.resolved.unknown().is_empty() {
        lines.push((String::new(), LineKind::Dim));
        lines.push((t("doctor.unknown").to_owned(), LineKind::Section));
        for id in app.resolved.unknown() {
            lines.push((format!("    ? {id}"), LineKind::Bad));
        }
    }
    if app.resolved.issues().is_empty() {
        lines.push((format!("  {}", t("doctor.no_issues")), LineKind::Dim));
    }
    lines
}

fn node_line(id: &str, status: NodeStatus) -> (String, LineKind) {
    match status {
        NodeStatus::Effective => (format!("    ✓ {id}"), LineKind::Good),
        NodeStatus::Blocked { missing } => (
            format!("    ✗ {id}  {} {missing}", t("doctor.blocked_by")),
            LineKind::Bad,
        ),
        NodeStatus::Degraded { missing } => (
            format!(
                "    ~ {id}  {}",
                tf("doctor.degraded", &[("missing", missing)])
            ),
            LineKind::Warn,
        ),
        NodeStatus::Planned => (
            format!("    ○ {id}  {}", t("doctor.planned")),
            LineKind::Dim,
        ),
        NodeStatus::Missing => (format!("    · {id}"), LineKind::Dim),
    }
}

fn adapter_line(app: &AppState) -> String {
    format!(
        "  {} · {} {} · protocol 2.0",
        app.adapter.id, app.adapter.name, app.adapter.version
    )
}
