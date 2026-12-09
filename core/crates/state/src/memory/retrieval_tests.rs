use super::retrieval::{
    BM25Score, Counts, DocumentFrequency, FieldedDoc, KeepTopRelativeScore, MakeSnippet,
    NoSearchableTerms, QueryTerms, RankV2, SortHitsDesc, Tokens, TokensV2, Unique,
    compact_whitespace, go_lower, is_cjk, snippet_around, split_code_symbol,
};

fn terms(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn tokens_match_go_latin_and_cjk_golden() {
    let cases = [
        (
            "BM25 检索 cache-first",
            terms(&["bm25", "检索", "cache", "first"]),
        ),
        ("数据库迁移", terms(&["数据", "据库", "库迁", "迁移"])),
        ("库", terms(&["库"])),
        ("用pnpm装依赖", terms(&["用", "pnpm", "装依", "依赖"])),
        (
            "かなカナ한글",
            terms(&["かな", "なカ", "カナ", "ナ한", "한글"]),
        ),
    ];
    for (input, want) in cases {
        assert_eq!(Tokens(input), want, "tokens for {input:?}");
    }
}

#[test]
fn tokens_use_go_letter_digit_and_underscore_categories() {
    assert_eq!(Tokens("A_١b Ⅻ ² e\u{301}"), terms(&["a_١b", "e"]));
    assert!(is_cjk('\u{31350}'));
    assert!(!is_cjk('\u{2ebf0}'));
    assert!(!is_cjk('\u{2ee5d}'));
    assert_eq!(go_lower('\u{10d50}'), '\u{10d50}');
}

#[test]
fn unique_counts_and_document_frequency_preserve_their_contracts() {
    let input = terms(&["beta", "", "alpha", "beta", "alpha", "gamma"]);
    assert_eq!(Unique(&input), terms(&["beta", "alpha", "gamma"]));
    let counts = Counts(&input);
    assert_eq!(counts.get("alpha"), Some(&2));
    assert_eq!(counts.get("beta"), Some(&2));
    assert_eq!(counts.get(""), Some(&1));
    let df = DocumentFrequency(&[
        Counts(&terms(&["shared", "alpha", "alpha"])),
        Counts(&terms(&["shared", "beta"])),
    ]);
    assert_eq!(df.get("shared"), Some(&2));
    assert_eq!(df.get("alpha"), Some(&1));
    assert_eq!(df.get("beta"), Some(&1));
}

#[test]
fn query_terms_trim_dedupe_and_return_a_typed_empty_error() {
    assert_eq!(
        QueryTerms("  Cache cache BM25  ").unwrap(),
        terms(&["cache", "bm25"])
    );
    assert_eq!(QueryTerms(" \n\t "), Err(NoSearchableTerms));
    assert_eq!(QueryTerms("---"), Err(NoSearchableTerms));
}

#[test]
fn bm25_matches_the_go_formula_and_rejects_empty_corpora() {
    let query = terms(&["prompt", "cache"]);
    let first = Counts(&Tokens("prompt cache cache stability"));
    let second = Counts(&Tokens("dashboard colors"));
    let docs = [first.clone(), second];
    let df = DocumentFrequency(&docs);
    let score = BM25Score(&first, 4, &query, &df, 2, 3.0);
    let idf = (1.0_f64 + 1.5_f64 / 1.5_f64).ln();
    let length_normalization = 1.2 * (1.0 - 0.75 + 0.75 * 4.0 / 3.0);
    let expected =
        idf * (2.2 / (1.0 + length_normalization) + 2.0 * 2.2 / (2.0 + length_normalization));
    assert!(
        (score - expected).abs() < 1e-12,
        "score={score}, want={expected}"
    );
    assert_eq!(BM25Score(&first, 0, &query, &df, 2, 3.0), 0.0);
    assert_eq!(BM25Score(&first, 4, &query, &df, 0, 3.0), 0.0);
    assert_eq!(BM25Score(&first, 4, &[], &df, 2, 3.0), 0.0);
}

#[test]
fn keep_top_relative_score_uses_an_inclusive_floor() {
    let items = [
        (2.0_f64, "top"),
        (0.4, "edge"),
        (0.399, "below"),
        (0.0, "zero"),
    ];
    let kept = KeepTopRelativeScore(items.to_vec(), 0.2, |item| item.0);
    assert_eq!(kept, vec![(2.0, "top"), (0.4, "edge")]);
    assert_eq!(
        KeepTopRelativeScore(items.to_vec(), 0.0, |item| item.0),
        items
    );
    assert_eq!(
        KeepTopRelativeScore(items.to_vec(), -1.0, |item| item.0),
        items
    );
    assert!(KeepTopRelativeScore(Vec::new(), 0.2, |item: &f64| *item).is_empty());
    let nonpositive = [(0.0_f64, "zero"), (-1.0, "negative")];
    assert_eq!(
        KeepTopRelativeScore(nonpositive.to_vec(), 0.2, |item| item.0),
        nonpositive
    );
}

#[test]
fn compact_whitespace_matches_go_fields() {
    assert_eq!(
        compact_whitespace("  alpha\r\n beta\u{00a0}\u{2003}gamma  "),
        "alpha beta gamma"
    );
}

#[test]
fn snippets_are_centered_and_bounded_by_runes() {
    let text = format!(
        "{}stable conclusion synthesis cache{}",
        "前缀".repeat(80),
        "后缀".repeat(80)
    );
    let query = "synthesis cache";
    let snippet = MakeSnippet(&text, query, &QueryTerms(query).unwrap(), 60);
    assert!(snippet.contains(query));
    assert!(snippet.chars().count() <= 66);
    assert!(!snippet.contains('\u{fffd}'));
    assert!(snippet.starts_with("..."));
    assert!(snippet.ends_with("..."));
}

#[test]
fn snippets_use_the_raw_query_before_terms_and_skip_single_latin_terms() {
    let text = format!(
        "{}x alpha beta{}",
        "prefix ".repeat(30),
        " suffix".repeat(30)
    );
    let snippet = MakeSnippet(&text, "alpha beta", &terms(&["x", "alpha", "beta"]), 20);
    assert!(snippet.contains("alpha beta"));
    let single = MakeSnippet(&text, "x", &terms(&["x"]), 20);
    assert!(single.starts_with("prefix"));
}

#[test]
fn snippet_around_clamps_and_backtracks_byte_indices() {
    let text = "前α後β末";
    assert_eq!(snippet_around(text, -10, 2), "前α...");
    assert_eq!(snippet_around(text, 4, 2), "前α...");
    assert_eq!(snippet_around(text, 5, 2), "...α後...");
    assert_eq!(snippet_around(text, 999, 2), "...β末");
    assert_eq!(snippet_around(text, 0, 0), "...");
}

#[test]
fn tokens_v2_match_go_code_symbol_and_cjk_golden() {
    assert_eq!(
        TokensV2("RetryPolicy.MaxBackoffMs ticket_1827 数据库"),
        terms(&[
            "retrypolicy",
            "retry",
            "policy",
            "maxbackoffms",
            "max",
            "backoff",
            "ms",
            "ticket_1827",
            "ticket",
            "1827",
            "数",
            "据",
            "数据",
            "库",
            "据库",
        ])
    );
}

#[test]
fn split_code_symbol_matches_go_boundaries_and_noise_rules() {
    assert_eq!(
        split_code_symbol(&"FooBar2x".chars().collect::<Vec<_>>()),
        terms(&["foo", "bar"])
    );
    assert_eq!(
        split_code_symbol(&"ticket_1827".chars().collect::<Vec<_>>()),
        terms(&["ticket", "1827"])
    );
    assert!(split_code_symbol(&"plain".chars().collect::<Vec<_>>()).is_empty());
    assert!(split_code_symbol(&"ABC".chars().collect::<Vec<_>>()).is_empty());
}

#[test]
fn rank_v2_field_weights_outrank_body_mentions() {
    let docs = vec![
        FieldedDoc::new(
            "titled",
            [
                ("title", "Package manager"),
                ("body", "We migrated to pnpm."),
            ],
        ),
        FieldedDoc::new(
            "mention",
            [
                ("title", "Sprint notes"),
                (
                    "body",
                    "Someone asked about the package manager once; also weather, lunch, and a package of stickers.",
                ),
            ],
        ),
    ];
    let hits = RankV2("package manager", &docs);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].id, "titled");
    assert!(hits[0].score > hits[1].score);
}

#[test]
fn rank_v2_finds_code_symbol_segments_and_cjk_unigrams() {
    let docs = vec![
        FieldedDoc::new(
            "symbol",
            [(
                "body",
                "Configure RetryPolicy.MaxBackoffMs in policy/retry.toml.",
            )],
        ),
        FieldedDoc::new("cjk", [("body", "数据库迁移策略")]),
        FieldedDoc::new("other", [("body", "Unrelated fact about deploys.")]),
    ];
    assert_eq!(RankV2("max backoff configuration", &docs)[0].id, "symbol");
    assert_eq!(RankV2("库", &docs)[0].id, "cjk");
    assert!(RankV2("---", &docs).is_empty());
    assert!(RankV2("库", &[]).is_empty());
}

#[test]
fn sort_hits_desc_uses_score_then_id() {
    let mut hits = vec![
        super::retrieval::V2Hit::new("b", 1.0),
        super::retrieval::V2Hit::new("c", 2.0),
        super::retrieval::V2Hit::new("a", 2.0),
    ];
    SortHitsDesc(&mut hits);
    assert_eq!(
        hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "c", "b"]
    );
}
