//! MIME / extension intelligence.
//!
//! Pure lookup tables and classifiers used by [`crate::detect`] to decide whether a
//! URL points at a *file worth grabbing* versus an ordinary web page. The downloadable
//! MIME set and the streaming-manifest detection mirror the behaviour documented in the
//! IDM research (`research/docs/02`, `05`): a small allow-list of "this is a download"
//! content types plus HLS/DASH manifest recognition.

/// Content types that signal a downloadable binary payload (not a page to render).
pub const DOWNLOADABLE_MIME: &[&str] = &[
    "application/octet-stream",
    "binary/octet-stream",
    "application/x-msdownload",
    "application/download",
    "application/force-download",
    "application/x-download",
    "application/zip",
    "application/x-zip-compressed",
    "application/x-rar-compressed",
    "application/vnd.rar",
    "application/x-7z-compressed",
    "application/x-tar",
    "application/gzip",
    "application/x-gzip",
    "application/pdf",
    "application/x-iso9660-image",
    "application/x-apple-diskimage",
    "application/vnd.android.package-archive",
    "application/x-msi",
    "application/x-debian-package",
];

/// Minimal MIME → file-extension map, mirroring the role of IDM's `idmftype`
/// (`research/docs/06`). Returned extensions include the leading dot.
pub fn extension_for_mime(mime: &str) -> Option<&'static str> {
    let m = mime.split(';').next().unwrap_or(mime).trim();
    let ext = match m.to_ascii_lowercase().as_str() {
        "application/zip" | "application/x-zip-compressed" => ".zip",
        "application/x-rar-compressed" | "application/vnd.rar" => ".rar",
        "application/x-7z-compressed" => ".7z",
        "application/x-tar" => ".tar",
        "application/gzip" | "application/x-gzip" => ".gz",
        "application/pdf" => ".pdf",
        "application/x-msdownload" | "application/x-msi" => ".exe",
        "application/x-apple-diskimage" => ".dmg",
        "application/x-iso9660-image" => ".iso",
        "application/vnd.android.package-archive" => ".apk",
        "application/x-debian-package" => ".deb",
        "video/mp4" => ".mp4",
        "video/webm" => ".webm",
        "video/x-matroska" => ".mkv",
        "audio/mpeg" => ".mp3",
        "audio/mp4" | "audio/aac" => ".m4a",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "text/plain" => ".txt",
        "application/json" => ".json",
        _ => return None,
    };
    Some(ext)
}

/// True if the content type is in the downloadable allow-list, or is any
/// `video/*`/`audio/*`/`image/*` payload (real media files, not pages).
pub fn is_downloadable_mime(mime: &str) -> bool {
    let m = mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase();
    DOWNLOADABLE_MIME.contains(&m.as_str())
        || m.starts_with("video/")
        || m.starts_with("audio/")
        || (m.starts_with("image/") && m != "image/svg+xml")
}

/// Adaptive-streaming manifest kinds mid understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaManifest {
    /// HLS (`.m3u8`, `application/vnd.apple.mpegurl`, `application/x-mpegurl`).
    Hls,
    /// MPEG-DASH (`.mpd`, `application/dash+xml`).
    Dash,
}

/// Detect a streaming manifest from its content type and/or URL path, matching the
/// HLS/DASH recognition in `research/docs/05`.
pub fn detect_manifest(mime: Option<&str>, url: &str) -> Option<MediaManifest> {
    if let Some(m) = mime {
        let m = m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase();
        match m.as_str() {
            "application/vnd.apple.mpegurl"
            | "application/x-mpegurl"
            | "audio/mpegurl"
            | "audio/x-mpegurl" => return Some(MediaManifest::Hls),
            "application/dash+xml" => return Some(MediaManifest::Dash),
            _ => {}
        }
    }
    // Fall back to the URL path (ignoring any query string).
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    if path.ends_with(".m3u8") {
        Some(MediaManifest::Hls)
    } else if path.ends_with(".mpd") {
        Some(MediaManifest::Dash)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloadable_mime_allow_list() {
        assert!(is_downloadable_mime("application/octet-stream"));
        assert!(is_downloadable_mime("application/x-msdownload"));
        assert!(is_downloadable_mime("APPLICATION/ZIP")); // case-insensitive
        assert!(is_downloadable_mime("application/pdf; charset=binary")); // params stripped
        assert!(is_downloadable_mime("video/mp4"));
        assert!(is_downloadable_mime("audio/mpeg"));
        assert!(is_downloadable_mime("image/png"));
    }

    #[test]
    fn non_downloadable_pages() {
        assert!(!is_downloadable_mime("text/html"));
        assert!(!is_downloadable_mime("application/xhtml+xml"));
        assert!(!is_downloadable_mime("image/svg+xml")); // inline vector, treat as page asset
    }

    #[test]
    fn mime_to_extension() {
        assert_eq!(extension_for_mime("application/zip"), Some(".zip"));
        assert_eq!(
            extension_for_mime("application/pdf; charset=x"),
            Some(".pdf")
        );
        assert_eq!(extension_for_mime("video/mp4"), Some(".mp4"));
        assert_eq!(extension_for_mime("text/html"), None);
    }

    #[test]
    fn manifest_by_content_type() {
        assert_eq!(
            detect_manifest(Some("application/vnd.apple.mpegurl"), "https://x/y"),
            Some(MediaManifest::Hls)
        );
        assert_eq!(
            detect_manifest(Some("application/x-mpegurl"), "https://x/y"),
            Some(MediaManifest::Hls)
        );
        assert_eq!(
            detect_manifest(Some("application/dash+xml"), "https://x/y"),
            Some(MediaManifest::Dash)
        );
        assert_eq!(detect_manifest(Some("video/mp4"), "https://x/y"), None);
    }

    #[test]
    fn manifest_by_url_with_query() {
        assert_eq!(
            detect_manifest(None, "https://cdn/v/master.m3u8?token=abc"),
            Some(MediaManifest::Hls)
        );
        assert_eq!(
            detect_manifest(None, "https://cdn/v/manifest.mpd#x"),
            Some(MediaManifest::Dash)
        );
        assert_eq!(detect_manifest(None, "https://cdn/v/file.mp4"), None);
    }
}
