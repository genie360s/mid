//! When to tell the user about a download, decided here from the manager's events; *how*
//! (a desktop notification, a sound, the taskbar) is the desktop app's job.

use crate::manager::{DownloadEntry, DownloadId, DownloadStatus};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The ways the app may ask for attention, each on or off by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// A desktop notification with *Open file* and *Show in folder*.
    pub desktop: bool,
    /// The sound to play (the app knows the names), or `none`.
    pub sound: String,
    /// Flash mid's taskbar button until it is looked at.
    pub flash: bool,
    /// Show progress on mid's taskbar button.
    pub progress: bool,
    /// Bring the mid window to the front.
    pub raise: bool,
    /// Also say so, with the destination, when mid takes a download from a browser.
    pub started: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            desktop: true,
            sound: "kalimba".into(),
            flash: true,
            progress: true,
            raise: false,
            started: true,
        }
    }
}

/// Something worth telling the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Notice {
    /// A download a browser handed over is under way: its name and destination are settled.
    Started,
    Completed,
    /// Finished, but held by the safety screen until the user decides.
    Held,
    Failed,
}

/// Turns the stream of entry snapshots into notices, one per turn of events.
#[derive(Debug, Default)]
pub struct Watcher {
    /// Last status seen, and whether *Started* is still to be said.
    seen: HashMap<DownloadId, (DownloadStatus, bool)>,
}

impl Watcher {
    /// `existing`: the downloads already listed, about which there is nothing new to say.
    pub fn new(existing: &[DownloadEntry]) -> Self {
        let seen = existing.iter().map(|e| (e.id, (e.status, false)));
        Watcher {
            seen: seen.collect(),
        }
    }

    /// What `entry`'s new state is worth saying, if anything. A pause, a stop, a resume and
    /// the user's own release of a held file are the user's doing and say nothing.
    pub fn notice(&mut self, entry: &DownloadEntry) -> Option<Notice> {
        let fresh = entry.user_agent.is_some() && !entry.named; // only browsers send one
        let (before, unsaid) = *self.seen.entry(entry.id).or_insert((entry.status, fresh));
        let starts = unsaid && entry.status == DownloadStatus::Downloading;
        self.seen
            .insert(entry.id, (entry.status, unsaid && !starts));
        match entry.status {
            DownloadStatus::Downloading if starts => Some(Notice::Started),
            _ if !before.is_active() => None,
            DownloadStatus::Completed => Some(Notice::Completed),
            DownloadStatus::Quarantined => Some(Notice::Held),
            DownloadStatus::Failed => Some(Notice::Failed),
            _ => None,
        }
    }

    pub fn forget(&mut self, id: DownloadId) {
        self.seen.remove(&id);
    }
}

/// How far along everything that is downloading is, taken together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overall {
    pub active: usize,
    /// `None` while any size is unknown.
    pub percent: Option<u8>,
}

/// [`Overall`] progress of `entries`; `None` when nothing is downloading.
pub fn overall(entries: &[DownloadEntry]) -> Option<Overall> {
    let running = || {
        entries
            .iter()
            .filter(|e| e.status == DownloadStatus::Downloading)
    };
    let active = running().count();
    if active == 0 {
        return None;
    }
    let total: Option<u64> = running().map(|e| e.size).sum();
    let done: u64 = running().map(|e| e.downloaded).sum();
    let percent = total
        .filter(|t| *t > 0)
        .map(|t| (done.min(t) as u128 * 100 / t as u128) as u8);
    Some(Overall { active, percent })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::DownloadStatus::*;

    fn entry(id: u64, status: DownloadStatus, browser: bool) -> DownloadEntry {
        serde_json::from_value(serde_json::json!({
            "id": id, "url": "https://h/f.zip", "filename": "f.zip", "category": "compressed",
            "content_type": null, "size": 1000, "downloaded": 250, "resumable": true,
            "status": status, "speed": 0, "connections": 8, "output_dir": "/dl",
            "filename_override": null, "path": null, "error": null, "added_at": 1,
            "finished_at": null, "user_agent": browser.then_some("Browser/1"),
        }))
        .unwrap()
    }

    /// The notices a run of statuses gives; the name is claimed once probing is over.
    fn told(w: &mut Watcher, browser: bool, statuses: &[DownloadStatus]) -> Vec<Notice> {
        let mut named = false;
        let snapshots = statuses.iter().map(|s| {
            named |= *s == Downloading;
            DownloadEntry {
                named,
                ..entry(1, *s, browser)
            }
        });
        snapshots.filter_map(|e| w.notice(&e)).collect()
    }

    #[test]
    fn a_browser_download_is_announced_once_and_again_when_done() {
        let run = [
            Queued,
            Probing,
            Downloading,
            Downloading,
            Completed,
            Completed,
        ];
        let mut w = Watcher::default();
        assert_eq!(
            told(&mut w, true, &run),
            [Notice::Started, Notice::Completed]
        );
        // One the user added in mid itself needs no "it started".
        assert_eq!(
            told(&mut Watcher::default(), false, &run),
            [Notice::Completed]
        );
    }

    #[test]
    fn the_users_own_actions_say_nothing() {
        let mut w = Watcher::default();
        let run = [
            Queued,
            Probing,
            Downloading,
            Paused,
            Queued,
            Probing,
            Downloading,
            Stopped,
        ];
        assert_eq!(told(&mut w, true, &run), [Notice::Started]);
        // Keeping a held file completes it, but that is not a finished download.
        let mut w = Watcher::default();
        let run = [Queued, Downloading, Quarantined, Completed];
        assert_eq!(told(&mut w, false, &run), [Notice::Held]);
    }

    #[test]
    fn a_failure_is_told() {
        let mut w = Watcher::default();
        assert_eq!(
            told(&mut w, false, &[Queued, Probing, Failed]),
            [Notice::Failed]
        );
    }

    #[test]
    fn restored_downloads_are_old_news_until_they_finish() {
        let restored = DownloadEntry {
            named: true,
            ..entry(1, Queued, true)
        };
        let mut w = Watcher::new(std::slice::from_ref(&restored));
        assert_eq!(
            told(&mut w, true, &[Downloading, Completed]),
            [Notice::Completed]
        );
        let mut w = Watcher::new(&[entry(1, Quarantined, true)]);
        assert_eq!(told(&mut w, true, &[Completed]), []);
        // Forgotten, then unknown again: a finished entry alone proves nothing happened now.
        w.forget(1);
        assert_eq!(w.notice(&entry(1, Completed, true)), None);
    }

    #[test]
    fn overall_progress_adds_up_what_is_downloading() {
        assert_eq!(
            overall(&[entry(1, Completed, false), entry(2, Paused, false)]),
            None
        );
        let two = [entry(1, Downloading, false), entry(2, Downloading, false)];
        let half = |percent| Some(Overall { active: 2, percent });
        assert_eq!(overall(&two), half(Some(25)));
        let unknown = DownloadEntry {
            size: None,
            ..entry(2, Downloading, false)
        };
        assert_eq!(overall(&[two[0].clone(), unknown]), half(None));
        let over = DownloadEntry {
            downloaded: 9999,
            ..entry(1, Downloading, false)
        };
        assert_eq!(overall(&[over]).unwrap().percent, Some(100));
    }
}
