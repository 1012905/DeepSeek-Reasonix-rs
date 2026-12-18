//! 本机信息快照：app 启动时采集一次，卡片只读
//!
//! 采集不到的平台留空，卡片上整行不出现

/// 对话页开头名片的本机信息
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInfo {
    pub user: String,
    pub host: String,
    /// 完整的系统名，如 `Windows 10 Pro for Workstations`
    pub os: String,
    /// 版本号或 build 号，随平台能拿到什么写什么
    pub build: String,
    pub cpu: String,
    /// 物理内存总量
    pub memory_mb: u64,
    /// 终端名与版本，如 `Windows Terminal (1.22.10731.0)`
    pub terminal: String,
    /// 本程序版本
    pub version: String,
}

impl SystemInfo {
    /// `user@host`：缺一半就只写有的一半，两样都缺返回空
    pub fn account(&self) -> String {
        match (self.user.is_empty(), self.host.is_empty()) {
            (false, false) => format!("{}@{}", self.user, self.host),
            (false, true) => self.user.clone(),
            (true, false) => self.host.clone(),
            (true, true) => String::new(),
        }
    }

    /// 内存总量；没采到就是空串
    pub fn memory(&self) -> String {
        if self.memory_mb == 0 {
            String::new()
        } else {
            format!("{} MB", self.memory_mb)
        }
    }
}
