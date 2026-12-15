//! The skill identifier rule (`internal/contract/config/skill_name.go`). The
//! invoked name is the row identity in the activation record and the key a
//! disabled list matches on, so validity and the comparison key are one
//! implementation: two spellings that key apart would switch apart.

use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

/// Go `IsValidSkillName`: Unicode letters and numbers, then `_`, `-`, `.` and
/// combining marks, 1–64 runes, under NFC.
pub fn is_valid_skill_name(name: &str) -> bool {
    let name = normalize_nfc(name);
    if name.is_empty() || name.chars().count() > 64 {
        return false;
    }
    for (i, ch) in name.chars().enumerate() {
        if invisible(ch) {
            return false;
        }
        let category = get_general_category(ch);
        let carrier = carries_meaning(category)
            || (i > 0 && (is_mark(category) || matches!(ch, '.' | '_' | '-')));
        if !carrier {
            return false;
        }
    }
    true
}

/// Go `SkillNameKey`: the identity an activation row is filed and compared
/// under. A rejected name keys as nothing, so it can never hold a row.
pub fn skill_name_key(name: &str) -> String {
    let name = name.trim();
    if !is_valid_skill_name(name) {
        return String::new();
    }
    let name = normalize_nfc(name);
    #[cfg(windows)]
    {
        name.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        name
    }
}

/// Go `IsValidMCPServerName` (`skill_name.go:14`, `^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$`):
/// narrower than a skill name because the identifier reaches a provider request.
pub fn is_valid_mcp_server_name(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    !chars.is_empty()
        && chars.len() <= 64
        && chars[0].is_ascii_alphanumeric()
        && chars[1..]
            .iter()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// Go `ResolveSkillName` (`skill_name.go:39-46`): a declared name wins unless it
/// would land in the ASCII-only namespace a folder stem already occupies, which
/// is how two files end up claiming one skill.
pub fn resolve_skill_name(stem: &str, declared: &str) -> String {
    let name = if !declared.is_empty()
        && is_valid_skill_name(declared)
        && (is_valid_mcp_server_name(declared) || !is_valid_mcp_server_name(stem))
    {
        declared
    } else {
        stem
    };
    normalize_nfc(name)
}

/// Go `unicode.IsLetter` and `unicode.IsNumber` by category, not Rust's
/// `Alphabetic`/`Numeric` properties: those fold in combining marks, which
/// would let a name start where Go requires a letter or a digit.
fn carries_meaning(category: GeneralCategory) -> bool {
    matches!(
        category,
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

fn is_mark(category: GeneralCategory) -> bool {
    matches!(
        category,
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

fn normalize_nfc(name: &str) -> String {
    name.nfc().collect()
}

/// Go rejects these by binary property (`Variation_Selector` and
/// `Other_Default_Ignorable_Code_Point`, skill_name.go:26-28): the selectors are
/// marks and the fillers are letters, so the category test above would pass
/// them. The rest of those tables carry a category the filter already rejects.
fn invisible(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0345
            | 0x180B..=0x180D
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFFA0
            | 0xFFF0..=0xFFFB
            | 0xE0100..=0xE01EF
    )
}

#[cfg(test)]
mod tests {
    use super::{
        is_valid_mcp_server_name, is_valid_skill_name, resolve_skill_name, skill_name_key,
    };

    #[test]
    fn the_shape_the_schema_accepts() {
        for name in ["web-search_1", "1digit", "技能", "café", "e\u{301}clair"] {
            assert!(is_valid_skill_name(name), "{name}");
        }
        for name in ["", "-bad", ".hidden", "_lead", &"x".repeat(65)] {
            assert!(!is_valid_skill_name(name), "{name}");
        }
    }

    /// One skill, one row: the composed and decomposed spellings of a name are
    /// the same identity, which is what `norm.NFC` buys in the reference.
    #[test]
    fn one_name_under_either_spelling_keys_as_one() {
        let composed = skill_name_key("café");
        assert_eq!(composed, "café".to_lowercase());
        assert_eq!(composed, skill_name_key("cafe\u{301}"));
        assert!(!composed.is_empty(), "a valid name never keys as nothing");
    }

    #[test]
    fn an_invisible_character_never_holds_a_row() {
        for name in [
            "a\u{FE0F}",
            "a\u{E0100}",
            "\u{3164}",
            "a\u{345}",
            "a\u{180B}",
        ] {
            assert!(!is_valid_skill_name(name), "{name:?}");
            assert!(skill_name_key(name).is_empty(), "{name:?}");
        }
    }

    #[test]
    fn a_server_name_is_the_narrower_rule() {
        for name in ["pdf", "web-search_1", "A.9"] {
            assert!(is_valid_mcp_server_name(name), "{name}");
        }
        for name in ["", "-pdf", "技能", &"x".repeat(65)] {
            assert!(!is_valid_mcp_server_name(name), "{name}");
        }
    }

    /// A folder's stem keeps its identity when a declared name could not live in
    /// the same namespace: two files must not resolve to one skill.
    #[test]
    fn a_declared_name_wins_only_when_it_could_stand_alone() {
        assert_eq!(resolve_skill_name("pdf", "web-search"), "web-search");
        assert_eq!(resolve_skill_name("pdf", ""), "pdf");
        assert_eq!(resolve_skill_name("pdf", "-bad"), "pdf");
        assert_eq!(resolve_skill_name("pdf", "技能"), "pdf");
        assert_eq!(resolve_skill_name("技能", "cafe\u{301}"), "café");
    }
}
