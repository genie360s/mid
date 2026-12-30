//! Resource detection: given a URL, work out what it is and how to fetch it.
//!
//! This is mid's "intelligence" layer (cf. IDM's network monitor, `research/docs/02`):
//! probe the URL, read the response headers, and decide
//! - the real filename (Content-Disposition → URL path → MIME extension),
//! - the total size and whether the server supports resumable range requests,
//! - whether this is a plain file, a streaming manifest (HLS/DASH), or a web page.
//!
//! Pure header/URL parsing lives in free functions (unit-tested); [`probe`] does the
//! single network round-trip (integration-tested against a local server).

use crate::error::{Error, Result};
use crate::mime::{self, MediaManifest};
use serde::{Deserialize, Serialize};

/// What a probed URL turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceKind {
    /// A downloadable file (binary/media payload).
    File,
    /// An adaptive-streaming manifest.
    Media(MediaKindSer),
    /// A renderable web page (not a download target by itself).
    Webpage,
    /// Could not be classified from headers alone.
    Unknown,
}

/// Serializable mirror of [`MediaManifest`] (that type is `Copy` but local to `mime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKindSer {
    Hls,
    Dash,
}

impl From<MediaManifest> for MediaKindSer {
    fn from(m: MediaManifest) -> Self {
        match m {
            MediaManifest::Hls => MediaKindSer::Hls,
            MediaManifest::Dash => MediaKindSer::Dash,
        }
    }
}

/// Everything mid needs to know before downloading a resource.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceInfo {
    /// URL after following redirects.
    pub final_url: String,
    /// Best-effort filename to save as.
    pub filename: String,
    /// Content type reported by the server, if any.
    pub content_type: Option<String>,
    /// Total size in bytes, if the server disclosed it.
    pub size: Option<u64>,
    /// True when the server honours byte ranges (enables segmented + resumable).
    pub resumable: bool,
    /// Classification.
    pub kind: ResourceKind,
    /// Validator for safe resume (`ETag`, else `Last-Modified`), if present.
    pub validator: Option<String>,
}

impl ResourceInfo {
    /// True if mid would offer to take this over as a download.
    pub fn is_downloadable(&self) -> bool {
        matches!(self.kind, ResourceKind::File | ResourceKind::Media(_))
    }
}

/// Extract a filename from a `Content-Disposition` header value.
///
/// Handles both `filename="name.ext"` and RFC 5987 `filename*=UTF-8''name.ext`
/// (percent-decoded). The extended form wins when both are present.
pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    let mut extended: Option<String> = None;
    for part in header.split(';') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix("filename*=") {
            // RFC 5987: charset'lang'pct-encoded
            let value = rest.rsplit('\'').next().unwrap_or(rest);
            extended = Some(percent_decode(value));
        } else if let Some(rest) = part.strip_prefix("filename=") {
            let v = rest.trim().trim_matches('"');
            if !v.is_empty() {
                plain = Some(v.to_string());
            }
        }
    }
    extended.or(plain).map(|f| sanitize_filename(&f))
}

/// Minimal percent-decoder for `Content-Disposition` filenames.
pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Strip path separators and control characters so a server-supplied name cannot
/// escape the download directory.
pub fn sanitize_filename(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .trim_matches('.');
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned
    }
}

/// Derive a filename from the URL path's last segment (percent-decoded), if any.
pub fn filename_from_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or("");
    if last.is_empty() {
        None
    } else {
        Some(sanitize_filename(&percent_decode(last)))
    }
}

/// Resolve the save filename using the precedence Content-Disposition → URL → MIME.
pub fn resolve_filename(
    url: &str,
    content_disposition: Option<&str>,
    content_type: Option<&str>,
) -> String {
    if let Some(cd) = content_disposition {
        if let Some(f) = parse_content_disposition_filename(cd) {
            return f;
        }
    }
    if let Some(f) = filename_from_url(url) {
        // Only accept a URL-derived name if it looks like it has an extension; otherwise
        // fall through so we can append a MIME-based one.
        if f.contains('.') {
            return f;
        }
        if let Some(ext) = content_type.and_then(mime::extension_for_mime) {
            return format!("{f}{ext}");
        }
        return f;
    }
    let ext = content_type
        .and_then(mime::extension_for_mime)
        .unwrap_or("");
    format!("download{ext}")
}

/// Classify a resource from its content type and URL.
pub fn classify(
    content_type: Option<&str>,
    url: &str,
    content_disposition: Option<&str>,
) -> ResourceKind {
    if let Some(m) = mime::detect_manifest(content_type, url) {
        return ResourceKind::Media(m.into());
    }
    // An explicit attachment disposition means "download this", regardless of type.
    if content_disposition
        .map(|cd| cd.to_ascii_lowercase().contains("attachment"))
        .unwrap_or(false)
    {
        return ResourceKind::File;
    }
    match content_type {
        Some(ct) if mime::is_downloadable_mime(ct) => ResourceKind::File,
        Some(ct) => {
            let c = ct.to_ascii_lowercase();
            if c.starts_with("text/html") || c.starts_with("application/xhtml") {
                ResourceKind::Webpage
            } else {
                ResourceKind::Unknown
            }
        }
        None => ResourceKind::Unknown,
    }
}

/// Probe a URL with a 1-byte ranged GET (the robust probe: it follows redirects, reveals
/// range support via a `206` response, and works where `HEAD` is unsupported).
pub async fn probe(client: &reqwest::Client, url: &str) -> Result<ResourceInfo> {
    let (info, resp) = probe_keep(client, url).await?;
    finish(resp).await;
    Ok(info)
}

/// Read a probe's one byte, so the connection goes back to the pool and the download's first
/// request reuses it instead of opening another (a TCP and a TLS handshake saved). A server
/// that ignored the range sends the whole file, and a stalled one sends nothing: both are let go.
pub(crate) async fn finish(resp: reqwest::Response) {
    if resp.content_length().is_some_and(|n| n <= 1024) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), resp.bytes()).await;
    }
}

/// [`probe`], also returning the response, whose body is unread.
pub(crate) async fn probe_keep(
    client: &reqwest::Client,
    url: &str,
) -> Result<(ResourceInfo, reqwest::Response)> {
    let resp = client
        .get(url)
        .header(reqwest::header::RANGE, "bytes=0-0")
        // Ask for the file's own bytes. With compression negotiated, the size and byte ranges
        // would describe the compressed stream, and a range of that cannot be decoded.
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        return Err(Error::Status(status.as_u16()));
    }

    let final_url = resp.url().to_string();
    let headers = resp.headers().clone();
    let header_str = |name: reqwest::header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string())
    };

    let content_type = header_str(reqwest::header::CONTENT_TYPE);
    let content_disposition = header_str(reqwest::header::CONTENT_DISPOSITION);
    let validator =
        header_str(reqwest::header::ETAG).or_else(|| header_str(reqwest::header::LAST_MODIFIED));

    // A 206 to our Range request proves range support. Otherwise consult Accept-Ranges.
    let resumable = status == reqwest::StatusCode::PARTIAL_CONTENT
        || headers
            .get(reqwest::header::ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case("bytes"))
            .unwrap_or(false);

    // Prefer total size from Content-Range ("bytes 0-0/12345"); fall back to
    // Content-Length only when the whole body came back (status 200).
    let size = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total)
        .or_else(|| {
            if status == reqwest::StatusCode::OK {
                headers
                    .get(reqwest::header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
            } else {
                None
            }
        });

    let kind = classify(
        content_type.as_deref(),
        &final_url,
        content_disposition.as_deref(),
    );
    let filename = resolve_filename(
        &final_url,
        content_disposition.as_deref(),
        content_type.as_deref(),
    );

    let info = ResourceInfo {
        final_url,
        filename,
        content_type,
        size,
        resumable,
        kind,
        validator,
    };
    Ok((info, resp))
}

/// Parse the total size out of a `Content-Range: bytes 0-0/12345` header.
pub fn parse_content_range_total(value: &str) -> Option<u64> {
    let total = value.rsplit('/').next()?.trim();
    if total == "*" {
        None
    } else {
        total.parse::<u64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cd_plain_filename() {
        assert_eq!(
            parse_content_disposition_filename(r#"attachment; filename="report.pdf""#),
            Some("report.pdf".to_string())
        );
    }

    #[test]
    fn cd_extended_filename_wins_and_decodes() {
        let h = r#"attachment; filename="fallback.bin"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"#;
        assert_eq!(
            parse_content_disposition_filename(h),
            Some("résumé.pdf".to_string())
        );
    }

    #[test]
    fn cd_strips_path_traversal() {
        let h = r#"attachment; filename="../../etc/passwd""#;
        assert_eq!(
            parse_content_disposition_filename(h),
            Some("passwd".to_string())
        );
    }

    #[test]
    fn filename_from_url_cases() {
        assert_eq!(
            filename_from_url("https://x/a/b/song.mp3?k=1"),
            Some("song.mp3".to_string())
        );
        assert_eq!(filename_from_url("https://x/download/"), None);
        assert_eq!(
            filename_from_url("https://x/file%20name.zip"),
            Some("file name.zip".to_string())
        );
    }

    #[test]
    fn resolve_precedence() {
        // CD wins
        assert_eq!(
            resolve_filename(
                "https://x/y.bin",
                Some(r#"attachment; filename="real.zip""#),
                Some("application/zip")
            ),
            "real.zip"
        );
        // URL with extension
        assert_eq!(
            resolve_filename("https://x/movie.mp4", None, Some("video/mp4")),
            "movie.mp4"
        );
        // URL without extension + MIME → append
        assert_eq!(
            resolve_filename("https://x/getfile", None, Some("application/pdf")),
            "getfile.pdf"
        );
        // Nothing → default
        assert_eq!(resolve_filename("https://x/", None, None), "download");
    }

    #[test]
    fn classify_cases() {
        assert_eq!(
            classify(Some("application/octet-stream"), "https://x/a", None),
            ResourceKind::File
        );
        assert_eq!(
            classify(Some("text/html"), "https://x/a", None),
            ResourceKind::Webpage
        );
        assert_eq!(
            classify(
                Some("application/vnd.apple.mpegurl"),
                "https://x/a.m3u8",
                None
            ),
            ResourceKind::Media(MediaKindSer::Hls)
        );
        // attachment disposition forces File even for html
        assert_eq!(
            classify(
                Some("text/html"),
                "https://x/a",
                Some("attachment; filename=x.html")
            ),
            ResourceKind::File
        );
        assert_eq!(
            classify(None, "https://x/stream.mpd", None),
            ResourceKind::Media(MediaKindSer::Dash)
        );
    }

    #[test]
    fn content_range_total() {
        assert_eq!(parse_content_range_total("bytes 0-0/12345"), Some(12345));
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
    }
}
