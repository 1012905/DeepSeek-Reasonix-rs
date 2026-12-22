//! The one object reader this crate needs, and nothing else. `reasonix-remote`
//! declares no JSON dependency and may not add one on this lane's authority, so
//! the serve-state record — an object of strings, integers and one boolean —
//! gets a parser scoped to exactly that shape.
//!
//! It is a reader, not a library: a top-level array or scalar is a parse failure,
//! because no such record exists on this seam. A member of a shape this record
//! never carries — an array, an object, null, a fraction — decodes as absent, and
//! so does an unknown name, which is what lets a record written by a newer kernel
//! decode here.

/// One parsed JSON object, held as ordered (key, raw value) pairs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Object {
    members: Vec<(String, Value)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
    Other,
}

impl Object {
    /// Reads a top-level object, allowing the surrounding whitespace a file
    /// written by any of the record's producers can carry.
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        let text = String::from_utf8_lossy(data);
        let mut reader = Reader {
            bytes: text.as_bytes(),
            at: 0,
        };
        reader.skip_space();
        let object = reader.object()?;
        reader.skip_space();
        if reader.at != reader.bytes.len() {
            return Err("trailing bytes after the object".to_string());
        }
        Ok(object)
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        self.members.iter().find_map(|(name, value)| match value {
            Value::Str(text) if name == key => Some(text.as_str()),
            _ => None,
        })
    }

    /// An integer, accepting the exponent-free form JSON numbers arrive in.
    pub fn integer(&self, key: &str) -> Option<i64> {
        self.members.iter().find_map(|(name, value)| match value {
            Value::Int(number) if name == key => Some(*number),
            _ => None,
        })
    }

    pub fn boolean(&self, key: &str) -> Option<bool> {
        self.members.iter().find_map(|(name, value)| match value {
            Value::Bool(flag) if name == key => Some(*flag),
            _ => None,
        })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

/// The two structural bytes the reader branches on. Named so one spelling serves
/// both the entry test and the arm that consumes it.
const OPEN_BRACE: u8 = b'{';
const CLOSE_BRACE: u8 = b'}';

impl<'a> Reader<'a> {
    fn skip_space(&mut self) {
        while matches!(
            self.bytes.get(self.at),
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn object(&mut self) -> Result<Object, String> {
        if self.peek() != Some(OPEN_BRACE) {
            return Err("expected an object".to_string());
        }
        self.at += 1;
        let mut members = Vec::new();
        self.skip_space();
        if self.peek() == Some(CLOSE_BRACE) {
            self.at += 1;
            return Ok(Object { members });
        }
        loop {
            self.skip_space();
            let key = self.string()?;
            self.skip_space();
            if self.peek() != Some(b':') {
                return Err(format!("expected a colon after {key:?}"));
            }
            self.at += 1;
            self.skip_space();
            let value = self.value()?;
            members.push((key, value));
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Object { members });
                }
                _ => return Err("expected a comma or a closing brace".to_string()),
            }
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.peek() {
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Other),
            Some(b'[') => {
                self.at += 1;
                let mut depth = 1usize;
                while depth > 0 {
                    match self.peek() {
                        Some(b'[') => depth += 1,
                        Some(b']') => depth -= 1,
                        None => return Err("unterminated array".to_string()),
                        _ => {}
                    }
                    self.at += 1;
                }
                Ok(Value::Other)
            }
            Some(OPEN_BRACE) => {
                self.object()?;
                Ok(Value::Other)
            }
            Some(byte) if byte == b'-' || byte.is_ascii_digit() => self.number(),
            _ => Err("unexpected value".to_string()),
        }
    }

    fn literal(&mut self, word: &str, as_value: Value) -> Result<Value, String> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            return Ok(as_value);
        }
        Err(format!("expected {word}"))
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        let digits = self.at;
        while matches!(self.peek(), Some(byte) if byte.is_ascii_digit()) {
            self.at += 1;
        }
        if self.at == digits {
            return Err("a number with no digits".to_string());
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.at]).map_err(|e| e.to_string())?;
        // A fraction or exponent is not a shape this record uses; reading it as
        // absent keeps `pid` from silently becoming 0 through a wrong cast. The
        // tail has to be consumed here, or the caller reads it as a broken object.
        if matches!(self.peek(), Some(b'.') | Some(b'e') | Some(b'E')) {
            self.skip_number_tail();
            return Ok(Value::Other);
        }
        raw.parse::<i64>()
            .map(Value::Int)
            .map_err(|error| error.to_string())
    }

    fn skip_number_tail(&mut self) {
        while let Some(byte) = self.peek() {
            if !(byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-')) {
                break;
            }
            self.at += 1;
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected a string".to_string());
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err("unterminated string".to_string());
            };
            self.at += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => out.push(self.escape()?),
                _ => out.push_str(self.raw_char(byte)?),
            }
        }
    }

    /// Consumes one non-escape character. A lead byte says how long its UTF-8
    /// sequence is, so a path written by a shell that echoes one arrives whole.
    fn raw_char(&mut self, lead: u8) -> Result<&'a str, String> {
        let width = match lead {
            0x00..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            _ => 4,
        };
        let end = self.at + width - 1;
        if end > self.bytes.len() {
            return Err("truncated UTF-8 in a string".to_string());
        }
        let slice = &self.bytes[self.at - 1..end];
        self.at = end;
        std::str::from_utf8(slice).map_err(|e| e.to_string())
    }

    fn escape(&mut self) -> Result<char, String> {
        let byte = self.peek().ok_or_else(|| "dangling escape".to_string())?;
        self.at += 1;
        match byte {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\u{8}'),
            b'f' => Ok('\u{c}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.unicode(),
            _ => Err("unknown escape".to_string()),
        }
    }

    fn unicode(&mut self) -> Result<char, String> {
        let first = self.hex4()?;
        // A surrogate pair is how a non-BMP code point arrives from Go's encoder.
        if (0xdc00..0xe000).contains(&first) {
            return char::from_u32(first).ok_or_else(|| "lone low surrogate".to_string());
        }
        let high = if (0xd800..0xdc00).contains(&first) {
            if self.peek() != Some(b'\\') {
                return Err("high surrogate without a low one".to_string());
            }
            self.at += 1;
            if self.peek() != Some(b'u') {
                return Err("expected a second escape".to_string());
            }
            self.at += 1;
            Some(self.hex4()?)
        } else {
            None
        };
        let code = match high {
            Some(low) => 0x10000 + (((first - 0xd800) << 10) | (low.wrapping_sub(0xdc00) & 0x3ff)),
            None => first,
        };
        char::from_u32(code).ok_or_else(|| "escape names no code point".to_string())
    }

    fn hex4(&mut self) -> Result<u32, String> {
        if self.at + 4 > self.bytes.len() {
            return Err("truncated escape".to_string());
        }
        let raw =
            std::str::from_utf8(&self.bytes[self.at..self.at + 4]).map_err(|e| e.to_string())?;
        let value = u32::from_str_radix(raw, 16).map_err(|e| e.to_string())?;
        self.at += 4;
        Ok(value)
    }
}
