//! The `/permissions` family's kernel producers, held at the composition root:
//! the saved rule text a runtime opens with, and taking back what a person
//! allowed — remembered in this workspace's grant record and granted for the
//! session on a prompt.

use std::path::Path;

use reasonix_serve::boot::reasonix_config::project_grants::{
    ProjectGrantStore, ProjectGrantsError,
};
use reasonix_session::controller::Controller;
use reasonix_session::permission_vocabulary::SavedRules;
use reasonix_session::turns::TurnController;

/// The configured rule text as the file wrote it (Go
/// `reportDormantPermissionRules` reading `cfg.Permissions`). The policy the
/// spec carries is parsed; the dormant walk reports what was typed.
pub fn saved_rules(config: &reasonix_serve::boot::Config) -> SavedRules {
    let permissions = &config.permissions;
    SavedRules {
        allow: permissions.allow.clone(),
        ask: permissions.ask.clone(),
        deny: permissions.deny.clone(),
    }
}

/// Why a remembered-rule revoke refused: the variant is the identity, so the
/// caller never reads the sentence (Go: the empty-root guard beside
/// `config.ErrProjectGrantsUnavailable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RememberedRevokeRefusal {
    /// No workspace or no rule was named, so nothing is recorded to remove.
    Incomplete,
    /// The grant record could not be read or written.
    Unavailable,
    /// The record holds a rule the store refuses to rewrite.
    InvalidRule { rule: String },
}

impl From<ProjectGrantsError> for RememberedRevokeRefusal {
    fn from(err: ProjectGrantsError) -> Self {
        match err {
            ProjectGrantsError::InvalidRule { rule } => Self::InvalidRule { rule },
            // Every other arm is the record itself: unreadable, unwritable, or
            // missing, which is one answer for the caller.
            _ => Self::Unavailable,
        }
    }
}

/// Removes one remembered allow rule for the controller's workspace and takes
/// back the matching same-session grant before a rebuild carries it forward
/// (Go `Controller.RevokeRememberedProjectRule`), answering how many grants it
/// removed. Taking permission away needs no write grant: it is always the
/// reader's to do.
pub fn revoke_remembered_project_rule(
    home: &Path,
    ctrl: &TurnController,
    rule: &str,
) -> Result<usize, RememberedRevokeRefusal> {
    let root = ctrl.workspace_root();
    let rule = rule.trim();
    if root.is_empty() || rule.is_empty() {
        return Err(RememberedRevokeRefusal::Incomplete);
    }
    let store = ProjectGrantStore::new(home);
    let outcome = store.update(&root, |mut grant| {
        grant.allow.retain(|saved| saved != rule);
        grant
    });
    let Err(err) = outcome else {
        return Ok(ctrl.revoke_session_grant(rule));
    };
    Err(err.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(rules: &[(&str, &str)]) -> reasonix_serve::boot::Config {
        let mut config = reasonix_serve::boot::Config::default();
        for (list, rule) in rules {
            let target = match *list {
                "allow" => &mut config.permissions.allow,
                "ask" => &mut config.permissions.ask,
                _ => &mut config.permissions.deny,
            };
            target.push((*rule).to_owned());
        }
        config
    }

    #[test]
    fn the_carrier_keeps_the_lists_apart_and_in_order() {
        let saved = saved_rules(&config(&[
            ("allow", "Bash(go test:*)"),
            ("ask", "Read(*.env)"),
            ("deny", "Bash(rm -rf:*)"),
        ]));
        assert_eq!(saved.allow, vec!["Bash(go test:*)".to_owned()]);
        assert_eq!(saved.ask, vec!["Read(*.env)".to_owned()]);
        assert_eq!(saved.deny, vec!["Bash(rm -rf:*)".to_owned()]);
        assert!(!saved.is_empty());
        assert!(saved_rules(&reasonix_serve::boot::Config::default()).is_empty());
    }

    #[test]
    fn an_unavailable_record_and_an_empty_rule_are_different_refusals() {
        assert_eq!(
            RememberedRevokeRefusal::from(ProjectGrantsError::Unavailable),
            RememberedRevokeRefusal::Unavailable
        );
        assert_eq!(
            RememberedRevokeRefusal::from(ProjectGrantsError::InvalidRule {
                rule: "bad rule".to_owned()
            }),
            RememberedRevokeRefusal::InvalidRule {
                rule: "bad rule".to_owned()
            }
        );
    }
}
