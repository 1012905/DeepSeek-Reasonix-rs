//! The `/permissions` family's composition-root producer: the saved rule text a
//! runtime opens with. What a person allowed is taken back at the mounted seam
//! (`reasonix_serve::permissions::revoke_remembered_project_rule`), because the
//! two halves it spends — the workspace grant record and the session broker —
//! are both already in that crate's reach.

use reasonix_session::permission_vocabulary::SavedRules;

/// The configured rule text as the file wrote it (Go
/// `reportDormantPermissionRules` reading `cfg.Permissions`). The policy the
/// spec carries is parsed; the dormant walk reports what was typed.
pub fn saved_rules(config: &reasonix_serve::boot::Config) -> SavedRules {
    let permissions = &config.permissions;
    SavedRules::from_lists(&permissions.allow, &permissions.ask, &permissions.deny)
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
}
