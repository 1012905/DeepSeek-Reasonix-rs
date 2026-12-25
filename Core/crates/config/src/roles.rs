//! Which model takes which job: the `[agent]` role table, the answers each role's
//! model must produce, and the per-profile subagent overrides.
//!
//! Parity target: `internal/frontend/serve/roles.go`'s config half plus
//! `internal/assembly/boot`'s `SubagentModelKeys` / `SubagentModelOverrides` /
//! `subagentModelRef`. The routes, their grants, the wire shape, and the runtime
//! rebuild stay at the mount; what is decided here is which stored field answers a
//! role and which file holds an override.

use std::collections::BTreeMap;

use crate::agent::AgentSection;
use crate::model::Config;
use crate::roots::RootEnv;
use crate::save::SaveError;

/// What a role's model produces (`config.Answers`, protocol.go:66-69).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answers {
    /// Holds a conversation.
    Chat,
    /// Answers a declared question set.
    Decision,
}

impl Answers {
    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            Answers::Chat => "chat",
            Answers::Decision => "decision",
        }
    }
}

/// `AnswersFor` (protocol.go:74): the wire decides, and a kind nobody knows keeps
/// the answer every wire before decision backends produced.
pub fn answers_for_kind(kind: &str) -> Answers {
    // protocol.go:59's aliases all resolve to wires that answer chat, so the
    // decision wire is the only one that can change this answer.
    if kind.trim().eq_ignore_ascii_case("typesafe") {
        Answers::Decision
    } else {
        Answers::Chat
    }
}

/// One model-routing role: `roleFields` (roles.go:29-36), which names a role only
/// once the kernel reads a field for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Planner,
    Subagent,
    Guardian,
    Vision,
    Decision,
    Title,
}

impl Role {
    /// The table in declaration order, so a projection is reproducible; Go reads a
    /// map and the wire is an object, so no order is contractual.
    pub const ALL: [Role; 6] = [
        Role::Planner,
        Role::Subagent,
        Role::Guardian,
        Role::Vision,
        Role::Decision,
        Role::Title,
    ];

    /// The wire name and the config key the role answers to.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Planner => "planner",
            Role::Subagent => "subagent",
            Role::Guardian => "guardian",
            Role::Vision => "vision",
            Role::Decision => "decision",
            Role::Title => "title",
        }
    }

    /// The role a request names, trimmed as `setRole` trims before its map read
    /// (roles.go:177-182). `web_search` is not a role here: the handler routes it to
    /// the controller before consulting the table (roles.go:178).
    pub fn parse(raw: &str) -> Option<Role> {
        let name = raw.trim();
        Role::ALL.into_iter().find(|role| role.as_str() == name)
    }

    /// `roleAnswers` (roles.go:40): what this role's model must produce.
    pub fn answers(self) -> Answers {
        match self {
            Role::Decision => Answers::Decision,
            _ => Answers::Chat,
        }
    }

    /// The field whose value answers this role (`roleFields`' one read).
    fn field(self, agent: &AgentSection) -> &String {
        match self {
            Role::Planner => &agent.planner_model,
            Role::Subagent => &agent.subagent_model,
            Role::Guardian => &agent.guardian_model,
            Role::Vision => &agent.vision_model,
            Role::Decision => &agent.decision_model,
            Role::Title => &agent.title_model,
        }
    }

    /// The same field as a write, so the table cannot drift from what it reports.
    fn field_mut(self, agent: &mut AgentSection) -> &mut String {
        match self {
            Role::Planner => &mut agent.planner_model,
            Role::Subagent => &mut agent.subagent_model,
            Role::Guardian => &mut agent.guardian_model,
            Role::Vision => &mut agent.vision_model,
            Role::Decision => &mut agent.decision_model,
            Role::Title => &mut agent.title_model,
        }
    }
}

/// The role → model table `GET /roles` renders (roles.go:137-140): every role is a
/// row, and an unset one reads empty rather than missing.
pub fn role_models(agent: &AgentSection) -> BTreeMap<&'static str, String> {
    Role::ALL
        .into_iter()
        .map(|role| (role.as_str(), role.field(agent).trim().to_owned()))
        .collect()
}

/// One role assignment (`*field(edit) = ref`, roles.go:220), stored trimmed. An empty
/// reference is a legal answer — it un-assigns the role (roles.go:193, :197) — and
/// reference validation is the caller's, needing the catalog this crate does not own.
pub fn set_role_model(agent: &mut AgentSection, role: Role, reference: &str) {
    *role.field_mut(agent) = reference.trim().to_owned();
}

/// Which file holds an override (`roleOverride.Scope`, roles.go:55-60); only the
/// user's can be cleared through the role surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrideScope {
    User,
    Project,
}

impl OverrideScope {
    /// The wire word.
    pub fn as_str(self) -> &'static str {
        match self {
            OverrideScope::User => "user",
            OverrideScope::Project => "project",
        }
    }
}

/// One `subagent_models` entry that outranks the global subagent model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleOverride {
    /// The profile name the entry is keyed by.
    pub key: String,
    /// The model reference, as trimmed at read time.
    pub model: String,
    /// The layer that declared it.
    pub scope: OverrideScope,
}

/// What one profile's override map says: no key, a key that declares no model, or
/// a key that does. `Blank` and `Absent` are different acts — an entry that
/// overrides nothing is still an entry someone wrote (roles.go:75, :107-108).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideDeclaration<'a> {
    /// No spelling of the profile is in the map.
    Absent,
    /// A spelling is declared and its value is blank.
    Blank,
    /// A spelling declares this model.
    Set(&'a str),
}

/// `SubagentModelKeys` (boot.go:192): the exact name first, then its underscore and
/// hyphen variants, deduplicated. Every surface that reads or clears these maps
/// iterates the same keys, or an alias entry survives a delete.
pub fn subagent_model_keys(profile: &str) -> Vec<String> {
    let name = profile.trim();
    if name.is_empty() {
        return Vec::new();
    }
    let mut keys = vec![name.to_owned()];
    for alias in [name.replace('-', "_"), name.replace('_', "-")] {
        if !keys.contains(&alias) {
            keys.push(alias);
        }
    }
    keys
}

/// `firstConfigured` (subagent_config.go:194) read as three answers rather than
/// two, across every spelling of the profile.
pub fn subagent_override<'a>(agent: &'a AgentSection, profile: &str) -> OverrideDeclaration<'a> {
    let mut declared = false;
    for key in subagent_model_keys(profile) {
        let Some(value) = agent.subagent_models.get(&key) else {
            continue;
        };
        let model = value.trim();
        if !model.is_empty() {
            return OverrideDeclaration::Set(model);
        }
        declared = true;
    }
    if declared {
        OverrideDeclaration::Blank
    } else {
        OverrideDeclaration::Absent
    }
}

/// `subagentModelRef` (boot.go:146): the profile's entry, then the skill's own
/// declared model, then `agent.subagent_model`. The skill model arrives as a
/// parameter because the registry that owns it is not this crate.
pub fn resolve_subagent_model(agent: &AgentSection, profile: &str, declared: &str) -> String {
    if let OverrideDeclaration::Set(model) = subagent_override(agent, profile) {
        return model.to_owned();
    }
    let declared = declared.trim();
    if declared.is_empty() {
        agent.subagent_model.trim().to_owned()
    } else {
        declared.to_owned()
    }
}

/// `roleOverrides` (roles.go:65-81): the entries that win over what the role table
/// reports for the subagent role, in key order, each with the layer that declares it.
pub fn role_overrides(effective: &AgentSection, user: &AgentSection) -> Vec<RoleOverride> {
    effective
        .subagent_models
        .iter()
        .filter_map(|(key, model)| {
            let model = model.trim();
            if model.is_empty() {
                return None;
            }
            // The scope read is the exact key (roles.go:75), so a profile the user
            // file declares under its other spelling still reads as the project's.
            let held_by_user = user
                .subagent_models
                .get(key)
                .is_some_and(|value| !value.trim().is_empty());
            Some(RoleOverride {
                key: key.clone(),
                model: model.to_owned(),
                scope: if held_by_user {
                    OverrideScope::User
                } else {
                    OverrideScope::Project
                },
            })
        })
        .collect()
}

/// Only the subagent role has an override map, so any other name answers unknown
/// even when it is a real role (roles.go:99).
fn require_subagent(role: &str) -> Result<(), RolesError> {
    if Role::parse(role) == Some(Role::Subagent) {
        Ok(())
    } else {
        Err(RolesError::UnknownRole {
            role: role.to_owned(),
        })
    }
}

/// Removes one profile's entry under every spelling it answers to (roles.go:106-112),
/// answering `OverrideNotInUserConfig` when the layer holds no spelling at all.
pub fn clear_subagent_override(
    role: &str,
    user: &mut AgentSection,
    key: &str,
) -> Result<Vec<String>, RolesError> {
    require_subagent(role)?;
    let removed: Vec<String> = subagent_model_keys(key)
        .into_iter()
        .filter(|entry| user.subagent_models.remove(entry).is_some())
        .collect();
    if removed.is_empty() {
        return Err(RolesError::OverrideNotInUserConfig {
            key: key.to_owned(),
        });
    }
    Ok(removed)
}

/// The same clear against the user file (roles.go:103-119). The grant, the edit lock,
/// and the rebuild are the mount's: Go holds all three in the handler (roles.go:87,
/// :103, :124).
pub fn clear_subagent_override_file(
    binding: &RootEnv,
    role: &str,
    key: &str,
) -> Result<Vec<String>, RolesError> {
    require_subagent(role)?;
    let path = binding.user_config_path();
    let mut edit = Config::load_for_edit(&path);
    let removed = clear_subagent_override(role, &mut edit.agent, key)?;
    edit.save_to_in(binding, &path)?;
    Ok(removed)
}

/// Why a role read or write did not land. The three outcomes a caller must tell
/// apart; `Unreachable` carries the load or save identity that produced it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RolesError {
    /// Nothing in the role table answers this name.
    #[error("no such role: {role}")]
    UnknownRole { role: String },
    /// The profile declares no entry in the user config to remove.
    #[error("that entry is not in the user config: {key}")]
    OverrideNotInUserConfig { key: String },
    /// The user config could not be read or written.
    #[error(transparent)]
    Unreachable(#[from] SaveError),
}

#[cfg(test)]
mod tests {
    use super::{
        Answers, OverrideDeclaration, OverrideScope, Role, RolesError, answers_for_kind,
        clear_subagent_override, clear_subagent_override_file, resolve_subagent_model, role_models,
        role_overrides, set_role_model, subagent_model_keys, subagent_override,
    };
    use crate::agent::AgentSection;
    use crate::model::Config;
    use crate::paths::DirEnv;
    use crate::roots::RootEnv;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn agent_with(models: &[(&str, &str)]) -> AgentSection {
        AgentSection {
            subagent_models: models
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            ..Default::default()
        }
    }

    fn owned(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// An isolated home binding; a test never reads or writes the process roots.
    fn binding(home: &Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert(
                "APPDATA".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        RootEnv {
            env: DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn fixture(body: &str) -> (tempfile::TempDir, RootEnv, PathBuf) {
        let dir = tempfile::tempdir().expect("test temp dir");
        let home = dir.path().join("home");
        fs::create_dir_all(&home).expect("test home");
        let binding = binding(&home);
        let path = binding.user_config_path();
        assert!(path.starts_with(&home), "fixture escaped the test home");
        fs::create_dir_all(path.parent().expect("config dir")).expect("fixture dir");
        fs::write(&path, body).expect("write fixture config");
        (dir, binding, path)
    }

    #[test]
    fn the_role_table_is_the_six_fields_the_kernel_reads() {
        assert_eq!(
            Role::ALL,
            [
                Role::Planner,
                Role::Subagent,
                Role::Guardian,
                Role::Vision,
                Role::Decision,
                Role::Title
            ]
        );
        let names: Vec<&str> = Role::ALL.iter().map(|role| role.as_str()).collect();
        assert_eq!(
            names,
            [
                "planner", "subagent", "guardian", "vision", "decision", "title"
            ]
        );
        for name in &names {
            assert_eq!(Role::parse(&format!(" {name} ")), Role::parse(name));
            assert_eq!(Role::parse(name).map(Role::as_str), Some(*name));
        }
        for raw in [
            "",
            "  ",
            "web_search",
            "PLANNER",
            "advisor",
            "recovery",
            "triage",
        ] {
            assert_eq!(Role::parse(raw), None, "raw = {raw:?}");
        }
    }

    #[test]
    fn only_the_decision_role_answers_a_question_set() {
        assert_eq!(Role::Decision.answers(), Answers::Decision);
        for role in [
            Role::Planner,
            Role::Subagent,
            Role::Guardian,
            Role::Vision,
            Role::Title,
        ] {
            assert_eq!(role.answers(), Answers::Chat, "role = {role:?}");
        }
        assert_eq!(Answers::Chat.as_str(), "chat");
        assert_eq!(Answers::Decision.as_str(), "decision");
    }

    #[test]
    fn an_unknown_wire_kind_still_answers_chat() {
        for kind in ["typesafe", "TYPESAFE", " typesafe "] {
            assert_eq!(answers_for_kind(kind), Answers::Decision, "kind = {kind:?}");
        }
        for kind in [
            "openai",
            "responses",
            "anthropic",
            "gemini",
            "dashscope-responses",
            "",
            "nonesuch",
        ] {
            assert_eq!(answers_for_kind(kind), Answers::Chat, "kind = {kind:?}");
        }
    }

    #[test]
    fn role_models_report_every_role_trimmed() {
        let agent = AgentSection {
            planner_model: "  deepseek/pro  ".to_owned(),
            decision_model: "typesafe/system-one".to_owned(),
            ..Default::default()
        };
        let models = role_models(&agent);
        assert_eq!(models.len(), 6);
        assert_eq!(models["planner"], "deepseek/pro");
        assert_eq!(models["decision"], "typesafe/system-one");
        for name in ["subagent", "guardian", "vision", "title"] {
            assert_eq!(
                models.get(name).map(String::as_str),
                Some(""),
                "name = {name}"
            );
        }
        assert_eq!(role_models(&AgentSection::default()).len(), 6);
    }

    #[test]
    fn writing_a_role_reads_back_through_the_table() {
        let mut agent = AgentSection::default();
        set_role_model(&mut agent, Role::Vision, "  deepseek/vl  ");
        assert_eq!(agent.vision_model, "deepseek/vl");
        assert_eq!(role_models(&agent)["vision"], "deepseek/vl");
        set_role_model(&mut agent, Role::Vision, "   ");
        assert!(agent.vision_model.is_empty());
    }

    #[test]
    fn a_profile_answers_to_both_of_its_spellings() {
        assert_eq!(
            subagent_model_keys("security-review"),
            owned(&["security-review", "security_review"])
        );
        assert_eq!(
            subagent_model_keys(" security_review "),
            owned(&["security_review", "security-review"])
        );
        assert_eq!(subagent_model_keys("review"), owned(&["review"]));
        assert_eq!(
            subagent_model_keys("a-b_c"),
            owned(&["a-b_c", "a_b_c", "a-b-c"])
        );
        assert!(subagent_model_keys("   ").is_empty());
    }

    #[test]
    fn an_override_outranks_the_profile_and_the_global_model() {
        let mut agent = agent_with(&[("review", "  override/m "), ("blank", "   ")]);
        agent.subagent_model = " global/m ".to_owned();
        assert_eq!(
            resolve_subagent_model(&agent, "review", "skill/m"),
            "override/m"
        );
        assert_eq!(
            resolve_subagent_model(&agent, "blank", "skill/m"),
            "skill/m"
        );
        assert_eq!(resolve_subagent_model(&agent, "blank", ""), "global/m");
        assert_eq!(
            resolve_subagent_model(&agent, "absent", "skill/m"),
            "skill/m"
        );
        assert_eq!(resolve_subagent_model(&agent, "absent", ""), "global/m");
        let aliased = agent_with(&[("security_review", "alias/m")]);
        assert_eq!(
            resolve_subagent_model(&aliased, "security-review", ""),
            "alias/m"
        );
    }

    #[test]
    fn blank_and_absent_overrides_are_different_choices() {
        let declared = agent_with(&[("review", ""), ("blank", "   "), ("security_review", "")]);
        assert_eq!(
            subagent_override(&declared, "absent"),
            OverrideDeclaration::Absent
        );
        assert_eq!(
            subagent_override(&declared, "review"),
            OverrideDeclaration::Blank
        );
        assert_eq!(
            subagent_override(&declared, "blank"),
            OverrideDeclaration::Blank
        );
        assert_eq!(
            subagent_override(&declared, "security-review"),
            OverrideDeclaration::Blank
        );
        let set = agent_with(&[("review", " override/m ")]);
        assert_eq!(
            subagent_override(&set, "review"),
            OverrideDeclaration::Set("override/m")
        );
        assert_eq!(
            subagent_override(&set, "  review  "),
            OverrideDeclaration::Set("override/m")
        );
    }

    #[test]
    fn override_rows_name_the_layer_that_declared_them() {
        let effective = agent_with(&[("b", " eff/b "), ("a", "eff/a"), ("empty", "  ")]);
        let user = agent_with(&[("a", "user/a"), ("empty", "user/e")]);
        let rows = role_overrides(&effective, &user);
        let pairs: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row.key.as_str(), row.model.as_str()))
            .collect();
        assert_eq!(pairs, [("a", "eff/a"), ("b", "eff/b")]);
        assert_eq!(rows[0].scope, OverrideScope::User);
        assert_eq!(rows[1].scope, OverrideScope::Project);
        assert_eq!(OverrideScope::User.as_str(), "user");
        assert_eq!(OverrideScope::Project.as_str(), "project");
        assert!(role_overrides(&AgentSection::default(), &user).is_empty());
        let alias_eff = agent_with(&[("x-y", "m")]);
        let alias_user = agent_with(&[("x_y", "m")]);
        assert_eq!(
            role_overrides(&alias_eff, &alias_user)[0].scope,
            OverrideScope::Project
        );
    }

    #[test]
    fn a_blank_entry_is_never_listed_yet_always_clearable() {
        let mut user = agent_with(&[("review", "   ")]);
        assert!(role_overrides(&user, &user).is_empty());
        assert_eq!(
            clear_subagent_override("subagent", &mut user, "review"),
            Ok(vec!["review".to_owned()])
        );
        assert!(user.subagent_models.is_empty());
        assert_eq!(
            clear_subagent_override("subagent", &mut user, "review"),
            Err(RolesError::OverrideNotInUserConfig {
                key: "review".to_owned()
            })
        );
    }

    #[test]
    fn clearing_removes_every_spelling_at_once() {
        let mut user = agent_with(&[
            ("security-review", "a/m"),
            ("security_review", "b/m"),
            ("other", "c/m"),
        ]);
        let removed =
            clear_subagent_override("subagent", &mut user, " security-review ").expect("cleared");
        assert_eq!(
            removed,
            vec!["security-review".to_owned(), "security_review".to_owned()]
        );
        assert_eq!(
            user.subagent_models
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["other"]
        );
    }

    #[test]
    fn an_unknown_role_answers_before_the_file_is_touched() {
        for role in ["", "web_search", "advisor", "PLANNER", "planner"] {
            let mut user = agent_with(&[("review", "m")]);
            assert_eq!(
                clear_subagent_override(role, &mut user, "review"),
                Err(RolesError::UnknownRole {
                    role: role.to_owned()
                }),
                "role = {role:?}"
            );
            assert_eq!(user.subagent_models.len(), 1, "role = {role:?}");
        }
        let (_dir, binding, path) =
            fixture("[agent]\nsubagent_models = { review = \"override/m\" }\n");
        assert_eq!(
            clear_subagent_override_file(&binding, "planner", "review"),
            Err(RolesError::UnknownRole {
                role: "planner".to_owned()
            })
        );
        assert!(fs::read_to_string(&path).unwrap().contains("override/m"));
    }

    #[test]
    fn a_cleared_override_reads_back_as_the_global_model() {
        let (_dir, binding, path) = fixture(
            "# my own note\nlanguage = \"en\"\nfuture_key = 7\n\n[agent]\n\
             subagent_model = \"global/m\"\nsubagent_models = { review = \"override/m\" }\n",
        );
        let before = Config::load_for_edit(&path);
        assert_eq!(
            resolve_subagent_model(&before.agent, "review", ""),
            "override/m"
        );
        assert_eq!(role_overrides(&before.agent, &before.agent).len(), 1);

        let removed = clear_subagent_override_file(&binding, "subagent", "review").expect("clear");
        assert_eq!(removed, vec!["review".to_owned()]);

        let saved = fs::read_to_string(&path).expect("read saved config");
        assert!(saved.contains("# my own note"), "comment lost:\n{saved}");
        assert!(
            saved.contains("future_key = 7"),
            "unknown key lost:\n{saved}"
        );
        assert!(
            !saved.contains("override/m"),
            "entry survived the clear:\n{saved}"
        );

        let after = Config::load_for_edit(&path);
        assert!(
            after.agent.subagent_models.is_empty(),
            "the next read contradicts the clear"
        );
        assert_eq!(
            resolve_subagent_model(&after.agent, "review", ""),
            "global/m"
        );
        assert_eq!(role_models(&after.agent)["subagent"], "global/m");
        assert!(role_overrides(&after.agent, &after.agent).is_empty());
        assert!(after.language == "en" && after.agent.subagent_model == "global/m");
    }
}
