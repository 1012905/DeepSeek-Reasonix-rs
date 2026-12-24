//! The pure half of the family: the env projection's field clamps and the two
//! body shapes Go reads tolerantly. The wire itself is held at the router in
//! `tests/feedback_surface.rs`.

use serde_json::json;

use super::*;

#[test]
fn env_names_the_build_and_holds_no_path_or_key() {
    let env = collect_env(SURFACE_STUDIO, "pt_BR", "DeepSeek");
    let wire = serde_json::to_value(&env).unwrap();
    assert_eq!(wire["surface"], "studio");
    assert_eq!(wire["providerKind"], "deepseek");
    assert_eq!(wire["locale"], "pt-BR");
    assert_eq!(wire["osVersion"], "");
    assert_eq!(wire["commit"], "");
    assert!(
        wire.get("memory").is_none(),
        "Go's omitempty row is absent, not an empty list"
    );
    for key in ["workingDir", "path", "token", "baseUrl"] {
        assert!(wire.get(key).is_none(), "a report names {key}");
    }
}

#[test]
fn an_unset_provider_reads_as_other_and_a_stated_locale_wins() {
    let env = collect_env("", "", "  ");
    assert_eq!(env.provider_kind, "other");
    assert_eq!(env.surface, "");
    assert!(
        !env.locale.is_empty(),
        "a blank locale falls back to the env or en"
    );
    assert_eq!(locale_of("de-DE"), "de-DE");
    assert_eq!(locale_of("zh_CN.UTF-8"), "zh-CN");
    // Go's localeTag rejects the C/POSIX setting rather than reporting it as a language.
    assert_eq!(locale_tag("C.UTF-8"), None);
    assert_eq!(locale_tag("  POSIX "), None);
    assert_eq!(locale_tag(""), None);
    assert_eq!(locale_tag("fr"), Some("fr".to_owned()));
}

#[test]
fn the_provider_kind_is_the_four_the_service_accepts() {
    assert_eq!(provider_kind_of("deepseek"), "deepseek");
    assert_eq!(provider_kind_of("  DeepSeek "), "deepseek");
    assert_eq!(provider_kind_of("openai"), "openai");
    assert_eq!(provider_kind_of("anthropic"), "anthropic");
    assert_eq!(provider_kind_of("ollama"), "other");
    assert_eq!(provider_kind_of(""), "other");
}

#[test]
fn the_channel_splits_only_on_a_plain_three_part_version() {
    assert_eq!(channel_of("1.2.3"), "stable");
    assert_eq!(channel_of("v1.2.3"), "stable");
    assert_eq!(channel_of("1.0.0-alpha.8"), "preview");
    assert_eq!(channel_of("1.0.0"), "stable");
    assert_eq!(channel_of("dev"), "preview");
    assert_eq!(display_version("1.0.0-alpha.8"), "v1.0.0-alpha.8");
    assert_eq!(display_version("nightly"), "nightly");
}

#[test]
fn a_field_clamps_on_a_character_boundary() {
    assert_eq!(clamp("日本語のテキスト", 3), "日本語");
    assert_eq!(clamp("abc", 10), "abc");
    assert_eq!(clamp("", 4), "");
}

#[test]
fn os_and_arch_split_the_one_platform_mapping() {
    let (os, arch) = os_and_arch();
    assert!(!os.is_empty());
    assert!(!arch.is_empty(), "{os}/{arch} is the GOOS/GOARCH spelling");
}

#[test]
fn a_reply_id_reads_a_number_and_a_numeric_string_alike() {
    assert_eq!(reply_id(&json!(7)), Some(7));
    assert_eq!(reply_id(&json!("7")), Some(7));
    assert_eq!(reply_id(&json!(" 7 ")), Some(7));
    // Go's ReplyID unmarshal fails these, so the route answers bad_body.
    assert_eq!(reply_id(&json!("x")), None);
    assert_eq!(reply_id(&json!(2.5)), None);
    assert_eq!(reply_id(&json!(true)), None);
    assert_eq!(reply_id(&json!(null)), None);
}

#[test]
fn each_refusal_carries_its_own_status_and_code() {
    let cases: &[(&FeedbackError, u16, &str)] = &[
        (&FeedbackError::TooLarge, 413, CODE_TOO_LARGE),
        (&FeedbackError::Disabled, 503, CODE_DISABLED),
        (&FeedbackError::Duplicate, 409, CODE_DUPLICATE),
        (&FeedbackError::BadToken, 409, CODE_BAD_TOKEN),
        (&FeedbackError::NotReplyable, 409, CODE_NOT_REPLYABLE),
        (&FeedbackError::NotWithdrawable, 409, CODE_NOT_WITHDRAWABLE),
        (&FeedbackError::NotFound, 404, CODE_NOT_FOUND),
        (
            &FeedbackError::ChallengeRequired,
            403,
            CODE_CHALLENGE_REQUIRED,
        ),
        (&FeedbackError::AccountRequired, 401, CODE_ACCOUNT_REQUIRED),
        (&FeedbackError::LinkConflict, 409, CODE_LINK_CONFLICT),
        (&FeedbackError::LinkLimit, 409, CODE_LINK_LIMIT),
        (&FeedbackError::NoInstall, 409, CODE_NO_INSTALL),
        (&FeedbackError::ImageMetadata, 400, CODE_IMAGE_METADATA),
        (&FeedbackError::Offline, 502, CODE_OFFLINE),
        (&FeedbackError::Unavailable, 502, CODE_UNAVAILABLE),
        (&FeedbackError::Internal, 500, CODE_INTERNAL),
        (
            &FeedbackError::Invalid {
                field: "images".into(),
                reason: "undecodable".into(),
            },
            400,
            CODE_INVALID,
        ),
        (
            &FeedbackError::Busy(LimitWindow {
                limit: Some("global_burst".into()),
                resets_at: None,
                retry_after_seconds: Some(4),
            }),
            503,
            CODE_BUSY,
        ),
        (
            &FeedbackError::RateLimited(LimitWindow {
                limit: Some("install_hourly".into()),
                resets_at: Some("2026-01-01T00:00:00Z".into()),
                retry_after_seconds: None,
            }),
            429,
            CODE_RATE_LIMITED,
        ),
        (
            &FeedbackError::ReplyLimit(LimitWindow::default()),
            429,
            CODE_REPLY_LIMIT,
        ),
    ];
    for (error, status, code) in cases {
        assert_eq!(
            error.status().as_u16(),
            *status,
            "{} refuses wrong",
            error.code()
        );
        assert_eq!(error.code(), *code);
        let wire = serde_json::to_value(error.to_reason()).unwrap();
        assert_eq!(wire["code"], *code);
        assert!(wire["error"].as_str().is_some_and(|m| !m.is_empty()));
    }
}

#[test]
fn a_window_names_only_the_fields_the_service_sent() {
    let bare = FeedbackError::RateLimited(LimitWindow::default());
    let wire = serde_json::to_value(bare.to_reason()).unwrap();
    assert_eq!(
        wire["params"].as_object().map(|p| p.len()),
        None,
        "an empty window sends no params, so no frontend reads a zero as a time"
    );
    let full = FeedbackError::Busy(LimitWindow {
        limit: Some("ip_hourly".into()),
        resets_at: Some("2026-01-01T02:00:00Z".into()),
        retry_after_seconds: Some(90),
    });
    let wire = serde_json::to_value(full.to_reason()).unwrap();
    assert_eq!(wire["params"]["limit"], "ip_hourly");
    assert_eq!(wire["params"]["resetsAt"], "2026-01-01T02:00:00Z");
    assert_eq!(wire["params"]["retryAfterSeconds"], 90);
}

#[test]
fn an_invalid_image_carries_the_field_and_reason_the_shell_branches_on() {
    let error = FeedbackError::Invalid {
        field: "images".into(),
        reason: "undecodable".into(),
    };
    let wire = serde_json::to_value(error.to_reason()).unwrap();
    assert_eq!(wire["code"], CODE_INVALID);
    assert_eq!(wire["params"]["field"], "images");
    assert_eq!(wire["params"]["reason"], "undecodable");
}

#[test]
fn the_images_of_a_body_decode_before_the_kernel_is_asked() {
    let good = [ImageBody {
        name: "shot.png".into(),
        data_base64: "cG5n".into(),
    }];
    let out = decode_images(&good).unwrap();
    assert_eq!(out[0].name, "shot.png");
    assert_eq!(out[0].data, b"png");
    let bad = [ImageBody {
        name: "shot.png".into(),
        data_base64: "!!!not base64!!!".into(),
    }];
    let refusal = decode_images(&bad).unwrap_err();
    assert_eq!(refusal.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn the_limits_the_shell_reads_are_the_ones_enforced() {
    let wire = serde_json::to_value(DEFAULT_LIMITS).unwrap();
    assert_eq!(wire["bodyBytes"], 8192);
    assert_eq!(wire["nameChars"], 40);
    assert_eq!(wire["contactChars"], 120);
    assert_eq!(wire["images"], 3);
    assert_eq!(wire["imageBytes"], 2_097_152);
    assert_eq!(wire["uploadBytes"], 10_485_760);
    assert_eq!(wire["replyBytes"], 4096);
}
