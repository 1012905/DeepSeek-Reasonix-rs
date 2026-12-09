use chrono::Utc;

use super::{
    Activation, Error, FactScope, Memory, Store, read, recall_index::recall_identity_keys,
    resolve_activation,
};

pub fn pinned_guidance(store: &Store) -> Result<Vec<Memory>, Error> {
    let mut output = Vec::new();
    let now = Utc::now();
    for directory in store.dirs() {
        if directory.as_os_str().is_empty() {
            continue;
        }
        for (path, _) in read::fact_entries(&directory)? {
            let Ok(Some(mut memory)) = read::load_memory(&path) else {
                continue;
            };
            if memory.scope.is_none() {
                memory.scope = Some(store.scope_for_dir(&directory));
            }
            if resolve_activation(&memory) != Activation::Pinned
                || memory.body.trimmed().is_empty()
                || expired(&memory, now)
            {
                continue;
            }
            output.push(memory);
        }
    }
    output.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(output)
}

pub fn pinned_guidance_for_project(store: &Store) -> Result<Vec<Memory>, Error> {
    let guidance = pinned_guidance(store)?;
    if guidance.is_empty() || store.dir.as_os_str().is_empty() {
        return Ok(guidance);
    }
    let now = Utc::now();
    let mut project_keys = std::collections::HashSet::new();
    for fact in store.list_all()? {
        if fact.resolved_scope() != FactScope::Project || expired(&fact, now) {
            continue;
        }
        for key in recall_identity_keys(&fact) {
            if !key.ends_with(':') {
                project_keys.insert(key);
            }
        }
    }
    Ok(guidance
        .into_iter()
        .filter(|fact| {
            fact.resolved_scope() != FactScope::Global
                || !recall_identity_keys(fact)
                    .iter()
                    .any(|key| project_keys.contains(key))
        })
        .collect())
}

fn expired(memory: &Memory, now: chrono::DateTime<Utc>) -> bool {
    memory.expires_at.is_some_and(|expiry| expiry <= now)
}
