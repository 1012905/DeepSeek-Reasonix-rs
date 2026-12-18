use crate::cost::Cost;
use crate::rules::{code, prose};

pub(crate) fn looks_like(text: &str) -> bool {
    let mut hunks = 0;
    let mut headers = 0;
    let mut changes = 0;

    for line in text.lines().take(80) {
        if line.starts_with("@@") {
            hunks += 1;
        }
        if line.starts_with("diff --git ") || line.starts_with("+++ ") || line.starts_with("--- ") {
            headers += 1;
        }
        if line.starts_with('+') || line.starts_with('-') {
            changes += 1;
        }
    }

    hunks > 0 && (headers > 0 || changes >= 2)
}

pub(crate) fn estimate(text: &str) -> u64 {
    let mut cost = Cost::default();

    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        let body = body.strip_suffix('\r').unwrap_or(body);

        if body.starts_with("@@") {
            cost.add(10_000);
        } else if body.starts_with("diff --git ")
            || body.starts_with("+++ ")
            || body.starts_with("--- ")
        {
            cost.add(1000);
            cost.add(prose::estimate(body).saturating_mul(700));
        } else if let Some(rest) = body
            .strip_prefix('+')
            .or_else(|| body.strip_prefix('-'))
            .or_else(|| body.strip_prefix(' '))
        {
            cost.add(500);
            cost.add(code::estimate(rest).saturating_mul(1000));
        } else {
            cost.add(code::estimate(body).saturating_mul(1000));
        }

        if line.ends_with('\n') {
            cost.add(1000);
        }
    }

    cost.finish(text.is_empty())
}
