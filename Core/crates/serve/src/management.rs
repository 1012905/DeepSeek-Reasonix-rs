use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use reasonix_contract::eventwire::event::Event;
use reasonix_session::management::{ManagementCommand, ManagementVerb};
use reasonix_session::turns::TurnController;
use reasonix_state::rescue::{RescueArgError, RescueTarget};

use crate::refuse::{Reason, refuse_response};

enum Outcome {
    Notice(String),
    Refused(Response),
}

pub(crate) fn submit(ctrl: &TurnController, input: &str) -> Response {
    match ctrl.while_idle(|| dispatch(ctrl, input)) {
        Ok(Outcome::Notice(text)) => {
            emit_notice(ctrl, text);
            StatusCode::ACCEPTED.into_response()
        }
        Ok(Outcome::Refused(response)) => response,
        Err(_) => crate::refuse::session_busy(),
    }
}

/// One rescue line on the runtime's own sink: the progress notices and the
/// final summary travel the same face the turn machine's notices use.
fn emit_notice(ctrl: &TurnController, text: String) {
    ctrl.emit_sink().emit(Event {
        kind: "notice".to_owned(),
        level: "info".to_owned(),
        text,
        ..Default::default()
    });
}

fn dispatch(ctrl: &TurnController, input: &str) -> Outcome {
    let Some(command) = ManagementCommand::parse(input) else {
        let name = input.split_whitespace().next().unwrap_or("/");
        return Outcome::Refused(crate::refuse::not_found("command", name));
    };
    match command.verb {
        ManagementVerb::Migrate => migrate(ctrl, &command),
        _ => Outcome::Refused(unavailable(command.name)),
    }
}

fn unavailable(name: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(
            crate::refuse::INTERNAL_FAILED,
            "the management handler is not bound to this runtime",
        )
        .with_param("command", name),
    )
}

fn migrate(ctrl: &TurnController, command: &ManagementCommand<'_>) -> Outcome {
    let target = match command.rescue_target() {
        Ok(target) => target,
        Err(RescueArgError::MissingSource) => {
            return Outcome::Refused(crate::refuse::missing_field("path"));
        }
        Err(_) => return Outcome::Refused(crate::refuse::bad_value("option", &["--from"])),
    };
    match target {
        // The bound producer owns all three halves; only an unbound runtime has
        // no counts to report, and it refuses instead of answering a zero.
        RescueTarget::Default => {
            match ctrl.run_legacy_rescue(&mut |line| emit_notice(ctrl, line.to_owned())) {
                Some(summary) => Outcome::Notice(summary.summary()),
                None => Outcome::Refused(unavailable(command.name)),
            }
        }
        RescueTarget::FromDir(picked) => {
            let dir = ctrl
                .session_dir_cell()
                .lock()
                .expect("session directory lock")
                .clone();
            if dir.is_empty() {
                return Outcome::Refused(refuse_response(
                    StatusCode::BAD_REQUEST,
                    &Reason::new(
                        crate::refuse::SESSION_BAD_PATH,
                        "this runtime has no session directory",
                    ),
                ));
            }
            match crate::session_import::rescue_into(&picked, std::path::Path::new(&dir)) {
                Ok(summary) => Outcome::Notice(summary),
                Err(response) => Outcome::Refused(response),
            }
        }
    }
}
