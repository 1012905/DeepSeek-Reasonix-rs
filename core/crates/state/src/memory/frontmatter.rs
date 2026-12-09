use std::collections::HashMap;

use yaml_rust2::parser::{Event, EventReceiver, Parser};
use yaml_rust2::scanner::{Scanner, Token, TokenType};

use super::model::trim_go_space_bytes;

#[derive(Debug, Default, Clone)]
struct Node {
    scalar: String,
    mapping: Option<Vec<(String, Node)>>,
    sequence: Option<Vec<Node>>,
}

impl Node {
    fn scalar(value: String) -> Self {
        Self {
            scalar: value,
            ..Self::default()
        }
    }

    fn mapping(fields: Vec<(String, Node)>) -> Self {
        Self {
            mapping: Some(fields),
            ..Self::default()
        }
    }

    fn sequence(items: Vec<Node>) -> Self {
        Self {
            sequence: Some(items),
            ..Self::default()
        }
    }
}

pub(crate) fn split_legacy(input: &[u8]) -> (HashMap<String, String>, Vec<u8>) {
    let normalized = normalize_crlf(input);
    let Some((raw, body)) = split_raw(&normalized) else {
        return (HashMap::new(), normalized);
    };
    if trim_go_space_bytes(raw).is_empty() {
        return (HashMap::new(), body.to_vec());
    }
    let Some(raw) = std::str::from_utf8(raw).ok() else {
        return (HashMap::new(), body.to_vec());
    };
    let Some(root) = parse(raw) else {
        return (HashMap::new(), body.to_vec());
    };
    let mut fields = HashMap::new();
    if let Some(mapping) = root.mapping {
        flatten(&mut fields, mapping);
    }
    (fields, body.to_vec())
}

fn normalize_crlf(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut offset = 0;
    while offset < input.len() {
        if input[offset] == b'\r' && input.get(offset + 1) == Some(&b'\n') {
            output.push(b'\n');
            offset += 2;
        } else {
            output.push(input[offset]);
            offset += 1;
        }
    }
    output
}

fn split_raw(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut offset = 0;
    let mut lines = input.split_inclusive(|byte| *byte == b'\n');
    let first = lines.next()?;
    if trim_go_space_bytes(first) != b"---" {
        return None;
    }
    let raw_start = first.len();
    offset += first.len();
    for line in lines {
        if trim_go_space_bytes(line) == b"---" {
            let raw = &input[raw_start..offset];
            return Some((
                raw.strip_suffix(b"\n").unwrap_or(raw),
                &input[offset + line.len()..],
            ));
        }
        offset += line.len();
    }
    None
}

fn parse(raw: &str) -> Option<Node> {
    // The event API identifies aliases by ordinal; Go exposes the anchor spelling.
    let anchor_names = scan_anchor_names(raw)?;
    let mut receiver = EventParser {
        frames: Vec::new(),
        root: None,
        anchor_names,
        valid: true,
    };
    Parser::new_from_str(raw).load(&mut receiver, false).ok()?;
    receiver.valid.then_some(receiver.root).flatten()
}

fn scan_anchor_names(raw: &str) -> Option<Vec<String>> {
    let mut scanner = Scanner::new(raw.chars());
    let mut names = Vec::new();
    loop {
        match scanner.next_token() {
            Ok(Some(Token(_, TokenType::Anchor(name)))) => names.push(name),
            Ok(Some(_)) => {}
            Ok(None) => return Some(names),
            Err(_) => return None,
        }
    }
}

enum Frame {
    Sequence {
        items: Vec<Node>,
    },
    Mapping {
        fields: Vec<(String, Node)>,
        key: Option<Node>,
    },
}

struct EventParser {
    frames: Vec<Frame>,
    root: Option<Node>,
    anchor_names: Vec<String>,
    valid: bool,
}

impl EventParser {
    fn complete(&mut self, node: Node) {
        if !self.valid {
            return;
        }
        match self.frames.last_mut() {
            None => {
                if self.root.replace(node).is_some() {
                    self.valid = false;
                }
            }
            Some(Frame::Sequence { items, .. }) => items.push(node),
            Some(Frame::Mapping { fields, key, .. }) => match key.take() {
                None => *key = Some(node),
                Some(key) => {
                    let name = normalize_key(&key.scalar);
                    if !name.is_empty() {
                        fields.push((name, node));
                    }
                }
            },
        }
    }

    fn close(&mut self, mapping: bool) {
        let frame = self.frames.pop();
        let node = match (frame, mapping) {
            (Some(Frame::Sequence { items, .. }), false) => Node::sequence(items),
            (Some(Frame::Mapping { fields, key, .. }), true) if key.is_none() => {
                Node::mapping(fields)
            }
            _ => {
                self.valid = false;
                return;
            }
        };
        self.complete(node);
    }
}

impl EventReceiver for EventParser {
    fn on_event(&mut self, event: Event) {
        if !self.valid {
            return;
        }
        match event {
            Event::Nothing
            | Event::StreamStart
            | Event::StreamEnd
            | Event::DocumentStart
            | Event::DocumentEnd => {}
            Event::Scalar(value, _, _, _) => self.complete(Node::scalar(value.trim().to_owned())),
            Event::SequenceStart(_, _) => self.frames.push(Frame::Sequence { items: Vec::new() }),
            Event::SequenceEnd => self.close(false),
            Event::MappingStart(_, _) => self.frames.push(Frame::Mapping {
                fields: Vec::new(),
                key: None,
            }),
            Event::MappingEnd => self.close(true),
            Event::Alias(anchor) => {
                let Some(name) = anchor
                    .checked_sub(1)
                    .and_then(|index| self.anchor_names.get(index))
                else {
                    self.valid = false;
                    return;
                };
                self.complete(Node::scalar(name.clone()));
            }
        }
    }
}

fn flatten(out: &mut HashMap<String, String>, fields: Vec<(String, Node)>) {
    for (key, node) in fields {
        if let Some(mapping) = node.mapping {
            flatten(out, mapping);
        } else if let Some(items) = node.sequence {
            let joined = items
                .iter()
                .filter(|item| !item.scalar.is_empty())
                .map(|item| item.scalar.clone())
                .collect::<Vec<_>>();
            if !joined.is_empty() {
                let joined = joined.join(", ");
                let value = if key == "argument-hint" {
                    format!("[{joined}]")
                } else {
                    joined
                };
                out.insert(key, value);
            }
        } else if !node.scalar.is_empty() {
            out.insert(key, node.scalar);
        }
    }
}

fn normalize_key(key: &str) -> String {
    key.trim().to_lowercase()
}
