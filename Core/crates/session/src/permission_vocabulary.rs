//! The tool names a saved permission rule can match, and the rules that can
//! match nothing. Go `internal/session/control/permission_vocabulary.go`.

use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::notice::LEVEL_WARN;
use reasonix_contract::eventwire::notice::code::PERMISSION_RULES_DORMANT;
use reasonix_contract::eventwire::notice_payload::{DormantPermissionRule, PermissionRulesDormant};
use reasonix_safety::permission::{RuleLists, Vocabulary};
use reasonix_tools::Registry;

use crate::turns::TurnController;

/// How many rules the notice text names before it counts the rest (Go
/// `dormantRulesShown`).
pub const SHOWN_RULES: usize = 3;

/// The saved rule lists as their file wrote them. Raw text, because the
/// judgment is about what a person typed: a re-rendered rule cannot say that.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedRules {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

impl SavedRules {
    /// One carrier for the three lists, so every composition root fills it the
    /// same way instead of restating the field names.
    pub fn from_lists(allow: &[String], ask: &[String], deny: &[String]) -> Self {
        Self {
            allow: allow.to_vec(),
            ask: ask.to_vec(),
            deny: deny.to_vec(),
        }
    }

    /// Whether any list holds a rule, so a carrier with nothing saved costs no
    /// walk over the vocabulary.
    pub fn is_empty(&self) -> bool {
        self.allow.is_empty() && self.ask.is_empty() && self.deny.is_empty()
    }

    fn lists(&self) -> RuleLists<'_> {
        RuleLists {
            allow: &self.allow,
            ask: &self.ask,
            deny: &self.deny,
        }
    }
}

/// Every tool name a rule can be matched against now: the live registry — the
/// same handle a turn executes against — plus the `use_capability` proxy, and
/// names in a connection namespace reported open rather than unknown (Go
/// `Controller.PermissionVocabulary`).
pub fn vocabulary(registry: &Registry) -> Vocabulary {
    let mut names = registry.all_names();
    let proxy = reasonix_tools::usecap::USE_CAPABILITY_TOOL_NAME;
    if !names.iter().any(|have| have == proxy) {
        names.push(proxy.to_owned());
    }
    Vocabulary {
        names,
        open: Some(Box::new(|name: &str| {
            reasonix_tools::is_connection_name(name)
        })),
    }
}

/// The saved rules no tool can match, in the order the gate reads the lists.
pub fn dormant_rules(v: &Vocabulary, saved: &SavedRules) -> Vec<DormantPermissionRule> {
    v.dormant_rules(&saved.lists())
        .into_iter()
        .map(|unknown| DormantPermissionRule {
            list: unknown.list,
            rule: unknown.rule,
            tool: unknown.tool,
        })
        .collect()
}

/// The notice's English wording: the first rules named, then how many more the
/// envelope carries (Go `reportDormantPermissionRules`).
pub fn dormant_notice_text(rules: &[DormantPermissionRule]) -> String {
    let shown: Vec<String> = rules
        .iter()
        .take(SHOWN_RULES)
        .map(|r| format!("{} {:?}", r.list, r.rule))
        .collect();
    let more = if rules.len() > SHOWN_RULES {
        format!(" and {} more", rules.len() - SHOWN_RULES)
    } else {
        String::new()
    };
    format!(
        "Permission rules that name no tool match nothing, so they do not protect anything: {}. A shell command is written Bash(command:*).",
        shown.join("; ") + &more
    )
}

impl TurnController {
    /// The vocabulary this runtime's live registry answers a rule against (Go
    /// `Controller.PermissionVocabulary`).
    pub fn permission_vocabulary(&self) -> Vocabulary {
        vocabulary(self.registry())
    }

    /// The rules in `saved` this runtime can never match, in gate order (Go
    /// `PermissionRules`' dormant half).
    pub fn dormant_permission_rules(&self, saved: &SavedRules) -> Vec<DormantPermissionRule> {
        dormant_rules(&self.permission_vocabulary(), saved)
    }

    /// Emits `permission_rules_dormant` over the rules this runtime matches
    /// none of, answering how many it named; nothing is emitted when the walk
    /// is empty (Go `reportDormantPermissionRules`).
    pub fn report_dormant_permission_rules(&self, saved: &SavedRules) -> usize {
        if saved.is_empty() {
            return 0;
        }
        let rules = self.dormant_permission_rules(saved);
        if rules.is_empty() {
            return 0;
        }
        let detail = PermissionRulesDormant {
            rules: rules.clone(),
        }
        .encode();
        self.emit_sink().emit(Event {
            kind: "notice".to_owned(),
            level: LEVEL_WARN.to_owned(),
            code: PERMISSION_RULES_DORMANT.to_owned(),
            text: dormant_notice_text(&rules),
            detail,
            ..Event::default()
        });
        rules.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(rules: &[(&str, &str)]) -> SavedRules {
        let mut out = SavedRules::default();
        for (list, rule) in rules {
            let target = match *list {
                "allow" => &mut out.allow,
                "ask" => &mut out.ask,
                _ => &mut out.deny,
            };
            target.push((*rule).to_owned());
        }
        out
    }

    #[test]
    fn the_carrier_reports_only_an_empty_save() {
        assert!(SavedRules::default().is_empty());
        assert!(!saved(&[("ask", "bash")]).is_empty());
    }

    #[test]
    fn a_saved_rule_walks_in_gate_order() {
        let v = Vocabulary {
            names: vec!["bash".to_owned()],
            open: None,
        };
        let got: Vec<(String, String)> = dormant_rules(
            &v,
            &saved(&[
                ("allow", "ghost_allow"),
                ("ask", "ghost_ask"),
                ("deny", "ghost_deny"),
            ]),
        )
        .into_iter()
        .map(|r| (r.list, r.tool))
        .collect();
        assert_eq!(
            got,
            vec![
                ("deny".to_owned(), "ghost_deny".to_owned()),
                ("ask".to_owned(), "ghost_ask".to_owned()),
                ("allow".to_owned(), "ghost_allow".to_owned()),
            ]
        );
    }

    #[test]
    fn the_text_names_three_rules_and_counts_the_rest() {
        let rules: Vec<DormantPermissionRule> = (0..5)
            .map(|i| DormantPermissionRule {
                list: "deny".to_owned(),
                rule: format!("ghost{i}"),
                tool: format!("ghost{i}"),
            })
            .collect();
        let text = dormant_notice_text(&rules);
        assert!(text.contains("\"ghost0\""), "{text}");
        assert!(text.contains("\"ghost2\""), "{text}");
        assert!(!text.contains("\"ghost3\""), "{text}");
        assert!(text.contains(" and 2 more"), "{text}");
    }
}
