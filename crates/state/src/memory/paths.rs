use std::path::{Component, Path, PathBuf};

use unicode_general_category::{GeneralCategory, get_general_category};

use super::model::FactScope;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MemoryReference {
    pub raw: String,
    pub name: String,
    pub scope: FactScope,
    pub qualified: bool,
}

pub(crate) fn parse_memory_reference(value: &str) -> MemoryReference {
    let raw = value.trim().to_owned();
    let mut parsed = MemoryReference {
        name: slug(raw.strip_suffix(".md").unwrap_or(&raw)),
        raw,
        scope: FactScope::Project,
        qualified: false,
    };
    for scope in [FactScope::Project, FactScope::Global] {
        let prefix = format!("{scope}/", scope = scope.as_str());
        let Some(name) = parsed.raw.strip_prefix(&prefix) else {
            continue;
        };
        if name.is_empty() || name.contains(['/', '\\']) {
            return parsed;
        }
        parsed.name = slug(name.strip_suffix(".md").unwrap_or(name));
        parsed.scope = scope;
        parsed.qualified = true;
        return parsed;
    }
    parsed
}

pub fn slug(value: &str) -> String {
    let lowered = value.trim().to_lowercase();
    let mut stem = String::new();
    let mut separator = false;
    for ch in lowered.chars() {
        if is_letter_or_digit(ch) {
            if separator && !stem.is_empty() {
                stem.push('-');
            }
            stem.push(ch);
            separator = false;
        } else {
            separator = true;
        }
    }
    bound_filename_component(stem.trim_end_matches('-'), 252)
}

fn is_letter_or_digit(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

pub fn workspace_slug(abs_path: &str) -> String {
    let mut path = abs_path.to_owned();
    if cfg!(windows) {
        path = path.to_lowercase();
    }
    bound_filename_component(&path.replace(['\\', '/', ':'], "-"), 255)
}

pub(crate) fn fact_name(path: &Path) -> &str {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    name.strip_suffix(".md").unwrap_or(name)
}

fn bound_filename_component(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut end = (max_bytes - 17).min(value.len());
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}-{hash:016x}", &value[..end])
}

pub(crate) fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn same_dir(left: &Path, right: &Path) -> bool {
    absolute(left) == absolute(right)
}

pub(crate) fn blank_directory(path: &Path) -> bool {
    path.to_str().is_some_and(|value| value.trim().is_empty())
}

pub(crate) fn safe_join(base: &Path, name: &str) -> Result<PathBuf, super::Error> {
    if base.as_os_str().is_empty() {
        return Err(super::Error::StoreUnavailable);
    }
    let relative = Path::new(name);
    if !is_local(relative) {
        return Err(super::Error::PathEscapesStore {
            path: relative.to_path_buf(),
        });
    }
    let base = absolute(base);
    let joined = base.join(relative);
    let joined = absolute(&joined);
    let relative = joined
        .strip_prefix(&base)
        .map_err(|_| super::Error::PathEscapesStore {
            path: relative.to_path_buf(),
        })?;
    if !is_local(relative) || relative.as_os_str().is_empty() {
        return Err(super::Error::PathEscapesStore { path: name.into() });
    }
    Ok(joined)
}

fn is_local(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        && !path.as_os_str().is_empty()
}
