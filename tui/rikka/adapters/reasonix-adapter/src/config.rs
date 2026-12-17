use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct Config {
    /// host 程序路径：只来自命令行，不做 PATH 或安装位探测。
    pub host_bin: PathBuf,
    /// host 的 data 目录（`REASONIX_HOME`）；不设则继承环境，与 GUI 共用默认 home。
    pub host_home: Option<PathBuf>,
    /// 关掉 GUI hook：只用于测试或排障，正常运行时由 GUI 决定连接来源。
    pub no_gui_hook: bool,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.host_bin.as_os_str().is_empty() {
            return Err("--host-bin is required: pass the reasonix-studio-host executable".into());
        }
        Ok(())
    }
}
