//! `usage_update` → 状态行字段
//!
//! ACP 只给上下文占用与累计成本，没有每回合的输入/输出 token；所以这里产出
//! `status.fields` 而不是 `turn_completed.usage`

use agent_client_protocol_schema::v1::UsageUpdate;

use crate::protocol::{StatusField, StatusTone};

pub fn fields(update: &UsageUpdate) -> Vec<StatusField> {
    let mut fields = vec![StatusField {
        id: "context".to_owned(),
        label: "ctx".to_owned(),
        value: format!("{} / {}", tokens(update.used), tokens(update.size)),
        tone: if update.size > 0 && update.used * 10 >= update.size * 9 {
            StatusTone::Warning
        } else {
            StatusTone::Normal
        },
        priority: 40,
    }];
    if let Some(cost) = &update.cost {
        fields.push(StatusField {
            id: "cost".to_owned(),
            label: "cost".to_owned(),
            value: format!("{:.4} {}", cost.amount, cost.currency),
            tone: StatusTone::Dim,
            priority: 20,
        });
    }
    fields
}

fn tokens(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    if value < 1_000_000 {
        return trim(value as f64 / 1_000.0, 'k');
    }
    trim(value as f64 / 1_000_000.0, 'M')
}

fn trim(value: f64, unit: char) -> String {
    let text = format!("{value:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    format!("{text}{unit}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::Cost;

    #[test]
    fn context_and_cost_become_fields() {
        let update = UsageUpdate::new(12_300, 200_000).cost(Cost::new(0.0123, "USD"));
        let fields = fields(&update);
        assert_eq!(fields[0].value, "12.3k / 200k");
        assert_eq!(fields[0].tone, StatusTone::Normal);
        assert_eq!(fields[1].value, "0.0123 USD");
    }

    #[test]
    fn near_full_context_warns() {
        let fields = fields(&UsageUpdate::new(95, 100));
        assert_eq!(fields[0].tone, StatusTone::Warning);
        assert_eq!(fields[0].value, "95 / 100");
    }
}
