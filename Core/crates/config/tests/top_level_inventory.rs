//! CONFIG-002: the top-level TOML key inventory, audited one key at a time
//! against `config.go:21-88` (docs/contracts/config.md §1).
//!
//! Every key the reference's top-level struct declares must have a schema home
//! here, of the same value type, and must decode into a field this build can
//! observe. The other half of the row — unknown keys decoding silently and
//! surviving a save — lives in `preserve`'s passthrough tests; `[bot]`'s
//! render round-trip is pinned in `model::tests`.

use reasonix_config::Config;

/// The broad type a top-level key's value takes in TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Int,
    Str,
    Bool,
    Table,
    Array,
}

use Kind::{Array, Bool, Int, Str, Table};

/// `config.go:21-88`, in declaration order. The third element is a minimal
/// document that sets one distinctive value at that key.
const GO_TOP_LEVEL: &[(&str, Kind, &str)] = &[
    ("config_version", Int, "config_version = 7\n"),
    ("default_model", Str, "default_model = \"py/default\"\n"),
    ("language", Str, "language = \"zh\"\n"),
    ("credentials_store", Str, "credentials_store = \"file\"\n"),
    ("ui", Table, "[ui]\ntheme = \"dark\"\n"),
    ("cli", Table, "[cli]\nupdate_channel = \"beta\"\n"),
    ("desktop", Table, "[desktop]\ntheme = \"dark\"\n"),
    ("billing", Table, "[billing]\ndisplay_currency = \"USD\"\n"),
    ("telemetry", Table, "[telemetry]\ncli_metrics = \"on\"\n"),
    ("notifications", Table, "[notifications]\ndisk_low = true\n"),
    ("progress_watch", Table, "[progress_watch]\npause = true\n"),
    ("auto_archive", Table, "[auto_archive]\n days = 30\n"),
    ("agent", Table, "[agent]\ntemperature = 0.42\n"),
    ("providers", Array, "[[providers]]\nname = \"p1\"\n"),
    ("tools", Table, "[tools]\npresent_files = false\n"),
    ("permissions", Table, "[permissions]\nmode = \"deny\"\n"),
    ("sandbox", Table, "[sandbox]\nnetwork = false\n"),
    ("network", Table, "[network]\ndns = [\"8.8.8.8\"]\n"),
    ("environment", Table, "[environment]\noffline = true\n"),
    ("plugins", Array, "[[plugins]]\nname = \"s1\"\n"),
    ("skills", Table, "[skills]\nmax_depth = 4\n"),
    ("memory", Table, "[memory]\nrecall_limit = 6\n"),
    ("statusline", Table, "[statusline]\ncommand = \"echo hi\"\n"),
    ("lsp", Table, "[lsp]\nenabled = false\n"),
    ("browser", Table, "[browser]\nheadless = true\n"),
    ("bot", Table, "[bot]\nenabled = true\n"),
    ("serve", Table, "[serve]\nshare_port = 8080\n"),
    (
        "attachments",
        Table,
        "[attachments]\nmax_stream_bytes = 1024\n",
    ),
    (
        "secrets",
        Table,
        "[secrets]\nfilter_subprocess_env = true\nprotect_sensitive_files = true\n",
    ),
    ("remote", Table, "[remote]\nimport_ssh_config = true\n"),
    ("auto_submit", Bool, "auto_submit = true\n"),
    ("peers", Table, "[peers]\nmax_dispatch_depth = 3\n"),
    (
        "observability",
        Table,
        "[observability.otlp]\nenabled = true\n",
    ),
    ("mods", Table, "[mods]\nenabled = true\n"),
    ("storage", Table, "[storage]\nhome = \"/tmp/rh\"\n"),
];

fn bad_document(key: &str, kind: Kind) -> String {
    match kind {
        Int => format!("{key} = \"seven\"\n"),
        Str => format!("{key} = 7\n"),
        Bool => format!("{key} = \"true\"\n"),
        Table => format!("{key} = 7\n"),
        Array => format!("{key} = 7\n"),
    }
}

/// Whether the decoded config carries the distinctive value from `GO_TOP_LEVEL`.
fn observed(config: &Config, key: &str) -> bool {
    match key {
        "config_version" => config.config_version == 7,
        "default_model" => config.default_model == "py/default",
        "language" => config.language == "zh",
        "credentials_store" => config.credentials_store == "file",
        "ui" => config.ui.theme == "dark",
        "cli" => config.cli.update_channel == "beta",
        "desktop" => config.desktop.theme == "dark",
        "billing" => config.billing.display_currency == "USD",
        "telemetry" => config.telemetry.cli_metrics == "on",
        "notifications" => config.notifications.disk_low,
        "progress_watch" => config.progress_watch.pause,
        "auto_archive" => config.auto_archive.days == 30,
        "agent" => config.agent.temperature == 0.42,
        "providers" => config.providers.iter().any(|p| p.name == "p1"),
        "tools" => !config.tools.present_files,
        "permissions" => config.permissions.mode == "deny",
        "sandbox" => !config.sandbox.network,
        "network" => config.network.dns == ["8.8.8.8"],
        "environment" => config.environment.offline,
        "plugins" => config.plugins.iter().any(|p| p.name == "s1"),
        "skills" => config.skills.max_depth == 4,
        "memory" => config.memory.recall_limit == 6,
        "statusline" => config.statusline.command == "echo hi",
        "lsp" => !config.lsp.enabled,
        "browser" => config.browser.headless,
        "bot" => config
            .bot
            .get("enabled")
            .and_then(toml::Value::as_bool)
            .is_some_and(|value| value),
        "serve" => config.serve.share_port == 8080,
        "attachments" => config.attachments.max_stream_bytes == Some(1024),
        "secrets" => config.secrets.filter_subprocess_env && config.secrets.protect_sensitive_files,
        "remote" => config.remote.import_ssh_config,
        "auto_submit" => config.auto_submit,
        "peers" => config.peers.max_dispatch_depth == 3,
        "observability" => config.observability.otlp.enabled,
        "mods" => config.mods.enabled,
        "storage" => config.storage.get("home").map(String::as_str) == Some("/tmp/rh"),
        other => panic!("no observability check for top-level key {other:?}"),
    }
}

#[test]
fn every_go_top_level_key_has_a_schema_home_of_the_same_value_type() {
    assert_eq!(GO_TOP_LEVEL.len(), 35, "config.go:21-88 declares 35 keys");
    let mut seen = std::collections::BTreeSet::new();
    for (key, _, _) in GO_TOP_LEVEL {
        assert!(seen.insert(*key), "duplicate inventory key {key:?}");
    }

    for (key, kind, document) in GO_TOP_LEVEL {
        let config: Config = toml::from_str(document)
            .unwrap_or_else(|error| panic!("{key:?} does not decode: {error}\n{document}"));
        assert!(
            observed(&config, key),
            "{key:?} decodes without landing on an observable field (no schema home)"
        );
        let bad = bad_document(key, *kind);
        assert!(
            toml::from_str::<Config>(&bad).is_err(),
            "{key:?} accepted a {kind:?}-incompatible value: {bad}"
        );
    }
}

#[test]
fn unknown_top_level_and_section_keys_decode_silently() {
    // docs/contracts/config.md §1: keys outside the typed surface are ignored
    // by the decoder, at the top level and inside a section, without failing
    // the load. Removing them from a save is the patch-preserve path's job.
    let text = r#"
future_setting = 1

[ui]
theme = "dark"
future_ui_setting = { nested = true }

[future_section]
value = 2
"#;
    let config: Config = toml::from_str(text).expect("unknown keys never fail a decode");
    assert_eq!(config.ui.theme, "dark");
}
