//! Which browser downloads mid takes over. One set of [`Rules`] for every browser, kept with
//! mid's other settings; the extension offers each download it sees and
//! [`crate::browser::bridge`] answers from here.

use serde::{Deserialize, Serialize};

/// From this size a download is worth a download manager, whatever it is.
pub const SMART_MIN_BYTES: u64 = 2 * 1024 * 1024;

/// Worth it at any size: archives, disk images, installers, media.
const SMART_TYPES: &[&str] = &[
    "zip", "rar", "7z", "gz", "tgz", "bz2", "xz", "zst", "tar", "iso", "img", "dmg", "pkg", "exe",
    "msi", "msix", "deb", "rpm", "appimage", "apk", "jar", "mp4", "m4v", "mkv", "webm", "mov",
    "avi", "flv", "mp3", "m4a", "flac", "wav", "ogg", "opus",
];

/// How much mid takes by itself. The user's own types are taken in every mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Large files, archives, installers and media.
    #[default]
    Smart,
    /// Every download.
    All,
    /// Nothing but the user's own types.
    Listed,
}

/// An unknown mode (a store written by a newer mid) reads as the default: an error here would
/// make the whole store, download list included, unreadable.
fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Mode, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// What to take over from the browsers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    #[serde(deserialize_with = "lenient")]
    pub mode: Mode,
    /// Extra file types, as [`clean_type`] writes them (`psd`, `tar.gz`).
    pub types: Vec<String>,
}

/// A file type as the user (or the extension) wrote it, `.PSD` or `*.psd`, in the one form the
/// rules use: `psd`. `None` if it is not a file type.
pub fn clean_type(raw: &str) -> Option<String> {
    let t = raw
        .trim()
        .trim_start_matches(['*', '.'])
        .to_ascii_lowercase();
    let valid = !t.is_empty()
        && t.len() <= 16
        && !t.ends_with('.')
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'));
    valid.then_some(t)
}

impl Rules {
    /// Should mid take a download the browser calls `filename`, `size` bytes long as far as the
    /// browser knows?
    pub fn wants(&self, filename: Option<&str>, size: Option<u64>) -> bool {
        let name = filename.unwrap_or_default().to_ascii_lowercase();
        let is = |t: &str| name.strip_suffix(t).is_some_and(|stem| stem.ends_with('.'));
        self.types.iter().any(|t| is(t))
            || match self.mode {
                Mode::All => true,
                Mode::Listed => false,
                Mode::Smart => {
                    size.is_some_and(|s| s >= SMART_MIN_BYTES) || SMART_TYPES.iter().any(|t| is(t))
                }
            }
    }

    /// Add a file type; returns it as stored, or `None` if `raw` is not one.
    pub fn add_type(&mut self, raw: &str) -> Option<String> {
        let t = clean_type(raw)?;
        if !self.types.contains(&t) {
            self.types.push(t.clone());
        }
        Some(t)
    }

    /// The same rules with every type in its clean form, junk and repeats dropped.
    pub fn cleaned(&self) -> Rules {
        let mut rules = Rules {
            mode: self.mode,
            types: Vec::new(),
        };
        for t in &self.types {
            rules.add_type(t);
        }
        rules
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn smart_takes_what_is_worth_it_and_leaves_the_rest() {
        let rules = Rules::default();
        for (name, size, wanted) in [
            ("ubuntu.iso", Some(4000 * MB), true),
            ("tool.zip", Some(40_000), true),
            ("Setup.EXE", None, true),
            ("clip.mp4", Some(900_000), true),
            ("data.bin", Some(3 * MB), true),
            ("report.pdf", Some(2 * MB), true),
            ("notes.txt", Some(12_000), false),
            ("photo.jpg", Some(600_000), false),
            ("invoice.pdf", None, false),
            ("zip", None, false), // a name, not a type
        ] {
            assert_eq!(rules.wants(Some(name), size), wanted, "{name}");
        }
        assert!(!rules.wants(None, None));
    }

    #[test]
    fn the_users_types_are_taken_in_every_mode() {
        for mode in [Mode::Smart, Mode::All, Mode::Listed] {
            let mut rules = Rules {
                mode,
                types: vec![],
            };
            assert_eq!(rules.add_type(" .PSD ").as_deref(), Some("psd"));
            assert_eq!(rules.add_type("*.psd").as_deref(), Some("psd"));
            assert_eq!(rules.types, ["psd"], "added once");
            assert!(rules.wants(Some("poster.Psd"), Some(10)), "{mode:?}");
        }
        let listed = Rules {
            mode: Mode::Listed,
            types: vec!["tar.gz".into()],
        };
        assert!(listed.wants(Some("src.tar.gz"), None));
        assert!(!listed.wants(Some("ubuntu.iso"), Some(4000 * MB)));
        let all = Rules {
            mode: Mode::All,
            types: vec![],
        };
        assert!(all.wants(Some("notes.txt"), Some(1)));
        assert!(all.wants(None, None));
    }

    #[test]
    fn what_is_not_a_file_type_is_refused() {
        for junk in [
            "",
            " . ",
            "*",
            "a b",
            "../x",
            "x/y",
            "<b>",
            "psd.",
            "averyveryverylongone",
        ] {
            assert_eq!(clean_type(junk), None, "{junk:?}");
        }
        let rules = Rules {
            mode: Mode::All,
            types: vec![".ISO".into(), "iso".into(), "a b".into()],
        };
        assert_eq!(rules.cleaned().types, ["iso"]);
        assert_eq!(rules.cleaned().mode, Mode::All);
    }

    #[test]
    fn a_mode_from_a_newer_mid_reads_as_smart() {
        let rules: Rules = serde_json::from_str(r#"{"mode":"psychic","types":["psd"]}"#).unwrap();
        assert_eq!((rules.mode, rules.types.len()), (Mode::Smart, 1));
    }
}
