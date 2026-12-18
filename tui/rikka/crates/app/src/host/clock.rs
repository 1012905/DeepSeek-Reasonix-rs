//! 渲染时基与本地时间上下文

use std::time::{SystemTime, UNIX_EPOCH};

use time::{OffsetDateTime, UtcOffset};

/// 渲染时钟用 epoch 毫秒：会话年龄与 working 秒数都相对同一基准
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

/// 本地时区：启动时的偏移供渲染与兜底，注入时间按条现读，跨夏令时也不失真
#[derive(Debug, Clone)]
pub(crate) struct LocalTime {
    offset: UtcOffset,
    zone: Option<String>,
}

impl LocalTime {
    pub(crate) fn capture() -> Self {
        match UtcOffset::current_local_offset() {
            // 时区名只跟读得到的偏移配套：读不到偏移就只剩 UTC，不拼方括号
            Ok(offset) => Self {
                offset,
                zone: iana_time_zone::get_timezone().ok(),
            },
            Err(_) => Self {
                offset: UtcOffset::UTC,
                zone: None,
            },
        }
    }

    pub(crate) fn offset_seconds(&self) -> i32 {
        self.offset.whole_seconds()
    }

    /// RFC 9557 风格：`2026-12-06T16:11:57+08:00[Asia/Shanghai]`；取不到时区名时省略方括号
    pub(crate) fn timestamp(&self) -> String {
        // 偏移现读：长驻进程会跨夏令时，只认启动时那一份会差一小时；读不到再退回它
        let offset = UtcOffset::current_local_offset().unwrap_or(self.offset);
        stamp(offset, self.zone.as_deref(), OffsetDateTime::now_utc())
    }
}

/// 把 UTC 时刻按给定时区落成信封里的时间：偏移、`Z` 与方括号里的 IANA 名
fn stamp(offset: UtcOffset, zone: Option<&str>, now: OffsetDateTime) -> String {
    let now = now.to_offset(offset);
    let mut out = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let seconds = offset.whole_seconds();
    if seconds == 0 {
        out.push('Z');
    } else {
        out.push(if seconds < 0 { '-' } else { '+' });
        let seconds = seconds.unsigned_abs();
        out.push_str(&format!("{:02}:{:02}", seconds / 3600, seconds % 3600 / 60));
    }
    if let Some(zone) = zone {
        out.push('[');
        out.push_str(zone);
        out.push(']');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_carries_the_offset_and_zone_name() {
        let text = stamp(
            UtcOffset::from_whole_seconds(8 * 3600).unwrap(),
            Some("Asia/Shanghai"),
            OffsetDateTime::now_utc(),
        );
        assert!(text.ends_with("+08:00[Asia/Shanghai]"), "{text}");
        assert_eq!(text.len(), 19 + 6 + 15, "{text}");
    }

    #[test]
    fn a_missing_zone_leaves_the_offset_alone() {
        let now = OffsetDateTime::now_utc();
        let utc = stamp(UtcOffset::UTC, None, now);
        assert!(utc.ends_with('Z'), "{utc}");
        assert_eq!(utc.len(), 20, "{utc}");
        let east = stamp(UtcOffset::from_whole_seconds(8 * 3600).unwrap(), None, now);
        assert!(east.ends_with("+08:00"), "{east}");
        assert_eq!(east.len(), 25, "{east}");
    }
}
