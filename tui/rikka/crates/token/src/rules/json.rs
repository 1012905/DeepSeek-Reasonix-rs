use crate::cost::Cost;
use crate::rules::prose;

pub(crate) fn looks_like(text: &str) -> bool {
    let Some(first) = text.trim_start().as_bytes().first() else {
        return false;
    };
    matches!(first, b'{' | b'[') && parse(text).is_some()
}

pub(crate) fn estimate(text: &str) -> u64 {
    match parse(text) {
        Some(cost) => cost.finish(text.is_empty()),
        None => prose::estimate(text),
    }
}

fn parse(text: &str) -> Option<Cost> {
    let mut parser = Parser {
        text,
        pos: 0,
        cost: Cost::default(),
        ok: true,
        depth: 0,
    };
    parser.skip_ws();
    parser.value();
    if !parser.ok {
        return None;
    }
    parser.skip_ws();
    (parser.pos == text.len()).then_some(parser.cost)
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    cost: Cost,
    ok: bool,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn bump(&mut self, bytes: usize) {
        self.pos += bytes;
    }

    fn skip_ws(&mut self) {
        let start = self.pos;
        while self
            .text
            .as_bytes()
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1;
        }
        if self.pos == start {
            return;
        }
        let whitespace = &self.text[start..self.pos];
        let newlines = whitespace.bytes().filter(|byte| *byte == b'\n').count() as u64;
        let spaces = whitespace
            .bytes()
            .filter(|byte| matches!(byte, b' ' | b'\t'))
            .count() as u64;
        self.cost
            .add(newlines.div_ceil(2) * 1000 + spaces.saturating_mul(125));
    }

    fn value(&mut self) {
        if !self.ok {
            return;
        }
        if self.depth > 64 {
            self.ok = false;
            return;
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => {
                self.string();
            }
            Some(b't') => self.literal("true"),
            Some(b'f') => self.literal("false"),
            Some(b'n') => self.literal("null"),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.ok = false,
        }
    }

    fn object(&mut self) {
        self.bump(1);
        self.cost.add(1000);
        self.depth += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump(1);
            self.cost.add(1000);
            self.depth -= 1;
            return;
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') || !self.string() {
                self.ok = false;
                return;
            }
            self.cost.add(500);
            self.skip_ws();
            if self.peek() != Some(b':') {
                self.ok = false;
                return;
            }
            self.bump(1);
            self.value();
            if !self.ok {
                return;
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.bump(1);
                    self.cost.add(1000);
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        self.ok = false;
                        return;
                    }
                }
                Some(b'}') => {
                    self.bump(1);
                    self.cost.add(1000);
                    self.depth -= 1;
                    return;
                }
                _ => {
                    self.ok = false;
                    return;
                }
            }
        }
    }

    fn array(&mut self) {
        self.bump(1);
        self.cost.add(1000);
        self.depth += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump(1);
            self.cost.add(1000);
            self.depth -= 1;
            return;
        }
        loop {
            self.value();
            if !self.ok {
                return;
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.bump(1);
                    self.cost.add(1000);
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        self.ok = false;
                        return;
                    }
                }
                Some(b']') => {
                    self.bump(1);
                    self.cost.add(1000);
                    self.depth -= 1;
                    return;
                }
                _ => {
                    self.ok = false;
                    return;
                }
            }
        }
    }

    fn string(&mut self) -> bool {
        if self.peek() != Some(b'"') {
            return false;
        }
        self.bump(1);
        let content_start = self.pos;
        while self.pos < self.text.len() {
            let ch = self.text[self.pos..]
                .chars()
                .next()
                .expect("non-empty text");
            match ch {
                '\\' => {
                    self.pos += 1;
                    if let Some(next) = self.text[self.pos..].chars().next() {
                        self.pos += next.len_utf8();
                    }
                }
                '"' => {
                    self.cost.add(
                        string_content_cost(&self.text[content_start..self.pos])
                            .saturating_add(500),
                    );
                    self.pos += 1;
                    return true;
                }
                _ => self.pos += ch.len_utf8(),
            }
        }
        self.ok = false;
        false
    }

    fn number(&mut self) {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.bump(1);
        }
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.bump(1);
        }
        if self.peek() == Some(b'.') {
            self.bump(1);
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.bump(1);
            }
        }
        if self.peek().is_some_and(|byte| matches!(byte, b'e' | b'E')) {
            self.bump(1);
            if self.peek().is_some_and(|byte| matches!(byte, b'+' | b'-')) {
                self.bump(1);
            }
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.bump(1);
            }
        }
        let number = &self.text[start..self.pos];
        if number.is_empty() || number == "-" {
            self.ok = false;
            return;
        }
        self.cost.add(prose::number_cost(number));
    }

    fn literal(&mut self, literal: &str) {
        if self.text[self.pos..].starts_with(literal) {
            self.bump(literal.len());
            self.cost.add(1000);
        } else {
            self.ok = false;
        }
    }
}

fn string_content_cost(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let mut cost = 0u64;
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            if start < index {
                cost =
                    cost.saturating_add(prose::estimate(&text[start..index]).saturating_mul(1000));
            }
            cost = cost.saturating_add(1000);
            let escaped = &text[index + 1..];
            index += match escaped.chars().next() {
                Some('u')
                    if escaped.len() >= 5
                        && escaped.as_bytes()[1..5].iter().all(u8::is_ascii_hexdigit) =>
                {
                    6
                }
                Some(ch) => 1 + ch.len_utf8(),
                None => 1,
            };
            start = index;
        } else {
            let ch = text[index..].chars().next().expect("non-empty text");
            index += ch.len_utf8();
        }
    }
    if start < text.len() {
        cost = cost.saturating_add(prose::estimate(&text[start..]).saturating_mul(1000));
    }
    cost
}

#[cfg(test)]
mod tests {
    use super::looks_like;

    #[test]
    fn json_shape_is_recognized_without_a_parser() {
        assert!(looks_like("{\"a\": [1, 2, 3]}"));
        assert!(looks_like("[1, 2, true, null]"));
        assert!(looks_like("[1e10, -2.5E-3]"));
        assert!(looks_like("{}"));
        assert!(!looks_like("{a: 1}"));
        assert!(!looks_like("fn main() {}"));
    }
}
