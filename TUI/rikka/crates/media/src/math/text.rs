//! LaTeX → Unicode linearization for the text path.
//!
//! The output is an approximation: layout engines are not involved, so nested
//! scripts fall back to `^{…}` / `_{…}` whenever a character has no Unicode
//! equivalent. Anything the parser cannot represent becomes `Unsupported`.

use std::collections::HashMap;
use std::sync::OnceLock;

use ratex_font::symbols::{self, Mode as SymbolMode};
use ratex_parser::parse_node::{AtomFamily, Mode, ParseNode};
use ratex_parser::unicode_sup_sub::unicode_sub_sup;
use unicode_width::UnicodeWidthChar;

use crate::math::{MATH_MAX_SOURCE_CHARS, MATH_TEXT_MAX_LINES};
use crate::{Artwork, MediaError, MediaErrorKind, MediaStyle, StyledLine, error_code};

const MAX_DEPTH: usize = 24;
const MAX_NODES: usize = 4096;
const MAX_OUTPUT: usize = 64 * 1024;

pub fn linearize(source: &str) -> Result<String, MediaError> {
    let source = source.trim();
    if source.is_empty() {
        return Err(unsupported(error_code::MATH_EMPTY));
    }
    if source.chars().count() > MATH_MAX_SOURCE_CHARS {
        return Err(unsupported(error_code::MATH_SOURCE_TOO_LONG));
    }
    let nodes = ratex_parser::parse(source).map_err(|error| {
        MediaError::new(MediaErrorKind::Parse, error_code::MATH_PARSE)
            .with_detail(error.to_string())
    })?;
    let mut render = Render::default();
    render.list(&nodes, 0)?;
    let text = render.out.trim().to_owned();
    if text.is_empty() {
        return Err(unsupported(error_code::MATH_EMPTY_CONTENT));
    }
    Ok(text)
}

/// Linearize and wrap into terminal rows. The last row is a dim ellipsis when
/// the source exceeds [`MATH_TEXT_MAX_LINES`].
pub fn artwork(source: &str, width: u16) -> Result<Artwork, MediaError> {
    let text = linearize(source)?;
    let width = usize::from(width.max(1));
    let (rows, truncated) = wrap(&text, width, MATH_TEXT_MAX_LINES);
    let mut lines: Vec<StyledLine> = rows
        .into_iter()
        .map(|text| StyledLine {
            text,
            style: MediaStyle::default(),
        })
        .collect();
    if truncated {
        lines.truncate(MATH_TEXT_MAX_LINES.saturating_sub(1));
        lines.push(StyledLine {
            text: "…".to_owned(),
            style: MediaStyle {
                bold: false,
                dim: true,
            },
        });
    }
    Ok(Artwork::Lines(lines))
}

fn unsupported(code: &'static str) -> MediaError {
    MediaError::new(MediaErrorKind::Unsupported, code)
}

#[derive(Default)]
struct Render {
    out: String,
    nodes: usize,
    /// Scripts and fraction operands must stay tight: a relation inside
    /// `x_{i=1}` has to remain mappable to `ᵢ₌₁`.
    compact: bool,
}

impl Render {
    fn tick(&mut self, depth: usize) -> Result<(), MediaError> {
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes > MAX_NODES {
            return Err(unsupported(error_code::MATH_TOO_MANY_NODES));
        }
        if depth > MAX_DEPTH {
            return Err(unsupported(error_code::MATH_TOO_DEEP));
        }
        if self.out.len() > MAX_OUTPUT {
            return Err(unsupported(error_code::MATH_OUTPUT_TOO_LONG));
        }
        Ok(())
    }

    fn list(&mut self, nodes: &[ParseNode], depth: usize) -> Result<(), MediaError> {
        for (index, node) in nodes.iter().enumerate() {
            let (before, after) = if self.compact {
                (false, false)
            } else {
                spacing(node)
            };
            if before && !self.out.ends_with(' ') && !self.out.is_empty() {
                self.out.push(' ');
            }
            self.node(node, depth + 1)?;
            if after && index + 1 < nodes.len() {
                self.out.push(' ');
            }
        }
        Ok(())
    }

    fn node(&mut self, node: &ParseNode, depth: usize) -> Result<(), MediaError> {
        self.tick(depth)?;
        match node {
            ParseNode::Atom { text, mode, .. }
            | ParseNode::MathOrd { text, mode, .. }
            | ParseNode::TextOrd { text, mode, .. }
            | ParseNode::OpToken { text, mode, .. }
            | ParseNode::AccentToken { text, mode, .. } => self.push_symbol(text, *mode),
            ParseNode::SpacingNode { .. } => self.out.push(' '),
            ParseNode::Kern { dimension, .. } => {
                if dimension.number > 0.0 {
                    self.out.push(' ');
                }
            }
            ParseNode::OrdGroup { body, .. }
            | ParseNode::Styling { body, .. }
            | ParseNode::Sizing { body, .. }
            | ParseNode::MClass { body, .. }
            | ParseNode::Pmb { body, .. }
            | ParseNode::HBox { body, .. }
            | ParseNode::Text { body, .. }
            | ParseNode::Color { body, .. }
            | ParseNode::Href { body, .. }
            | ParseNode::Tag { body, .. }
            | ParseNode::Phantom { body, .. } => self.list(body, depth)?,
            ParseNode::SupSub { base, sup, sub, .. } => {
                if let Some(base) = base {
                    self.node(base, depth)?;
                }
                if let Some(sub) = sub {
                    let text = self.render_text(sub, depth)?;
                    self.out.push_str(&script(&text, false));
                }
                if let Some(sup) = sup {
                    let text = self.render_text(sup, depth)?;
                    self.out.push_str(&script(&text, true));
                }
            }
            ParseNode::GenFrac { numer, denom, .. } => {
                let numer = self.render_operand(numer, depth)?;
                let denom = self.render_operand(denom, depth)?;
                self.out.push_str(&numer);
                self.out.push('/');
                self.out.push_str(&denom);
            }
            ParseNode::Sqrt { body, index, .. } => {
                if let Some(index) = index {
                    let text = self.render_text(index, depth)?;
                    self.out.push_str(text.trim());
                }
                self.out.push('√');
                let body = self.render_text(body, depth)?;
                self.out.push('(');
                self.out.push_str(body.trim());
                self.out.push(')');
            }
            ParseNode::Accent { label, base, .. } | ParseNode::AccentUnder { label, base, .. } => {
                self.node(base, depth)?;
                if let Some(mark) = accent_mark(label) {
                    attach_combining(&mut self.out, mark);
                }
            }
            ParseNode::Op { name, body, .. } => {
                if let Some(body) = body {
                    self.list(body, depth)?;
                } else if let Some(name) = name {
                    let text = operator(name)
                        .ok_or_else(|| unsupported(error_code::MATH_UNSUPPORTED_OPERATOR))?;
                    self.out.push_str(text);
                } else {
                    return Err(unsupported(error_code::MATH_MISSING_OPERATOR));
                }
            }
            ParseNode::OperatorName { body, .. } => self.list(body, depth)?,
            ParseNode::LeftRight {
                body, left, right, ..
            } => {
                self.out.push_str(&delimiter(left));
                self.list(body, depth)?;
                self.out.push_str(&delimiter(right));
            }
            ParseNode::Middle { delim, .. } | ParseNode::DelimSizing { delim, .. } => {
                self.out.push_str(&delimiter(delim));
            }
            ParseNode::Overline { body, .. } => {
                self.node(body, depth)?;
                attach_combining(&mut self.out, '\u{0305}');
            }
            ParseNode::Underline { body, .. } => {
                self.node(body, depth)?;
                attach_combining(&mut self.out, '\u{0332}');
            }
            ParseNode::Array { body, .. } => {
                for (row_index, row) in body.iter().enumerate() {
                    if row_index > 0 {
                        self.out.push_str("; ");
                    }
                    for (cell_index, cell) in row.iter().enumerate() {
                        if cell_index > 0 {
                            self.out.push_str(", ");
                        }
                        self.node(cell, depth)?;
                    }
                }
            }
            ParseNode::Verb { body, .. } | ParseNode::Raw { string: body, .. } => {
                self.out.push_str(body);
            }
            ParseNode::Url { url, .. } => self.out.push_str(url),
            ParseNode::Infix { replace_with, .. } => self.out.push_str(replace_with),
            ParseNode::Cr { .. } => self.out.push('\n'),
            ParseNode::XArrow {
                label, body, below, ..
            } => {
                self.node(body, depth)?;
                self.out.push_str(" → ");
                self.out.push_str(label);
                if let Some(below) = below {
                    self.out.push('/');
                    self.node(below, depth)?;
                }
            }
            ParseNode::HorizBrace { label, base, .. } => {
                self.node(base, depth)?;
                self.out.push_str(label);
            }
            ParseNode::Lap { body, .. }
            | ParseNode::RaiseBox { body, .. }
            | ParseNode::VCenter { body, .. }
            | ParseNode::Enclose { body, .. }
            | ParseNode::VPhantom { body, .. }
            | ParseNode::Smash { body, .. }
            | ParseNode::Font { body, .. } => self.node(body, depth)?,
            ParseNode::MathChoice { display, .. } => self.list(display, depth)?,
            _ => return Err(unsupported(error_code::MATH_UNSUPPORTED_COMMAND)),
        }
        Ok(())
    }

    fn push_symbol(&mut self, text: &str, mode: Mode) {
        if let Some(codepoint) = symbol_codepoint(text, mode) {
            self.out.push(codepoint);
        } else {
            self.out.push_str(text);
        }
    }

    fn render_text(&mut self, node: &ParseNode, depth: usize) -> Result<String, MediaError> {
        let mut nested = Render {
            out: String::new(),
            nodes: self.nodes,
            compact: true,
        };
        nested.node(node, depth + 1)?;
        self.nodes = nested.nodes;
        Ok(nested.out)
    }

    fn render_operand(&mut self, node: &ParseNode, depth: usize) -> Result<String, MediaError> {
        let text = self.render_text(node, depth)?;
        let text = text.trim();
        if needs_parentheses(text) {
            Ok(format!("({text})"))
        } else {
            Ok(text.to_owned())
        }
    }
}

fn symbol_codepoint(text: &str, mode: Mode) -> Option<char> {
    if !text.starts_with('\\') {
        return None;
    }
    let mode = match mode {
        Mode::Math => SymbolMode::Math,
        Mode::Text => SymbolMode::Text,
    };
    symbols::get_symbol(text, mode)?.codepoint
}

fn spacing(node: &ParseNode) -> (bool, bool) {
    match node {
        ParseNode::Atom {
            family: AtomFamily::Rel,
            ..
        } => (true, true),
        ParseNode::Op { .. } | ParseNode::OperatorName { .. } => (false, true),
        ParseNode::SupSub {
            base: Some(base), ..
        } => (
            false,
            matches!(
                base.as_ref(),
                ParseNode::Op { .. } | ParseNode::OperatorName { .. }
            ),
        ),
        _ => (false, false),
    }
}

fn needs_parentheses(text: &str) -> bool {
    if text.chars().count() <= 1 {
        return false;
    }
    if text.starts_with('(') && text.ends_with(')') {
        return false;
    }
    text.chars().any(|ch| {
        matches!(
            ch,
            '+' | '-' | '−' | '*' | '/' | '=' | '<' | '>' | '≤' | '≥' | '≠' | ',' | ';' | ' '
        )
    })
}

fn attach_combining(out: &mut String, mark: char) {
    let end = out.trim_end().len();
    out.insert(end, mark);
}

fn script(text: &str, superscript: bool) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let tables = script_chars();
    let table = if superscript {
        &tables.superscript
    } else {
        &tables.subscript
    };
    let mapped: Option<String> = text
        .chars()
        .map(|ch| {
            // The parser table spells the minus sign as U+2212; map ASCII `-`
            // onto the same key so both spellings linearize alike.
            let key = if ch == '-' { '\u{2212}' } else { ch };
            table.get(&key).copied()
        })
        .collect();
    match mapped {
        Some(mapped) => mapped,
        None if superscript => format!("^{{{text}}}"),
        None => format!("_{{{text}}}"),
    }
}

/// ASCII → Unicode script characters, inverted once from the parser's own
/// table so linearization and `ratex-parser` share one vocabulary.
struct ScriptChars {
    superscript: HashMap<char, char>,
    subscript: HashMap<char, char>,
}

fn script_chars() -> &'static ScriptChars {
    static CHARS: OnceLock<ScriptChars> = OnceLock::new();
    CHARS.get_or_init(|| {
        let mut chars = ScriptChars {
            superscript: HashMap::new(),
            subscript: HashMap::new(),
        };
        for codepoint in 0..=char::MAX as u32 {
            let Some(ch) = char::from_u32(codepoint) else {
                continue;
            };
            let Some((ascii, is_subscript)) = unicode_sub_sup(ch) else {
                continue;
            };
            let mut ascii = ascii.chars();
            let Some(key) = ascii.next() else { continue };
            if ascii.next().is_some() {
                continue;
            }
            let table = if is_subscript {
                &mut chars.subscript
            } else {
                &mut chars.superscript
            };
            table.entry(key).or_insert(ch);
        }
        chars
    })
}

fn accent_mark(label: &str) -> Option<char> {
    Some(match label.trim_start_matches('\\') {
        "hat" => '\u{0302}',
        "bar" => '\u{0304}',
        "tilde" => '\u{0303}',
        "dot" => '\u{0307}',
        "ddot" => '\u{0308}',
        "check" => '\u{030C}',
        "acute" => '\u{0301}',
        "grave" => '\u{0300}',
        "breve" => '\u{0306}',
        "vec" | "overrightarrow" => '\u{20D7}',
        _ => return None,
    })
}

fn operator(name: &str) -> Option<&'static str> {
    Some(match name.trim_start_matches('\\') {
        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "oiint" => "∯",
        "oiiint" => "∰",
        "lim" => "lim",
        "limsup" => "lim sup",
        "liminf" => "lim inf",
        "max" => "max",
        "min" => "min",
        "sup" => "sup",
        "inf" => "inf",
        "det" => "det",
        "gcd" => "gcd",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "arcsin" => "arcsin",
        "arccos" => "arccos",
        "arctan" => "arctan",
        "sinh" => "sinh",
        "cosh" => "cosh",
        "tanh" => "tanh",
        "log" => "log",
        "ln" => "ln",
        "exp" => "exp",
        _ => return None,
    })
}

fn delimiter(text: &str) -> String {
    match text {
        "." => String::new(),
        "\\{" => "{".to_owned(),
        "\\}" => "}".to_owned(),
        "\\langle" => "⟨".to_owned(),
        "\\rangle" => "⟩".to_owned(),
        "\\lvert" | "\\rvert" | "\\vert" => "|".to_owned(),
        "\\lVert" | "\\rVert" | "\\Vert" => "‖".to_owned(),
        "\\lfloor" => "⌊".to_owned(),
        "\\rfloor" => "⌋".to_owned(),
        "\\lceil" => "⌈".to_owned(),
        "\\rceil" => "⌉".to_owned(),
        "\\uparrow" => "↑".to_owned(),
        "\\downarrow" => "↓".to_owned(),
        other => other.trim_start_matches('\\').to_owned(),
    }
}

/// Greedy hard wrap by display width. Whitespace before a break is dropped.
fn wrap(text: &str, width: usize, max_lines: usize) -> (Vec<String>, bool) {
    let sources: Vec<&str> = text.split('\n').collect();
    let mut rows = Vec::new();
    let mut truncated = false;
    for (index, source) in sources.iter().enumerate() {
        let mut row = String::new();
        let mut used = 0usize;
        let mut chars = source.chars().peekable();
        while let Some(ch) = chars.next() {
            let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + ch_width > width && !row.is_empty() {
                rows.push(std::mem::take(&mut row).trim_end().to_owned());
                used = 0;
                if rows.len() >= max_lines {
                    // `ch` was already taken from the iterator; it must count as
                    // dropped content or the tail vanishes without a marker.
                    truncated = !ch.is_whitespace()
                        || chars.any(|rest| !rest.is_whitespace())
                        || sources[index + 1..]
                            .iter()
                            .any(|line| !line.trim().is_empty());
                    return (rows, truncated);
                }
                if ch == ' ' {
                    continue;
                }
            }
            row.push(ch);
            used = used.saturating_add(ch_width);
        }
        rows.push(row.trim_end().to_owned());
        if rows.len() >= max_lines {
            truncated = sources[index + 1..]
                .iter()
                .any(|line| !line.trim().is_empty());
            return (rows, truncated);
        }
    }
    (rows, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn linear(source: &str) -> String {
        linearize(source).expect("must linearize")
    }

    #[test]
    fn fractions_and_roots_use_parentheses_only_when_needed() {
        assert_eq!(linear(r"\frac{a}{b}"), "a/b");
        assert_eq!(linear(r"\frac{a+b}{c}"), "(a+b)/c");
        assert_eq!(linear(r"\sqrt{x^2+y^2}"), "√(x²+y²)");
        assert_eq!(linear(r"\sqrt[3]{x}"), "3√(x)");
    }

    #[test]
    fn scripts_prefer_unicode_and_fall_back_to_braces() {
        assert_eq!(linear("x^2"), "x²");
        assert_eq!(linear("a_1"), "a₁");
        assert_eq!(linear("x^{n+1}"), "xⁿ⁺¹");
        assert_eq!(linear(r"x^{i\alpha}"), r"x^{iα}");
        assert_eq!(linear(r"\lim_{x \to 0} f"), r"lim_{x→0} f");
    }

    #[test]
    fn operators_relations_and_arrays_linearize() {
        assert_eq!(linear(r"\sum_{i=1}^{n} i"), "∑ᵢ₌₁ⁿ i");
        assert_eq!(linear(r"a \le b"), "a ≤ b");
        assert_eq!(
            linear(r"\begin{bmatrix} a & b \\ c & d \end{bmatrix}"),
            "[a, b; c, d]"
        );
    }

    #[test]
    fn accents_attach_to_the_base() {
        assert_eq!(linear(r"\hat{x}"), "x\u{0302}");
    }

    #[test]
    fn spacing_commands_linearize_instead_of_falling_back() {
        assert_eq!(
            linear(r"\int_{-\infty}^{\infty} e^{-x^2} \, dx = \sqrt{\pi}"),
            "∫_{-∞}^{∞} e^{-x²} dx = √(π)"
        );
        assert_eq!(linear(r"a\,b"), "a b");
        assert_eq!(linear(r"a\!b"), "ab");
    }

    #[test]
    fn unsupported_or_broken_sources_report_errors() {
        assert!(linearize(r"\frac").is_err());
    }

    #[test]
    fn text_artwork_wraps_and_truncates() {
        let source = (0..40).map(|_| "x").collect::<Vec<_>>().join("+");
        let Artwork::Lines(lines) = artwork(&source, 5).unwrap() else {
            panic!("text path must produce lines");
        };
        assert_eq!(lines.len(), MATH_TEXT_MAX_LINES);
        assert!(lines.last().unwrap().style.dim);
        assert_eq!(lines.last().unwrap().text, "…");
    }

    #[test]
    fn wrap_reports_the_dropped_tail_instead_of_losing_it_silently() {
        let (rows, truncated) = wrap("abcdef", 5, 1);
        assert_eq!(rows, vec!["abcde"]);
        assert!(truncated, "the overflow character must be reported");

        let (rows, truncated) = wrap("abcde", 5, 1);
        assert_eq!(rows, vec!["abcde"]);
        assert!(!truncated, "an exact fit is not truncated");
    }

    #[test]
    fn narrow_formulas_wrap_at_the_requested_width() {
        let Artwork::Lines(lines) = artwork(r"\frac{a+b}{c}", 8).unwrap() else {
            panic!("text path must produce lines");
        };
        assert!(
            lines
                .iter()
                .all(|line| UnicodeWidthStr::width(line.text.as_str()) <= 8)
        );
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn math_text_goldens_fit_40_80_120_columns() {
        const SOURCE: &str = r"\sum_{i=1}^{n} \frac{a_i+b_i}{c_i+d_i} + \sqrt{x^2+y^2} + \frac{\alpha_i-\beta_i}{\gamma_i+\delta_i} + \frac{\epsilon_i+\zeta_i}{\eta_i+\theta_i} + \frac{\kappa_i-\lambda_i}{\mu_i+\nu_i} + \frac{\pi_i+\rho_i}{\sigma_i+\tau_i}";
        const GOLDEN_40: &[&str] = &[
            "∑ᵢ₌₁ⁿ (aᵢ+bᵢ)/(cᵢ+dᵢ)+√(x²+y²)+(αᵢ-βᵢ)/(",
            "γᵢ+δᵢ)+(ϵᵢ+ζᵢ)/(ηᵢ+θᵢ)+(κᵢ-λᵢ)/(μᵢ+νᵢ)+(",
            "πᵢ+ρᵢ)/(σᵢ+τᵢ)",
        ];
        const GOLDEN_80: &[&str] = &[
            "∑ᵢ₌₁ⁿ (aᵢ+bᵢ)/(cᵢ+dᵢ)+√(x²+y²)+(αᵢ-βᵢ)/(γᵢ+δᵢ)+(ϵᵢ+ζᵢ)/(ηᵢ+θᵢ)+(κᵢ-λᵢ)/(μᵢ+νᵢ)+(",
            "πᵢ+ρᵢ)/(σᵢ+τᵢ)",
        ];
        const GOLDEN_120: &[&str] = &[
            "∑ᵢ₌₁ⁿ (aᵢ+bᵢ)/(cᵢ+dᵢ)+√(x²+y²)+(αᵢ-βᵢ)/(γᵢ+δᵢ)+(ϵᵢ+ζᵢ)/(ηᵢ+θᵢ)+(κᵢ-λᵢ)/(μᵢ+νᵢ)+(πᵢ+ρᵢ)/(σᵢ+τᵢ)",
        ];
        for (width, expected) in [(40u16, GOLDEN_40), (80, GOLDEN_80), (120, GOLDEN_120)] {
            let Artwork::Lines(lines) = artwork(SOURCE, width).unwrap() else {
                panic!("text path must produce lines");
            };
            let rows: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
            assert_eq!(rows, expected, "width {width}");
            assert!(
                rows.iter()
                    .all(|row| UnicodeWidthStr::width(*row) <= usize::from(width)),
                "width {width}"
            );
            assert!(
                !lines.last().unwrap().style.dim,
                "the golden source must not be truncated at width {width}"
            );
        }
    }
}
