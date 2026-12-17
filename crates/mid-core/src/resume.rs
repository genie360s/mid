//! Resume state: a JSON sidecar describing an in-progress download.
//!
//! Written next to the `.part` file as `<name>.mid`. On restart mid loads it and, if the
//! remote resource still matches (same size + validator), continues each segment from
//! where it stopped instead of restarting — the validated-resume behaviour documented
//! for IDM in `research/docs/03`.

use crate::detect::ResourceInfo;
use crate::error::{Error, Result};
use crate::segment::Segment;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The format version of the state file; bump on incompatible changes.
pub const STATE_VERSION: u32 = 1;

/// Persistent description of an interrupted download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadState {
    pub version: u32,
    pub url: String,
    pub size: u64,
    pub validator: Option<String>,
    pub filename: String,
    pub segments: Vec<Segment>,
}

impl DownloadState {
    pub fn new(info: &ResourceInfo, size: u64, segments: Vec<Segment>) -> Self {
        DownloadState {
            version: STATE_VERSION,
            url: info.final_url.clone(),
            size,
            validator: info.validator.clone(),
            filename: info.filename.clone(),
            segments,
        }
    }

    /// Bytes already downloaded across all segments.
    pub fn downloaded(&self) -> u64 {
        self.segments.iter().map(|s| s.downloaded).sum()
    }

    pub fn is_complete(&self) -> bool {
        self.segments.iter().all(|s| s.is_complete())
    }

    /// True if this state is safe to resume against a freshly probed resource:
    /// identical size, and identical validator when both sides have one.
    pub fn matches(&self, info: &ResourceInfo) -> bool {
        if self.version != STATE_VERSION {
            return false;
        }
        if info.size != Some(self.size) {
            return false;
        }
        match (&self.validator, &info.validator) {
            (Some(a), Some(b)) => a == b,
            // If either side lacks a validator we only trust the size match.
            _ => true,
        }
    }

    /// True if the segments exactly tile `[0, size)` with sane progress counters. A sidecar
    /// that fails this (hand-edited, truncated, from another tool) must not drive seeks.
    pub fn is_consistent(&self) -> bool {
        let mut segs: Vec<&Segment> = self.segments.iter().collect();
        segs.sort_by_key(|s| s.start);
        let mut next = 0u64;
        for s in segs {
            if s.start != next || s.end < s.start || s.downloaded > s.end - s.start + 1 {
                return false;
            }
            next = s.end + 1;
        }
        next == self.size && self.size > 0
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        let state: DownloadState = serde_json::from_slice(&bytes)?;
        if state.version != STATE_VERSION {
            return Err(Error::StaleResume(format!(
                "state version {} != {}",
                state.version, STATE_VERSION
            )));
        }
        Ok(state)
    }

    /// Atomically write the state (write temp + rename) so a crash mid-write cannot
    /// leave a truncated, unparseable state file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("mid.tmp");
        let json = serde_json::to_vec_pretty(self)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{MediaKindSer, ResourceInfo, ResourceKind};

    fn info(size: Option<u64>, validator: Option<&str>) -> ResourceInfo {
        ResourceInfo {
            final_url: "https://x/f".into(),
            filename: "f".into(),
            content_type: Some("application/octet-stream".into()),
            size,
            resumable: true,
            kind: ResourceKind::File,
            validator: validator.map(|s| s.to_string()),
        }
    }

    #[test]
    fn roundtrip_save_load() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.mid");
        let segs = crate::segment::plan_segments(100, 4);
        let st = DownloadState::new(&info(Some(100), Some("etag1")), 100, segs);
        st.save(&p).unwrap();
        let back = DownloadState::load(&p).unwrap();
        assert_eq!(back.size, 100);
        assert_eq!(back.segments.len(), 4);
        assert_eq!(back.validator.as_deref(), Some("etag1"));
    }

    #[test]
    fn matches_requires_same_size() {
        let segs = crate::segment::plan_segments(100, 2);
        let st = DownloadState::new(&info(Some(100), Some("e")), 100, segs);
        assert!(st.matches(&info(Some(100), Some("e"))));
        assert!(
            !st.matches(&info(Some(101), Some("e"))),
            "size change must invalidate"
        );
        assert!(!st.matches(&info(None, Some("e"))));
    }

    #[test]
    fn matches_validator_mismatch_fails() {
        let segs = crate::segment::plan_segments(100, 2);
        let st = DownloadState::new(&info(Some(100), Some("etag-A")), 100, segs);
        assert!(
            !st.matches(&info(Some(100), Some("etag-B"))),
            "changed etag must invalidate"
        );
        // Missing validator on one side: fall back to trusting size.
        assert!(st.matches(&info(Some(100), None)));
    }

    #[test]
    fn downloaded_and_complete() {
        let mut segs = crate::segment::plan_segments(100, 2);
        let st0 = DownloadState::new(&info(Some(100), None), 100, segs.clone());
        assert_eq!(st0.downloaded(), 0);
        assert!(!st0.is_complete());
        for s in &mut segs {
            s.downloaded = s.len();
        }
        let _ = MediaKindSer::Hls; // keep import used across cfgs
        let st1 = DownloadState::new(&info(Some(100), None), 100, segs);
        assert_eq!(st1.downloaded(), 100);
        assert!(st1.is_complete());
    }
}
