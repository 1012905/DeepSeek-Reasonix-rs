//! The Studio disk watch (host.md §6.5): a build fills a volume in minutes and
//! the notices that follow never name the cause, so the host says it once. The
//! watch is the rule for when to speak, not a cleaner, and the switches are
//! asked again on every pass so a setting takes effect without a restart.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Go `diskWatchEvery`.
pub const DISK_WATCH_EVERY: Duration = Duration::from_secs(5 * 60);

/// Go `diskhealth.LowFreeBytes`: little room in absolute terms.
pub const LOW_FREE_BYTES: i64 = 5 << 30;

/// Go `diskhealth.LowFreePercent`: little room relative to a large volume.
pub const LOW_FREE_PERCENT: i64 = 3;

/// Go `diskhealth.QuietFor`: how long a volume that stays low is left alone.
pub const QUIET_FOR: Duration = Duration::from_secs(6 * 60 * 60);

/// What a filesystem says it has. A volume that will not say its size is not
/// a volume anything here can judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    pub free: i64,
    pub total: i64,
}

impl Volume {
    /// Go `diskhealth.Low`.
    pub fn low(&self) -> bool {
        self.total > 0
            && (self.free < LOW_FREE_BYTES || self.free * 100 < self.total * LOW_FREE_PERCENT)
    }

    /// Go `diskhealth.recovered`: clearly out, with margin, so a volume
    /// hovering at the line is not said again each time it crosses.
    pub fn recovered(&self) -> bool {
        self.total > 0
            && self.free >= LOW_FREE_BYTES * 3 / 2
            && self.free * 1000 >= self.total * (LOW_FREE_PERCENT * 15)
    }
}

/// One volume that has become short of space, named by a folder on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub dir: PathBuf,
    pub free: i64,
    pub total: i64,
}

/// Go `diskhealth.Monitor`: which folders it has already spoken about.
#[derive(Default)]
pub struct Monitor {
    raised: BTreeMap<PathBuf, SystemTime>,
}

use std::collections::BTreeMap;

impl Monitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// The notices due now: a folder whose volume became low, or stayed low
    /// through the quiet period. Folders on one volume are one notice, and a
    /// folder whose volume will not answer is left out rather than guessed at.
    pub fn check(
        &mut self,
        now: SystemTime,
        dirs: &[PathBuf],
        read: &dyn Fn(&Path) -> Option<Volume>,
    ) -> Vec<Notice> {
        let mut due = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for dir in dirs {
            let Some(volume) = read(dir) else {
                continue;
            };
            if volume.total <= 0 {
                continue;
            }
            // The same total and the same free space to the megabyte is the
            // same volume as far as anything here can tell.
            let key = format!("{}:{}", volume.total, volume.free >> 20);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            let quiet = self
                .raised
                .get(dir)
                .and_then(|at| now.duration_since(*at).ok())
                .is_some_and(|since| since < QUIET_FOR);
            if volume.low() && !quiet {
                self.raised.insert(dir.clone(), now);
                due.push(Notice {
                    dir: dir.clone(),
                    free: volume.free,
                    total: volume.total,
                });
            } else if volume.recovered() {
                self.raised.remove(dir);
            }
        }
        due
    }
}

/// The two switches the watch reads on every pass: notifications in general,
/// and this notice in particular. The `[notifications]` section is not in the
/// Rust schema yet, so the watch is handed the answer rather than a cached
/// copy of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotifySwitches {
    pub enabled: bool,
    pub disk_low: bool,
}

impl NotifySwitches {
    /// Go `cfg.Enabled && cfg.DiskLow`: either switch off and nothing is said.
    pub fn disk_watch_allowed(self) -> bool {
        self.enabled && self.disk_low
    }
}

/// One pass of the watch: the notices due, or nothing at all when a switch is
/// off. The switches are asked again on every call.
pub fn watch_once(
    monitor: &mut Monitor,
    now: SystemTime,
    switches: NotifySwitches,
    dirs: &[PathBuf],
    read: &dyn Fn(&Path) -> Option<Volume>,
) -> Vec<Notice> {
    if !switches.disk_watch_allowed() {
        return Vec::new();
    }
    monitor.check(now, dirs, read)
}

/// Whether this pass is due: the cadence is the constant, not a count.
pub fn pass_is_due(now: SystemTime, last: Option<SystemTime>) -> bool {
    match last {
        None => true,
        Some(last) => now
            .duration_since(last)
            .is_ok_and(|since| since >= DISK_WATCH_EVERY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/tmp/assembly-host")
            .join(name)
    }

    fn vol(free: i64, total: i64) -> Volume {
        Volume { free, total }
    }

    const GIB: i64 = 1 << 30;

    #[test]
    fn the_two_ways_to_be_short_of_space() {
        assert!(
            vol(2 * GIB, 500 * GIB).low(),
            "little room in absolute terms"
        );
        assert!(
            vol(20 * GIB, 1000 * GIB).low(),
            "little room as a share of a big volume"
        );
        assert!(!vol(200 * GIB, 1000 * GIB).low());
        assert!(
            !vol(0, 0).low(),
            "a volume that will not say its size is never low"
        );
    }

    #[test]
    fn recovery_needs_margin_over_the_line() {
        assert!(vol(8 * GIB, 100 * GIB).recovered());
        assert!(
            !vol(6 * GIB, 100 * GIB).recovered(),
            "below 1.5x the byte line"
        );
        assert!(!vol(0, 0).recovered());
        // A volume hovering at the percent line is not "recovered" either.
        assert!(!vol(4 * GIB, 100 * GIB).recovered());
    }

    #[test]
    fn a_low_volume_is_said_once_however_often_it_is_looked_at() {
        let mut monitor = Monitor::new();
        let dirs = [dir("said-once")];
        let low = vol(GIB, 100 * GIB);
        let read = |_p: &Path| Some(low);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(monitor.check(now, &dirs, &read).len(), 1);
        assert!(
            monitor
                .check(now + Duration::from_secs(60), &dirs, &read)
                .is_empty()
        );
        assert!(
            monitor
                .check(now + DISK_WATCH_EVERY, &dirs, &read)
                .is_empty()
        );
        // The reference's own boundary: the quiet period suppresses while
        // `now.Sub(at) < QuietFor`, so the pass that reaches it reports again.
        assert!(
            monitor
                .check(now + QUIET_FOR - Duration::from_secs(1), &dirs, &read)
                .is_empty(),
            "inside the quiet period nothing is said twice"
        );
        assert_eq!(
            monitor.check(now + QUIET_FOR, &dirs, &read).len(),
            1,
            "a volume that never recovers is reminded, not silenced"
        );
    }

    #[test]
    fn two_folders_on_one_volume_are_one_notice() {
        let mut monitor = Monitor::new();
        let dirs = [dir("folder-a"), dir("folder-b")];
        let same = vol(2 * GIB, 400 * GIB);
        let read = |_p: &Path| Some(same);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let due = monitor.check(now, &dirs, &read);
        assert_eq!(due.len(), 1, "one volume, one notice: {due:?}");
        assert_eq!(due[0].dir, dirs[0]);
    }

    #[test]
    fn a_folder_whose_volume_will_not_answer_is_left_out() {
        let mut monitor = Monitor::new();
        let dirs = [dir("mute")];
        let silent = |_p: &Path| None;
        assert!(monitor.check(SystemTime::now(), &dirs, &silent).is_empty());
        let zero = |_p: &Path| Some(vol(0, 0));
        assert!(monitor.check(SystemTime::now(), &dirs, &zero).is_empty());
    }

    #[test]
    fn recovery_lets_the_next_shortage_be_said_again() {
        let mut monitor = Monitor::new();
        let dirs = [dir("back-and-forth")];
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let low = vol(GIB, 100 * GIB);
        let roomy = vol(40 * GIB, 100 * GIB);
        let state = std::sync::Arc::new(std::sync::Mutex::new(low));
        let held = state.clone();
        let read = move |_p: &Path| Some(*held.lock().unwrap());
        assert_eq!(monitor.check(now, &dirs, &read).len(), 1);
        *state.lock().unwrap() = roomy;
        assert!(
            monitor
                .check(now + Duration::from_secs(60), &dirs, &read)
                .is_empty()
        );
        *state.lock().unwrap() = low;
        assert_eq!(
            monitor
                .check(now + Duration::from_secs(120), &dirs, &read)
                .len(),
            1,
            "the folder is forgotten once it recovers"
        );
    }

    #[test]
    fn both_switches_are_honoured_on_every_pass() {
        let low = vol(GIB, 100 * GIB);
        let read = |_p: &Path| Some(low);
        let dirs = [dir("switches")];
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for switches in [
            NotifySwitches {
                enabled: true,
                disk_low: true,
            },
            NotifySwitches {
                enabled: false,
                disk_low: true,
            },
            NotifySwitches {
                enabled: true,
                disk_low: false,
            },
            NotifySwitches::default(),
        ] {
            let mut monitor = Monitor::new();
            let said = watch_once(&mut monitor, now, switches, &dirs, &read);
            assert_eq!(
                said.len(),
                usize::from(switches.disk_watch_allowed()),
                "{switches:?} answered {said:?}"
            );
        }
    }

    #[test]
    fn a_notice_held_off_by_a_switch_does_not_spend_the_quiet_period() {
        let mut monitor = Monitor::new();
        let dirs = [dir("held-off")];
        let low = vol(GIB, 100 * GIB);
        let read = |_p: &Path| Some(low);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let off = NotifySwitches {
            enabled: true,
            disk_low: false,
        };
        assert!(watch_once(&mut monitor, now, off, &dirs, &read).is_empty());
        let on = NotifySwitches {
            enabled: true,
            disk_low: true,
        };
        assert_eq!(
            watch_once(&mut monitor, now + Duration::from_secs(1), on, &dirs, &read).len(),
            1,
            "turning the switch on says what was never said"
        );
    }

    #[test]
    fn the_cadence_is_five_minutes() {
        assert_eq!(DISK_WATCH_EVERY, Duration::from_secs(300));
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(pass_is_due(start, None), "the first pass is always due");
        assert!(!pass_is_due(start + Duration::from_secs(299), Some(start)));
        assert!(pass_is_due(start + DISK_WATCH_EVERY, Some(start)));
    }
}
