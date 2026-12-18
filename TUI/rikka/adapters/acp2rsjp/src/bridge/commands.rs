//! `available_commands_update` → 命令目录

use agent_client_protocol_schema::v1::{AvailableCommand, AvailableCommandInput};

use crate::protocol::CommandSpec;

pub fn specs(commands: &[AvailableCommand]) -> Vec<CommandSpec> {
    commands
        .iter()
        .map(|command| CommandSpec {
            name: command.name.clone(),
            description: command.description.clone(),
            args_hint: command.input.as_ref().map(|input| match input {
                AvailableCommandInput::Unstructured(input) => input.hint.clone(),
                _ => String::new(),
            }),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstructured_input_becomes_args_hint() {
        let command = AvailableCommand::new("compact", "Compress context").input(
            AvailableCommandInput::Unstructured(
                agent_client_protocol_schema::v1::UnstructuredCommandInput::new("focus"),
            ),
        );
        let specs = specs(&[command, AvailableCommand::new("init", "Init")]);
        assert_eq!(specs[0].args_hint.as_deref(), Some("focus"));
        assert_eq!(specs[1].args_hint, None);
    }
}
