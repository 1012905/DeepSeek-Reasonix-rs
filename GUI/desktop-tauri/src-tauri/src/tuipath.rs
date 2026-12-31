// The bundled RikkaTUI folder's place on PATH. Only Windows carries the
// terminal edition, and only Windows keeps PATH where a user-level process may
// edit it: HKCU\Environment, with HKLM read for installs that wrote there.
use crate::layout;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Runtime};

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct TuiPathInfo {
    pub dir: String,
    pub on: bool,
    pub scope: String,
    pub supported: bool,
}

/// The folder RikkaTUI ships in, beside the shell's other resources.
pub fn folder(resources: &Path) -> PathBuf {
    resources.join("bin").join("rikkatui")
}

fn dir_of<R: Runtime>(app: &AppHandle<R>) -> Result<String, String> {
    let resources = layout::resources(app).map_err(|e| e.to_string())?;
    Ok(folder(&resources).to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn shell_tui_path(app: AppHandle) -> Result<TuiPathInfo, String> {
    let dir = dir_of(&app)?;
    tauri::async_runtime::spawn_blocking(move || query(&dir))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn shell_set_tui_path(app: AppHandle, enabled: bool) -> Result<TuiPathInfo, String> {
    let dir = dir_of(&app)?;
    tauri::async_runtime::spawn_blocking(move || apply(&dir, enabled))
        .await
        .map_err(|e| e.to_string())?
}

/// The spelling two PATH entries compare under: quotes trimmed, trailing
/// separators dropped, case folded — the differences Windows itself ignores.
pub fn fold(entry: &str) -> String {
    let s = entry.trim();
    let s = match s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        Some(inner) => inner.trim(),
        None => s,
    };
    s.trim_end_matches(['\\', '/']).to_lowercase()
}

/// Whether any entry of the `;`-separated list names `dir`.
pub fn listed(path: &str, dir: &str) -> bool {
    let want = fold(dir);
    !want.is_empty() && path.split(';').any(|entry| fold(entry) == want)
}

/// `path` with `dir` appended; a list that exists keeps its separators.
pub fn appended(path: &str, dir: &str) -> String {
    if listed(path, dir) {
        return path.to_string();
    }
    if path.trim().is_empty() {
        dir.to_string()
    } else if path.ends_with(';') {
        format!("{path}{dir}")
    } else {
        format!("{path};{dir}")
    }
}

/// `path` without any entry naming `dir`; every other entry keeps its place.
pub fn dropped(path: &str, dir: &str) -> String {
    let want = fold(dir);
    if want.is_empty() {
        return path.to_string();
    }
    path.split(';').filter(|entry| fold(entry) != want).collect::<Vec<_>>().join(";")
}

/// Which PATH hive a scope write targets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeKind {
    User,
    System,
}

/// Disable ordering: every hive holding `dir` is written before any failure is
/// reported, so an unwritable machine scope cannot strand the user entry. Returns
/// whether a hive changed and the first failure the caller has to surface.
pub fn disable(
    user: &str,
    system: Option<&str>,
    dir: &str,
    mut write: impl FnMut(ScopeKind, &str) -> Result<(), String>,
) -> (bool, Result<(), String>) {
    let mut changed = false;
    let mut deferred: Option<String> = None;
    if let Some(current) = system.filter(|s| listed(s, dir)) {
        match write(ScopeKind::System, &dropped(current, dir)) {
            Ok(()) => changed = true,
            Err(e) => deferred = Some(e),
        }
    }
    if listed(user, dir) {
        if let Err(e) = write(ScopeKind::User, &dropped(user, dir)) {
            return (changed, Err(e));
        }
        changed = true;
    }
    (changed, deferred.map_or(Ok(()), Err))
}

#[cfg(windows)]
fn query(dir: &str) -> Result<TuiPathInfo, String> {
    win::query(dir)
}

#[cfg(windows)]
fn apply(dir: &str, enabled: bool) -> Result<TuiPathInfo, String> {
    win::apply(dir, enabled)
}

#[cfg(not(windows))]
fn query(_dir: &str) -> Result<TuiPathInfo, String> {
    Ok(TuiPathInfo { dir: String::new(), on: false, scope: String::new(), supported: false })
}

#[cfg(not(windows))]
fn apply(_dir: &str, _enabled: bool) -> Result<TuiPathInfo, String> {
    Ok(TuiPathInfo { dir: String::new(), on: false, scope: String::new(), supported: false })
}

#[cfg(windows)]
mod win {
    use super::{ScopeKind, TuiPathInfo, appended, disable, listed};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WIN32_ERROR, WPARAM};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    use windows::core::PCWSTR;

    struct Scope {
        name: &'static str,
        root: HKEY,
        key: &'static str,
    }

    const USER: Scope = Scope { name: "user", root: HKEY_CURRENT_USER, key: "Environment" };
    const SYSTEM: Scope = Scope {
        name: "system",
        root: HKEY_LOCAL_MACHINE,
        key: r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    };

    struct Entry {
        text: String,
        kind: REG_VALUE_TYPE,
    }

    impl Entry {
        fn empty() -> Self {
            Self { text: String::new(), kind: REG_EXPAND_SZ }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // Stable words the page can translate; anything else is shown as it is.
    fn reason(status: WIN32_ERROR) -> String {
        match status.0 {
            5 => "access-denied".to_string(),
            n => format!("registry error {n}"),
        }
    }

    fn read(scope: &Scope) -> Result<Entry, String> {
        let sub = wide(scope.key);
        let mut key = HKEY::default();
        let status = unsafe { RegOpenKeyExW(scope.root, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut key) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(Entry::empty());
        }
        if !status.is_ok() {
            return Err(reason(status));
        }
        let name = wide("Path");
        let mut kind = REG_EXPAND_SZ;
        let mut bytes: u32 = 0;
        let status = unsafe { RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, Some(&mut kind), None, Some(&mut bytes)) };
        if !status.is_ok() {
            unsafe { let _ = RegCloseKey(key); }
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(Entry::empty());
            }
            return Err(reason(status));
        }
        let mut buf = vec![0u8; bytes as usize + 2];
        let mut len = buf.len() as u32;
        let status = unsafe { RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, Some(&mut kind), Some(buf.as_mut_ptr()), Some(&mut len)) };
        unsafe { let _ = RegCloseKey(key); }
        if !status.is_ok() {
            return Err(reason(status));
        }
        let units: Vec<u16> = buf[..(len as usize).min(buf.len())]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let text = String::from_utf16_lossy(&units).trim_end_matches('\0').to_string();
        let kind = if kind == REG_SZ { REG_SZ } else { REG_EXPAND_SZ };
        Ok(Entry { text, kind })
    }

    fn write(scope: &Scope, entry: &Entry) -> Result<(), String> {
        let sub = wide(scope.key);
        let mut key = HKEY::default();
        let status = unsafe { RegOpenKeyExW(scope.root, PCWSTR(sub.as_ptr()), None, KEY_SET_VALUE, &mut key) };
        if !status.is_ok() {
            return Err(reason(status));
        }
        let name = wide("Path");
        let data: Vec<u16> = entry.text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
        let status = unsafe { RegSetValueExW(key, PCWSTR(name.as_ptr()), None, entry.kind, Some(bytes)) };
        unsafe { let _ = RegCloseKey(key); }
        if !status.is_ok() {
            return Err(reason(status));
        }
        Ok(())
    }

    // A disable rewrite changes only the text; the value's own type carries over.
    fn text_entry(text: &str, kind: REG_VALUE_TYPE) -> Entry {
        let text = text.to_string();
        Entry { text, kind }
    }

    // Explorer hears the change and hands the new environment to processes
    // started afterwards; terminals already open keep what they had.
    fn announce() {
        let what = wide("Environment");
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(what.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                3000,
                None,
            );
        }
    }

    pub fn query(dir: &str) -> Result<TuiPathInfo, String> {
        let user = read(&USER)?;
        let system = read(&SYSTEM).unwrap_or_else(|_| Entry::empty());
        let in_user = listed(&user.text, dir);
        let in_system = listed(&system.text, dir);
        Ok(TuiPathInfo {
            dir: dir.to_string(),
            on: in_user || in_system,
            scope: if in_system {
                SYSTEM.name
            } else if in_user {
                USER.name
            } else {
                ""
            }
            .to_string(),
            supported: true,
        })
    }

    pub fn apply(dir: &str, enabled: bool) -> Result<TuiPathInfo, String> {
        let user = read(&USER)?;
        let system = read(&SYSTEM).ok();
        let in_user = listed(&user.text, dir);
        let in_system = system.as_ref().is_some_and(|s| listed(&s.text, dir));

        if enabled {
            if !in_user && !in_system {
                write(&USER, &Entry { text: appended(&user.text, dir), kind: user.kind })?;
                announce();
            }
        } else {
            let system_kind = system.as_ref().map_or(REG_EXPAND_SZ, |e| e.kind);
            let (changed, outcome) = disable(
                &user.text,
                system.as_ref().map(|s| s.text.as_str()),
                dir,
                |scope, text| match scope {
                    ScopeKind::System => write(&SYSTEM, &text_entry(text, system_kind)),
                    ScopeKind::User => write(&USER, &text_entry(text, user.kind)),
                },
            );
            if changed {
                announce();
            }
            outcome?;
        }
        query(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = r"C:\Program Files\Reasonix Studio\bin\rikkatui";

    #[test]
    fn a_folder_is_found_however_path_spells_it() {
        assert!(listed(r"C:\Windows;C:\Program Files\Reasonix Studio\bin\rikkatui\;C:\Tools", DIR));
        assert!(listed(&format!(r#""{DIR}""#), DIR));
        assert!(listed(&DIR.to_lowercase(), DIR));
        assert!(!listed(r"C:\Windows;C:\Tools", DIR));
        assert!(!listed("", DIR));
        assert!(!listed(r"C:\Tools\rikkatui-old", DIR));
    }

    #[test]
    fn an_empty_path_holds_nothing() {
        assert!(!listed(r"C:\\", ""));
        assert_eq!(dropped(r"C:\Windows;C:\Tools", ""), r"C:\Windows;C:\Tools");
    }

    #[test]
    fn appending_keeps_what_was_there() {
        assert_eq!(appended("", DIR), DIR);
        assert_eq!(appended("  ", DIR), DIR);
        assert_eq!(appended(r"C:\Windows", DIR), format!(r"C:\Windows;{DIR}"));
        assert_eq!(appended(r"C:\Windows;", DIR), format!(r"C:\Windows;{DIR}"));
        assert_eq!(appended(&format!(r"C:\Windows;{DIR};"), DIR), format!(r"C:\Windows;{DIR};"));
    }

    #[test]
    fn dropping_leaves_every_other_entry_in_place() {
        assert_eq!(dropped(&format!(r"C:\Windows;{DIR};C:\Tools"), DIR), r"C:\Windows;C:\Tools");
        assert_eq!(dropped(&format!(r"C:\Windows;{DIR}"), DIR), r"C:\Windows");
        assert_eq!(dropped(&format!(r"{DIR};{DIR}"), DIR), "");
        assert_eq!(dropped(&format!(r#"C:\Tools;"{DIR}";C:\Windows"#), DIR), r"C:\Tools;C:\Windows");
        assert_eq!(dropped(r"C:\Windows;C:\Tools", DIR), r"C:\Windows;C:\Tools");
    }

    #[test]
    fn a_denied_machine_scope_cleanup_still_clears_the_user_entry() {
        let mut cleared: Vec<(ScopeKind, String)> = Vec::new();
        let (changed, outcome) = disable(
            &format!(r"C:\Windows;{DIR}"),
            Some(&format!(r"C:\Windows;{DIR}")),
            DIR,
            |scope, text| {
                if scope == ScopeKind::System {
                    return Err("access-denied".to_string());
                }
                cleared.push((scope, text.to_string()));
                Ok(())
            },
        );
        assert!(changed, "the user hive changed, so the broadcast is owed");
        assert_eq!(outcome, Err("access-denied".to_string()));
        assert_eq!(cleared, vec![(ScopeKind::User, r"C:\Windows".to_string())]);
    }
}