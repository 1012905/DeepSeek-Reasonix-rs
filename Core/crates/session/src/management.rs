use reasonix_state::rescue::{RescueArgError, RescueTarget, parse_legacy_rescue_args};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagementVerb {
    Model,
    Preset,
    Remote,
    Provider,
    Memory,
    Feedback,
    Peers,
    Migrate,
    Skills,
    Plugins,
    ReloadCommands,
    Hooks,
    Mcp,
    Effort,
    Forget,
    Rename,
    Sandbox,
    OutputStyle,
    ReasoningLanguage,
    Language,
    Currency,
    AskTimeout,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ManagementCommand<'a> {
    pub verb: ManagementVerb,
    pub name: &'a str,
    pub args: &'a str,
}

impl<'a> ManagementCommand<'a> {
    pub fn parse(input: &'a str) -> Option<Self> {
        let input = input.trim();
        let end = input.find(char::is_whitespace).unwrap_or(input.len());
        let name = &input[..end];
        let verb = match name {
            "/agent" | "/model" => ManagementVerb::Model,
            "/preset" | "/work-mode" | "/profile" => ManagementVerb::Preset,
            "/remote" => ManagementVerb::Remote,
            "/provider" => ManagementVerb::Provider,
            "/memory" => ManagementVerb::Memory,
            "/feedback" => ManagementVerb::Feedback,
            "/peer" | "/peers" => ManagementVerb::Peers,
            "/migrate" | "/migration" => ManagementVerb::Migrate,
            "/skill" | "/skills" => ManagementVerb::Skills,
            "/plugin" | "/plugins" => ManagementVerb::Plugins,
            "/reload-cmd" => ManagementVerb::ReloadCommands,
            "/hooks" => ManagementVerb::Hooks,
            "/mcp" => ManagementVerb::Mcp,
            "/effort" => ManagementVerb::Effort,
            "/forget" => ManagementVerb::Forget,
            "/rename" => ManagementVerb::Rename,
            "/sandbox" => ManagementVerb::Sandbox,
            "/output-style" | "/output-styles" => ManagementVerb::OutputStyle,
            "/reasoning-language" => ManagementVerb::ReasoningLanguage,
            "/language" => ManagementVerb::Language,
            "/currency" => ManagementVerb::Currency,
            "/ask-timeout" => ManagementVerb::AskTimeout,
            _ => return None,
        };
        Some(Self {
            verb,
            name,
            args: input[end..].trim(),
        })
    }

    pub fn rescue_target(&self) -> Result<RescueTarget, RescueArgError> {
        parse_legacy_rescue_args(self.args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_an_exact_token_and_aliases_share_the_verb() {
        for name in ["/migrate", "/migration"] {
            let input = format!(" {name}\t--from 'old home' ");
            let command = ManagementCommand::parse(&input).unwrap();
            assert_eq!(command.verb, ManagementVerb::Migrate);
            assert_eq!(
                command.rescue_target(),
                Ok(RescueTarget::FromDir("old home".to_owned()))
            );
        }
        for input in ["/migrate-more", "say /migrate", "/MIGRATE", "/"] {
            assert!(ManagementCommand::parse(input).is_none());
        }
    }
}
