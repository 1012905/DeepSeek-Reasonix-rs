use tui_token::{Content, classify, estimate, estimate_as};

const CONTENTS: [Content; 6] = [
    Content::Prose,
    Content::Code,
    Content::Json,
    Content::Log,
    Content::Markdown,
    Content::Diff,
];

#[test]
fn ansi_and_control_bytes_are_counted_as_raw_text() {
    let plain = estimate("red");
    let ansi = estimate("\u{1b}[31mred\u{1b}[0m");
    assert!(ansi > plain, "{ansi} <= {plain}");
    assert_eq!(ansi, estimate_as("\u{1b}[31mred\u{1b}[0m", Content::Prose));

    assert_eq!(estimate("\u{0}"), 1);
    assert_eq!(estimate("a\u{0}b"), 3);
    assert_eq!(estimate("\u{7}\u{8}\u{1b}"), 3);
}

#[test]
fn long_repeats_stay_bounded() {
    assert_eq!(estimate(&"a".repeat(1000)), 125);
    assert_eq!(estimate(&"!".repeat(1000)), 125);
    assert_eq!(estimate(&"\u{1b}".repeat(1000)), 125);

    for content in CONTENTS {
        let tokens = estimate_as(&"a".repeat(100_000), content);
        assert!(tokens > 0 && tokens < 100_000, "{content:?}: {tokens}");
    }
}

#[test]
fn common_unicode_scripts_are_covered() {
    for text in [
        "Привет",
        "Γειά",
        "مرحبا",
        "שלום",
        "नमस्ते",
        "বাংলা",
        "தமிழ்",
        "ಸ್ವಾಗತ",
        "สวัสดี",
        "ສະບາຍດີ",
        "မင်္ဂလာပါ",
        "სალამი",
        "Բարեւ",
        "አማርኛ",
        "中文",
        "こんにちは",
        "안녕하세요",
    ] {
        let tokens = estimate(text);
        assert!(tokens > 0, "{text}");
        assert_eq!(tokens, estimate_as(text, Content::Prose), "{text}");
    }
}

#[test]
fn arbitrary_unicode_never_panics() {
    let mut text = String::new();
    for code in (0..=0x10FFFF).step_by(97) {
        if let Some(ch) = char::from_u32(code) {
            text.push(ch);
        }
    }
    text.push_str("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}");
    text.push_str("\u{1F3F3}\u{FE0F}\u{200D}\u{1F308}");
    text.push_str("\u{1F1E8}\u{1F1F3}");

    let _ = classify(&text);
    for content in CONTENTS {
        assert!(estimate_as(&text, content) > 0, "{content:?}");
    }
}
