//! `SaveTo` / `SaveForRoot` (config.md §15.3/§15.6, `edit.go SaveTo`:1180-1245,
//! `SaveForRoot`:1963-2020).
//!
//! The user config is written by patch (`write_user_config`): the body on disk
//! is edited key-by-key, verified by loading it back, and the file is only
//! replaced when that load matches the config being saved. A project config is
//! an incremental delta over the existing file (`render_toml_project_delta` +
//! `merge_toml_delta`), never a user-global rewrite.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use reasonix_core::fileencoding::read_file_utf8;

use crate::model::Config;
use crate::preserve::PreserveError;
use crate::render_scope::{RenderScope, render_toml_for_scope, render_toml_project_delta};
use crate::roots::RootEnv;
use crate::surgery::{merge_toml_delta, remove_toml_section};
use crate::write::{WriteError, save_user_config, write_config_file_resolved};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SaveError {
    /// A caller-supplied path is empty or whitespace-only before any file
    /// access (path_access.go: "config path is empty").
    #[error("config path is empty")]
    EmptyPath,
    /// The config in memory is a recovered snapshot of a file that does not
    /// parse; saving it would erase the original the user can still fix.
    #[error("config loaded from {path} cannot be saved until the file is fixed: {message}")]
    LoadedFromUnparsed { path: String, message: String },
    /// The user-config patch path refused the save.
    #[error(transparent)]
    Preserve(#[from] PreserveError),
    /// The atomic write failed.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// An existing project file could not be read back before merging.
    #[error("read {path}: {message}")]
    Read { path: String, message: String },
}

impl Config {
    /// Saves this config to the path it belongs at (`SaveTo`). The scope is
    /// read from the path: a user config is patched, a project config is
    /// merged incrementally.
    pub fn save_to(&self, path: &Path) -> Result<(), SaveError> {
        self.save_to_in(&RootEnv::process(), path)
    }

    /// `SaveTo` against an explicit root binding. Split out because tests and
    /// stated bindings must not read the live process roots.
    pub fn save_to_in(&self, binding: &RootEnv, path: &Path) -> Result<(), SaveError> {
        if is_blank_path(path) {
            return Err(SaveError::EmptyPath);
        }
        if let Some(unparsed) = self.edit_load_error.as_ref() {
            return Err(SaveError::LoadedFromUnparsed {
                path: unparsed.path.clone(),
                message: unparsed.to_string(),
            });
        }
        if binding.is_user_config_path(path) {
            let resolved = crate::write::resolve_config_write_path(path, true)?;
            save_user_config(self, path, &resolved)?;
            Ok(())
        } else {
            self.save_project_config(path)
        }
    }

    /// Go `SaveForRoot` (`edit.go:1963`): write the project file when the root
    /// already has one, else the user config; when neither exists, create the
    /// root's project file. The returned path is the file that was written.
    pub fn save_for_root(&self, binding: &RootEnv, root: &Path) -> Result<PathBuf, SaveError> {
        let root = resolve_root(root);
        let project = crate::mcp::project_config_path(&root);
        // A stat on the root reasonix.toml that says anything but IsNotExist
        // counts as present (Go Lstat; paths.md §2).
        let project_exists = !matches!(
            fs::symlink_metadata(&project),
            Err(ref error) if error.kind() == io::ErrorKind::NotFound
        );
        if project_exists {
            // The project file alone, normalized, so the save cannot leak a
            // user-global value into the repository.
            let project_cfg = Config::load_for_edit(&project);
            project_cfg.save_to_in(binding, &project)?;
            return Ok(project);
        }
        let user = binding.user_config_path();
        if !is_blank_path(&user) {
            if let Some(parent) = user.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|error| SaveError::Read {
                    path: parent.display().to_string(),
                    message: error.to_string(),
                })?;
            }
            self.save_to_in(binding, &user)?;
            return Ok(user);
        }
        self.save_to_in(binding, &project)?;
        Ok(project)
    }

    fn save_project_config(&self, path: &Path) -> Result<(), SaveError> {
        let resolved = crate::write::resolve_config_write_path(path, false)?;
        let existing = match read_file_utf8(&resolved) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => Some(text),
                Err(error) => {
                    return Err(SaveError::Read {
                        path: path.display().to_string(),
                        message: error.to_string(),
                    });
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(SaveError::Read {
                    path: path.display().to_string(),
                    message: error.to_string(),
                });
            }
        };
        let mut body = match existing {
            Some(text) if !text.trim().is_empty() => {
                let delta = render_toml_project_delta(self);
                merge_toml_delta(&text, &delta)
            }
            _ => render_toml_for_scope(self, RenderScope::Project, &path.display().to_string()),
        };
        body = upsert_config_version(&body, self.config_version);
        // An empty plugin list means the project declares none: the reference
        // removes the stale section rather than writing `[[plugins]]` with
        // nothing in it.
        if self.plugins.is_empty() {
            body = remove_toml_section(&body, "plugins");
        }
        write_config_file_resolved(&resolved, body.as_bytes(), false)?;
        Ok(())
    }
}

/// Ensures the saved project file states the config version this build writes,
/// replacing an existing top-level assignment rather than appending a second
/// one (edit.go saveProjectIncrementalResolved). The line is inserted at the
/// top of the file; keys after a section header belong to that section and are
/// never touched.
fn upsert_config_version(body: &str, version: i64) -> String {
    let mut found = false;
    let mut lines: Vec<String> = Vec::with_capacity(body.lines().count() + 1);
    let mut in_section = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            in_section = true;
        }
        if !in_section && !found {
            let (key, _, ok) = crate::toml_lex::toml_key_value(line);
            if ok && key == "config_version" {
                found = true;
                lines.push(format!("config_version = {version}"));
                continue;
            }
        }
        lines.push(line.to_owned());
    }
    if !found {
        lines.insert(0, format!("config_version = {version}"));
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn resolve_root(root: &Path) -> PathBuf {
    match root.as_os_str().to_str() {
        Some(text) if !text.trim().is_empty() => PathBuf::from(text.trim()),
        _ => PathBuf::from("."),
    }
}

fn is_blank_path(path: &Path) -> bool {
    match path.as_os_str().to_str() {
        Some(text) => text.trim().is_empty(),
        None => path.as_os_str().is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;
    use std::collections::BTreeMap;

    /// An isolated home + state binding; the process roots must never be read
    /// or written by a test.
    fn binding(home: &Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert(
                "APPDATA".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                home.join("config").to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                home.join("cache").to_string_lossy().into_owned(),
            );
        }
        RootEnv {
            env: DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn scratch(name: &str) -> (tempfile::TempDir, PathBuf) {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test-tmp base");
        let dir = tempfile::Builder::new()
            .prefix(name)
            .tempdir_in(&base)
            .expect("create save test temp dir");
        let home = dir.path().join("home");
        fs::create_dir_all(&home).expect("create home");
        (dir, home)
    }

    #[test]
    fn a_user_save_patches_and_keeps_comments_and_unknown_keys() {
        let (_dir, home) = scratch(".saveuser");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A hand-written file: a comment the template would not reproduce, an
        // unknown key, and one value the save changes.
        fs::write(
            &path,
            "# my own note\nlanguage = \"en\"\nfuture_key = 7\n\n[ui]\ntheme = \"light\"\n",
        )
        .unwrap();

        let mut cfg = Config::load_for_edit(&path);
        cfg.ui.theme = "dark".to_owned();
        cfg.language = "zh".to_owned();
        cfg.save_to_in(&binding, &path).expect("user save");

        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# my own note"), "comment lost:\n{saved}");
        assert!(
            saved.contains("future_key = 7"),
            "unknown key lost:\n{saved}"
        );
        let reloaded = Config::load_for_edit(&path);
        assert_eq!(reloaded.ui.theme(), "dark");
        assert_eq!(reloaded.language, "zh");
    }

    #[test]
    fn a_saved_appearance_round_trips_and_keeps_its_neighbours() {
        let (_dir, home) = scratch(".saveappearance");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "# window\n[desktop]\ntheme = \"dark\"\nfuture_desktop_key = 9\n\n[desktop.appearance]\nzoom = 1.1\nfuture_key = 7\n",
        )
        .unwrap();

        let mut cfg = Config::load_for_edit(&path);
        cfg.desktop.appearance.zoom = 1.45;
        cfg.desktop.appearance.width_percent = 64;
        cfg.desktop.appearance.wallpaper.file = "paper.png".to_owned();
        cfg.desktop.appearance.wallpaper.kind = "image".to_owned();
        cfg.desktop.appearance.wallpaper.opacity = 0.5;
        cfg.desktop.conversation_width = "full".to_owned();
        cfg.save_to_in(&binding, &path).expect("appearance save");

        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# window"), "comment lost:\n{saved}");
        assert!(
            saved.contains("future_key = 7"),
            "unknown key lost:\n{saved}"
        );
        assert!(
            saved.contains("future_desktop_key = 9"),
            "desktop neighbour lost:\n{saved}"
        );
        assert!(
            saved.contains("conversation_width = \"full\""),
            "width mode lost:\n{saved}"
        );
        let reloaded = Config::load_for_edit(&path);
        assert_eq!(reloaded.desktop.appearance, cfg.desktop.appearance);
        assert_eq!(reloaded.desktop.appearance.zoom, 1.45);
        assert_eq!(reloaded.desktop.appearance.width_percent, 64);
        assert_eq!(reloaded.desktop.conversation_width(), "full");
        assert_eq!(reloaded.desktop.theme(), "dark");
        assert!(reloaded.desktop.appearance.has_wallpaper());
    }

    #[test]
    fn a_saved_appearance_round_trips_a_scene_layer() {
        let (_dir, home) = scratch(".saveappearance-scene");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();

        let mut cfg = Config::load_for_edit(&path);
        let wallpaper = &mut cfg.desktop.appearance.wallpaper;
        wallpaper.file = "scene.png".to_owned();
        wallpaper.kind = "scene".to_owned();
        wallpaper.title = "Night".to_owned();
        wallpaper.audios = vec!["track.mp3".to_owned()];
        wallpaper.audio_volumes = vec![0.5];
        wallpaper.audio_loops = vec![true];
        wallpaper.scene_width = 1920;
        wallpaper.scene_height = 1080;
        wallpaper.parallax = 0.02;
        wallpaper.muted = true;
        wallpaper.volume = Some(0.0);
        wallpaper.layers = vec![crate::desktop::WallpaperSectionLayer {
            file: "layer.png".to_owned(),
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            alpha: 0.5,
            effects: vec!["wind".to_owned()],
        }];
        cfg.save_to_in(&binding, &path)
            .expect("scene appearance save");

        let reloaded = Config::load_for_edit(&path);
        assert_eq!(reloaded.desktop.appearance, cfg.desktop.appearance);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(
            saved.contains("[[desktop.appearance.wallpaper.layers]]"),
            "{saved}"
        );
        assert!(saved.contains("volume = 0.0"), "{saved}");
        let text_size = reloaded.desktop.appearance.text_size;
        assert_eq!(text_size, 0.0);
    }

    #[test]
    fn every_desktop_key_the_loader_decodes_survives_a_patch_save() {
        let (_dir, home) = scratch(".savedesktop");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "# hand written\n").unwrap();

        let mut cfg = Config::load_for_edit(&path);
        {
            let d = &mut cfg.desktop;
            d.telemetry = Some(false);
            d.metrics = Some(true);
            d.check_updates = Some(false);
            d.tray = "off".to_owned();
            d.language = "zh".to_owned();
            d.currency = "CNY".to_owned();
            d.theme = "dark".to_owned();
            d.theme_style = "aurora".to_owned();
            d.theme_pack = "pack-1".to_owned();
            d.terminal_theme = "light".to_owned();
            d.close_behavior = "quit".to_owned();
            d.display_mode = "compact".to_owned();
            d.conversation_width = "full".to_owned();
            d.status_bar_style = "icon".to_owned();
            d.status_bar_items = vec!["cost".to_owned(), "model".to_owned()];
            d.default_tool_approval_mode = "ask".to_owned();
            d.update_channel = "stable".to_owned();
            d.update_mode = "notify".to_owned();
            d.pinned_version = "1.2.3".to_owned();
            d.reasoning_display_mode = "compact".to_owned();
            d.external_opener = "open -a Firefox".to_owned();
            d.editor = "code".to_owned();
            d.expand_thinking = true;
            d.provider_health_checks = true;
            d.session_ref_tokens = 4096;
            d.provider_access = Some(vec!["relay".to_owned()]);
            d.surface_slots
                .insert("plugin-a:surface-b".to_owned(), "placed".to_owned());
            d.welcomed = true;
        }
        cfg.save_to_in(&binding, &path).expect("desktop save");

        let reloaded = Config::load_for_edit(&path);
        assert_eq!(reloaded.desktop, cfg.desktop);
    }

    #[test]
    fn a_welcome_flag_set_in_memory_reaches_the_patched_file() {
        let (_dir, home) = scratch(".savewelcome");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "[[providers]]\nname = \"p1\"\nkind = \"relay\"\nbase_url = \"https://relay.example\"\nmodels = [\"m1\"]\n",
        )
        .unwrap();

        let mut cfg = Config::load_for_edit(&path);
        cfg.desktop.welcomed = true;
        cfg.save_to_in(&binding, &path).expect("welcome save");

        assert!(Config::load_for_edit(&path).desktop.welcomed);
    }

    #[test]
    fn a_recovered_snapshot_refuses_to_overwrite_the_broken_original() {
        let (_dir, home) = scratch(".saverecovered");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = "# note\n[ui\n";
        fs::write(&path, broken).unwrap();

        let cfg = Config::load_for_edit(&path);
        assert!(cfg.unparsed().is_some(), "fixture must recover a snapshot");
        let error = cfg.save_to_in(&binding, &path).unwrap_err();
        assert!(matches!(error, SaveError::LoadedFromUnparsed { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn save_for_root_edits_the_existing_project_file_from_its_own_toml_only() {
        let (dir, home) = scratch(".saveproject");
        let binding = binding(&home);
        let root = dir.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        let project = root.join("reasonix.toml");
        fs::write(
            &project,
            "# repo comment\nconfig_version = 2\n\n[ui]\ntheme = \"light\"\n",
        )
        .unwrap();

        let mut cfg = Config::load_for_edit(&project);
        cfg.ui.theme = "dark".to_owned();
        let written = cfg.save_for_root(&binding, &root).expect("project save");
        assert!(written.ends_with("reasonix.toml"));
        assert!(
            !binding.user_config_path().exists(),
            "a project save must not create the user config"
        );
        let saved = fs::read_to_string(&project).unwrap();
        assert!(saved.contains("# repo comment"), "comment lost:\n{saved}");
        // SaveForRoot reloads the project file and saves it back: the runtime
        // cfg's `dark` never leaks into the repository (edit.go:1988-1995).
        assert!(
            saved.contains("config_version = 2"),
            "project version rewritten:\n{saved}"
        );
        assert!(saved.contains("theme = \"light\""));
    }

    #[test]
    fn a_direct_project_save_merges_the_delta_and_keeps_comments() {
        let (dir, home) = scratch(".savedirect");
        let binding = binding(&home);
        let root = dir.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        let project = root.join("reasonix.toml");
        fs::write(
            &project,
            "# repo comment\nconfig_version = 2\n\n[ui]\ntheme = \"light\"\n",
        )
        .unwrap();

        let mut cfg = Config::load_for_edit(&project);
        cfg.ui.theme = "dark".to_owned();
        cfg.save_to_in(&binding, &project).expect("project save");
        let saved = fs::read_to_string(&project).unwrap();
        assert!(saved.contains("# repo comment"), "comment lost:\n{saved}");
        assert!(saved.contains("theme = \"dark\""));
        // The project file's own declared version is what SaveTo persists;
        // the upgrade ladder is the caller that raises it (pricing.rs).
        assert!(saved.contains("config_version = 2"));
        assert_eq!(Config::load_for_edit(&project).ui.theme(), "dark");
    }

    #[test]
    fn save_for_root_without_a_project_file_creates_the_user_config() {
        let (dir, home) = scratch(".savefallback");
        let binding = binding(&home);
        let root = dir.path().join("ws");
        fs::create_dir_all(&root).unwrap();

        let mut cfg = Config::builtin_defaults();
        cfg.ui.theme = "dark".to_owned();
        let written = cfg.save_for_root(&binding, &root).expect("user save");
        assert_eq!(written, binding.user_config_path());
        assert!(!root.join("reasonix.toml").exists());
        let saved = fs::read_to_string(&written).unwrap();
        assert!(
            saved.contains("theme = \"dark\""),
            "theme missing:\n{saved}"
        );
        assert_eq!(Config::load_for_edit(&written).ui.theme(), "dark");
    }

    #[test]
    fn a_nan_priced_provider_still_takes_a_patch_save() {
        let (_dir, home) = scratch(".savenan");
        let binding = binding(&home);
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // `nan` is a legal TOML float; reflective equality must not treat it as
        // a changed line, or every save would see the file as lossy.
        fs::write(
            &path,
            "# pricing note\n[[providers]]\nname = \"p1\"\nkind = \"relay\"\nbase_url = \"https://relay.example\"\napi_key_env = \"P1_KEY\"\nprice = { cache_hit = nan, input = 1.0, output = 2.0 }\n",
        )
        .unwrap();

        let mut cfg = Config::load_for_edit(&path);
        assert!(cfg.providers[0].price.as_ref().unwrap().cache_hit.is_nan());
        cfg.providers[0].display_name = "P One".to_owned();
        cfg.save_to_in(&binding, &path).expect("NaN save");

        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# pricing note"), "comment lost:\n{saved}");
        assert!(
            saved.contains("display_name = \"P One\""),
            "change missing:\n{saved}"
        );
        assert!(
            saved.contains("cache_hit = nan"),
            "NaN line rewritten:\n{saved}"
        );
        let reloaded = Config::load_for_edit(&path);
        assert!(
            reloaded.providers[0]
                .price
                .as_ref()
                .unwrap()
                .cache_hit
                .is_nan()
        );
    }

    #[test]
    fn a_blank_path_is_refused_before_any_file_access() {
        let (_dir, home) = scratch(".saveblank");
        let binding = binding(&home);
        assert!(matches!(
            Config::default().save_to_in(&binding, Path::new("   ")),
            Err(SaveError::EmptyPath)
        ));
    }
}
