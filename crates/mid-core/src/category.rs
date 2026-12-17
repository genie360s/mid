//! File categorization — the IDM-style category tree (Video, Music, Documents, Programs,
//! Compressed, Images). Single source of truth shared by the engine, the CLI, and the GUI,
//! so a file is filed the same way everywhere.

use serde::{Deserialize, Serialize};

/// A download category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Video,
    Audio,
    Document,
    Program,
    Compressed,
    Image,
    Other,
}

impl Category {
    /// Stable lowercase key (matches the serde representation and the UI filter keys).
    pub fn key(&self) -> &'static str {
        match self {
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Document => "document",
            Category::Program => "program",
            Category::Compressed => "compressed",
            Category::Image => "image",
            Category::Other => "other",
        }
    }

    /// Human label as shown in the category tree (note: Audio → "Music", like IDM).
    pub fn label(&self) -> &'static str {
        match self {
            Category::Video => "Video",
            Category::Audio => "Music",
            Category::Document => "Documents",
            Category::Program => "Programs",
            Category::Compressed => "Compressed",
            Category::Image => "Images",
            Category::Other => "Other",
        }
    }

    /// All categories in display order.
    pub fn all() -> [Category; 7] {
        [
            Category::Video,
            Category::Audio,
            Category::Document,
            Category::Program,
            Category::Compressed,
            Category::Image,
            Category::Other,
        ]
    }
}

/// Map a bare (lowercased, no-dot) extension to a category.
pub fn category_for_ext(ext: &str) -> Category {
    match ext {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "flv" | "wmv" | "m4v" | "ts" | "m3u8" | "mpd"
        | "3gp" | "mpeg" | "mpg" => Category::Video,
        "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "opus" | "wma" => Category::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "epub" | "csv"
        | "rtf" | "odt" | "md" => Category::Document,
        "exe" | "msi" | "dmg" | "pkg" | "deb" | "rpm" | "appimage" | "apk" | "bin" => {
            Category::Program
        }
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" => Category::Compressed,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "bmp" | "tiff" | "ico" | "heic" => {
            Category::Image
        }
        _ => Category::Other,
    }
}

/// Categorize by filename (uses the last extension).
pub fn category_of(filename: &str) -> Category {
    let ext = filename
        .rsplit('.')
        .next()
        .filter(|e| *e != filename) // no dot at all → no extension
        .unwrap_or("")
        .to_ascii_lowercase();
    category_for_ext(&ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_extension() {
        assert_eq!(category_of("movie.MP4"), Category::Video);
        assert_eq!(category_of("song.flac"), Category::Audio);
        assert_eq!(category_of("report.pdf"), Category::Document);
        assert_eq!(category_of("setup.exe"), Category::Program);
        assert_eq!(category_of("archive.tar.gz"), Category::Compressed);
        assert_eq!(category_of("pic.jpeg"), Category::Image);
        assert_eq!(category_of("noext"), Category::Other);
        assert_eq!(category_of("weird.xyz"), Category::Other);
    }

    #[test]
    fn labels_match_idm() {
        assert_eq!(Category::Audio.label(), "Music");
        assert_eq!(Category::Video.key(), "video");
        assert_eq!(Category::all().len(), 7);
    }
}
