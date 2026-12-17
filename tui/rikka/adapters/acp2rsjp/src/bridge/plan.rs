//! ACP Plan → rikka todos
//!
//! ACP 每次发全量条目，前端也按整组替换；id 只求会话内稳定，用序号即可

use agent_client_protocol_schema::v1::{Plan, PlanEntryStatus};

use crate::protocol::{TodoItem, TodoStatus};

pub fn todos(plan: &Plan) -> Vec<TodoItem> {
    plan.entries
        .iter()
        .enumerate()
        .map(|(index, entry)| TodoItem {
            id: format!("plan-{}", index + 1),
            content: entry.content.clone(),
            status: match entry.status {
                PlanEntryStatus::Pending => TodoStatus::Pending,
                PlanEntryStatus::InProgress => TodoStatus::InProgress,
                PlanEntryStatus::Completed => TodoStatus::Completed,
                _ => TodoStatus::Pending,
            },
            active_form: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{PlanEntry, PlanEntryPriority};

    #[test]
    fn statuses_map_one_to_one() {
        let plan = Plan::new(vec![
            PlanEntry::new("read", PlanEntryPriority::High, PlanEntryStatus::Completed),
            PlanEntry::new(
                "write",
                PlanEntryPriority::Medium,
                PlanEntryStatus::InProgress,
            ),
        ]);
        let todos = todos(&plan);
        assert_eq!(todos[0].id, "plan-1");
        assert_eq!(todos[0].status, TodoStatus::Completed);
        assert_eq!(todos[1].status, TodoStatus::InProgress);
    }
}
