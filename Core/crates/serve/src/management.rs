use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use reasonix_contract::eventwire::event::Event;
use reasonix_session::management::{ManagementCommand, ManagementVerb, command_token};
use reasonix_session::notice;
use reasonix_session::turns::TurnController;
use reasonix_state::rescue::{RescueArgError, RescueTarget};

use crate::commands::SubmitTarget;
use crate::refuse::{Reason, refuse_response};

enum Outcome {
    Notices(Vec<String>),
    Refused(Response),
}

/// Go `s.submit`'s slash half: the three rebuild verbs are intercepted at the
/// HTTP handler (`settings_commands.go:14`), and the rest of the parsed verbs
/// answer from the controller's own notice machine, serialized against turn
/// admission so a reload never lands mid-turn.
pub(crate) async fn submit(target: &SubmitTarget, input: &str) -> Response {
    let ctrl = target
        .ctrl
        .as_ref()
        .expect("the submit route refuses without a controller");
    if let Some(response) = intercept(target, ctrl, input).await {
        return response;
    }
    match ctrl.while_idle(|| dispatch(ctrl, input)) {
        Ok(Outcome::Notices(lines)) => {
            for line in lines {
                emit_notice(ctrl, line);
            }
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

/// The three rebuild verbs Go answers before the controller sees the line. A
/// verb whose argument is empty belongs to the notice machine, as there.
async fn intercept(target: &SubmitTarget, ctrl: &TurnController, input: &str) -> Option<Response> {
    if let Some(command) = ManagementCommand::parse(input) {
        match command.verb {
            // Go matches the `/model` token alone: `/agent` shares the verb and
            // is the notice path there, too.
            ManagementVerb::Model if command.name == "/model" && !command.args.is_empty() => {
                return Some(crate::machine_settings::apply_model_reference(
                    &target.appearance,
                    command.args,
                ));
            }
            ManagementVerb::Effort if !command.args.is_empty() => {
                return Some(crate::settings_panes::apply_effort_level(
                    ctrl,
                    &target.appearance,
                    command.args,
                ));
            }
            _ => {}
        }
        return None;
    }
    // `/reload` names no controller verb: Go matches it at the transport layer.
    let (name, args) = command_token(input)?;
    if name != "/reload" || !args.is_empty() {
        return None;
    }
    Some(reload_extensions(target, ctrl).await)
}

/// Go `interceptSlash`'s reload arm: the same reloader
/// `POST /extensions/reload` drives, plus the notice the reference emits when
/// the runtime took it. A reload that refused answers the route's own codes.
async fn reload_extensions(target: &SubmitTarget, ctrl: &TurnController) -> Response {
    let runtime = target.plugins.clone();
    let outcome = tokio::task::spawn_blocking(move || runtime.reload_extensions())
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(()) => {
            emit_notice(ctrl, RUNTIME_RELOADED.to_owned());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => crate::plugin_routes::reload_refusal(err),
    }
}

/// Go `i18n.M.RuntimeReloaded`, the notice the reference emits with no build
/// generation to report.
const RUNTIME_RELOADED: &str = "runtime reloaded";

fn dispatch(ctrl: &TurnController, input: &str) -> Outcome {
    let Some(command) = ManagementCommand::parse(input) else {
        let name = input.split_whitespace().next().unwrap_or("/");
        return Outcome::Refused(crate::refuse::not_found("command", name));
    };
    if let Some(lines) = notice::notice(ctrl, &command) {
        return Outcome::Notices(lines);
    }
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
                Some(summary) => Outcome::Notices(vec![summary.summary()]),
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
                Ok(summary) => Outcome::Notices(vec![summary]),
                Err(response) => Outcome::Refused(response),
            }
        }
    }
}
