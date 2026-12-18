//! 会话级目标：阶段、进度与附注
//!
//! 真源在适配器：前端只持整份快照，不数轮次、不判完成。阶段是四态契约，各家
//! 后端负责把自己的语义映射进来；`progress` 两种形态互斥，上限都可以缺

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhase {
    Active,
    Paused,
    /// 卡在外部条件上：额度、预算这类硬上限
    Blocked,
    Complete,
}

/// 进度只有两种形态：轮次与 token/时间预算，适配器给自己的那一种
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoalProgress {
    /// 已续跑的轮数；`max` 缺省表示不设上限
    Rounds {
        started: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
    },
    /// 预算消耗；`token_budget` 缺省表示不设上限
    Budget {
        tokens_used: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_budget: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_used_s: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GoalState {
    /// 适配器内稳定；同 id 的新快照即覆盖上一份
    pub id: String,
    pub objective: String,
    pub phase: GoalPhase,
    /// 阶段显示文字覆盖；缺省走前端本地化
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 任意非 active 状态的附注：暂停原因、评审判词、完成理由
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<GoalProgress>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn phases_and_kinds_use_wire_names() {
        assert_eq!(
            serde_json::to_value(GoalPhase::Blocked).unwrap(),
            json!("blocked")
        );
        let rounds = GoalProgress::Rounds {
            started: 3,
            max: Some(50),
        };
        assert_eq!(
            serde_json::to_value(rounds).unwrap(),
            json!({"kind": "rounds", "started": 3, "max": 50})
        );
    }

    #[test]
    fn optional_progress_fields_stay_absent() {
        let budget = GoalProgress::Budget {
            tokens_used: 12_300,
            token_budget: None,
            time_used_s: None,
        };
        assert_eq!(
            serde_json::to_value(budget).unwrap(),
            json!({"kind": "budget", "tokens_used": 12300})
        );
    }

    #[test]
    fn goal_snapshot_round_trips() {
        let goal = GoalState {
            id: "g-1".to_owned(),
            objective: "把 P1 契约落完".to_owned(),
            phase: GoalPhase::Paused,
            label: None,
            reason: Some("轮数到顶".to_owned()),
            progress: Some(GoalProgress::Rounds {
                started: 50,
                max: Some(50),
            }),
        };
        let value = serde_json::to_value(&goal).unwrap();
        assert_eq!(value["phase"], "paused");
        assert_eq!(value["reason"], "轮数到顶");
        assert!(value.get("label").is_none(), "缺省字段不上线");
        let decoded: GoalState = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, goal);
    }
}
