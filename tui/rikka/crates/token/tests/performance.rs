use std::time::{Duration, Instant};

use tui_token::{Content, estimate, estimate_as};

const UNIT: &str = "The quick brown fox jumps over the lazy dog while the estimator scans plain prose for a budget report.\n";
const MIXED_UNIT: &str =
    "这是一个用于测试混排文本的句子，包含中文、English words 和数字 1234567890，以及标点符号。\n";

fn one_mib_of(unit: &str) -> String {
    let mut text = String::with_capacity(1024 * 1024 + unit.len());
    while text.len() < 1024 * 1024 {
        text.push_str(unit);
    }
    let mut end = 1024 * 1024;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

fn budget() -> Duration {
    if cfg!(debug_assertions) {
        Duration::from_secs(5)
    } else {
        Duration::from_millis(100)
    }
}

#[test]
fn one_mib_of_prose_finishes_within_a_loose_budget() {
    let text = one_mib_of(UNIT);
    let started = Instant::now();
    let tokens = estimate(&text);
    let elapsed = started.elapsed();

    let started_prose = Instant::now();
    let prose_tokens = estimate_as(&text, Content::Prose);
    let prose_elapsed = started_prose.elapsed();

    assert!(tokens > 0);
    assert_eq!(tokens, prose_tokens);
    println!("1 MiB prose: {tokens} tokens in {elapsed:?}; explicit prose {prose_elapsed:?}");
    assert!(
        elapsed < budget(),
        "estimated 1 MiB in {elapsed:?}, budget {:?}",
        budget()
    );
}

#[test]
fn one_mib_of_mixed_text_finishes_within_a_loose_budget() {
    let text = one_mib_of(MIXED_UNIT);
    let started = Instant::now();
    let tokens = estimate(&text);
    let elapsed = started.elapsed();

    assert!(tokens > 0);
    println!("1 MiB mixed: {tokens} tokens in {elapsed:?}");
    assert!(
        elapsed < budget(),
        "estimated 1 MiB in {elapsed:?}, budget {:?}",
        budget()
    );
}
