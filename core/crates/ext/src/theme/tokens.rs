//! The pack-facing vocabulary and the grammar each kind of value must satisfy.
//!
//! Every value ends up interpolated into a stylesheet, so a kind has one strict
//! pattern and a value that does not match it is dropped rather than escaped:
//! nothing here can close a declaration, open a function, or fetch a URL.

/// What a token's value is written as. The kind decides the grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Colour,
    Length,
    Font,
    Shadow,
}

impl TokenKind {
    /// The spelling a drop reason names this kind by.
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Colour => "colour",
            TokenKind::Length => "length",
            TokenKind::Font => "font",
            TokenKind::Shadow => "shadow",
        }
    }
}

/// The vocabulary, sorted. A frontend maps these onto its own CSS variables;
/// `ok`/`warn`/`err`/`net`/`deleg` are absent on purpose because they carry
/// meaning rather than taste.
pub const TOKENS: [(&str, TokenKind); 36] = [
    ("accent", TokenKind::Colour),
    ("accentFg", TokenKind::Colour),
    ("accentInk", TokenKind::Colour),
    ("bg", TokenKind::Colour),
    ("bgElev", TokenKind::Colour),
    ("bgSoft", TokenKind::Colour),
    ("border", TokenKind::Colour),
    ("borderSoft", TokenKind::Colour),
    ("brand", TokenKind::Colour),
    ("codeBg", TokenKind::Colour),
    ("fg", TokenKind::Colour),
    ("fgDim", TokenKind::Colour),
    ("fgFaint", TokenKind::Colour),
    ("fgStrong", TokenKind::Colour),
    ("float", TokenKind::Colour),
    ("floatHi", TokenKind::Colour),
    ("fontMono", TokenKind::Font),
    ("fontUi", TokenKind::Font),
    ("halo", TokenKind::Colour),
    ("labelAgent", TokenKind::Colour),
    ("link", TokenKind::Colour),
    ("panel", TokenKind::Colour),
    ("radiusMd", TokenKind::Length),
    ("radiusSm", TokenKind::Length),
    ("radiusXs", TokenKind::Length),
    ("shadowFloat", TokenKind::Shadow),
    ("sunkBg", TokenKind::Colour),
    ("synComment", TokenKind::Colour),
    ("synFunction", TokenKind::Colour),
    ("synKeyword", TokenKind::Colour),
    ("synNumber", TokenKind::Colour),
    ("synOperator", TokenKind::Colour),
    ("synPunctuation", TokenKind::Colour),
    ("synString", TokenKind::Colour),
    ("synType", TokenKind::Colour),
    ("synVariable", TokenKind::Colour),
];

/// The kind one name is, or `None` when the name is not in the vocabulary.
pub fn kind_of(name: &str) -> Option<TokenKind> {
    TOKENS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, kind)| *kind)
}

/// The vocabulary, sorted, for callers that report it.
pub fn token_names() -> Vec<&'static str> {
    TOKENS.iter().map(|(name, _)| *name).collect()
}

/// Whether `name` is in the vocabulary and `value` fits its kind.
pub fn valid_token(name: &str, value: &str) -> bool {
    match kind_of(name) {
        Some(TokenKind::Colour) => is_colour(value),
        Some(TokenKind::Length) => is_length(value),
        Some(TokenKind::Font) => is_font_stack(value),
        Some(TokenKind::Shadow) => is_shadow(value),
        None => false,
    }
}

/// Which half of the contract a token missed: the vocabulary, or the grammar
/// of its kind. The two are different fixes for the author.
pub fn drop_reason(scheme: &str, name: &str, value: &str) -> String {
    match kind_of(name) {
        None => format!("{scheme}: {name:?} is not a theme token"),
        Some(kind) => format!(
            "{scheme}: {value:?} is not a valid {} value for {name:?}",
            kind.as_str()
        ),
    }
}

/// Bounds a length so a pack cannot round a card into a circle by accident:
/// a sanity limit, not a taste one.
const MAX_RADIUS_PX: f64 = 64.0;

/// A shadow is bounded the way a corner is: a sanity limit against an
/// accidental wall of paint.
const MAX_SHADOW_LAYERS: usize = 4;
const MAX_SHADOW_PX: f64 = 100.0;

/// A plain hex colour, and nothing else: no `url()`, no `var()`, no brace.
pub fn is_colour(value: &str) -> bool {
    let value = value.trim();
    if !matches!(value.len(), 4 | 7 | 9) {
        return false;
    }
    let Some(digits) = value.strip_prefix('#') else {
        return false;
    };
    digits.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A plain `px` or `rem` length. No `calc()`, no `var()`, and no unitless
/// value that would silently mean nothing — except the zero CSS writes bare.
fn is_length(value: &str) -> bool {
    let value = value.trim();
    if value == "0" {
        return true;
    }
    let (digits, scale) = match value.strip_suffix("px") {
        Some(digits) => (digits, 1.0),
        None => match value.strip_suffix("rem") {
            Some(digits) => (digits, 16.0),
            None => return false,
        },
    };
    if !plain_decimal(digits) {
        return false;
    }
    digits
        .parse::<f64>()
        .is_ok_and(|number| number * scale <= MAX_RADIUS_PX)
}

/// A box-shadow list: `none`, or up to four comma-separated layers of an
/// optional `inset`, two to four px lengths and a hex colour. The blur is the
/// third length and may not be negative; a spread may.
fn is_shadow(value: &str) -> bool {
    let value = value.trim();
    if value == "none" {
        return true;
    }
    if value.is_empty() || value.len() > 240 {
        return false;
    }
    // The stored value is the original string, which CSS does not read as a
    // separator, so every character has to be printable ASCII.
    if !value.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
        return false;
    }
    let layers: Vec<&str> = value.split(',').collect();
    if layers.len() > MAX_SHADOW_LAYERS {
        return false;
    }
    layers.into_iter().all(is_shadow_layer)
}

fn is_shadow_layer(layer: &str) -> bool {
    let mut parts: Vec<&str> = layer.split(' ').filter(|part| !part.is_empty()).collect();
    if parts.first() == Some(&"inset") {
        parts.remove(0);
    }
    if !(3..=5).contains(&parts.len()) || !is_colour(parts[parts.len() - 1]) {
        return false;
    }
    let lengths = &parts[..parts.len() - 1];
    if !(2..=4).contains(&lengths.len()) {
        return false;
    }
    lengths
        .iter()
        .enumerate()
        .all(|(index, length)| is_signed_px(length, index != 2))
}

/// A plain px length, or the unitless zero, within [`MAX_SHADOW_PX`].
fn is_signed_px(value: &str, may_be_negative: bool) -> bool {
    if value == "0" {
        return true;
    }
    let (digits, negative) = match value.strip_prefix('-') {
        Some(digits) => (digits, true),
        None => (value, false),
    };
    if negative && !may_be_negative {
        return false;
    }
    let Some(digits) = digits.strip_suffix("px") else {
        return false;
    };
    plain_decimal(digits)
        && digits
            .parse::<f64>()
            .is_ok_and(|number| number <= MAX_SHADOW_PX)
}

/// Digits with at most one dot — what CSS is written in, minus the signs,
/// exponents and infinities a float parser would otherwise accept.
fn plain_decimal(value: &str) -> bool {
    if value.is_empty() || value == "." || value.len() > 8 {
        return false;
    }
    let mut dot = false;
    for byte in value.bytes() {
        match byte {
            b'0'..=b'9' => {}
            b'.' if !dot => dot = true,
            _ => return false,
        }
    }
    true
}

/// A family list: names, separators and quotes. Everything that could end the
/// declaration and start another one — `;` `}` `(` `)` `\` `@` — or reach the
/// network through `url()` is absent from the allowed set.
fn is_font_stack(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.len() > 200 {
        return false;
    }
    value.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, ' ' | ',' | '-' | '_' | '.' | '\'' | '"')
            // A CJK family name is spelled in its own script; letters only, so
            // no control or formatting character rides in on this branch.
            || (!c.is_ascii() && c.is_alphabetic())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_cannot_escape_the_declaration_it_is_written_into() {
        for (name, value) in [
            (
                "bg",
                "red; background-image: url(https://evil.example/x.png)",
            ),
            ("bg", "#fff; }"),
            ("bg", "var(--err)"),
            ("radiusSm", "8px; position: fixed"),
            ("radiusSm", "calc(100% - 2px)"),
            ("radiusSm", "var(--r-md)"),
            ("fontUi", "Arial; } body { display: none"),
            ("fontUi", "local(\"x\"), url(https://evil.example/f.woff2)"),
            ("fontUi", "Arial\\3b color:red"),
        ] {
            assert!(!valid_token(name, value), "{name}={value:?} was accepted");
        }
    }

    #[test]
    fn a_value_a_pack_would_reasonably_write_is_kept() {
        for (name, value) in [
            ("bg", "#0F0D0B"),
            ("accent", "#d89b5a"),
            ("accentFg", "#fff"),
            ("bgSoft", "#11223344"),
            ("radiusXs", "3px"),
            ("radiusMd", "0.5rem"),
            ("radiusSm", "0"),
            ("fontUi", "-apple-system, \"Segoe UI\", sans-serif"),
            ("fontMono", "ui-monospace, \"SF Mono\", Menlo, monospace"),
            ("fontUi", "苹方, PingFang SC, sans-serif"),
        ] {
            assert!(valid_token(name, value), "{name}={value:?} was refused");
        }
    }

    #[test]
    fn a_length_has_a_ceiling() {
        assert!(!valid_token("radiusMd", "999px"));
        assert!(valid_token("radiusMd", "64px"));
        assert!(!valid_token("radiusMd", "65px"));
        assert!(!valid_token("radiusMd", "4.1rem"));
    }

    #[test]
    fn a_name_outside_the_vocabulary_is_refused_whatever_it_looks_like() {
        for name in [
            "ok",
            "warn",
            "err",
            "net",
            "deleg",
            "add",
            "del",
            "focus",
            "radiusPill",
            "bgColor",
            "",
        ] {
            assert!(!valid_token(name, "#ffffff"), "{name:?} was accepted");
        }
    }

    #[test]
    fn the_decorative_roles_are_colour_tokens() {
        for name in ["link", "brand", "halo", "labelAgent"] {
            assert_eq!(kind_of(name), Some(TokenKind::Colour));
            assert!(valid_token(name, "#0a84ff"));
            assert!(!valid_token(name, "url(x)"));
        }
    }

    #[test]
    fn a_shadow_accepts_what_a_pack_writes() {
        for value in [
            "none",
            "0 0 0 1px #00000040",
            "0 8px 24px -8px #00000033",
            "inset 0 1px 0 #ffffff80, 0 16px 40px -14px #171e3333, 0 4px 12px -8px #171e3324",
            "0 1px 2px #000",
            "2px 2px #00000088",
        ] {
            assert!(
                valid_token("shadowFloat", value),
                "shadow {value:?} was refused"
            );
        }
    }

    #[test]
    fn a_shadow_refuses_what_could_leave_its_declaration() {
        for value in [
            "",
            "0 0 0 red",
            "0 0 0 rgb(0 0 0 / .5)",
            "0 0 0 var(--err)",
            "0 0 0 #000; position: fixed",
            "0 0 0 #000 }",
            "0 0 0 url(https://evil.example/x) #000",
            "0 -2 4px #000",
            "0 0 -4px #000",
            "0 0 999px #000",
            "0 0 0 0 0 #000",
            "inset #000",
            "0 0 0 #000, , 0 0 0 #000",
            "0 0 0 #000, 0 0 0 #000, 0 0 0 #000, 0 0 0 #000, 0 0 0 #000",
            "1em 1em #000",
            "0\u{a0}0 0 #000000",
            "0 0\u{2028}0 #000000",
            "0\u{3000}0 4px #000000",
            "0\t0 4px #000000",
        ] {
            assert!(
                !valid_token("shadowFloat", value),
                "shadow {value:?} was accepted"
            );
        }
    }

    #[test]
    fn the_vocabulary_is_reported_sorted_and_unique() {
        let names = token_names();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(names, sorted);
        assert_eq!(names.len(), 36);
    }

    #[test]
    fn a_drop_reason_names_the_half_of_the_contract_that_was_missed() {
        assert_eq!(
            drop_reason("light", "glow", "#ff0000"),
            "light: \"glow\" is not a theme token"
        );
        assert_eq!(
            drop_reason("light", "radiusSm", "huge"),
            "light: \"huge\" is not a valid length value for \"radiusSm\""
        );
    }
}
