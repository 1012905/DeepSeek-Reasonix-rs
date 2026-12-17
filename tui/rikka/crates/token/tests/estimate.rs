use tui_token::estimate;

#[test]
fn empty_input_is_zero() {
    assert_eq!(estimate(""), 0);
}

#[test]
fn non_empty_input_is_at_least_one() {
    assert_eq!(estimate(" "), 1);
    assert_eq!(estimate("\t"), 1);
    assert_eq!(estimate("_"), 1);
}

#[test]
fn ascii_words_are_one_token_each() {
    assert_eq!(estimate("hello"), 1);
    assert_eq!(estimate("hello world"), 2);
    assert_eq!(estimate("The quick brown fox jumps over the lazy dog."), 10);
}

#[test]
fn long_words_and_identifiers_split() {
    assert_eq!(estimate("internationalization"), 4);
    assert_eq!(estimate("getUserProfileById"), 5);
}

#[test]
fn digits_use_three_digit_buckets() {
    assert_eq!(estimate("123"), 1);
    assert_eq!(estimate("1234567890"), 4);
    assert_eq!(estimate("12345678901234567890"), 7);
}

#[test]
fn whitespace_counts_newlines_and_indent() {
    assert_eq!(estimate("\n\n"), 1);
    assert_eq!(estimate("a\n\nb"), 3);
    assert_eq!(estimate("    x"), 2);
    assert_eq!(estimate("a    b"), 3);
    assert_eq!(estimate("a b"), 2);
    assert_eq!(estimate("a  b"), 3);
    assert_eq!(estimate("\u{3000}x"), 2);
    assert_eq!(estimate("\u{00A0}\u{00A0}\u{00A0}\u{00A0}x"), 2);
    assert_eq!(estimate("你好\u{3000}世界"), estimate("你好 世界"));
}

#[test]
fn punctuation_merges_common_sequences() {
    assert_eq!(estimate("=>"), 1);
    assert_eq!(estimate("..."), 1);
    assert_eq!(estimate("()"), 1);
    assert_eq!(estimate("!!!"), 2);
}

#[test]
fn cjk_scripts_have_script_specific_density() {
    assert_eq!(estimate("这是一个测试"), 5);
    assert_eq!(estimate("你好，世界"), 4);
    assert_eq!(estimate("こんにちは"), 5);
    assert_eq!(estimate("안녕하세요"), 4);
}

#[test]
fn mixed_text_adds_segments() {
    assert_eq!(estimate("你好，world!"), 5);
}

#[test]
fn emoji_clusters_are_not_single_tokens() {
    assert_eq!(estimate("😀"), 2);
    assert_eq!(estimate("👍🏽"), 3);
    assert_eq!(estimate("🇨🇳"), 2);
    assert_eq!(estimate("👨‍👩‍👧‍👦"), 8);
    assert_eq!(estimate("✓"), 1);
    assert_eq!(estimate("→"), 1);
    assert_eq!(estimate("❤\u{FE0F}"), 1);
    assert_eq!(estimate("1\u{FE0F}\u{20E3}"), 3);
}

#[test]
fn other_scripts_use_per_character_costs() {
    assert_eq!(estimate("Привет"), 2);
    assert_eq!(estimate("مرحبا"), 3);
    assert_eq!(estimate("สวัสดี"), 4);
}

#[test]
fn control_characters_cost_one_token_each() {
    assert_eq!(estimate("\u{0}"), 1);
    assert_eq!(estimate("a\u{0}b"), 3);
}

#[test]
fn long_repeats_are_compressed() {
    assert_eq!(estimate(&"a".repeat(1000)), 125);
    assert_eq!(estimate(&"!".repeat(1000)), 125);
}

#[test]
fn unicode_sweep_does_not_panic() {
    let mut text = String::new();
    for code in (0x20..0x2FFF).step_by(7) {
        if let Some(ch) = char::from_u32(code) {
            text.push(ch);
        }
    }
    let _ = estimate(&text);
}
