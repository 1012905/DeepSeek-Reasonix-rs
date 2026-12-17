use tui_input::{Chord, KeyCode, Modifiers, parse_chord};

use super::super::{Action, parse_action};

#[test]
fn files_actions_are_named_for_the_config() {
    for (name, action) in [
        ("files_refresh", Action::FilesRefresh),
        ("files_toggle_hidden", Action::FilesToggleHidden),
        ("files_toggle_changed", Action::FilesToggleChanged),
        ("files_open", Action::FilesOpen),
        ("files_reveal", Action::FilesReveal),
    ] {
        assert_eq!(parse_action(name), Some(action));
    }
}

#[test]
fn config_chords_parse_and_round_trip() {
    let chord = parse_chord("ctrl+shift+e").unwrap();
    assert_eq!(chord.code(), KeyCode::Char('e'));
    assert_eq!(
        chord.modifiers(),
        Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
        }
    );
    assert_eq!(chord.to_string(), "Ctrl+Shift+E");
    assert_eq!(
        parse_chord("alt+left").unwrap(),
        Chord::new(KeyCode::Left, Modifiers::alt())
    );
    assert_eq!(
        parse_chord("f8").unwrap(),
        Chord::new(KeyCode::F(8), Modifiers::NONE)
    );
    assert_eq!(parse_chord("space").unwrap().code(), KeyCode::Char(' '));
    assert!(parse_chord("ctrl+").is_err());
    assert!(parse_chord("ctrl+a+b").is_err());
    assert!(parse_chord("ctrl+nope").is_err());
    assert!(parse_chord("f25").is_err());
}

#[test]
fn config_action_names_cover_fieldless_actions() {
    assert_eq!(parse_action("send_prompt"), Some(Action::SendPrompt));
    assert_eq!(parse_action("quit"), Some(Action::Quit));
    assert_eq!(parse_action("switch_session"), None);
    assert_eq!(parse_action("stop_session"), None);
    assert_eq!(parse_action("open_request"), None);
    assert_eq!(parse_action("nope"), None);
}
