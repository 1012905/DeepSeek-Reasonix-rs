//! The catalog one store answers: built-ins first, then every declaration the
//! two scopes hold, with unreadable ones reported instead of dropped (Go
//! `internal/state/agentpreset/catalog.go`).

use std::collections::BTreeMap;
use std::fs;
use std::io;

use reasonix_contract::agentcomposition::{self as composition, Diagnostic, Version};

use super::store::{PresetError, Store, builtins, sealed};

reasonix_contract::go_struct! {
    /// Go `agentpreset.Choice`: one module a preset may select, with what its
    /// own source says it is for.
    pub struct Choice : ChoiceWire {
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::null_default"
        )]
        pub id: String,
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::null_default",
            skip_serializing_if = "String::is_empty"
        )]
        pub description: String,
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::null_default",
            skip_serializing_if = "String::is_empty"
        )]
        pub source: String,
    }
}

reasonix_contract::go_struct! {
    /// Go `agentpreset.Catalog`, the body `GET /agent-presets` answers.
    pub struct Catalog : CatalogWire {
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::go_vec"
        )]
        pub presets: Vec<Version>,
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::null_default"
        )]
        pub default: String,
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::go_vec"
        )]
        pub diagnostics: Vec<Diagnostic>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        pub modules: Option<BTreeMap<String, Vec<Choice>>>,
    }
}

/// Go `Store.List`.
pub(super) fn list(store: &Store) -> Result<Catalog, PresetError> {
    let mut out = Catalog {
        presets: Vec::new(),
        default: String::new(),
        diagnostics: Vec::new(),
        modules: None,
    };
    out.default = store.default_id()?;
    for definition in builtins() {
        out.presets.push(sealed(definition.clone()));
    }
    for project in [false, true] {
        if project && !store.has_workspace() {
            continue;
        }
        for name in definitions(store, project)? {
            let id = format!("{}:{name}", if project { "project" } else { "user" });
            match store.get(&id) {
                Ok(version) => out.presets.push(version),
                Err(source) => out.diagnostics.push(Diagnostic {
                    code: "agent_composition.invalid".to_owned(),
                    module: id,
                    detail: source.to_string(),
                }),
            }
        }
    }
    out.presets
        .sort_by(|left, right| left.definition.id.cmp(&right.definition.id));
    if store.get(&out.default).is_err() {
        out.diagnostics.push(Diagnostic {
            code: composition::UNAVAILABLE_CODE.to_owned(),
            module: out.default.clone(),
            detail: "The selected default is unavailable. Select an available default explicitly."
                .to_owned(),
        });
    }
    Ok(out)
}

/// Go's `os.ReadDir(scope definitions)`: directories and non-JSON names are not
/// presets, and the walk order is the name order.
fn definitions(store: &Store, project: bool) -> Result<Vec<String>, PresetError> {
    let dir = store.definitions_dir(project);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(PresetError::Io {
                op: "read preset definitions",
                path: dir,
                source,
            });
        }
    };
    let mut listed = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| PresetError::Io {
            op: "read preset definitions",
            path: dir.clone(),
            source,
        })?;
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".json") {
            listed.push(stem.to_owned());
        }
    }
    listed.sort();
    Ok(listed)
}
