//! Regression tests for manifest/HTML parsing defects found in review.

#[test]
fn m2_dash_two_representations_are_concatenated() {
    let mpd = r#"<MPD><Period>
      <AdaptationSet mimeType="video/mp4"><Representation id="1080p"><SegmentList>
        <Initialization sourceURL="v1080/init.mp4"/><SegmentURL media="v1080/1.m4s"/></SegmentList></Representation>
        <Representation id="360p"><SegmentList>
        <Initialization sourceURL="v360/init.mp4"/><SegmentURL media="v360/1.m4s"/></SegmentList></Representation></AdaptationSet>
      <AdaptationSet mimeType="audio/mp4"><Representation id="aac"><SegmentList>
        <Initialization sourceURL="a/init.mp4"/><SegmentURL media="a/1.m4s"/></SegmentList></Representation></AdaptationSet>
    </Period></MPD>"#;
    let pl = mid_core::media::parse_dash(mpd, "https://h/m.mpd").unwrap();
    println!("{:#?}", pl.segments);
    assert_eq!(
        pl.segments,
        vec!["https://h/v1080/init.mp4", "https://h/v1080/1.m4s"],
        "one representation only"
    );
}

#[test]
fn m3_hls_byterange_and_map() {
    let m = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4,\n#EXT-X-BYTERANGE:1000@0\nmain.mp4\n#EXTINF:4,\n#EXT-X-BYTERANGE:1000@1000\nmain.mp4\n#EXT-X-ENDLIST\n";
    let pl = mid_core::media::parse_hls(m, "https://h/v/i.m3u8").unwrap();
    println!("{:#?}", pl.segments);
    assert_ne!(
        pl.segments,
        vec!["https://h/v/main.mp4", "https://h/v/main.mp4"],
        "whole file fetched twice, init segment dropped"
    );
}

#[test]
fn m4_spider_decodes_html_entities() {
    let urls = mid_core::spider::extract_urls(
        r#"<a href="/get.php?id=7&amp;sig=abc">x</a>"#,
        "https://h/",
    );
    println!("{urls:?}");
    assert_eq!(urls, vec!["https://h/get.php?id=7&sig=abc"]);
}
