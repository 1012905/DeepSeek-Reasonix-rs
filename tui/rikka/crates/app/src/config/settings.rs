//! 配置到 UI/终端设置的映射、键位覆盖与写回节流

use std::collections::BTreeMap;
use std::path::Path;

use tui_adapter::AdapterSpec;
use tui_input::{Keymap, parse_chord};
#[cfg(feature = "media")]
use tui_render::{EncodeLimits, ImageEncodePolicy};
use tui_shell::{Action, parse_action};
#[cfg(feature = "media")]
use tui_ui::{ImageGeometry, MediaMode};
use tui_ui::{Lang, LanguageChoice, NotificationChoice, SettingsView, Ui};

use crate::config;
#[cfg(feature = "media")]
use crate::config::MediaSetting;

pub(crate) fn resolve_language(setting: config::LanguageSetting) -> Lang {
    match setting {
        config::LanguageSetting::ZhCn => Lang::ZhCn,
        config::LanguageSetting::EnUs => Lang::EnUs,
        config::LanguageSetting::Auto => {
            Lang::from_locale(&sys_locale::get_locale().unwrap_or_default())
        }
    }
}

#[cfg(feature = "media")]
pub(crate) fn media_mode(ui: &config::UiConfig) -> MediaMode {
    match ui.media_mode {
        MediaSetting::Auto => MediaMode::Auto,
        MediaSetting::Text => MediaMode::Text,
        MediaSetting::Graphics => MediaMode::Graphics,
    }
}

#[cfg(feature = "media")]
pub(crate) fn image_geometry(image: &config::ImageConfig) -> ImageGeometry {
    ImageGeometry {
        thumbnail: image.thumbnail,
        preview_ratio: image.preview_ratio,
        preview_max: image.preview_max,
    }
}

#[cfg(feature = "media")]
pub(crate) fn image_policy(image: &config::ImageConfig) -> ImageEncodePolicy {
    let limits = |limits: config::ClassLimits| EncodeLimits {
        payload_limit: limits.payload_limit,
        min_scale_percent: limits.min_scale_percent,
    };
    ImageEncodePolicy {
        frame_budget: image.frame_budget,
        photo: limits(image.photo),
        mermaid: limits(image.mermaid),
        math: limits(image.math),
    }
}

/// 设置屏显示实际生效的适配器（`--adapter` 与配置二选一），而不是只管配置字段
pub(crate) fn settings_view(loaded: &config::LoadedConfig, adapter: &AdapterSpec) -> SettingsView {
    let ui = &loaded.config.ui;
    SettingsView {
        theme: ui.theme.clone(),
        language: match ui.language {
            config::LanguageSetting::Auto => LanguageChoice::Auto,
            config::LanguageSetting::ZhCn => LanguageChoice::ZhCn,
            config::LanguageSetting::EnUs => LanguageChoice::EnUs,
        },
        #[cfg(feature = "media")]
        media: media_mode(ui),
        notifications: match ui.notifications {
            config::NotificationSetting::Off => NotificationChoice::Off,
            config::NotificationSetting::On => NotificationChoice::On,
        },
        mouse: ui.mouse,
        rcip_brief: loaded.config.inject.rcip_brief,
        time_context: loaded.config.inject.time_context,
        adapter_command: Some(adapter.command.clone()),
        config_path: loaded.path.display().to_string(),
    }
}

pub(crate) fn language_setting(language: LanguageChoice) -> config::LanguageSetting {
    match language {
        LanguageChoice::Auto => config::LanguageSetting::Auto,
        LanguageChoice::ZhCn => config::LanguageSetting::ZhCn,
        LanguageChoice::EnUs => config::LanguageSetting::EnUs,
    }
}

pub(crate) fn notification_setting(policy: NotificationChoice) -> config::NotificationSetting {
    match policy {
        NotificationChoice::Off => config::NotificationSetting::Off,
        NotificationChoice::On => config::NotificationSetting::On,
    }
}

#[cfg(feature = "media")]
pub(crate) fn media_setting(mode: MediaMode) -> MediaSetting {
    match mode {
        MediaMode::Auto => config::MediaSetting::Auto,
        MediaMode::Text => config::MediaSetting::Text,
        MediaMode::Graphics => config::MediaSetting::Graphics,
    }
}

/// 逐条应用 `[keys]`；单条失败只告警，默认键位与其余覆盖继续生效
pub(crate) fn apply_keymap_overrides(
    keymap: &mut Keymap<Action>,
    overrides: &BTreeMap<String, Vec<String>>,
) {
    for (name, values) in overrides {
        let Some(action) = parse_action(name) else {
            eprintln!("agent-tui: keys.{name} is not a static action; ignored");
            continue;
        };
        let mut chords = Vec::new();
        for value in values {
            match parse_chord(value) {
                Ok(chord) => chords.push(chord),
                Err(error) => eprintln!("agent-tui: keys.{name}: {error}; ignored"),
            }
        }
        if chords.is_empty() {
            continue;
        }
        if let Err(error) = keymap.rebind(&action, &chords) {
            eprintln!("agent-tui: keys.{name}: {error}; ignored");
        }
    }
}

/// 设置屏的连续修改只打脏标记，静默一段时间或退出时统一落盘；
/// 每按一次方向键就重写一遍配置既浪费 rename，也会放大写失败提示
#[derive(Default)]
pub(crate) struct ConfigSave {
    dirty: bool,
    due_ms: u64,
}

impl ConfigSave {
    const DELAY_MS: u64 = 400;

    pub(crate) fn touch(&mut self, now_ms: u64) {
        self.dirty = true;
        self.due_ms = now_ms.saturating_add(Self::DELAY_MS);
    }

    pub(crate) fn is_due(&self, now_ms: u64) -> bool {
        self.dirty && now_ms >= self.due_ms
    }

    /// 写失败只提示一次并清掉脏标记，下次修改可重试
    pub(crate) fn flush(&mut self, ui: &mut Ui, config: &config::Config, path: &Path) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Err(error) = config.save_settings(path) {
            ui.settings_save_failed(&error);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn settings_show_the_running_adapter_not_just_the_config() {
        let mut loaded = config::LoadedConfig {
            config: config::Config::default(),
            path: PathBuf::from("config.toml"),
            warnings: Vec::new(),
        };
        loaded.config.inject.rcip_brief = true;
        let spec = AdapterSpec::new("mock-adapter");
        let view = settings_view(&loaded, &spec);
        assert_eq!(view.adapter_command.as_deref(), Some("mock-adapter"));
        assert!(view.rcip_brief);
        assert!(!view.time_context);
    }

    #[test]
    fn config_saves_wait_for_the_quiet_period() {
        let mut save = ConfigSave::default();
        assert!(!save.is_due(1_000), "nothing was touched");
        save.touch(1_000);
        assert!(!save.is_due(1_399));
        assert!(save.is_due(1_400));
    }

    #[cfg(feature = "media")]
    #[test]
    fn default_config_matches_the_encode_policy_defaults() {
        assert_eq!(
            image_policy(&config::ImageConfig::default()),
            ImageEncodePolicy::DEFAULT,
            "配置默认值与终端兜底策略必须来自同一套预算"
        );
    }
}
