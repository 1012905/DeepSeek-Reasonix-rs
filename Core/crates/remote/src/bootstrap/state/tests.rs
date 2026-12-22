//! The oracles here are the Go names: the state files a Rust-launched serve writes
//! must be the ones a Go-launched one reads, and the reverse, because a host
//! upgraded across the port keeps the records it already has.

use super::*;

// Go: store/remote.go:34 — the hash is of the exact original, so two paths that
// reduce to one stem still get one file set each.
#[test]
fn slug_hashes_the_exact_path_behind_a_readable_stem() {
    let cases = [
        (
            "/home/dev/projects/app",
            "home-dev-projects-app-f2fe183ec245509c",
        ),
        ("/app", "app-37743c9cb4970535"),
        ("/home/u/project", "home-u-project-478c5b223eec0ba7"),
        ("C:/Users/dev/app", "C--Users-dev-app-52511812f5dec1ef"),
        ("/", "root-cbf29ce484222325"),
    ];
    for (path, want) in cases {
        assert_eq!(workspace_slug(path), want, "slug of {path}");
    }
}

// The case the Go comment names: separator replacement is lossy and only the hash
// keeps the two apart.
#[test]
fn two_paths_with_one_stem_get_two_slugs() {
    assert_ne!(workspace_slug("/srv/a-b"), workspace_slug("/srv/a/b"));
    assert_eq!(
        workspace_slug("/srv/a/b/"),
        workspace_slug("/srv/a/b"),
        "a trailing separator is not a different workspace"
    );
}

#[test]
fn a_long_stem_is_cut_at_a_rune_boundary_and_hashed() {
    // The budget is bytes, the paths are UTF-8: 163 lands inside the 3-byte rune,
    // and cutting there would put half a character in a filename.
    let path = format!("/{}/{}", "a".repeat(162), "b".repeat(50));
    let with_rune = format!("/{}日/{}", "a".repeat(162), "b".repeat(50));
    let slug = workspace_slug(&with_rune);
    let mut parts = slug.rsplit('-');
    let outer = parts.next().expect("the path's own hash");
    let inner = parts.next().expect("the stem's hash");
    let stem = parts.next().expect("a readable prefix");
    assert_eq!(outer.len(), 16, "the FNV-1a suffix is 16 hex digits");
    assert!(outer.chars().all(|ch| ch.is_ascii_hexdigit()));
    assert_eq!(inner.len(), 16);
    // The stem is bounded first and the path hashed after it, so an over-long stem
    // carries both, and the cut backs off to the rune edge rather than through 日.
    assert_eq!(stem, "a".repeat(162), "the cut backs off to the rune edge");
    // A path of the same length that needs no backing off keeps its own hash, so
    // the two are never collapsed onto one record.
    assert_ne!(slug, workspace_slug(&path));
}

#[test]
fn fnv1a_matches_hash_fnv_over_the_empty_and_known_inputs() {
    assert_eq!(fnv1a(""), "cbf29ce484222325");
    assert_eq!(fnv1a("a"), "af63dc4c8601ec8c");
    assert_eq!(fnv1a("foobar"), "85944171f73967e8");
}

#[test]
fn bound_component_passes_a_short_input_through_byte_identical() {
    assert_eq!(bound_component("keep-me", 180), "keep-me");
    let long = "y".repeat(200);
    let bound = bound_component(&long, 180);
    assert_eq!(bound.len(), 180);
    assert!(bound.starts_with(&"y".repeat(163)));
}

#[test]
fn paths_for_names_every_file_under_the_remote_dir() {
    // Go: bootstrap/state_test.go TestPathsFor, and state.go:50 for the names.
    let paths = paths_for("/home/dev", "/home/dev/projects/app");
    assert_eq!(paths.dir, "/home/dev/.reasonix/remote");
    let slug = "home-dev-projects-app-f2fe183ec245509c";
    let want = [
        (&paths.state_json, format!("serve-{slug}.json")),
        (&paths.token_file, format!("serve-{slug}.token")),
        (&paths.broker_token_file, format!("serve-{slug}.broker")),
        (
            &paths.broker_endpoint,
            format!("serve-{slug}.broker-endpoint"),
        ),
        (&paths.log_file, format!("serve-{slug}.log")),
        (&paths.port_file, format!("serve-{slug}.port")),
        (&paths.pid_file, format!("serve-{slug}.pid")),
        (&paths.lock_dir, format!("serve-{slug}.lock")),
    ];
    for (got, name) in want {
        assert_eq!(got, &format!("{}/{}", paths.dir, name), "path {name}");
    }
    assert_eq!(
        paths.lock_owner,
        format!("{}/serve-{slug}.lock/owner", paths.dir)
    );
}

#[test]
fn a_home_with_a_trailing_separator_is_the_same_home() {
    assert_eq!(
        paths_for("/home/dev/", "/a").dir,
        paths_for("/home/dev", "/a").dir
    );
}

#[test]
fn the_uploaded_binary_carries_the_platform_suffix() {
    assert_eq!(
        uploaded_bin_path("/home/dev", "reasonix"),
        "/home/dev/.reasonix/remote/bin/reasonix"
    );
    assert_eq!(
        uploaded_bin_path("/C:/Users/dev", "reasonix.exe"),
        "/C:/Users/dev/.reasonix/remote/bin/reasonix.exe"
    );
}

// Go: bootstrap/state_test.go TestServeStateRoundTrip.
#[test]
fn the_record_round_trips() {
    let st = ServeState {
        pid: 1234,
        addr: "127.0.0.1:38121".to_string(),
        workspace: "/home/dev/app".to_string(),
        version: "1.9.0".to_string(),
        token_file: "/home/dev/.reasonix/remote/serve-x.token".to_string(),
        log_file: "/home/dev/.reasonix/remote/serve-x.log".to_string(),
        started_at: 1_700_000_000,
        ..Default::default()
    };
    let back = ServeState::unmarshal(st.marshal().as_bytes()).expect("decodes");
    assert_eq!(back, st);
}

// The bytes a Go kernel writes are what this must read, and the ones this writes
// are what a Go kernel reads: 2-space indent, Go's field order, `omitempty` on the
// four optional members.
#[test]
fn the_record_is_go_marshal_indent_and_field_order() {
    let st = ServeState {
        pid: 7,
        addr: "127.0.0.1:9".to_string(),
        workspace: "/w".to_string(),
        token_file: "/t".to_string(),
        broker: "127.0.0.1:1".to_string(),
        broker_file: true,
        started_at: 11,
        ..Default::default()
    };
    assert_eq!(
        st.marshal(),
        "{\n  \"pid\": 7,\n  \"addr\": \"127.0.0.1:9\",\n  \"workspace\": \"/w\",\n  \
         \"token_file\": \"/t\",\n  \"broker\": \"127.0.0.1:1\",\n  \"broker_file\": true,\n  \
         \"started_at\": 11\n}"
    );
}

#[test]
fn an_empty_optional_field_is_absent_rather_than_null() {
    let st = ServeState {
        pid: 1,
        addr: "127.0.0.1:2".to_string(),
        workspace: "/w".to_string(),
        token_file: "/t".to_string(),
        ..Default::default()
    };
    let body = st.marshal();
    for gone in ["version", "broker", "broker_file", "log_file", "started_at"] {
        assert!(
            !body.contains(&format!("\"{gone}\"")),
            "{gone} was written while empty:\n{body}"
        );
    }
}

// Go: bootstrap/state_test.go TestServeStateBackwardCompat.
#[test]
fn an_older_record_decodes_with_zero_for_what_it_never_had() {
    let old = r#"{"pid": 42, "addr": "127.0.0.1:9000", "workspace": "/app", "token_file": "/t"}"#;
    let st = ServeState::unmarshal(old.as_bytes()).expect("old record");
    assert_eq!(st.pid, 42);
    assert_eq!(st.addr, "127.0.0.1:9000");
    assert!(st.version.is_empty() && st.started_at == 0 && !st.broker_file);
}

#[test]
fn a_record_from_a_newer_line_still_decodes() {
    let newer = "{\"pid\": 5, \"addr\": \"127.0.0.1:9\", \"workspace\": \"/w\", \
                 \"token_file\": \"/t\", \"who_knows\": {\"nested\": [1, 2]}, \"started_at\": 9}";
    let st = ServeState::unmarshal(newer.as_bytes()).expect("unknown members are ignored");
    assert_eq!(st.pid, 5);
    assert_eq!(st.started_at, 9);
}

#[test]
fn a_broken_record_is_a_refusal_not_a_zero_state() {
    assert!(ServeState::unmarshal(b"{\"pid\": ").is_err());
    assert!(ServeState::unmarshal(b"").is_err());
    assert!(ServeState::unmarshal(b"{}extra").is_err());
}

#[test]
fn quoting_holds_the_characters_a_path_can_hold() {
    assert_eq!(quote_str("/plain"), r#""/plain""#);
    assert_eq!(quote_str("a\"b"), r#""a\"b""#);
    assert_eq!(quote_str("a\\b"), r#""a\\b""#);
    assert_eq!(quote_str("a\nb\tc\rd\u{1}"), r#""a\nb\tc\rd\u0001""#);
}
