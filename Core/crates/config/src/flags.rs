//! The command-line flag layer (CONFIG-001).
//!
//! Resolution order is flag > project `reasonix.toml` > user `config.toml` >
//! built-in defaults. The file layers are decoded by [`Config::load`]; this
//! module is the top layer: values a caller passed on the command line are
//! applied after every file, so no file can outrank them.
//!
//! Only flags that change loaded configuration belong here. `--model` picks the
//! executor reference and `--effort` overrides the resolved provider entry's
//! reasoning effort. Runtime-only flags (`--max-steps`, `--preset`,
//! `--permission-mode`, `--allowed-tools`, `--add-dir`) select the boot options,
//! not the config, and stay out of this layer.

use std::path::Path;

use crate::load::ConfigError;
use crate::model::Config;

/// The flag layer. Each present value replaces what every file layer resolved;
/// an absent or blank value is no layer at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagOverrides {
    /// `--model`: the executor reference — a provider name,
    /// `provider/model`, or a bare model id.
    pub model: Option<String>,
    /// `--effort`: the session reasoning effort, applied to the resolved
    /// provider entry.
    pub effort: Option<String>,
}

impl FlagOverrides {
    /// Whether any flag carries a non-blank value.
    pub fn is_empty(&self) -> bool {
        self.model_value().is_none() && self.effort_value().is_none()
    }

    fn model_value(&self) -> Option<&str> {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }

    fn effort_value(&self) -> Option<&str> {
        self.effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

impl Config {
    /// Loads the layers lowest priority first, then applies the flag layer on
    /// top. A flag that carries a value wins over every file; a blank flag
    /// leaves the file-resolved value in force.
    pub fn load_with_flags<P: AsRef<Path>>(
        layered_paths: &[P],
        flags: &FlagOverrides,
    ) -> Result<Config, ConfigError> {
        let mut config = Self::load(layered_paths)?;
        config.apply_flags(flags);
        Ok(config)
    }

    /// Applies the flag layer over the values the file layers produced.
    pub fn apply_flags(&mut self, flags: &FlagOverrides) {
        if let Some(model) = flags.model_value() {
            self.default_model = model.to_owned();
            // The flag outranks any project fallback, including its boot notice.
            self.ignored_project_default_model.clear();
        }
        if let Some(effort) = flags.effort_value() {
            self.effort_override = Some(effort.to_owned());
        }
    }
}
