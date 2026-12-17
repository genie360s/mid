//! Pure segment-planning logic for multi-connection downloads.
//!
//! Splitting a known content length into byte ranges is the heart of a segmented
//! downloader, and it is pure arithmetic — so it lives here, isolated and unit-tested,
//! with no I/O. The networked download layer (`crate::download`) consumes these plans.

use serde::{Deserialize, Serialize};

/// A half-open-free, *inclusive* byte range `[start, end]` as used by HTTP
/// `Range: bytes=start-end`. `downloaded` tracks progress for resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub index: u32,
    pub start: u64,
    /// Inclusive end offset.
    pub end: u64,
    /// Bytes already written for this segment (0 for a fresh plan).
    pub downloaded: u64,
}

impl Segment {
    /// Total bytes this segment must transfer.
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True when every byte of the segment has been written.
    pub fn is_complete(&self) -> bool {
        self.downloaded >= self.len()
    }

    /// The next absolute offset to request (start + already downloaded).
    pub fn cursor(&self) -> u64 {
        self.start + self.downloaded
    }

    /// Bytes still outstanding.
    pub fn remaining(&self) -> u64 {
        self.len().saturating_sub(self.downloaded)
    }
}

/// Plan `connections` contiguous, non-overlapping segments covering `[0, size)`.
///
/// Guarantees (all checked by tests):
/// - segments are contiguous and cover exactly `size` bytes with no gaps/overlaps,
/// - the count is `min(connections, size)` and never zero when `size > 0`,
/// - a `size` of 0 yields a single empty-free... i.e. one zero-length segment is
///   avoided — callers treat `size == 0` as "download in one request".
///
/// `connections` is clamped to `[1, size]` (you cannot usefully have more
/// connections than bytes).
pub fn plan_segments(size: u64, connections: u32) -> Vec<Segment> {
    if size == 0 {
        // Unknown or empty length: a single segment starting at 0 with end 0 and a
        // zero len is meaningless, so return an empty plan and let the caller do a
        // plain streaming GET.
        return Vec::new();
    }
    let conns = (connections.max(1) as u64).min(size) as u32;
    let base = size / conns as u64;
    let rem = size % conns as u64;
    let mut segments = Vec::with_capacity(conns as usize);
    let mut start = 0u64;
    for i in 0..conns {
        // Distribute the remainder one byte at a time across the first `rem` segments
        // so sizes differ by at most one byte.
        let extra = if (i as u64) < rem { 1 } else { 0 };
        let len = base + extra;
        let end = start + len - 1;
        segments.push(Segment {
            index: i,
            start,
            end,
            downloaded: 0,
        });
        start = end + 1;
    }
    segments
}

/// Minimum outstanding bytes in an in-flight segment before an idle worker bothers to steal
/// half of it (research doc 03 §2: "a new connection takes half the largest remaining segment").
/// Below this, the straggler just finishes it — splitting tiny tails only adds connection churn.
pub const MIN_STEAL_BYTES: u64 = 256 * 1024;

/// Work-stealing split point. Given an in-flight segment's current `cursor` (next unwritten
/// absolute offset) and inclusive `end`, return the victim's NEW inclusive end if its remaining
/// tail is worth splitting in half. The stealing worker then takes `[new_end + 1, end]`.
/// Returns `None` when too little remains to be worth it.
pub fn steal_point(cursor: u64, end: u64) -> Option<u64> {
    if end < cursor {
        return None;
    }
    let remaining = end - cursor + 1;
    if remaining < MIN_STEAL_BYTES {
        return None;
    }
    let new_end = cursor + remaining / 2 - 1; // victim keeps the first half
    if new_end < cursor || new_end >= end {
        return None;
    }
    Some(new_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(size: u64, segs: &[Segment]) {
        // contiguous from 0, no gaps/overlaps, ends at size-1
        assert_eq!(segs[0].start, 0, "must start at 0");
        for w in segs.windows(2) {
            assert_eq!(w[1].start, w[0].end + 1, "contiguous, no gap/overlap");
        }
        assert_eq!(segs.last().unwrap().end, size - 1, "must end at size-1");
        let total: u64 = segs.iter().map(|s| s.len()).sum();
        assert_eq!(total, size, "total bytes must equal size");
    }

    #[test]
    fn even_split() {
        let s = plan_segments(100, 4);
        assert_eq!(s.len(), 4);
        covers(100, &s);
        assert!(s.iter().all(|seg| seg.len() == 25));
    }

    #[test]
    fn uneven_split_distributes_remainder() {
        let s = plan_segments(103, 4);
        assert_eq!(s.len(), 4);
        covers(103, &s);
        // first three get +1 (26,26,26,25)
        assert_eq!(s[0].len(), 26);
        assert_eq!(s[3].len(), 25);
        // sizes differ by at most one
        let max = s.iter().map(|x| x.len()).max().unwrap();
        let min = s.iter().map(|x| x.len()).min().unwrap();
        assert!(max - min <= 1);
    }

    #[test]
    fn clamps_connections_to_size() {
        let s = plan_segments(3, 16);
        assert_eq!(s.len(), 3, "cannot have more connections than bytes");
        covers(3, &s);
    }

    #[test]
    fn single_connection() {
        let s = plan_segments(50, 1);
        assert_eq!(s.len(), 1);
        covers(50, &s);
    }

    #[test]
    fn zero_size_is_empty_plan() {
        assert!(plan_segments(0, 8).is_empty());
    }

    #[test]
    fn zero_connections_treated_as_one() {
        let s = plan_segments(10, 0);
        assert_eq!(s.len(), 1);
        covers(10, &s);
    }

    #[test]
    fn steal_point_splits_large_tail_in_half() {
        // 2 MiB remaining from offset 0 → victim keeps [0, 1MiB-1], stealer gets [1MiB, 2MiB-1].
        let end = 2 * 1024 * 1024 - 1;
        let new_end = steal_point(0, end).unwrap();
        assert_eq!(new_end, 1024 * 1024 - 1);
        // Victim half and stealer half together cover the original tail with no gap/overlap.
        let victim = new_end + 1;
        let stealer = end - new_end;
        assert_eq!(victim + stealer, end + 1);
    }

    #[test]
    fn steal_point_refuses_small_tail() {
        assert!(steal_point(0, MIN_STEAL_BYTES - 2).is_none());
        assert!(steal_point(100, 50).is_none()); // end < cursor
                                                 // Exactly at the threshold it may split.
        assert!(steal_point(0, MIN_STEAL_BYTES - 1).is_some());
    }

    #[test]
    fn segment_progress_helpers() {
        let mut seg = Segment {
            index: 0,
            start: 10,
            end: 19,
            downloaded: 0,
        };
        assert_eq!(seg.len(), 10);
        assert_eq!(seg.cursor(), 10);
        assert_eq!(seg.remaining(), 10);
        assert!(!seg.is_complete());
        seg.downloaded = 4;
        assert_eq!(seg.cursor(), 14);
        assert_eq!(seg.remaining(), 6);
        seg.downloaded = 10;
        assert!(seg.is_complete());
        assert_eq!(seg.remaining(), 0);
    }
}
