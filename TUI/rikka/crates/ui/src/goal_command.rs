//! `/goal` 的语法：只解析，不发命令
//!
//! ```text
//! /goal                          看状态
//! /goal <目标>                   设定或替换
//! /goal --budget 50k <目标>       带预算（还需适配器声明 goal.budget）
//! /goal pause | resume | clear   整句才认，大小写不敏感
//! ```
//!
//! 目标长度上限与成对引号剥除都交给适配器，前端只把正文原样送出

/// 一次 `/goal` 请求解析出来的意图
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommand {
    Status,
    Set {
        objective: String,
        token_budget: Option<u64>,
    },
    Pause,
    Resume,
    Clear,
    /// 语法不通：携带文案键，前端只负责本地化与提示
    Invalid(&'static str),
}

/// 解析 `/goal` 之后的正文
pub fn parse(rest: &str) -> GoalCommand {
    let input = rest.trim();
    if input.is_empty() {
        return GoalCommand::Status;
    }
    let lowered = input.to_lowercase();
    if lowered == "pause" || lowered == "resume" || lowered == "clear" {
        return match lowered.as_str() {
            "pause" => GoalCommand::Pause,
            "resume" => GoalCommand::Resume,
            _ => GoalCommand::Clear,
        };
    }

    let mut words = input.split_whitespace();
    let Some(first) = words.next() else {
        return GoalCommand::Status;
    };
    let mut token_budget = None;
    let objective = if let Some(value) = first.strip_prefix("--budget=") {
        token_budget = Some(value);
        words.collect::<Vec<_>>().join(" ")
    } else if first == "--budget" {
        let Some(value) = words.next() else {
            return GoalCommand::Invalid("goal.bad_budget");
        };
        token_budget = Some(value);
        words.collect::<Vec<_>>().join(" ")
    } else {
        input.to_owned()
    };

    let token_budget = match token_budget.map(parse_token_budget) {
        Some(Some(budget)) => Some(budget),
        Some(None) => return GoalCommand::Invalid("goal.bad_budget"),
        None => None,
    };
    if objective.trim().is_empty() {
        return GoalCommand::Invalid("goal.missing_objective");
    }
    GoalCommand::Set {
        objective,
        token_budget,
    }
}

/// `50000`、`50k`、`1.5m`；小数只跟 `k`/`m`，分隔符与大小写都放过，别的写法一律视为非法
fn parse_token_budget(text: &str) -> Option<u64> {
    let cleaned = text.replace(['_', ','], "");
    let (number, scale) = match cleaned.chars().last() {
        Some('k' | 'K') => (&cleaned[..cleaned.len() - 1], 1_000_u64),
        Some('m' | 'M') => (&cleaned[..cleaned.len() - 1], 1_000_000_u64),
        _ => (cleaned.as_str(), 1),
    };
    if scale == 1 {
        return number.parse::<u64>().ok().filter(|&value| value > 0);
    }
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || number.ends_with('.')
        || (!fraction.is_empty() && !fraction.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    let scaled = (value * scale as f64).round();
    (scaled >= 1.0 && scaled < u64::MAX as f64).then_some(scaled as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_and_control_words_only_match_as_the_whole_input() {
        assert_eq!(parse(""), GoalCommand::Status);
        assert_eq!(parse("   "), GoalCommand::Status);
        assert_eq!(parse("pause"), GoalCommand::Pause);
        assert_eq!(parse("Resume"), GoalCommand::Resume);
        assert_eq!(parse(" CLEAR "), GoalCommand::Clear);
        // 控制词后面跟着目标是目标，不是控制
        assert_eq!(
            parse("pause the build"),
            GoalCommand::Set {
                objective: "pause the build".to_owned(),
                token_budget: None
            }
        );
    }

    #[test]
    fn budget_takes_both_flag_shapes() {
        assert_eq!(
            parse("--budget 50k 收掉契约"),
            GoalCommand::Set {
                objective: "收掉契约".to_owned(),
                token_budget: Some(50_000)
            }
        );
        assert_eq!(
            parse("--budget=1.5m 收掉契约"),
            GoalCommand::Set {
                objective: "收掉契约".to_owned(),
                token_budget: Some(1_500_000)
            }
        );
        assert_eq!(
            parse("--budget 12_000 收掉契约"),
            GoalCommand::Set {
                objective: "收掉契约".to_owned(),
                token_budget: Some(12_000)
            }
        );
    }

    #[test]
    fn bad_budget_and_missing_objective_are_reported_separately() {
        assert_eq!(parse("--budget"), GoalCommand::Invalid("goal.bad_budget"));
        assert_eq!(
            parse("--budget nope"),
            GoalCommand::Invalid("goal.bad_budget")
        );
        assert_eq!(
            parse("--budget 50k"),
            GoalCommand::Invalid("goal.missing_objective")
        );
        assert_eq!(
            parse("--budget 0 x"),
            GoalCommand::Invalid("goal.bad_budget")
        );
        for bad in ["1.5", "1e6", "18446744073709551616"] {
            assert_eq!(
                parse(&format!("--budget {bad} x")),
                GoalCommand::Invalid("goal.bad_budget")
            );
        }
    }

    #[test]
    fn the_objective_keeps_its_own_spacing_and_quotes() {
        // 成对引号剥除是适配器的事，前端原样送
        assert_eq!(
            parse(r#""Ship the release""#),
            GoalCommand::Set {
                objective: r#""Ship the release""#.to_owned(),
                token_budget: None
            }
        );
    }
}
