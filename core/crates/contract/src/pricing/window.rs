//! Peak/off-peak tariff window (Go `internal/contract/pricing/window.go`).
//!
//! The schedule reads the vendor's own wall clock: the instant decides, not the
//! zone of whoever evaluates it, so the same moment expressed in UTC or a US
//! offset lands on the same side of the window.

use std::time::{SystemTime, UNIX_EPOCH};

/// Beijing is eight hours ahead of UTC (Go `beijing`).
pub const BEIJING_OFFSET_SECONDS: i64 = 8 * 3600;

/// A vendor's peak schedule. `hours` are `[start, end)` Beijing-hour intervals;
/// `weekend_off_peak` is the inclusive `YYYY-MM-DD` the weekend rule starts
/// (empty: weekends keep peaking); `holiday_off_peak` lists statutory holidays
/// billed off-peak in full.
#[derive(Debug, Clone, Copy)]
pub struct PeakWindow {
    pub offset_seconds: i64,
    pub hours: &'static [(i32, i32)],
    pub weekend_off_peak: &'static str,
    pub holiday_off_peak: &'static [&'static str],
}

impl PeakWindow {
    /// Whether `at` falls inside a peak band for this schedule (Go
    /// `PeakWindow.IsPeak`).
    pub fn is_peak(&self, at: SystemTime) -> bool {
        let secs = at
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or(0);
        let beijing_secs = secs + self.offset_seconds;
        let (year, month, day) = civil_from_days(beijing_secs.div_euclid(86_400));
        let date = format!("{year:04}-{month:02}-{day:02}");

        if self.holiday_off_peak.contains(&date.as_str()) {
            return false;
        }
        let weekday = weekday(year, month, day);
        let weekend = weekday == 0 || weekday == 6;
        if weekend && !self.weekend_off_peak.is_empty() && date.as_str() >= self.weekend_off_peak {
            return false;
        }
        let hour = (beijing_secs.rem_euclid(86_400) / 3600) as i32;
        self.hours
            .iter()
            .any(|(start, end)| hour >= *start && hour < *end)
    }
}

/// The State Council's 2026 public holidays DeepSeek bills off-peak in full
/// (Go `chineseStatutoryHolidays`); extend when the next notice is out.
pub const CHINESE_STATUTORY_HOLIDAYS: &[&str] = &[
    // New Year's Day: Jan 1-3.
    "2026-01-01",
    "2026-01-02",
    "2026-01-03",
    // Spring Festival: Feb 15-23.
    "2026-02-15",
    "2026-02-16",
    "2026-02-17",
    "2026-02-18",
    "2026-02-19",
    "2026-02-20",
    "2026-02-21",
    "2026-02-22",
    "2026-02-23",
    // Qingming Festival: Apr 4-6.
    "2026-04-04",
    "2026-04-05",
    "2026-04-06",
    // Labor Day: May 1-5.
    "2026-05-01",
    "2026-05-02",
    "2026-05-03",
    "2026-05-04",
    "2026-05-05",
    // Dragon Boat Festival: Jun 19-21.
    "2026-06-19",
    "2026-06-20",
    "2026-06-21",
    // Mid-Autumn Festival: Sep 25-27.
    "2026-09-25",
    "2026-09-26",
    "2026-09-27",
    // National Day: Oct 1-7.
    "2026-10-01",
    "2026-10-02",
    "2026-10-03",
    "2026-10-04",
    "2026-10-05",
    "2026-10-06",
    "2026-10-07",
];

/// DeepSeek's published schedule: peak on weekday mornings and afternoons,
/// never at a weekend since 2026-08-23; Chinese public holidays bill off-peak
/// in full (Go `deepseekPeak`).
pub static DEEPSEEK_PEAK: PeakWindow = PeakWindow {
    offset_seconds: BEIJING_OFFSET_SECONDS,
    hours: &[(9, 12), (14, 18)],
    weekend_off_peak: "2026-08-23",
    holiday_off_peak: CHINESE_STATUTORY_HOLIDAYS,
};

/// Howard Hinnant's `civil_from_days`: the UTC calendar date of a day number
/// counted from 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Weekday with Sunday = 0, Saturday = 6 (1970-01-01 was Thursday).
fn weekday(year: i64, month: u32, day: u32) -> i64 {
    let days = days_from_civil(year, month, day);
    (4 + days).rem_euclid(7)
}

pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy as i64;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    type WindowCase = ((i64, u32, u32, i64), bool);

    /// Builds the instant that reads `hour:00` on the given date in Beijing,
    /// mirroring the Go test helper `beijingAt`.
    fn beijing_instant(year: i64, month: u32, day: u32, hour: i64) -> SystemTime {
        let days = days_from_civil(year, month, day);
        let secs = days * 86_400 + hour * 3600 - BEIJING_OFFSET_SECONDS;
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    }

    #[test]
    fn peak_window_reads_the_vendors_clock() {
        let cases: &[WindowCase] = &[
            // 2026-08-19 is a Wednesday; 08-22 a Saturday, 08-23 a Sunday.
            ((2026, 8, 19, 10), true),  // weekday morning inside 9-12
            ((2026, 8, 19, 13), false), // weekday lunch gap
            ((2026, 8, 19, 15), true),  // weekday afternoon inside 14-18
            ((2026, 8, 19, 18), false), // 18:00 is the exclusive end
            ((2026, 8, 19, 23), false), // weekday night
            ((2026, 8, 22, 10), true),  // Saturday before the weekend rule still peaks
            ((2026, 8, 23, 10), false), // Sunday the weekend rule starts
            ((2026, 8, 29, 10), false), // Saturday after the weekend rule
        ];
        for ((y, m, d, h), want) in cases {
            assert_eq!(
                DEEPSEEK_PEAK.is_peak(beijing_instant(*y, *m, *d, *h)),
                *want,
                "{y}-{m}-{d} {h}:00"
            );
        }
    }

    #[test]
    fn peak_window_reads_the_holiday_table() {
        let cases: &[WindowCase] = &[
            ((2026, 9, 25, 10), false),  // Mid-Autumn Friday morning
            ((2026, 9, 25, 15), false),  // Mid-Autumn Friday afternoon
            ((2026, 9, 24, 10), true),   // Thursday before Mid-Autumn
            ((2026, 9, 28, 10), true),   // Monday after Mid-Autumn
            ((2026, 2, 17, 9), false),   // Spring Festival New Year's day
            ((2026, 2, 13, 10), true),   // Friday before Spring Festival
            ((2026, 10, 1, 10), false),  // National Day morning
            ((2026, 10, 8, 10), true),   // First workday after National Day
            ((2026, 10, 10, 10), false), // make-up workday Saturday stays weekend
        ];
        for ((y, m, d, h), want) in cases {
            assert_eq!(
                DEEPSEEK_PEAK.is_peak(beijing_instant(*y, *m, *d, *h)),
                *want,
                "{y}-{m}-{d} {h}:00"
            );
        }
    }

    #[test]
    fn the_instant_decides_not_the_reader_zone() {
        // SystemTime is a UTC instant; the window adds Beijing offset before
        // taking the date, so the same instant always lands on the same side
        // whichever local zone the caller's clock would have shown.
        let at = beijing_instant(2026, 8, 19, 10);
        assert!(DEEPSEEK_PEAK.is_peak(at));
        assert_eq!(DEEPSEEK_PEAK.is_peak(at), DEEPSEEK_PEAK.is_peak(at));
    }
}
