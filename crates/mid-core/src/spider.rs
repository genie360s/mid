//! Site grabber: extract downloadable links from an HTML page and filter them (IDM's
//! "Grabber"/"Download All" / site spider). The parsing is pure and hand-rolled (no HTML crate —
//! consistent with [`crate::media`]), so it is fully unit-testable; the networked fetch lives on
//! [`crate::download::Downloader::grab_page`].
//!
//! A grabber is heuristic by nature (IDM's is too): it scans `href=`/`src=` attributes, resolves
//! them against the page URL, drops non-HTTP schemes and fragments, de-dupes, and optionally
//! keeps only same-host URLs and/or a set of file extensions.

use std::collections::HashSet;
use url::Url;

/// Filtering options for [`find_downloads`].
#[derive(Debug, Clone, Default)]
pub struct GrabOptions {
    /// Keep only links on the same host as the page.
    pub same_host: bool,
    /// Keep only links whose file name ends in one of these extensions (case-insensitive, with
    /// or without a leading dot). Empty = keep all.
    pub extensions: Vec<String>,
}

/// File types that are downloads in their own right — what someone pasting a page's address
/// is after. (Images, scripts and style sheets a page merely uses are not.)
const DOWNLOAD_EXTENSIONS: &[&str] = &[
    "iso", "img", "zip", "7z", "rar", "gz", "tgz", "bz2", "xz", "zst", "tar", "exe", "msi", "msix",
    "dmg", "pkg", "deb", "rpm", "appimage", "apk", "jar", "bin", "torrent", "mp4", "mkv", "webm",
    "mov", "avi", "mp3", "flac", "wav", "m4a", "pdf", "epub",
];

/// The files a download page points at: the target of a `<meta http-equiv="refresh">` if it
/// has one, otherwise every distinct link to a file of a downloadable type.
pub fn download_targets(html: &str, page_url: &str) -> Vec<String> {
    // <meta http-equiv="refresh" content="3; url=https://host/file.iso">
    let lower = html.to_ascii_lowercase();
    if let Some(at) = lower
        .find("http-equiv=\"refresh\"")
        .or_else(|| lower.find("http-equiv=refresh"))
    {
        let tag_end = lower[at..].find('>').map_or(lower.len(), |e| at + e);
        if let Some(url_at) = lower[at..tag_end].find("url=") {
            // Drop a self-closing slash, then the quotes around the value. A leading `/` is
            // part of the address.
            let target = html[at + url_at + 4..tag_end]
                .trim_end_matches(['/', ' '])
                .trim_matches(['"', '\'', ' ']);
            if let Ok(resolved) = Url::parse(page_url).and_then(|base| base.join(target)) {
                return vec![resolved.to_string()];
            }
        }
    }
    let opts = GrabOptions {
        same_host: false,
        extensions: DOWNLOAD_EXTENSIONS.iter().map(|e| e.to_string()).collect(),
    };
    find_downloads(html, page_url, &opts)
}

/// Extract every absolute `http(s)` URL referenced by `href=`/`src=` attributes in `html`,
/// resolved against `base_url`, de-duplicated, in first-seen order.
pub fn extract_urls(html: &str, base_url: &str) -> Vec<String> {
    let base = Url::parse(base_url).ok();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in attr_values(html, &["href", "src"]) {
        // Attribute values are HTML-escaped: `?a=1&amp;b=2` means `?a=1&b=2`.
        let raw = raw.replace("&amp;", "&");
        let raw = raw.trim();
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if ["javascript:", "mailto:", "data:", "tel:", "about:"]
            .iter()
            .any(|p| lower.starts_with(p))
        {
            continue;
        }
        let resolved = match &base {
            Some(b) => b.join(raw).ok(),
            None => Url::parse(raw).ok(),
        };
        if let Some(u) = resolved {
            if matches!(u.scheme(), "http" | "https") {
                let s = u.to_string();
                if seen.insert(s.clone()) {
                    out.push(s);
                }
            }
        }
    }
    out
}

/// Filter already-extracted URLs by [`GrabOptions`].
pub fn filter_urls(urls: Vec<String>, base_url: &str, opts: &GrabOptions) -> Vec<String> {
    let base_host = Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string));
    let exts: Vec<String> = opts
        .extensions
        .iter()
        .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();

    urls.into_iter()
        .filter(|u| {
            let parsed = match Url::parse(u) {
                Ok(p) => p,
                Err(_) => return false,
            };
            if opts.same_host && parsed.host_str().map(str::to_string) != base_host {
                return false;
            }
            if !exts.is_empty() {
                let last = parsed.path().rsplit('/').next().unwrap_or("");
                match last.rsplit_once('.') {
                    Some((_, ext)) => {
                        if !exts.contains(&ext.to_ascii_lowercase()) {
                            return false;
                        }
                    }
                    None => return false, // no extension → excluded when a filter is set
                }
            }
            true
        })
        .collect()
}

/// Convenience: extract then filter.
pub fn find_downloads(html: &str, base_url: &str, opts: &GrabOptions) -> Vec<String> {
    filter_urls(extract_urls(html, base_url), base_url, opts)
}

/// Collect the values of the given attributes (e.g. `href`, `src`) across the document.
fn attr_values(html: &str, attrs: &[&str]) -> Vec<String> {
    // ASCII-lowercase copy for case-insensitive search; byte indices stay aligned because
    // lowercasing only maps A–Z and never changes byte length.
    let lower = html.to_ascii_lowercase();
    let lb = lower.as_bytes();
    let mut out = Vec::new();
    for attr in attrs {
        let needle = format!("{attr}=");
        let mut from = 0;
        while let Some(pos) = lower[from..].find(&needle) {
            let at = from + pos;
            let value_start = at + needle.len();
            from = value_start; // always advance past this match
                                // Require a boundary before the attribute name so `href=` doesn't
                                // match inside e.g. `data-href=` only partially — we want the
                                // preceding char to not be an attribute-name char.
            let ok_boundary = at == 0 || {
                let b = lb[at - 1];
                !(b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':')
            };
            if !ok_boundary {
                continue;
            }
            if let Some(v) = parse_attr_value(&html[value_start..]) {
                if !v.is_empty() {
                    out.push(v);
                }
            }
        }
    }
    out
}

/// Parse a (possibly quoted) attribute value starting at the beginning of `s`.
fn parse_attr_value(s: &str) -> Option<String> {
    let first = s.chars().next()?;
    if first == '"' || first == '\'' {
        let end = s[1..].find(first)?;
        Some(s[1..1 + end].to_string())
    } else {
        let end = s
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(s.len());
        Some(s[..end].to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r##"
      <html><body>
        <a href="/files/report.pdf">report</a>
        <a href='https://cdn.other.com/video.mp4'>video</a>
        <a href="https://site.test/song.mp3">song</a>
        <img src="/img/logo.png">
        <a href="javascript:void(0)">js</a>
        <a href="mailto:x@y.z">mail</a>
        <a href="#section">anchor</a>
        <a href="page2.html">next</a>
        <a href="/files/report.pdf">dup</a>
      </body></html>"##;

    #[test]
    fn extracts_and_resolves_dedup() {
        let urls = extract_urls(HTML, "https://site.test/dir/index.html");
        assert!(urls.contains(&"https://site.test/files/report.pdf".to_string()));
        assert!(urls.contains(&"https://cdn.other.com/video.mp4".to_string()));
        assert!(urls.contains(&"https://site.test/song.mp3".to_string()));
        assert!(urls.contains(&"https://site.test/img/logo.png".to_string()));
        assert!(urls.contains(&"https://site.test/dir/page2.html".to_string()));
        // javascript:/mailto:/#fragment excluded; report.pdf de-duped.
        assert!(!urls.iter().any(|u| u.contains("javascript")));
        assert!(!urls.iter().any(|u| u.contains("mailto")));
        assert_eq!(urls.iter().filter(|u| u.ends_with("report.pdf")).count(), 1);
    }

    #[test]
    fn same_host_filter() {
        let urls = extract_urls(HTML, "https://site.test/dir/index.html");
        let kept = filter_urls(
            urls,
            "https://site.test/dir/index.html",
            &GrabOptions {
                same_host: true,
                extensions: vec![],
            },
        );
        assert!(kept.iter().all(|u| u.contains("site.test")));
        assert!(!kept.iter().any(|u| u.contains("other.com")));
    }

    #[test]
    fn extension_filter() {
        let urls = extract_urls(HTML, "https://site.test/dir/index.html");
        let kept = find_downloads(
            HTML,
            "https://site.test/dir/index.html",
            &GrabOptions {
                same_host: false,
                extensions: vec!["mp4".into(), ".mp3".into()],
            },
        );
        let _ = urls;
        assert_eq!(kept.len(), 2, "only mp4 + mp3");
        assert!(kept.iter().any(|u| u.ends_with("video.mp4")));
        assert!(kept.iter().any(|u| u.ends_with("song.mp3")));
    }

    #[test]
    fn unquoted_and_single_quote_values() {
        let html = r#"<a href=plain.zip>a</a><a href='q.tar.gz'>b</a>"#;
        let urls = extract_urls(html, "https://h.test/");
        assert!(urls.contains(&"https://h.test/plain.zip".to_string()));
        assert!(urls.contains(&"https://h.test/q.tar.gz".to_string()));
    }
}
