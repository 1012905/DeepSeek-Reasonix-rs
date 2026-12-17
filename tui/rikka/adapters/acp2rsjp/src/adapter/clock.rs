//! 本地钟与 ACP 时间戳
//!
//! ACP 的 `session/list` 给的是 ISO 8601 字符串，适配器协议用 epoch 毫秒；
//! 只解析 agent 实际会发的形状，解析不了按 0 交给上层兜底

use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// `2026-12-10T05:12:25.123Z` / `+08:00` → epoch 毫秒；解析失败为 0
pub(super) fn iso_ms(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(bytes, 0, 4),
        digits(bytes, 5, 2),
        digits(bytes, 8, 2),
        digits(bytes, 11, 2),
        digits(bytes, 14, 2),
        digits(bytes, 17, 2),
    ) else {
        return 0;
    };
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return 0;
    }

    let mut index = 19;
    let mut millis = 0;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        let fraction = &text[start..index];
        if fraction.is_empty() {
            return 0;
        }
        millis = fraction
            .chars()
            .chain(std::iter::repeat('0'))
            .take(3)
            .collect::<String>()
            .parse()
            .unwrap_or(0);
    }

    // 时区偏移：Z 或正负 hh:mm
    let offset = match bytes.get(index) {
        None => 0,
        Some(b'Z' | b'z') if index + 1 == bytes.len() => 0,
        Some(sign @ (b'+' | b'-')) => {
            let (Some(hours), Some(minutes)) =
                (digits(bytes, index + 1, 2), digits(bytes, index + 4, 2))
            else {
                return 0;
            };
            if bytes.get(index + 3) != Some(&b':') || index + 6 != bytes.len() {
                return 0;
            }
            let seconds = hours * 3600 + minutes * 60;
            if *sign == b'-' { -seconds } else { seconds }
        }
        Some(_) => return 0,
    };

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    if seconds < 0 {
        return 0;
    }
    seconds as u64 * 1000 + millis
}

/// 1970-01-01 起的天数；Howard Hinnant 的 civil-from-days 逆运算
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn digits(bytes: &[u8], at: usize, len: usize) -> Option<i64> {
    let slice = bytes.get(at..at + len)?;
    let mut value = 0i64;
    for byte in slice {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_parses_to_zero() {
        assert_eq!(iso_ms("1970-01-01T00:00:00Z"), 0);
    }

    #[test]
    fn offsets_agree_with_utc() {
        assert_eq!(
            iso_ms("2026-12-10T13:12:25+08:00"),
            iso_ms("2026-12-10T05:12:25Z")
        );
        assert_eq!(
            iso_ms("2026-12-10T00:12:25-05:00"),
            iso_ms("2026-12-10T05:12:25Z")
        );
    }

    #[test]
    fn fraction_is_milliseconds() {
        assert_eq!(
            iso_ms("2026-12-10T05:12:25.123Z"),
            iso_ms("2026-12-10T05:12:25Z") + 123
        );
        assert_eq!(
            iso_ms("2026-12-10T05:12:25.1Z"),
            iso_ms("2026-12-10T05:12:25Z") + 100
        );
    }

    #[test]
    fn missing_offset_is_utc() {
        assert_eq!(
            iso_ms("2026-12-10T05:12:25"),
            iso_ms("2026-12-10T05:12:25Z")
        );
    }

    #[test]
    fn garbage_is_zero() {
        for text in [
            "",
            "2026-12-10",
            "2026-13-10T05:12:25Z",
            "2026-12-10T05:12:25.Z",
            "2026-12-10T05:12:25+8:00",
            "not a timestamp",
        ] {
            assert_eq!(iso_ms(text), 0, "`{text}`");
        }
    }
}
