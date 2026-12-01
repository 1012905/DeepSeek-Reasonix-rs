use serde_json::{Map, Value};

use super::port::{MemoryExpiry, MemoryToolError};

pub(super) fn object(args: &Value) -> Result<Option<&Map<String, Value>>, MemoryToolError> {
    match args {
        Value::Object(fields) => Ok(Some(fields)),
        Value::Null => Ok(None),
        _ => Err(invalid("arguments must be an object or null")),
    }
}

pub(super) fn string(
    fields: Option<&Map<String, Value>>,
    name: &str,
) -> Result<String, MemoryToolError> {
    let mut value = String::new();
    if let Some(fields) = fields {
        for (key, candidate) in fields {
            if fold(key) != name {
                continue;
            }
            value = match candidate {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                _ => return Err(invalid(format!("field {name:?} must be a string or null"))),
            };
        }
    }
    Ok(value)
}

pub(super) fn integer(
    fields: Option<&Map<String, Value>>,
    name: &str,
) -> Result<i64, MemoryToolError> {
    let mut value = 0;
    if let Some(fields) = fields {
        for (key, candidate) in fields {
            if fold(key) != name {
                continue;
            }
            value = match candidate {
                Value::Null => 0,
                Value::Number(number) => number
                    .as_i64()
                    .ok_or_else(|| invalid(format!("field {name:?} must be an integer or null")))?,
                _ => {
                    return Err(invalid(format!(
                        "field {name:?} must be an integer or null"
                    )));
                }
            };
        }
    }
    Ok(value)
}

pub(super) fn boolean(
    fields: Option<&Map<String, Value>>,
    name: &str,
) -> Result<bool, MemoryToolError> {
    let mut value = false;
    if let Some(fields) = fields {
        for (key, candidate) in fields {
            if fold(key) != name {
                continue;
            }
            value = match candidate {
                Value::Null => false,
                Value::Bool(flag) => *flag,
                _ => return Err(invalid(format!("field {name:?} must be a boolean or null"))),
            };
        }
    }
    Ok(value)
}

pub(super) fn type_filter(value: &str) -> Result<Option<String>, MemoryToolError> {
    let value = value.trim().to_lowercase();
    if value.is_empty() {
        return Ok(None);
    }
    if matches!(
        value.as_str(),
        "user" | "feedback" | "project" | "reference"
    ) {
        Ok(Some(value))
    } else {
        Err(MemoryToolError::InvalidType)
    }
}

pub(super) fn scope_filter(value: &str) -> Result<Option<String>, MemoryToolError> {
    let value = value.trim().to_lowercase();
    if value.is_empty() {
        return Ok(None);
    }
    if matches!(value.as_str(), "project" | "global") {
        Ok(Some(value))
    } else {
        Err(MemoryToolError::InvalidScope)
    }
}

pub(super) fn expiry(value: &str) -> Result<MemoryExpiry, MemoryToolError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(MemoryExpiry::Preserve);
    }
    if value.eq_ignore_ascii_case("never") || value.eq_ignore_ascii_case("none") {
        return Ok(MemoryExpiry::Clear);
    }
    if valid_date(value) || valid_rfc3339(value) {
        Ok(MemoryExpiry::At(value.to_owned()))
    } else {
        Err(MemoryToolError::InvalidExpiry)
    }
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && decimal(&bytes[0..4]).is_some_and(|year| {
            valid_month_day(year, decimal(&bytes[5..7]), decimal(&bytes[8..10]))
        })
}

fn valid_rfc3339(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return false;
    }
    let Some(year) = decimal(&bytes[0..4]) else {
        return false;
    };
    let (Some(month), Some(day)) = (decimal(&bytes[5..7]), decimal(&bytes[8..10])) else {
        return false;
    };
    if !valid_month_day(year, Some(month), Some(day)) {
        return false;
    }
    let (Some(hour), Some(minute), Some(second)) = (
        decimal(&bytes[11..13]),
        decimal(&bytes[14..16]),
        decimal(&bytes[17..19]),
    ) else {
        return false;
    };
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let mut index = 19;
    if matches!(bytes[index], b'.' | b',') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    match bytes.get(index) {
        Some(b'Z') => index + 1 == bytes.len(),
        Some(b'+' | b'-') if index + 6 == bytes.len() => {
            let zone = &bytes[index + 1..];
            if zone[2] != b':' {
                return false;
            }
            let (Some(hours), Some(minutes)) = (decimal(&zone[0..2]), decimal(&zone[3..5])) else {
                return false;
            };
            // Go's RFC3339 parser accepts zone hours through 24 and minutes through 60.
            hours <= 24 && minutes <= 60
        }
        _ => false,
    }
}

fn valid_month_day(year: u32, month: Option<u32>, day: Option<u32>) -> bool {
    let (Some(month), Some(day)) = (month, day) else {
        return false;
    };
    let max = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => return false,
    };
    day >= 1 && day <= max
}

fn decimal(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    bytes.iter().try_fold(0_u32, |value, byte| {
        value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))
    })
}

fn fold(key: &str) -> String {
    key.chars()
        .map(|ch| match ch {
            'ſ' => 's',
            'K' => 'k',
            ch if ch.is_ascii() => ch.to_ascii_lowercase(),
            ch => ch,
        })
        .collect()
}

fn invalid(message: impl Into<String>) -> MemoryToolError {
    MemoryToolError::InvalidArguments(message.into())
}
