//! `Ctrl+G` 外部编辑器：临时文件往返，Unix 挂起终端，Windows 在新控制台打开

use std::env;
#[cfg(windows)]
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, ExitStatus};

const LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Edited(String),
    Unchanged,
    Failed(String),
}

/// 在挂起终端之前解析：没有编辑器就不要动终端
pub fn resolve() -> Option<Vec<String>> {
    resolve_editor(env::var("VISUAL").ok(), env::var("EDITOR").ok())
}

pub fn edit(argv: &[String], draft: &str) -> Outcome {
    #[cfg(windows)]
    {
        let line = format!(
            "begin temp_dir={:?} argv={:?} tmp={:?} cwd={:?}\n",
            env::temp_dir(),
            argv,
            env::var("TMP").ok(),
            env::current_dir().ok()
        );
        let _ = fs::write(diag_path(), &line);
    }
    let path = match temp_draft(draft) {
        Ok(path) => path,
        Err(error) => {
            #[cfg(windows)]
            {
                let _ = fs::write(diag_path(), &format!("temp_draft error: {error}\n"));
            }
            return Outcome::Failed(error.to_string());
        }
    };
    let status = launch(argv, &path);
    // 编辑器可能以 rename 原子保存，读回必须走路径而不是创建时的句柄
    let saved = fs::metadata(&path).and_then(|meta| {
        if meta.len() > LIMIT as u64 {
            return Err(io::Error::other(format!(
                "edited draft exceeds {} MiB",
                LIMIT / (1024 * 1024)
            )));
        }
        fs::read(&path)
    });
    match status {
        Ok(status) => finish(draft, status.success(), saved),
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

/// 随机名 + O_EXCL + 0600：路径不可预测，草稿也不对同机其他用户可读
/// 写的是已创建的句柄，避免 create 与 write 之间被替换；写完立即关闭句柄，
/// 否则以截断/重定向方式保存的编辑器在 Windows 上会遇到共享冲突
fn temp_draft(draft: &str) -> io::Result<tempfile::TempPath> {
    let mut file = tempfile::Builder::new()
        .prefix("agent-tui-")
        .suffix(".md")
        .tempfile()?;
    file.write_all(draft.as_bytes())?;
    Ok(file.into_temp_path())
}

/// `$VISUAL` 优先，其次 `$EDITOR`；空值与不可拆分的命令视为未设置
fn resolve_editor(visual: Option<String>, editor: Option<String>) -> Option<Vec<String>> {
    let raw = visual
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            editor
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })?;
    let argv = split_command(&raw);
    (!argv.is_empty()).then_some(argv)
}

/// 按引号拆分 `code --wait` / `"C:\Program Files\...\nvim.exe" -f`
fn split_command(command_line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut has_token = false;
    for ch in command_line.chars() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                has_token = true;
            }
            ch if ch.is_whitespace() => {
                if !current.is_empty() || has_token {
                    args.push(std::mem::take(&mut current));
                }
                has_token = false;
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() || has_token {
        args.push(current);
    }
    args
}

fn launch(argv: &[String], file: &Path) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    {
        Command::new(&argv[0]).args(&argv[1..]).arg(file).status()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

        // 新控制台给编辑器独立的 stdin，避免与 TUI 的阻塞读线程抢按键
        let (program, via_cmd) = resolve_windows(&argv[0]);
        let mut command = if via_cmd {
            let mut command =
                Command::new(env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()));
            let payload = argv
                .iter()
                .map(|arg| quote_cmd(arg))
                .chain(std::iter::once(quote_cmd(&file.to_string_lossy())))
                .collect::<Vec<_>>()
                .join(" ");
            // `/s` 只剥一层引号；交给 Rust 的自动转义会多出一层，cmd 会把
            // 转义符当命令名。用 raw_arg 让命令行原样送达
            command.args(["/d", "/s", "/c"]);
            command.raw_arg(format!("\"{payload}\""));
            command
        } else {
            let mut command = Command::new(program);
            command.args(&argv[1..]).arg(file);
            command
        };
        command.creation_flags(CREATE_NEW_CONSOLE);
        command.status()
    }
}

#[cfg(windows)]
fn resolve_windows(command: &str) -> (OsString, bool) {
    if Path::new(command).extension().is_some() {
        let via_cmd = matches!(
            Path::new(command)
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("cmd" | "bat")
        );
        return (command.into(), via_cmd);
    }
    let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let path = env::var_os("PATH").unwrap_or_default();
    for dir in env::split_paths(&path) {
        for ext in extensions.split(';').filter(|ext| !ext.is_empty()) {
            let candidate = dir.join(format!("{command}{ext}"));
            if candidate.is_file() {
                let via_cmd = matches!(
                    candidate
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(str::to_ascii_lowercase)
                        .as_deref(),
                    Some("cmd" | "bat")
                );
                return (candidate.into_os_string(), via_cmd);
            }
        }
    }
    (command.into(), false)
}

#[cfg(windows)]
fn quote_cmd(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".into();
    }
    if !arg
        .chars()
        .any(|ch| ch.is_whitespace() || "\"&|<>^".contains(ch))
    {
        return arg.to_owned();
    }
    format!("\"{}\"", arg.replace('"', "\\\""))
}

fn finish(draft: &str, success: bool, saved: io::Result<Vec<u8>>) -> Outcome {
    if !success {
        // 非零退出沿用 builder 的取消语义：保留原稿
        return Outcome::Unchanged;
    }
    let saved = match saved {
        Ok(saved) => String::from_utf8_lossy(&saved).into_owned(),
        Err(error) => return Outcome::Failed(error.to_string()),
    };
    let original = normalize_newlines(draft);
    let saved = normalize_newlines(&saved);
    if saved == original {
        return Outcome::Unchanged;
    }
    // 编辑器保存时补上的一个结尾换行不算用户输入
    let stripped = if !original.ends_with('\n') {
        saved.strip_suffix('\n').unwrap_or(&saved)
    } else {
        &saved
    };
    if stripped == original {
        Outcome::Unchanged
    } else {
        Outcome::Edited(stripped.to_owned())
    }
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_drafts_are_unpredictable_and_private() {
        let first = temp_draft("draft").expect("first temp file");
        let second = temp_draft("draft").expect("second temp file");
        assert_ne!(&*first, &*second);
        assert_eq!(fs::read_to_string(&first).expect("read back"), "draft");
        let name = first.file_name().expect("file name").to_string_lossy();
        assert_ne!(
            name.as_ref(),
            format!("agent-tui-{}.md", std::process::id()).as_str()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
    }

    #[test]
    fn splits_quoted_editor_commands() {
        assert_eq!(
            split_command(r#"code --wait"#),
            vec!["code".to_owned(), "--wait".to_owned()]
        );
        assert_eq!(
            split_command(r#""C:\Program Files\Neovim\bin\nvim.exe" -f"#),
            vec![
                r"C:\Program Files\Neovim\bin\nvim.exe".to_owned(),
                "-f".to_owned()
            ]
        );
        assert_eq!(split_command("   "), Vec::<String>::new());
    }

    #[test]
    fn visual_wins_over_editor_and_empty_values_are_ignored() {
        assert_eq!(
            resolve_editor(Some("vim".into()), Some("nano".into())),
            Some(vec!["vim".to_owned()])
        );
        assert_eq!(
            resolve_editor(Some("  ".into()), Some("nano".into())),
            Some(vec!["nano".to_owned()])
        );
        assert_eq!(resolve_editor(None, None), None);
    }

    #[test]
    fn reads_back_edits_and_strips_one_saved_newline() {
        assert_eq!(
            finish("draft", true, Ok(b"draft\n".to_vec())),
            Outcome::Unchanged
        );
        assert_eq!(
            finish("draft", true, Ok(b"edited\n".to_vec())),
            Outcome::Edited("edited".to_owned())
        );
        assert_eq!(
            finish("draft", true, Ok(b"edited\r\n".to_vec())),
            Outcome::Edited("edited".to_owned())
        );
        assert_eq!(
            finish("a\nb", true, Ok(b"a\nb\n\n".to_vec())),
            Outcome::Edited("a\nb\n".to_owned())
        );
    }

    #[test]
    fn a_nonzero_exit_keeps_the_draft() {
        assert_eq!(
            finish("draft", false, Ok(b"edited".to_vec())),
            Outcome::Unchanged
        );
    }

    #[test]
    #[ignore]
    fn probe_batch_editor_round_trip() {
        use std::env;
        let dir = env::temp_dir().join(format!("probe-editor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("editor dir");
        let script = dir.join("editor.cmd");
        fs::write(&script, "@echo off\r\n> \"%~1\" echo edited draft\r\n").expect("write script");
        println!("PROBE_TEMP {:?}", env::temp_dir());
        println!("PROBE_VISUAL {:?}", env::var("VISUAL"));
        let argv = vec![script.to_str().expect("path").to_owned()];
        let path = temp_draft("draft").expect("temp draft");
        println!("PROBE_DRAFT {:?}", path.display());
        let status = launch(&argv, &path);
        println!("PROBE_STATUS {status:?}");
        println!("PROBE_META {:?}", fs::metadata(&path).err().map(|e| e.to_string()));
        println!("PROBE_READ {:?}", fs::read_to_string(&path).err().map(|e| e.to_string()));
        println!("PROBE_OUTCOME {:?}", edit(&argv, "draft"));
        let _ = fs::remove_dir_all(&dir);
    }
}
