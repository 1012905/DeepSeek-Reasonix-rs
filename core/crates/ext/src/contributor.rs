//! The contributor seam (contract §18.26): one discovery source handing the
//! builder everything it currently provides, under a name a report can cite.
//!
//! Discovery and a source's own intra-source winner rules stay in the source;
//! a contributor only hands the resolved result over. `Contribute` must be
//! deterministic for fixed underlying state, because the builder stamps
//! per-contributor registration order and two builds over one state have to
//! freeze the same snapshot.

use crate::catalog::Contribution;

/// One source of contributions.
pub trait Contributor {
    /// The name diagnostics and contributor failures cite, and the default
    /// origin when a contribution leaves one unset.
    fn name(&self) -> &str;

    /// Everything this source currently provides, in the order it must be
    /// stamped.
    fn contribute(&mut self) -> Result<Vec<Contribution>, String>;
}

/// A contributor from a closure, which still has to be named: "the closure
/// passed at some call site" is useless in a conflict report.
pub struct ContributorFunc<F>
where
    F: FnMut() -> Result<Vec<Contribution>, String>,
{
    name: String,
    func: F,
}

impl<F> ContributorFunc<F>
where
    F: FnMut() -> Result<Vec<Contribution>, String>,
{
    /// A named closure contributor.
    pub fn new(name: impl Into<String>, func: F) -> Self {
        Self {
            name: name.into(),
            func,
        }
    }
}

impl<F> Contributor for ContributorFunc<F>
where
    F: FnMut() -> Result<Vec<Contribution>, String>,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn contribute(&mut self) -> Result<Vec<Contribution>, String> {
        (self.func)()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Payload;
    use crate::source::{ContributionSource, Scope};

    fn skill(id: &str, plugin: &str) -> Contribution {
        Contribution {
            kind: crate::catalog::ContributionKind::new("skill"),
            id: id.into(),
            source: ContributionSource {
                plugin_id: plugin.into(),
                origin: "plugin".into(),
                scope: Scope::new("plugin"),
                ..Default::default()
            },
            priority: 0,
            payload: Payload::Value(serde_json::json!({ "name": id })),
            order: 0,
        }
    }

    #[test]
    fn a_contributor_is_named_before_anything_is_asked_of_it() {
        let named = ContributorFunc::new("skill-store", || Ok(vec![skill("pdf", "acme")]));
        assert_eq!(named.name(), "skill-store");
        let empty = ContributorFunc::new("", || Ok(vec![]));
        assert_eq!(
            empty.name(),
            "",
            "the declared name is handed through, not defaulted"
        );
    }

    #[test]
    fn the_closure_hands_its_list_over_unchanged() {
        let want = vec![skill("pdf", "acme"), skill("csv", "")];
        let mut source = ContributorFunc::new("skills", {
            let want = want.clone();
            move || Ok(want.clone())
        });
        assert_eq!(source.contribute().unwrap(), want);
    }

    #[test]
    fn a_discovery_failure_reaches_the_caller_with_its_own_detail() {
        let mut source = ContributorFunc::new("skills", || Err("root unreadable".to_owned()));
        assert_eq!(
            source.contribute().unwrap_err(),
            "root unreadable",
            "the contributor layer wraps nothing: the builder names the source"
        );
    }

    #[test]
    fn fixed_state_contributes_the_same_list_every_time() {
        let mut source = {
            let records = vec![skill("pdf", "acme"), skill("csv", "acme")];
            ContributorFunc::new("skills", move || Ok(records.clone()))
        };
        let first = source.contribute().unwrap();
        let second = source.contribute().unwrap();
        assert_eq!(first, second, "two passes over one state agree");
        assert_eq!(
            first.iter().map(|ct| ct.id.as_str()).collect::<Vec<_>>(),
            vec!["pdf", "csv"],
            "the order the source resolved is the order the builder stamps"
        );
    }
}
