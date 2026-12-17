#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use std::path::PathBuf;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

/// 存档目录：%APPDATA%\com.rikka.termgrid
fn store_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    Ok(dir)
}

/// 只收扁平文件名，前端传不进 ../ 这类越界名字
fn store_path(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        return Err(format!("非法的存档名：{name}"));
    }
    Ok(store_dir(app)?.join(name))
}

#[tauri::command]
fn store_list(app: AppHandle) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(store_dir(&app)?).map_err(|error| error.to_string())? {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

#[tauri::command]
fn store_read(app: AppHandle, name: String) -> Result<Option<String>, String> {
    match std::fs::read_to_string(store_path(&app, &name)?) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
fn store_write(app: AppHandle, name: String, contents: String) -> Result<(), String> {
    std::fs::write(store_path(&app, &name)?, contents).map_err(|error| error.to_string())
}

#[tauri::command]
fn store_delete(app: AppHandle, name: String) -> Result<(), String> {
    match std::fs::remove_file(store_path(&app, &name)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// 导出用：前端给绝对路径与 base64，路径来自系统保存框
#[tauri::command]
fn write_file(path: String, data: String) -> Result<(), String> {
    let bytes = STANDARD.decode(data).map_err(|error| error.to_string())?;
    std::fs::write(path, bytes).map_err(|error| error.to_string())
}

#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| error.to_string())
}

/// 托盘「退出」用的前端确认：落盘完成后再结束进程
#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// 把主窗口叫回前台：托盘左键与菜单「显示主窗口」都走这里
fn reveal(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// 第二个实例的唤回请求：双击图标时首个实例可能还在建窗口，等它就绪再唤
fn reveal_when_ready(app: &AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || {
        for _ in 0..40 {
            if handle.get_webview_window("main").is_some() {
                reveal(&handle);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
}

/// 真正退出的唯一入口：先让前端把排队中的写入落盘，2 秒还没退就强退，免得点了没反应
fn request_quit(app: &AppHandle) {
    let _ = app.emit("termgrid://quit", ());
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        handle.exit(0);
    });
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 TermGrid", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&show, &separator, &quit])?;

    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("TermGrid")
        .menu(&menu)
        // 左键留给「显示窗口」，右键才弹菜单
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => reveal(app),
            "quit" => request_quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn main() {
    let app = tauri::Builder::default()
        // 单实例必须排在所有插件与 setup 之前：第二个进程在这里就被结束，请求转给已在跑的实例
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            reveal_when_ready(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            setup_tray(app.handle())?;
            // 默认尺寸按显示器算：写死的值在 1440×900 上会铺满整屏
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(Some(monitor)) = window.current_monitor() {
                    let logical = monitor.size().to_logical::<f64>(monitor.scale_factor());
                    let width = (logical.width * 0.8).clamp(960.0, 1600.0);
                    let height = (logical.height * 0.8).clamp(620.0, 1000.0);
                    let _ = window.set_size(tauri::LogicalSize::new(width, height));
                    let _ = window.center();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            store_list,
            store_read,
            store_write,
            store_delete,
            write_file,
            read_text_file,
            quit_app
        ])
        .build(tauri::generate_context!())
        .expect("TermGrid 启动失败");

    app.run(|app, event| {
        // 点 X 只收进托盘：拦下关闭再隐藏，进程继续跑
        if let tauri::RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } = event
        {
            api.prevent_close();
            if let Some(window) = app.get_webview_window(&label) {
                let _ = window.hide();
            }
        }
    });
}
