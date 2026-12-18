//! The uniqueness gate's refusal identities (`parse_unique`): every arm of
//! `UniqueJsonError` is pinned to the documents that raise it, so the gate a
//! tool argument is admitted through cannot answer a different arm than the
//! one its throw site chose.

use reasonix_tools::{UniqueJsonError, parse_unique};

/// `depth` nested arrays holding one number.
fn arrays(depth: usize) -> String {
    let mut raw = "[".repeat(depth);
    raw.push('1');
    raw.push_str(&"]".repeat(depth));
    raw
}

/// `depth` nested objects, each carrying the next under key `a`.
fn objects(depth: usize) -> String {
    let mut raw = String::new();
    for _ in 0..depth {
        raw.push_str("{\"a\":");
    }
    raw.push('1');
    for _ in 0..depth {
        raw.push('}');
    }
    raw
}

fn gate(raw: &str) -> UniqueJsonError {
    parse_unique(raw).expect_err("the document must fail the gate")
}

#[test]
fn a_repeated_key_refuses_as_duplicate_key_wherever_it_sits() {
    for raw in [
        r#"{"path":"a","path":"b"}"#,
        r#"{"a":1,"arguments":{"path":"a"},"arguments":{"path":"b"}}"#,
        r#"{"outer":{"path":"a","path":"b"}}"#,
        r#"[{"x":1},{"y":2,"y":3}]"#,
        // Two spellings of one key: the duplicate is the decoded string, so a
        // last-wins map would erase the first value without a trace.
        r#"{"path":"a","p\u0061th":"b"}"#,
        r#"{"A":1,"\u0041":2}"#,
    ] {
        assert_eq!(gate(raw), UniqueJsonError::DuplicateKey, "{raw}");
    }
}

#[test]
fn nesting_past_the_limit_refuses_as_depth_in_both_containers() {
    let deep_arrays = arrays(66);
    let deep_objects = objects(66);
    assert_eq!(gate(&deep_arrays), UniqueJsonError::Depth, "{deep_arrays}");
    assert_eq!(
        gate(&deep_objects),
        UniqueJsonError::Depth,
        "{deep_objects}"
    );
    assert_eq!(
        gate(&format!("{{\"a\":{deep_arrays}}}")),
        UniqueJsonError::Depth,
        "an over-deep array below a valid object"
    );
}

#[test]
fn the_deepest_accepted_nesting_is_still_parsed() {
    // The boundary of the arm above: one level shallower must land on the
    // success side, or the limit is a prose accident rather than a constant.
    let arrays = parse_unique(&arrays(65)).expect("65 arrays is inside the limit");
    assert!(arrays.is_array(), "{arrays}");
    let objects = parse_unique(&objects(65)).expect("65 objects is inside the limit");
    assert!(objects.is_object(), "{objects}");
}

#[test]
fn a_document_that_did_not_parse_refuses_as_malformed() {
    for raw in [
        "",
        "{",
        "{\"a\"",
        "{\"a\":}",
        "[1,]",
        "[1 2]",
        "nul",
        "{\"a\":tru}",
        "\"unterminated",
        "+1",
    ] {
        assert_eq!(gate(raw), UniqueJsonError::Malformed, "{raw:?}");
    }
}

#[test]
fn bytes_after_the_first_value_refuse_as_trailing() {
    for raw in [
        "{} {}",
        "[1] [2]",
        "{\"a\":1}trailing",
        "1 2",
        "nullx",
        "{}]",
    ] {
        assert_eq!(gate(raw), UniqueJsonError::Trailing, "{raw:?}");
    }
}

#[test]
fn the_first_arm_to_refuse_answers_a_document_that_trips_two() {
    let deep = arrays(66);
    // Each arm is raised where the reader meets it, so the ordering of the two
    // defects decides the answer, and it decides it the same way every build.
    assert_eq!(
        gate(&format!("{{\"a\":1,\"a\":{deep}}}")),
        UniqueJsonError::DuplicateKey,
        "the key read first refuses first"
    );
    assert_eq!(
        gate(&format!("{{\"a\":{deep},\"a\":1}}")),
        UniqueJsonError::Depth,
        "the value read first refuses first"
    );
}

#[test]
fn a_document_inside_the_gate_keeps_its_shape() {
    let shallow_arrays = arrays(3);
    let shallow_objects = objects(3);
    for raw in [
        r#"{"arguments":{"path":"a"}}"#,
        r#"{"a":[1,{"b":[true,null,"s"]}]}"#,
        r#"{"p\u0061th":"a"}"#,
        r#""{\"path\":\"a\"}""#,
        shallow_arrays.as_str(),
        shallow_objects.as_str(),
    ] {
        assert!(parse_unique(raw).is_ok(), "valid document refused: {raw}");
    }
}

#[test]
fn each_refusal_sentences_its_own_arm() {
    // The sentences the model reads, pinned apart from the identity: rewording
    // one is a display change here and moves no classification above.
    assert_eq!(
        UniqueJsonError::DuplicateKey.to_string(),
        "duplicate object key"
    );
    assert_eq!(UniqueJsonError::Depth.to_string(), "JSON nesting limit");
    assert_eq!(UniqueJsonError::Malformed.to_string(), "invalid JSON");
    assert_eq!(UniqueJsonError::Trailing.to_string(), "trailing JSON");
}
