//! The once-per-config release of the shipped desktop "auto" posture, recorded
//! by a marker file beside the user config
//! (`desktop_posture_upgrade.go`, docs/contracts/config.md §15.7).

use std::path::Path;

use chrono::{DateTime, Utc};

use crate::model::Config;

/// The marker's file name. Deliberately not `config_version`: versions 7–12
/// belong to the 1.x line's own upgrades, and a marker it read would make it
/// skip them.
pub const DESKTOP_POSTURE_RELEASED_FILE: &str = "desktop-posture-released.json";

/// The posture the shipped template wrote out, and which therefore cannot show
/// that anyone chose it.
const SHIPPED_DESKTOP_POSTURE: &str = "auto";

/// Why the posture release could not run. Each variant is the identity a
/// caller tells apart; the file is never rewritten on a refusal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PostureError {
    /// A blank path has no directory to record the release in.
    #[error("no config directory to record the posture release in")]
    NoConfigDir,
    /// The config could not be read, so nothing was decided from it.
    #[error("read config {path:?}: {message}")]
    Read { path: String, message: String },
    /// The config does not parse. Recovering to defaults here would overwrite a
    /// recoverable file, so the release declines (`LoadForEditReadOnlyStrict`).
    #[error("config {path:?}: {message}")]
    Decode { path: String, message: String },
    /// The released posture could not be written back.
    #[error("save config {path:?}: {message}")]
    Save { path: String, message: String },
    /// The marker could not be written, so the release runs again next startup.
    #[error("write desktop posture marker {path:?}: {message}")]
    Mark { path: String, message: String },
}

/// Where this config's release marker lives.
pub fn desktop_posture_marker_path(path: &Path) -> std::path::PathBuf {
    path.parent()
        .unwrap_or(path)
        .join(DESKTOP_POSTURE_RELEASED_FILE)
}

/// Whether this config already had its posture released.
pub fn desktop_posture_released(path: &Path) -> bool {
    std::fs::metadata(desktop_posture_marker_path(path)).is_ok()
}

/// Hands a written "auto" back to the derived default, once per config. Every
/// save used to write the shipped "auto" out, so a file holding it cannot show
/// that anyone chose it; a choice made after this ran is kept. Ask, YOLO and
/// values this build does not know stay as written.
///
/// The returned bool says the file was rewritten.
pub fn release_shipped_desktop_posture(path: &Path) -> Result<bool, PostureError> {
    if desktop_posture_released(path) {
        return Ok(false);
    }
    let mut released = false;
    if written_posture_is_shipped_auto(path)? {
        clear_written_posture(path)?;
        released = true;
    }
    mark_desktop_posture_released(path).map(|()| released)
}

/// Writes the marker: `{"released_at": <UTC>}` and a newline, atomically at
/// 0600 inside a 0700 directory.
pub fn mark_desktop_posture_released(path: &Path) -> Result<(), PostureError> {
    mark_desktop_posture_released_at(path, &Utc::now())
}

fn mark_desktop_posture_released_at(path: &Path, at: &DateTime<Utc>) -> Result<(), PostureError> {
    let name = path.to_string_lossy();
    if name.trim().is_empty() {
        return Err(PostureError::NoConfigDir);
    }
    let marker = desktop_posture_marker_path(path);
    let body = desktop_posture_marker_body(at);
    reasonix_core::fileutil::atomic_write_file(
        &marker,
        body.as_bytes(),
        crate::write::USER_CONFIG_PERM,
    )
    .map_err(|error| PostureError::Mark {
        path: marker.to_string_lossy().into_owned(),
        message: error.to_string(),
    })
}

/// The marker document. `released_at` is UTC with the nanosecond field trimmed
/// of its trailing zeros, which is how the reference marshals a `time.Time`.
pub fn desktop_posture_marker_body(at: &DateTime<Utc>) -> String {
    let mut body = serde_json::json!({ "released_at": rfc3339_nano_utc(at) }).to_string();
    body.push('\n');
    body
}

fn rfc3339_nano_utc(at: &DateTime<Utc>) -> String {
    let mut stamp = at.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = at.timestamp_subsec_nanos();
    if nanos != 0 {
        let trimmed = format!("{nanos:09}");
        stamp.push('.');
        stamp.push_str(trimmed.trim_end_matches('0'));
    }
    stamp.push('Z');
    stamp
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Reads the file's own `[desktop] default_tool_approval_mode`, raw. A missing
/// file holds no written posture; an unparseable one is refused rather than
/// recovered, because the recovered reading would then be saved over it.
fn config_for_posture_release(path: &Path) -> Result<Option<Config>, PostureError> {
    let bytes = match reasonix_core::fileencoding::read_file_utf8(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(PostureError::Read {
                path: path_text(path),
                message: error.to_string(),
            });
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Err(PostureError::Decode {
            path: path_text(path),
            message: "not valid UTF-8".to_owned(),
        });
    };
    match toml::from_str::<Config>(&text) {
        Ok(config) => Ok(Some(config)),
        Err(error) => Err(PostureError::Decode {
            path: path_text(path),
            message: error.to_string(),
        }),
    }
}

fn written_posture_is_shipped_auto(path: &Path) -> Result<bool, PostureError> {
    Ok(config_for_posture_release(path)?.is_some_and(|config| {
        config
            .desktop
            .default_tool_approval_mode
            .trim()
            .eq_ignore_ascii_case(SHIPPED_DESKTOP_POSTURE)
    }))
}

/// Drops the key the way the user render does once the posture is unset: the
/// released file carries no `default_tool_approval_mode` line, and every other
/// byte of the user's own document stays where it was.
fn clear_written_posture(path: &Path) -> Result<(), PostureError> {
    let text = std::fs::read_to_string(path).map_err(|error| PostureError::Read {
        path: path_text(path),
        message: error.to_string(),
    })?;
    let released =
        crate::surgery::remove_toml_section_key(&text, "desktop", "default_tool_approval_mode");
    crate::write::write_config_file(path, released.as_bytes(), true).map_err(|error| {
        PostureError::Save {
            path: path_text(path),
            message: error.to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/test-tmp/posture")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create scratch dir");
        base
    }

    fn fixture(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("config.toml");
        std::fs::write(&path, body).expect("write fixture");
        path
    }

    #[test]
    fn the_marker_sits_beside_the_config_and_is_not_a_version_number() {
        let dir = scratch("location");
        let path = fixture(&dir, "[desktop]\n");
        assert_eq!(
            desktop_posture_marker_path(&path),
            dir.join(DESKTOP_POSTURE_RELEASED_FILE)
        );
        assert_eq!(
            DESKTOP_POSTURE_RELEASED_FILE,
            "desktop-posture-released.json"
        );
        assert!(!desktop_posture_released(&path));
    }

    #[test]
    fn a_written_auto_is_handed_back_to_the_derived_default() {
        let dir = scratch("release");
        let path = fixture(
            &dir,
            "config_version = 4\ndefault_model = \"deepseek-flash\"\n\n[desktop]\ndefault_tool_approval_mode = \"auto\"\nconversation_width = \"full\"\n\n[[providers]]\nname = \"deepseek\"\n",
        );
        assert!(release_shipped_desktop_posture(&path).expect("release"));
        let after = std::fs::read_to_string(&path).expect("read back");
        assert!(!after.contains("default_tool_approval_mode"));
        assert!(after.contains("config_version = 4"));
        assert!(after.contains("conversation_width = \"full\""));
        assert!(after.contains("name = \"deepseek\""));
        assert!(desktop_posture_released(&path));
    }

    #[test]
    fn case_and_surrounding_space_still_read_as_the_shipped_auto() {
        let dir = scratch("case");
        let path = fixture(
            &dir,
            "[desktop]\ndefault_tool_approval_mode = \"  AUTO  \"\n",
        );
        assert!(release_shipped_desktop_posture(&path).expect("release"));
        assert!(!std::fs::read_to_string(&path).unwrap().contains("AUTO"));
    }

    #[test]
    fn every_other_written_value_stays_as_written() {
        for value in ["ask", "yolo", "danger-full-access", ""] {
            let dir = scratch(&format!("kept-{}", value.replace('-', "_")));
            let body = format!("[desktop]\ndefault_tool_approval_mode = \"{value}\"\n");
            let path = fixture(&dir, &body);
            assert!(
                !release_shipped_desktop_posture(&path).expect("release"),
                "{value:?} must not be released"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
            assert!(desktop_posture_released(&path), "{value:?} marked");
        }
    }

    #[test]
    fn a_released_config_is_never_touched_again() {
        // The marker is the whole "once per config" claim: a choice made after
        // the release survives the next startup.
        let dir = scratch("once");
        let path = fixture(&dir, "[desktop]\ndefault_tool_approval_mode = \"auto\"\n");
        std::fs::write(desktop_posture_marker_path(&path), "{}\n").expect("preplaced marker");
        assert!(!release_shipped_desktop_posture(&path).expect("release"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("default_tool_approval_mode = \"auto\"")
        );
    }

    #[test]
    fn the_marker_body_is_the_released_instant_and_a_newline() {
        let at = DateTime::from_timestamp(1_764_585_630, 100_000_000).expect("utc");
        assert_eq!(
            desktop_posture_marker_body(&at),
            "{\"released_at\":\"2025-12-01T10:40:30.1Z\"}\n"
        );
        let exact = DateTime::from_timestamp(1_764_585_630, 0).expect("utc");
        assert_eq!(
            desktop_posture_marker_body(&exact),
            "{\"released_at\":\"2025-12-01T10:40:30Z\"}\n"
        );
        let fullest = DateTime::from_timestamp(1_764_585_630, 123_456_789).expect("utc");
        assert_eq!(rfc3339_nano_utc(&fullest), "2025-12-01T10:40:30.123456789Z");
    }

    #[test]
    fn a_blank_path_has_no_directory_to_record_the_release_in() {
        assert_eq!(
            mark_desktop_posture_released(Path::new("   ")).unwrap_err(),
            PostureError::NoConfigDir
        );
        assert_eq!(
            PostureError::NoConfigDir.to_string(),
            "no config directory to record the posture release in"
        );
    }

    #[test]
    fn a_config_that_does_not_parse_is_left_alone() {
        let dir = scratch("malformed");
        let body = "[desktop]\ndefault_tool_approval_mode = \"auto\n";
        let path = fixture(&dir, body);
        assert!(matches!(
            release_shipped_desktop_posture(&path),
            Err(PostureError::Decode { .. })
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert!(!desktop_posture_released(&path));
    }

    #[test]
    fn an_absent_config_records_only_the_marker() {
        let dir = scratch("absent");
        let path = dir.join("missing").join("config.toml");
        assert!(!release_shipped_desktop_posture(&path).expect("release"));
        assert!(!path.exists());
        assert!(desktop_posture_released(&path));
    }

    #[test]
    fn the_release_writes_the_marker_next_to_a_released_file() {
        let dir = scratch("marked");
        let path = fixture(&dir, "[desktop]\ndefault_tool_approval_mode = \"yolo\"\n");
        release_shipped_desktop_posture(&path).expect("release");
        let marker = std::fs::read_to_string(desktop_posture_marker_path(&path)).expect("marker");
        let value: serde_json::Value = serde_json::from_str(&marker).expect("marker json");
        let stamp = value["released_at"].as_str().expect("a string instant");
        assert!(stamp.ends_with('Z'), "not UTC: {stamp}");
        assert!(marker.ends_with('\n'));
        assert!(
            chrono::DateTime::parse_from_rfc3339(stamp).is_ok(),
            "unparsable instant: {stamp}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_marker_is_written_private_in_a_private_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch("modes");
        let path = dir.join("nested").join("config.toml");
        release_shipped_desktop_posture(&path).expect("release");
        let marker = desktop_posture_marker_path(&path);
        assert_eq!(
            std::fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(marker.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
