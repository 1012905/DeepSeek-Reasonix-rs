//! modhost embedder registry (HOST-002).
//!
//! Go `internal/ext/modhost/source.go`: the Studio app exe the embedded module
//! host resolves against, and the environment the host read at start. An unset
//! embedder reports an empty path and an inherited environment; an explicit
//! empty path clears the registered embedder the same way.

use std::sync::{Mutex, OnceLock};

#[derive(Default, Clone)]
struct EmbedderState {
    path: String,
    environ: Vec<String>,
}

fn state() -> &'static Mutex<EmbedderState> {
    static STATE: OnceLock<Mutex<EmbedderState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(EmbedderState::default()))
}

/// Names the application binary this host runs inside, and the environment the
/// host read at start. An empty path clears the embedder; an empty environment
/// means the child inherits the parent's.
pub fn set_embedder(path: &str, environ: Vec<String>) {
    let mut state = state().lock().unwrap_or_else(|e| e.into_inner());
    state.path = path.trim().to_owned();
    state.environ = environ;
}

/// The embedder binary path, empty when none was registered.
pub fn embedder_path() -> String {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .path
        .clone()
}

/// The environment the host read at start, empty when inherited.
pub fn host_environ() -> Vec<String> {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .environ
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry is process-global, so tests that reset it must not overlap.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn the_registered_embedder_path_and_environment_round_trip() {
        let _serial = serial();
        set_embedder(
            "/Applications/Reasonix Studio.app/Contents/MacOS/Studio",
            vec!["A=1".into()],
        );
        assert_eq!(
            embedder_path(),
            "/Applications/Reasonix Studio.app/Contents/MacOS/Studio"
        );
        assert_eq!(host_environ(), vec!["A=1".to_string()]);
    }

    #[test]
    fn an_empty_path_clears_the_embedder_but_keeps_the_environment() {
        let _serial = serial();
        set_embedder("studio-app", vec!["B=2".into()]);
        set_embedder("", Vec::new());
        assert_eq!(embedder_path(), "");
        assert!(host_environ().is_empty());
    }

    #[test]
    fn a_second_set_replaces_the_first_registration() {
        let _serial = serial();
        set_embedder("first", vec!["X=1".into()]);
        set_embedder("second", vec!["Y=2".into(), "Z=3".into()]);
        assert_eq!(embedder_path(), "second");
        assert_eq!(host_environ(), vec!["Y=2".to_string(), "Z=3".to_string()]);
    }
}
