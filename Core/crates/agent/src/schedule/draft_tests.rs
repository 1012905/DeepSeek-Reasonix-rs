//! Draft normalisation cases (Go `runtime/scheduler/draft.go`, ported behaviour
//! tests; Go has no draft_test — the cases come from the anchors in the brief).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};

use reasonix_state::schedule::{CONFIRMED_BY_HUMAN, Model};

use super::draft::strip_verbatim;
use super::{Draft, DraftError};
use crate::schedule::facts::UserModels;

struct FakeModels {
    default: String,
    known: HashMap<String, Model>,
    load_fails: bool,
}

impl FakeModels {
    fn with(default: &str, known: &[(&str, &str)]) -> Self {
        Self {
            default: default.to_string(),
            known: known
                .iter()
                .map(|(p, m)| {
                    (
                        format!("{p}/{m}"),
                        Model {
                            provider: p.to_string(),
                            model: m.to_string(),
                            effort: String::new(),
                        },
                    )
                })
                .collect(),
            load_fails: false,
        }
    }
}

impl UserModels for FakeModels {
    fn default_reference(&self, _workspace: &str) -> Result<String, String> {
        if self.load_fails {
            return Err("the user configuration would not load".to_string());
        }
        Ok(self.default.clone())
    }

    fn resolve_reference(
        &self,
        _workspace: &str,
        reference: &str,
    ) -> Result<Option<Model>, String> {
        if self.load_fails {
            return Err("the user configuration would not load".to_string());
        }
        Ok(self.known.get(reference).cloned())
    }
}

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("agent-schedule-draft");
    fs::create_dir_all(&base).unwrap();
    let base = strip_verbatim(&fs::canonicalize(&base).unwrap());
    tempfile::Builder::new()
        .prefix(".tmpdraft")
        .tempdir_in(&base)
        .unwrap()
}

fn dir(root: &Path, name: &str) -> String {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path.to_string_lossy().into_owned()
}

fn draft_at(ws: &str) -> Draft {
    Draft {
        label: "morning".to_string(),
        every_sec: 7200,
        workspace: ws.to_string(),
        prompt: "summarize the TODOs".to_string(),
        ..Draft::default()
    }
}

fn models() -> FakeModels {
    FakeModels::with("local/fake-model", &[("local", "fake-model")])
}

fn at(ts: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(ts, 0).expect("fixture timestamp is in range")
}

#[test]
fn an_interval_draft_becomes_a_human_confirmed_request() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let req = draft_at(&ws)
        .request(std::slice::from_ref(&ws), &models())
        .unwrap();
    assert_eq!(req.label, "morning");
    assert_eq!(req.prompt, "summarize the TODOs");
    assert_eq!(req.confirmed_by, CONFIRMED_BY_HUMAN);
    assert_eq!(req.trigger.every_sec, 7200);
    assert_eq!(req.target.workspace, ws);
    assert_eq!(req.model.model, "fake-model");
}

#[test]
fn label_and_prompt_are_trimmed_to_their_substance() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let mut d = draft_at(&ws);
    d.label = "  spaced  ".to_string();
    d.prompt = "\tpadded\n".to_string();
    let req = d.request(&[ws], &models()).unwrap();
    assert_eq!(
        (req.label.as_str(), req.prompt.as_str()),
        ("spaced", "padded")
    );
}

#[test]
fn exactly_one_of_an_interval_and_a_time_may_be_set() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let empty = Draft {
        workspace: ws.clone(),
        ..Draft::default()
    };
    assert_eq!(
        empty
            .request(std::slice::from_ref(&ws), &models())
            .unwrap_err(),
        DraftError::Trigger
    );
    let both = Draft {
        at: at(4102444800),
        ..draft_at(&ws)
    };
    assert_eq!(
        both.request(&[ws], &models()).unwrap_err(),
        DraftError::Trigger
    );
}

#[test]
fn an_at_draft_carries_its_instant_as_the_trigger() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let when = at(4102444800);
    let d = Draft {
        every_sec: 0,
        at: when,
        ..draft_at(&ws)
    };
    let req = d.request(&[ws], &models()).unwrap();
    assert_eq!(req.trigger.at, when);
    assert!(req.trigger.kind == reasonix_state::schedule::TriggerKind::AT);
}

#[test]
fn a_folder_outside_the_trusted_list_is_refused_without_being_opened() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let untrusted = dir(tmp.path(), "untrusted");
    let missing = tmp.path().join("nope").to_string_lossy().into_owned();
    for (name, folder) in [
        ("untrusted", untrusted),
        ("parent", format!("{ws}/..")),
        ("relative", ".".to_string()),
        ("missing", missing),
        ("empty", String::new()),
        ("blank", "   ".to_string()),
    ] {
        assert_eq!(
            draft_at(&folder)
                .request(std::slice::from_ref(&ws), &models())
                .unwrap_err(),
            DraftError::FolderUnknown,
            "{name} was not refused as unknown"
        );
    }
}

#[test]
fn a_listed_folder_that_stopped_being_a_directory_is_refused_typed() {
    let tmp = tempdir();
    let gone = dir(tmp.path(), "gone");
    fs::remove_dir(&gone).unwrap();
    let res = draft_at(&gone).request(std::slice::from_ref(&gone), &models());
    assert!(matches!(res, Err(DraftError::Workspace { folder }) if folder == gone));
}

#[test]
fn the_folder_is_resolved_from_the_list_entry_not_the_draft_spelling() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let spelled = format!("{}/", ws.trim_end_matches(std::path::MAIN_SEPARATOR));
    let req = draft_at(&spelled)
        .request(std::slice::from_ref(&ws), &models())
        .unwrap();
    assert_eq!(req.target.workspace, ws);
}

#[test]
fn many_folders_match_their_own_entry() {
    let tmp = tempdir();
    let a = dir(tmp.path(), "a");
    let b = dir(tmp.path(), "b");
    let c = dir(tmp.path(), "c");
    let req = draft_at(&b)
        .request(&[a, b.clone(), c.clone()], &models())
        .unwrap();
    assert_eq!(req.target.workspace, b);
    assert_eq!(
        draft_at(&c).request(&[b], &models()).unwrap_err(),
        DraftError::FolderUnknown
    );
}

#[test]
fn a_blank_model_pins_the_default_and_an_unknown_one_is_typed() {
    let tmp = tempdir();
    let ws = dir(tmp.path(), "ws");
    let req = draft_at(&ws)
        .request(std::slice::from_ref(&ws), &models())
        .unwrap();
    assert_eq!(
        (req.model.provider.as_str(), req.model.model.as_str()),
        ("local", "fake-model")
    );
    let named = Draft {
        model: "local/fake-model".to_string(),
        ..draft_at(&ws)
    };
    assert!(named.request(std::slice::from_ref(&ws), &models()).is_ok());
    let unknown = Draft {
        model: "nobody/none".to_string(),
        ..draft_at(&ws)
    };
    let res = unknown
        .request(std::slice::from_ref(&ws), &models())
        .unwrap_err();
    assert!(matches!(res, DraftError::Model { .. }));
    assert_eq!(res.wire_code(), "schedule.model_unconfigured");
    let broken = FakeModels {
        load_fails: true,
        ..models()
    };
    let res = draft_at(&ws).request(&[ws], &broken).unwrap_err();
    assert!(matches!(res, DraftError::Model { .. }));
}
