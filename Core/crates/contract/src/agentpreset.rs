//! The canonical Agent role settings (Go: internal/contract/agentpreset
//! `preset.go`). Session-scoped, independent of sub-agent profiles: a preset
//! controls verification breadth without changing tool schemas or security
//! boundaries. The policy half (`policy.go`) stays unported until a consumer
//! declares it.

/// 均衡 · 智能适配: complexity-adaptive planning and review. The
/// zero-configuration default for every new entry point.
pub const BALANCED: &str = "balanced";
/// 交付 · 证据闭环: full acceptance evidence, plus the review the turn's own
/// mutation receipts turn out to owe.
pub const DELIVERY: &str = "delivery";

/// The canonical presets in stable menu order (Go `All`).
pub const ALL: [&str; 2] = [BALANCED, DELIVERY];

/// Maps free-form and legacy values onto the canonical preset (Go
/// `Normalize`): empty, unknown, and the retired light/economy names answer
/// balanced — light's only enforced differences were two sub-agent switches,
/// so it cost every user a choice without changing what its name promised.
pub fn normalize(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        DELIVERY | "deliver" | "quality" | "performance" => DELIVERY,
        _ => BALANCED,
    }
}

/// Whether raw is an exact canonical preset name (Go `IsValid`): a
/// trimmed, lower-cased `balanced` or `delivery`. The retired names are not
/// valid spellings — a client sending one learns the choice it must make.
pub fn is_valid(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        BALANCED | DELIVERY
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_valid_reads_the_two_canonical_names_only() {
        assert!(is_valid("balanced"));
        assert!(is_valid(" delivery \n"));
        assert!(!is_valid(""));
        assert!(!is_valid("light"));
        assert!(!is_valid("economy"));
        assert!(!is_valid("nope"));
    }

    #[test]
    fn normalize_maps_free_form_and_legacy_names() {
        assert_eq!(normalize(""), BALANCED);
        assert_eq!(normalize(" Light "), BALANCED);
        assert_eq!(normalize("economy"), BALANCED);
        assert_eq!(normalize("full"), BALANCED);
        assert_eq!(normalize("DELIVERY"), DELIVERY);
        assert_eq!(normalize("quality"), DELIVERY);
    }
}
