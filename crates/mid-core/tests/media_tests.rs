//! Integration test for the media grabber: assemble a multi-segment HLS stream from a local
//! server and verify the output is the byte-exact concatenation of the segments.

mod common;

use common::{start, Route};
use mid_core::download::Downloader;
use std::sync::Arc;

fn text_route(body: String, ct: &str) -> Route {
    Route {
        body: Arc::new(body.into_bytes()),
        content_type: ct.into(),
        content_disposition: None,
        etag: None,
        supports_range: false,
        throttle: None,
    }
}

fn bin_route(body: Vec<u8>) -> Route {
    Route {
        body: Arc::new(body),
        content_type: "video/mp2t".into(),
        content_disposition: None,
        etag: None,
        supports_range: true,
        throttle: None,
    }
}

#[tokio::test]
async fn grab_hls_concatenates_segments() {
    // Three distinct TS segment bodies.
    let seg0: Vec<u8> = (0..1000u32).map(|i| (i % 255) as u8).collect();
    let seg1: Vec<u8> = (0..1500u32).map(|i| ((i + 7) % 255) as u8).collect();
    let seg2: Vec<u8> = (0..800u32).map(|i| ((i + 50) % 255) as u8).collect();
    let (s0, s1, s2) = (seg0.clone(), seg1.clone(), seg2.clone());

    let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\nseg0.ts\n#EXTINF:10,\nseg1.ts\n#EXTINF:8,\nseg2.ts\n#EXT-X-ENDLIST\n".to_string();

    let srv = start(move |p| match p {
        "/stream/index.m3u8" => Some(text_route(
            playlist.clone(),
            "application/vnd.apple.mpegurl",
        )),
        "/stream/seg0.ts" => Some(bin_route(s0.clone())),
        "/stream/seg1.ts" => Some(bin_route(s1.clone())),
        "/stream/seg2.ts" => Some(bin_route(s2.clone())),
        _ => None,
    });

    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("video.ts");
    let dl = Downloader::new().unwrap();
    let out = dl
        .grab_media(
            &format!("{}/stream/index.m3u8", srv.base_url()),
            &dest,
            &Default::default(),
            None,
        )
        .await
        .unwrap();

    let got = std::fs::read(out).unwrap();
    let mut expected = seg0;
    expected.extend(seg1);
    expected.extend(seg2);
    assert_eq!(
        got, expected,
        "assembled stream must be the concatenation of segments"
    );
}

#[tokio::test]
async fn grab_hls_master_picks_highest_bandwidth() {
    let seg: Vec<u8> = (0..500u32).map(|i| (i % 255) as u8).collect();
    let segc = seg.clone();
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360\nlow.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080\nhigh.m3u8\n".to_string();
    let low = "#EXTM3U\n#EXTINF:5,\nlowseg.ts\n#EXT-X-ENDLIST\n".to_string();
    let high = "#EXTM3U\n#EXTINF:5,\nhighseg.ts\n#EXT-X-ENDLIST\n".to_string();

    let srv = start(move |p| match p {
        "/m.m3u8" => Some(text_route(master.clone(), "application/vnd.apple.mpegurl")),
        "/low.m3u8" => Some(text_route(low.clone(), "application/vnd.apple.mpegurl")),
        "/high.m3u8" => Some(text_route(high.clone(), "application/vnd.apple.mpegurl")),
        "/highseg.ts" => Some(bin_route(segc.clone())),
        "/lowseg.ts" => Some(bin_route(vec![0xFF; 10])), // wrong one; must NOT be chosen
        _ => None,
    });

    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("v.ts");
    let dl = Downloader::new().unwrap();
    let out = dl
        .grab_media(
            &format!("{}/m.m3u8", srv.base_url()),
            &dest,
            &Default::default(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(out).unwrap(),
        seg,
        "must grab the highest-bandwidth variant"
    );
}

#[tokio::test]
async fn grab_encrypted_hls_is_reported() {
    let playlist =
        "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\n#EXTINF:10,\nseg0.ts\n#EXT-X-ENDLIST\n"
            .to_string();
    let srv = start(move |p| {
        (p == "/e.m3u8").then(|| text_route(playlist.clone(), "application/vnd.apple.mpegurl"))
    });
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new().unwrap();
    let err = dl
        .grab_media(
            &format!("{}/e.m3u8", srv.base_url()),
            &dir.path().join("x.ts"),
            &Default::default(),
            None,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("encrypted"), "got {err:?}");
}
