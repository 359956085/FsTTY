use super::*;
#[test]
fn bilingual_fallback_legacy_and_section_boundaries() {
    let input="## [Unreleased]\nignore\n## [1.1.0] - 2026-08-02\r\n<!-- release-notes:zh-CN:start -->\r\n### 简体中文\r\n中文\r\n<!-- release-notes:zh-CN:end -->\n<!-- release-notes:en-US:start -->### English\nEnglish latest<!-- release-notes:en-US:end -->\n## [Unreleased]\nnot included\n## [1.0.0] - 2026-07-30\n<!-- release-notes:en-US:start -->English fallback<!-- release-notes:en-US:end -->";
    let zh = history(input, &Language::ZhCn);
    assert_eq!(zh.len(), 2);
    assert_eq!(zh[0].notes, "中文");
    assert_eq!(zh[1].notes, "English fallback");
    let en = history(input, &Language::EnUs);
    assert_eq!(en[0].notes, "English latest");
    assert!(!en[0].notes.contains("included"));
    assert_eq!(
        localized(" Legacy notes ", &Language::EnUs).unwrap(),
        "Legacy notes"
    );
}
#[test]
fn versions_sort_without_numeric_overflow_and_reject_unsupported_headings() {
    let versions = [
        "2.1.0-beta.2",
        "2.1.0-beta.10",
        "2.1.0",
        "2.0.0",
        "999999999999999999999999999999999.0.0",
        "02.0.0",
        "2.1.0-beta.0",
        "2.1.0-alpha.1",
    ];
    let input = versions
        .iter()
        .map(|v| format!("## [{v}] - 2026-11-15\nNotes\n"))
        .collect::<String>();
    let got = history(&input, &Language::EnUs);
    assert_eq!(
        got.iter().map(|r| r.version.as_str()).collect::<Vec<_>>(),
        [
            versions[4],
            "2.1.0",
            "2.1.0-beta.10",
            "2.1.0-beta.2",
            "2.0.0"
        ]
    );
}
#[test]
fn malformed_language_markers_do_not_show_other_sections() {
    assert!(localized("<!-- release-notes:en-US:start -->no end", &Language::ZhCn).is_none());
    assert_eq!(localized("<!-- release-notes:en-US:start -->### ENGLISH\nFallback<!-- release-notes:en-US:end -->",&Language::ZhCn).unwrap(),"Fallback");
}
#[test]
fn markdown_links_images_and_html_are_inert_but_code_is_preserved() {
    let source="**Module**: [label](https://example.com/a(b)) ![image](https://image.test) <script>alert(1)</script><b>visible</b> <!-- hidden --> \x60<tag> [code](x)\x60";
    let safe = display_markdown(source);
    assert!(safe.contains("**Module**: label"));
    assert!(!safe.contains("example.com"));
    assert!(!safe.contains("image.test"));
    assert!(!safe.contains("alert(1)"));
    assert!(!safe.contains("<b>"));
    assert!(!safe.contains("hidden"));
    assert!(safe.contains("visible"));
    assert!(safe.contains("`<tag> [code](x)`"));
}
#[test]
fn heading_blocks_preserve_lists_and_code_headings() {
    let notes="#### Features\n\n- **Terminal**: code \x60x\x60\n\n\x60\x60\x60\n# code heading\n\x60\x60\x60\n\n#### Fixes\nText";
    let blocks = blocks(notes);
    assert_eq!(blocks.iter().filter(|b| b.heading).count(), 2);
    assert!(blocks[1].text.contains("# code heading"));
    assert_eq!(blocks[2].text, "Fixes");
}
#[test]
fn real_bundled_history_is_complete_and_bilingual() {
    let notes = include_str!("../../../../CHANGELOG.md");
    let zh = history(notes, &Language::ZhCn);
    let en = history(notes, &Language::EnUs);
    assert_eq!(zh.len(), en.len());
    assert!(zh.len() > 10);
    assert_eq!(zh[0].version, "2.1.0");
    assert_eq!(zh[0].date, "2026-11-15");
    assert!(zh[0].notes.contains("功能与优化"));
    assert!(en[0].notes.contains("Features & Improvements"));
    assert!(zh.iter().all(|r| !r.notes.contains("release-notes:")));
}
