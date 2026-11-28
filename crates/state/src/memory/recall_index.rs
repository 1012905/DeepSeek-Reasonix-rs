use std::collections::{BTreeMap, BTreeSet};

use super::error::{Error, FactReadError};
use super::model::{Memory, normalize_subject_key, resolve_activation};
use super::paths::slug;
use super::retrieval::{Counts, FieldedDoc, Tokens, go_lower, is_digit, is_letter};
use super::{Activation, FactScope, Store};

#[derive(Clone, Debug)]
pub(super) struct AutoRecallDoc {
    pub(super) memory: Memory,
    pub(super) text: String,
    pub(super) counts: BTreeMap<String, usize>,
    pub(super) main_counts: BTreeMap<String, usize>,
    pub(super) main_length: usize,
    pub(super) alias_counts: BTreeMap<String, usize>,
    pub(super) alias_length: usize,
}

#[derive(Clone, Debug)]
pub struct RecallIndex {
    pub(super) docs: Vec<AutoRecallDoc>,
    pub(super) fielded: Vec<FieldedDoc>,
    pub(super) links: BTreeMap<String, f64>,
    pub(super) unreadable: Vec<FactReadError>,
}

fn retrieval_body(memory: &Memory) -> String {
    String::from_utf8_lossy(memory.body.as_bytes()).into_owned()
}

fn search_text(memory: &Memory) -> String {
    [
        memory.name.as_str(),
        memory.title.as_str(),
        memory.description.as_str(),
        memory.keywords.as_str(),
        retrieval_body(memory).as_str(),
    ]
    .join("\n")
}

fn main_text(memory: &Memory) -> String {
    [
        memory.name.as_str(),
        memory.title.as_str(),
        memory.description.as_str(),
        memory.galaxy.as_str(),
        retrieval_body(memory).as_str(),
    ]
    .join("\n")
}

pub fn build_recall_index(store: &Store) -> Result<Option<RecallIndex>, Error> {
    let report = store.list_active()?;
    let memories = recall_memories(report.facts);
    if memories.is_empty() && report.unreadable.is_empty() {
        return Ok(None);
    }
    let mut index = RecallIndex {
        docs: Vec::new(),
        fielded: Vec::with_capacity(memories.len()),
        links: store.co_use_links(),
        unreadable: report.unreadable,
    };
    for memory in memories {
        let body = retrieval_body(&memory);
        index.fielded.push(FieldedDoc::new(
            memory.id.clone(),
            [
                ("name", memory.name.as_str()),
                ("title", memory.title.as_str()),
                ("keywords", memory.keywords.as_str()),
                ("subject", memory.subject_key.as_str()),
                ("description", memory.description.as_str()),
                ("body", body.as_str()),
            ],
        ));
        let text = search_text(&memory);
        let terms = Tokens(&text);
        if terms.is_empty() {
            continue;
        }
        let main_terms = Tokens(&main_text(&memory));
        let alias_terms = Tokens(&memory.keywords);
        index.docs.push(AutoRecallDoc {
            counts: Counts(&terms),
            main_length: main_terms.len(),
            memory,
            text,
            main_counts: Counts(&main_terms),
            alias_counts: Counts(&alias_terms),
            alias_length: alias_terms.len(),
        });
    }
    Ok(Some(index))
}

pub(super) fn recall_memories(all: Vec<Memory>) -> Vec<Memory> {
    let mut project = Vec::new();
    let mut global = Vec::new();
    for memory in all {
        if resolve_activation(&memory) == Activation::Pinned {
            continue;
        }
        if memory.resolved_scope() == FactScope::Project {
            project.push(memory);
        } else {
            global.push(memory);
        }
    }
    let mut seen = BTreeSet::new();
    for memory in &project {
        seen.extend(recall_identity_keys(memory));
    }
    let mut out = project;
    for memory in global {
        let keys = recall_identity_keys(&memory);
        if keys.iter().any(|key| seen.contains(key)) {
            continue;
        }
        seen.extend(keys);
        out.push(memory);
    }
    out
}

pub(super) fn recall_identity_keys(memory: &Memory) -> Vec<String> {
    let mut keys = vec![
        format!("id:{}", memory.id.trim()),
        format!("name:{}", slug(&memory.name)),
    ];
    let title = memory
        .title
        .chars()
        .filter(|ch| is_letter(*ch) || is_digit(*ch))
        .map(go_lower)
        .collect::<String>();
    if !title.is_empty() {
        keys.push(format!("title:{title}"));
    }
    let subject = normalize_subject_key(&memory.subject_key);
    if !subject.is_empty() {
        keys.push(format!("subject:{subject}"));
    }
    keys
}
