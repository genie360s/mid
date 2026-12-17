//! Media grabber: parse HLS (`.m3u8`) and DASH (`.mpd`) manifests into a flat list of segment
//! URLs, then download and concatenate the segments into one file (IDM's video grabber).
//!
//! HLS parsing is line-based and handles master → media playlist selection, relative URIs, and
//! `#EXT-X-KEY` encryption detection (AES-128 decryption is **not** supported and is reported).
//! DASH support is minimal: explicit `SegmentList`/`SegmentURL` + `BaseURL` (SegmentTemplate is
//! not expanded — reported as unsupported). TS segments concatenate directly; fMP4/CMAF may
//! need remuxing (not done here).

use crate::download::{Progress, ProgressCallback};
use crate::error::{Error, Result};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

/// A variant stream in an HLS master playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub url: String,
    pub bandwidth: Option<u64>,
    pub resolution: Option<String>,
}

/// A parsed manifest: either a media playlist (`segments`) or a master (`variants`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaPlaylist {
    pub segments: Vec<String>,
    pub variants: Vec<Variant>,
    /// True if the stream is encrypted (`#EXT-X-KEY` with a method other than NONE).
    pub encrypted: bool,
    /// True if segments are byte ranges of a shared file (`#EXT-X-BYTERANGE`), which this
    /// grabber does not assemble.
    pub byte_ranges: bool,
}

/// Manifests are small text files; refuse to buffer more than this from a server.
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;

/// Read a response body as text, failing instead of buffering more than `max` bytes.
pub(crate) async fn text_capped(mut resp: reqwest::Response, max: usize) -> Result<String> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if body.len() + chunk.len() > max {
            return Err(Error::other(format!("response larger than {max} bytes")));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Resolve `rel` (possibly relative) against `base`.
pub fn resolve_url(base: &str, rel: &str) -> Result<String> {
    let b = url::Url::parse(base)?;
    Ok(b.join(rel)?.to_string())
}

/// Parse an HLS playlist (master or media) into segments/variants.
pub fn parse_hls(text: &str, base_url: &str) -> Result<MediaPlaylist> {
    let mut pl = MediaPlaylist::default();
    let mut pending_variant: Option<(Option<u64>, Option<String>)> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending_variant = Some((attr_u64(rest, "BANDWIDTH"), attr_str(rest, "RESOLUTION")));
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            if !rest.contains("METHOD=NONE") {
                pl.encrypted = true;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            // The initialization segment (fMP4 header) comes before the media segments.
            if let Some(uri) = attr_str(rest, "URI") {
                pl.segments.push(resolve_url(base_url, &uri)?);
            }
            continue;
        }
        if line.starts_with("#EXT-X-BYTERANGE") {
            pl.byte_ranges = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let abs = resolve_url(base_url, line)?;
        if let Some((bandwidth, resolution)) = pending_variant.take() {
            pl.variants.push(Variant {
                url: abs,
                bandwidth,
                resolution,
            });
        } else {
            pl.segments.push(abs);
        }
    }
    Ok(pl)
}

/// Parse a DASH MPD — minimal: `<BaseURL>`, `<Initialization sourceURL>`, `<SegmentURL media>`
/// of **one** `<Representation>`: the highest-bandwidth one.
// ponytail: tracks are not muxed, so a manifest with separate audio yields its video track
// only; combining them needs a real muxer (ffmpeg), which mid does not bundle.
pub fn parse_dash(text: &str, base_url: &str) -> Result<MediaPlaylist> {
    let base = match between(text, "<BaseURL>", "</BaseURL>") {
        Some(b) => resolve_url(base_url, b.trim())?,
        None => base_url.to_string(),
    };
    // Each chunk after the first starts just past a "<Representation" tag; keep the one with
    // the highest bandwidth (the first listed on a tie).
    let bandwidth = |rep: &str| attr_u64(rep.split('>').next().unwrap_or(""), "bandwidth");
    let best = text
        .split("<Representation")
        .skip(1)
        .fold(None, |best: Option<&str>, rep| match best {
            Some(b) if bandwidth(b).unwrap_or(0) >= bandwidth(rep).unwrap_or(0) => Some(b),
            _ => Some(rep),
        })
        .map(|rep| rep.split("</Representation>").next().unwrap_or(rep))
        .unwrap_or(text);
    let mut segments = Vec::new();
    if let Some(init) = first_attr(best, "sourceURL") {
        segments.push(resolve_url(&base, &init)?);
    }
    for media in all_attr(best, "media") {
        segments.push(resolve_url(&base, &media)?);
    }
    Ok(MediaPlaylist {
        segments,
        ..Default::default()
    })
}

/// Fetch a manifest, resolve to a media playlist, then download + concatenate its segments
/// into `dest`.
pub async fn grab(
    client: &reqwest::Client,
    manifest_url: &str,
    dest: &Path,
    progress: Option<ProgressCallback>,
) -> Result<PathBuf> {
    let fetch = |url: String| async move {
        let resp = client.get(&url).send().await?.error_for_status()?;
        text_capped(resp, MAX_MANIFEST_BYTES).await
    };
    let text = fetch(manifest_url.to_string()).await?;

    let is_dash = manifest_url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .ends_with(".mpd")
        || text.trim_start().starts_with("<?xml")
        || text.contains("<MPD");

    let mut pl = if is_dash {
        parse_dash(&text, manifest_url)?
    } else {
        parse_hls(&text, manifest_url)?
    };

    // HLS master playlist → pick the highest-bandwidth variant and fetch its media playlist.
    if pl.segments.is_empty() && !pl.variants.is_empty() {
        let best = pl
            .variants
            .iter()
            .max_by_key(|v| v.bandwidth.unwrap_or(0))
            .expect("variants non-empty")
            .url
            .clone();
        pl = parse_hls(&fetch(best.clone()).await?, &best)?;
    }

    if pl.encrypted {
        return Err(Error::other(
            "encrypted HLS stream (EXT-X-KEY) is not supported",
        ));
    }
    if pl.byte_ranges {
        return Err(Error::other(
            "byte-range HLS playlists (EXT-X-BYTERANGE) are not supported",
        ));
    }
    if pl.segments.is_empty() {
        return Err(Error::other(
            "no media segments found (DASH SegmentTemplate is not supported)",
        ));
    }

    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut file = tokio::fs::File::create(dest).await?;
    let total_segs = pl.segments.len();
    let mut downloaded = 0u64;
    for (i, seg) in pl.segments.iter().enumerate() {
        // Stream each segment to disk; a segment is never held in memory whole.
        let mut resp = client.get(seg).send().await?.error_for_status()?;
        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk).await?;
            downloaded += chunk.len() as u64;
        }
        tracing::debug!(segment = i + 1, of = total_segs, "grabbed segment");
        if let Some(cb) = &progress {
            cb(Progress {
                downloaded,
                total: None,
                connections: 1,
            });
        }
    }
    file.flush().await?;
    tracing::info!(segments = total_segs, bytes = downloaded, dest = %dest.display(), "media assembled");
    Ok(dest.to_path_buf())
}

// --- tiny attribute/XML helpers (good enough for the subset above) --------------------------

/// Value of `KEY=value` (unquoted, up to the next comma) in an attribute list.
fn attr_u64(attrs: &str, key: &str) -> Option<u64> {
    attr_str(attrs, key)?.parse().ok()
}

fn attr_str(attrs: &str, key: &str) -> Option<String> {
    let pat = format!("{key}=");
    let start = attrs.find(&pat)? + pat.len();
    let rest = &attrs[start..];
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest.find(['"', ',']).unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// First `attr="value"` anywhere in `xml`.
fn first_attr(xml: &str, attr: &str) -> Option<String> {
    all_attr(xml, attr).into_iter().next()
}

/// Every `attr="value"` in `xml`, in order.
fn all_attr(xml: &str, attr: &str) -> Vec<String> {
    let pat = format!("{attr}=\"");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&pat) {
        let after = &rest[i + pat.len()..];
        if let Some(end) = after.find('"') {
            out.push(after[..end].to_string());
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out
}

/// Text between `open` and `close`, if both present.
fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let i = s.find(open)? + open.len();
    let j = s[i..].find(close)? + i;
    Some(&s[i..j])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_media_playlist_relative_segments() {
        let m = "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\nseg0.ts\n#EXTINF:10,\nseg1.ts\n";
        let pl = parse_hls(m, "https://host/path/index.m3u8").unwrap();
        assert_eq!(
            pl.segments,
            vec![
                "https://host/path/seg0.ts".to_string(),
                "https://host/path/seg1.ts".to_string()
            ]
        );
        assert!(pl.variants.is_empty());
        assert!(!pl.encrypted);
    }

    #[test]
    fn hls_master_playlist_variants() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720\nhigh.m3u8\n";
        let pl = parse_hls(m, "https://host/master.m3u8").unwrap();
        assert_eq!(pl.variants.len(), 2);
        assert_eq!(pl.variants[1].bandwidth, Some(2_500_000));
        assert_eq!(pl.variants[0].resolution.as_deref(), Some("640x360"));
        assert!(pl.segments.is_empty());
    }

    #[test]
    fn hls_detects_encryption() {
        let m = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\n#EXTINF:10,\nseg0.ts\n";
        assert!(parse_hls(m, "https://h/i.m3u8").unwrap().encrypted);
        let clear = "#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:10,\nseg0.ts\n";
        assert!(!parse_hls(clear, "https://h/i.m3u8").unwrap().encrypted);
    }

    #[test]
    fn dash_segmentlist() {
        let mpd = r#"<?xml version="1.0"?><MPD><Period><AdaptationSet><Representation>
            <BaseURL>video/</BaseURL>
            <SegmentList>
              <Initialization sourceURL="init.mp4"/>
              <SegmentURL media="seg-1.m4s"/>
              <SegmentURL media="seg-2.m4s"/>
            </SegmentList></Representation></AdaptationSet></Period></MPD>"#;
        let pl = parse_dash(mpd, "https://host/dash/manifest.mpd").unwrap();
        assert_eq!(
            pl.segments,
            vec![
                "https://host/dash/video/init.mp4".to_string(),
                "https://host/dash/video/seg-1.m4s".to_string(),
                "https://host/dash/video/seg-2.m4s".to_string(),
            ]
        );
    }

    #[test]
    fn resolve_absolute_and_relative() {
        assert_eq!(
            resolve_url("https://h/a/b.m3u8", "c.ts").unwrap(),
            "https://h/a/c.ts"
        );
        assert_eq!(
            resolve_url("https://h/a/b.m3u8", "https://cdn/x.ts").unwrap(),
            "https://cdn/x.ts"
        );
    }
}
