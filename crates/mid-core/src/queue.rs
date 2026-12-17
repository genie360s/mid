//! Download queues, scheduling (incl. periodic synchronization), on-completion actions, and
//! download limits (quotas) — mirroring IDM's Scheduler (`reference/queue.png`).
//!
//! This module is **pure data + computation**: it holds the configuration and computes *when*
//! a queue should next start and *how much* a quota still allows. The application supplies the
//! wall clock and performs the side effects (arming timers, opening files, shutting down), so
//! the logic here is fully unit-testable without real time. Times are expressed as weekday +
//! seconds-since-midnight, which avoids pulling a date/time dependency.

use crate::manager::DownloadId;
use serde::{Deserialize, Serialize};

/// A time of day as seconds since midnight (0..86_400).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTime(pub u32);

impl DayTime {
    pub fn from_hms(h: u32, m: u32, s: u32) -> Self {
        DayTime((h % 24) * 3600 + (m % 60) * 60 + (s % 60))
    }
    pub fn secs(&self) -> u32 {
        self.0
    }
    pub fn hms(&self) -> (u32, u32, u32) {
        (self.0 / 3600, (self.0 % 3600) / 60, self.0 % 60)
    }
}

/// Weekday bitmask: bit 0 = Monday … bit 6 = Sunday.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weekdays(pub u8);

impl Weekdays {
    /// Monday–Sunday all enabled.
    pub const ALL: Weekdays = Weekdays(0b0111_1111);

    /// `day`: 0 = Monday … 6 = Sunday.
    pub fn contains(&self, day: u8) -> bool {
        day < 7 && self.0 & (1 << day) != 0
    }
    pub fn is_empty(&self) -> bool {
        self.0 & 0x7f == 0
    }
}

/// What to do when a queue finishes (the application performs the effect).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum OnComplete {
    #[default]
    Nothing,
    /// Open the downloaded file.
    OpenFile,
    /// Run a command (e.g. an antivirus scan) on each finished file.
    RunCommand { command: String },
    /// Quit the application.
    ExitApp,
    /// Shut the computer down.
    Shutdown { force: bool },
    /// Hang up the connection (legacy modem option).
    HangUp,
}

/// One-time vs. periodic synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    OneTime,
    Periodic,
}

/// A queue's schedule (the Scheduler dialog).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub kind: ScheduleKind,
    /// Start the queue as soon as the app launches.
    pub start_on_startup: bool,
    pub start_at: Option<DayTime>,
    pub stop_at: Option<DayTime>,
    pub days: Weekdays,
    /// Periodic re-run interval in seconds (0 = not set).
    pub every_secs: u32,
    /// Retries per file on failure.
    pub retries: u32,
    pub on_complete: OnComplete,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            kind: ScheduleKind::OneTime,
            start_on_startup: false,
            start_at: None,
            stop_at: None,
            days: Weekdays::ALL,
            every_secs: 0,
            retries: 0,
            on_complete: OnComplete::Nothing,
        }
    }
}

/// The next time a schedule should fire, relative to "now".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextFire {
    /// Days ahead (0 = later today).
    pub in_days: u32,
    pub at: DayTime,
}

impl Schedule {
    /// Compute the next start given the current weekday (0 = Mon … 6 = Sun) and seconds since
    /// midnight. Returns `None` when the schedule can never fire (no `start_at`, or no days
    /// enabled).
    pub fn next_fire(&self, now_day: u8, now_secs: u32) -> Option<NextFire> {
        let at = self.start_at?;
        if self.days.is_empty() {
            return None;
        }
        for ahead in 0..7u32 {
            let day = ((now_day as u32 + ahead) % 7) as u8;
            if !self.days.contains(day) {
                continue;
            }
            // Today only counts if the time is still ahead of us.
            if ahead == 0 && at.secs() <= now_secs {
                continue;
            }
            return Some(NextFire { in_days: ahead, at });
        }
        // Only today is enabled and its time has passed → same weekday next week.
        if self.days.contains(now_day) {
            return Some(NextFire { in_days: 7, at });
        }
        None
    }
}

/// A download limit (IDM's progressive download quota, e.g. N MB per hour).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    pub limit_bytes: u64,
    pub window_secs: u64,
}

impl Quota {
    /// Per-hour quota from a MB value.
    pub fn mb_per_hour(mb: u64) -> Self {
        Quota {
            limit_bytes: mb * 1024 * 1024,
            window_secs: 3600,
        }
    }
    /// Which window (counting from the epoch) an instant falls in.
    pub fn window_index(&self, epoch_secs: u64) -> u64 {
        epoch_secs.checked_div(self.window_secs).unwrap_or(0)
    }
    /// Bytes still allowed in the current window.
    pub fn remaining(&self, consumed_in_window: u64) -> u64 {
        self.limit_bytes.saturating_sub(consumed_in_window)
    }
    pub fn exhausted(&self, consumed_in_window: u64) -> bool {
        consumed_in_window >= self.limit_bytes
    }
}

/// Opaque queue id.
pub type QueueId = u64;

/// An ordered queue of downloads (IDM's "Main download queue", "Synchronization queue", …).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    pub id: QueueId,
    pub name: String,
    pub items: Vec<DownloadId>,
    pub running: bool,
    /// Max simultaneous downloads from this queue.
    pub concurrency: u32,
    pub schedule: Option<Schedule>,
    pub quota: Option<Quota>,
}

impl Queue {
    pub fn new(id: QueueId, name: impl Into<String>) -> Self {
        Queue {
            id,
            name: name.into(),
            items: Vec::new(),
            running: false,
            concurrency: 1,
            schedule: None,
            quota: None,
        }
    }

    pub fn push(&mut self, id: DownloadId) {
        if !self.items.contains(&id) {
            self.items.push(id);
        }
    }

    pub fn remove(&mut self, id: DownloadId) {
        self.items.retain(|x| *x != id);
    }

    pub fn contains(&self, id: DownloadId) -> bool {
        self.items.contains(&id)
    }

    /// Move an item one position earlier (toward the front). Returns true if it moved.
    pub fn move_up(&mut self, id: DownloadId) -> bool {
        match self.items.iter().position(|x| *x == id) {
            Some(i) if i > 0 => {
                self.items.swap(i - 1, i);
                true
            }
            _ => false,
        }
    }

    /// Move an item one position later (toward the back). Returns true if it moved.
    pub fn move_down(&mut self, id: DownloadId) -> bool {
        match self.items.iter().position(|x| *x == id) {
            Some(i) if i + 1 < self.items.len() => {
                self.items.swap(i, i + 1);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched(days: Weekdays, at: DayTime) -> Schedule {
        Schedule {
            start_at: Some(at),
            days,
            ..Default::default()
        }
    }

    #[test]
    fn daytime_hms_roundtrip() {
        let t = DayTime::from_hms(23, 5, 9);
        assert_eq!(t.secs(), 23 * 3600 + 5 * 60 + 9);
        assert_eq!(t.hms(), (23, 5, 9));
        assert_eq!(DayTime::from_hms(25, 61, 61).hms(), (1, 1, 1)); // wraps
    }

    #[test]
    fn weekdays_contains() {
        let wd = Weekdays(0b0000_0101); // Monday + Wednesday
        assert!(wd.contains(0));
        assert!(!wd.contains(1));
        assert!(wd.contains(2));
        assert!(!Weekdays(0).contains(0));
        assert!(Weekdays(0).is_empty());
        assert!(!Weekdays::ALL.is_empty());
    }

    #[test]
    fn next_fire_later_today() {
        // Wednesday (2), now 10:00; start 23:00 every day → today, in_days 0.
        let s = sched(Weekdays::ALL, DayTime::from_hms(23, 0, 0));
        let nf = s.next_fire(2, DayTime::from_hms(10, 0, 0).secs()).unwrap();
        assert_eq!(nf.in_days, 0);
        assert_eq!(nf.at, DayTime::from_hms(23, 0, 0));
    }

    #[test]
    fn next_fire_rolls_to_tomorrow_when_passed() {
        // All days; now 23:30, start 23:00 → tomorrow (in_days 1).
        let s = sched(Weekdays::ALL, DayTime::from_hms(23, 0, 0));
        let nf = s.next_fire(2, DayTime::from_hms(23, 30, 0).secs()).unwrap();
        assert_eq!(nf.in_days, 1);
    }

    #[test]
    fn next_fire_specific_weekday() {
        // Only Saturday (5); today Wednesday (2) → 3 days ahead.
        let s = sched(Weekdays(1 << 5), DayTime::from_hms(9, 0, 0));
        let nf = s.next_fire(2, DayTime::from_hms(8, 0, 0).secs()).unwrap();
        assert_eq!(nf.in_days, 3);
    }

    #[test]
    fn next_fire_only_today_passed_goes_next_week() {
        // Only Wednesday enabled, it's Wednesday and time passed → +7 days.
        let s = sched(Weekdays(1 << 2), DayTime::from_hms(9, 0, 0));
        let nf = s.next_fire(2, DayTime::from_hms(10, 0, 0).secs()).unwrap();
        assert_eq!(nf.in_days, 7);
    }

    #[test]
    fn next_fire_none_when_disabled() {
        assert!(sched(Weekdays(0), DayTime(0)).next_fire(0, 0).is_none());
        let mut s = sched(Weekdays::ALL, DayTime(0));
        s.start_at = None;
        assert!(s.next_fire(0, 0).is_none());
    }

    #[test]
    fn quota_math() {
        let q = Quota::mb_per_hour(10);
        assert_eq!(q.limit_bytes, 10 * 1024 * 1024);
        assert_eq!(q.window_secs, 3600);
        assert_eq!(q.remaining(4 * 1024 * 1024), 6 * 1024 * 1024);
        assert!(q.exhausted(10 * 1024 * 1024));
        assert!(!q.exhausted(0));
        assert_eq!(q.window_index(7200), 2);
        assert_ne!(q.window_index(3599), q.window_index(3600));
    }

    #[test]
    fn queue_ordering() {
        let mut q = Queue::new(1, "Main");
        q.push(10);
        q.push(20);
        q.push(30);
        q.push(20); // dedup
        assert_eq!(q.items, vec![10, 20, 30]);
        assert!(q.move_up(30));
        assert_eq!(q.items, vec![10, 30, 20]);
        assert!(!q.move_up(10));
        assert!(q.move_down(10));
        assert_eq!(q.items, vec![30, 10, 20]);
        q.remove(10);
        assert_eq!(q.items, vec![30, 20]);
        assert!(q.contains(30));
    }

    #[test]
    fn serde_roundtrip() {
        let mut q = Queue::new(2, "Sync");
        q.items = vec![1, 2, 3];
        q.concurrency = 4;
        q.schedule = Some(Schedule {
            kind: ScheduleKind::Periodic,
            start_on_startup: true,
            start_at: Some(DayTime::from_hms(23, 0, 0)),
            stop_at: Some(DayTime::from_hms(7, 30, 0)),
            days: Weekdays(0b0011_1110),
            every_secs: 7200,
            retries: 10,
            on_complete: OnComplete::RunCommand {
                command: "clamscan".into(),
            },
        });
        q.quota = Some(Quota::mb_per_hour(50));
        let json = serde_json::to_string(&q).unwrap();
        let back: Queue = serde_json::from_str(&json).unwrap();
        assert_eq!(q, back);
    }
}
