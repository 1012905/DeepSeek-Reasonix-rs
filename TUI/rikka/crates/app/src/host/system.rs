//! 本机信息采集：启动时一次，之后卡片只读
//!
//! 跨平台走 sysinfo；它给不到的项（GPU、屏幕分辨率）留空，卡片不显示。
//! 终端身份由 `which-terminal` 探测，同样只采一次

use tui_ui::SystemInfo;

pub(crate) fn collect() -> SystemInfo {
    let system = sysinfo::System::new_all();
    SystemInfo {
        user: std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_default(),
        host: sysinfo::System::host_name().unwrap_or_default(),
        os: sysinfo::System::long_os_version().unwrap_or_default(),
        build: sysinfo::System::os_version().unwrap_or_default(),
        cpu: system
            .cpus()
            .first()
            .map(|cpu| cpu.brand().trim().to_owned())
            .unwrap_or_default(),
        memory_mb: system.total_memory() / (1024 * 1024),
        terminal: tui_terminal::identify(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    }
}
