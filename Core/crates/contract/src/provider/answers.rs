//! Which job one provider wire answers (Go: `internal/contract/config`
//! `Answers` + `AnswersFor`). A decision-only wire is refused when a
//! conversation is opened on it, and the refusal keeps its typed identity
//! (`model.decision_only`) instead of reaching a frontend as prose.

use serde::{Deserialize, Serialize};

/// The job a provider protocol can serve (Go `config.Answers`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answers {
    /// Answers a conversation: every wire this build speaks but the decision
    /// source.
    #[default]
    Chat,
    /// Answers the decision job only (`typesafe`): its wire carries a
    /// structured verdict and cannot answer a conversation.
    Decision,
}

impl Answers {
    /// The wire spelling (Go `string(Answers)`).
    pub fn as_str(self) -> &'static str {
        match self {
            Answers::Chat => "chat",
            Answers::Decision => "decision",
        }
    }
}

/// What a configured provider kind answers (Go `config.AnswersFor`): the
/// decision source is the only kind that is not a conversation wire; every
/// other kind, including one this build does not know, answers chat.
pub fn answers_for_kind(kind: &str) -> Answers {
    if kind.eq_ignore_ascii_case("typesafe") {
        Answers::Decision
    } else {
        Answers::Chat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_decision_wire_is_the_only_kind_that_does_not_answer_chat() {
        assert_eq!(answers_for_kind("typesafe"), Answers::Decision);
        assert_eq!(answers_for_kind("TypeSafe"), Answers::Decision);
        assert_eq!(answers_for_kind("openai"), Answers::Chat);
        assert_eq!(answers_for_kind(""), Answers::Chat);
        assert_eq!(Answers::Chat.as_str(), "chat");
        assert_eq!(Answers::Decision.as_str(), "decision");
    }
}
