//! 目录读取：条目、排序与根列表

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 读取档位：`Names` 只要名字与类型，`Full` 带大小与修改时间
///
/// Windows 上两档都会补隐藏属性：`Names` 对留下来的条目各查一次属性
/// （不开句柄），`Full` 复用已经读到的元数据
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Names,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
    pub len: u64,
    pub modified_ms: Option<u64>,
    /// 点开头，或 Windows 上带隐藏属性
    pub hidden: bool,
}

impl FsEntry {
    /// 点开头的条目在所有平台都算隐藏；Windows 另看文件属性
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<FsEntry>,
    /// 排序后超出门限、被截掉的条数
    pub truncated: usize,
}

/// 读一个目录。条目按目录优先、名字不区分大小写排序后截到 `limit`；
/// `Full` 的类型先看目录项，大小与修改时间只对留下来的条目取，别为截掉的
/// 条目白跑一次 `stat`；读取单个条目失败就跳过，不让一条坏链接拖垮整屏
pub fn read_dir(path: &Path, detail: Detail, limit: usize) -> io::Result<Listing> {
    let mut entries = Vec::new();
    for item in fs::read_dir(path)? {
        let Ok(item) = item else {
            continue;
        };
        let name = item.file_name().to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let entry_path = item.path();
        let Ok(file_type) = item.file_type() else {
            continue;
        };
        let dir = if file_type.is_symlink() {
            fs::metadata(&entry_path).is_ok_and(|meta| meta.is_dir())
        } else {
            file_type.is_dir()
        };
        entries.push(FsEntry {
            hidden: dot_hidden(&name),
            name,
            path: entry_path,
            dir,
            len: 0,
            modified_ms: None,
        });
    }
    sort_dirs_first(&mut entries);
    let truncated = entries.len().saturating_sub(limit);
    entries.truncate(limit);
    if detail == Detail::Full {
        entries.retain_mut(|entry| {
            let Ok(meta) = fs::metadata(&entry.path) else {
                return false;
            };
            entry.dir = meta.is_dir();
            entry.len = meta.len();
            entry.modified_ms = modified_ms(&meta);
            entry.hidden |= hidden_attribute(&meta);
            true
        });
    } else {
        #[cfg(windows)]
        for entry in &mut entries {
            // 属性不看内容，一条 GetFileAttributesW；网络盘仍慢在 IO
            entry.hidden |= hidden_at(&entry.path);
        }
    }
    Ok(Listing { entries, truncated })
}

fn dot_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Windows 隐藏属性位；其它平台没有这一位
#[cfg(windows)]
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

/// `Full` 档已经拿到元数据，直接读属性
#[cfg(windows)]
fn hidden_attribute(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
fn hidden_attribute(_meta: &fs::Metadata) -> bool {
    false
}

/// `Names` 档不读元数据：只问路径属性，一次 syscall，不开句柄
#[cfg(windows)]
#[allow(unsafe_code)] // GetFileAttributesW 是 Win32 原始绑定，调用前没有前置条件
fn hidden_at(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};

    // 路径要 NUL 结尾；失败给 INVALID_FILE_ATTRIBUTES（全 1），不能与隐藏位相与
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attributes != INVALID_FILE_ATTRIBUTES && attributes & FILE_ATTRIBUTE_HIDDEN != 0
}

/// 单条路径是否是目录；不存在或不可读返回错误
pub fn is_dir(path: &Path) -> io::Result<bool> {
    fs::metadata(path).map(|meta| meta.is_dir())
}

/// 目录在前；组内按名字不区分大小写，同名再按原串定序
fn sort_dirs_first(entries: &mut [FsEntry]) {
    entries.sort_by(|a, b| {
        b.dir.cmp(&a.dir).then_with(|| {
            let left = a.name.to_lowercase();
            let right = b.name.to_lowercase();
            left.cmp(&right).then_with(|| a.name.cmp(&b.name))
        })
    });
}

/// 根入口：Windows 盘符、Unix 挂载点。都标成目录，选择器与树按同一形状消费
pub fn roots() -> Vec<FsEntry> {
    let mut entries = Vec::new();
    for path in root_paths() {
        entries.push(FsEntry {
            name: path.display().to_string(),
            path,
            dir: true,
            len: 0,
            modified_ms: None,
            hidden: false,
        });
    }
    entries
}

#[cfg(windows)]
#[allow(unsafe_code)] // GetLogicalDrives 是 Win32 原始绑定，调用前没有前置条件
fn root_paths() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    // 只读逻辑盘位掩码，不碰盘符本身；掉线网络盘不会卡在这里
    let mask = unsafe { GetLogicalDrives() };
    (0u8..26)
        .filter(|bit| mask & (1u32 << bit) != 0)
        .map(|bit| PathBuf::from(format!("{}:\\", (b'A' + bit) as char)))
        .collect()
}

#[cfg(not(windows))]
fn root_paths() -> Vec<PathBuf> {
    let mut mounts = fs::read_to_string("/proc/mounts")
        .or_else(|_| fs::read_to_string("/etc/mtab"))
        .map(|text| parse_mounts(&text))
        .unwrap_or_default();
    if !mounts.iter().any(|path| path == Path::new("/")) {
        mounts.push(PathBuf::from("/"));
    }
    mounts.sort();
    mounts.dedup();
    mounts
}

#[cfg(not(windows))]
fn parse_mounts(text: &str) -> Vec<PathBuf> {
    const IGNORED: &[&str] = &[
        "proc",
        "sysfs",
        "devtmpfs",
        "devpts",
        "tmpfs",
        "cgroup",
        "cgroup2",
        "mqueue",
        "hugetlbfs",
        "debugfs",
        "tracefs",
        "securityfs",
        "pstore",
        "bpf",
        "autofs",
        "configfs",
        "fusectl",
        "ramfs",
        "rpc_pipefs",
        "nsfs",
        "binfmt_misc",
        "efivarfs",
    ];
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _device = fields.next()?;
            let mountpoint = fields.next()?;
            let fstype = fields.next()?;
            if IGNORED.contains(&fstype) || !mountpoint.starts_with('/') {
                return None;
            }
            Some(PathBuf::from(unescape_mount(mountpoint)))
        })
        .collect()
}

#[cfg(not(windows))]
fn unescape_mount(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && let Ok(value) = u8::from_str_radix(&raw[index + 1..index + 4], 8)
        {
            out.push(value);
            index += 4;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn modified_ms(meta: &fs::Metadata) -> Option<u64> {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_sort_directories_first_then_by_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Zeta")).unwrap();
        fs::create_dir(dir.path().join("alpha")).unwrap();
        fs::write(dir.path().join("beta.txt"), b"x").unwrap();
        fs::write(dir.path().join("Alpha.txt"), b"x").unwrap();

        let listing = read_dir(dir.path(), Detail::Full, usize::MAX).unwrap();
        let names: Vec<&str> = listing
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["alpha", "Zeta", "Alpha.txt", "beta.txt"]);
        assert!(listing.entries[0].dir);
        assert_eq!(listing.entries[2].len, 1);
        assert!(listing.entries[2].modified_ms.is_some());
    }

    #[test]
    fn dot_names_are_hidden() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".env"), b"x").unwrap();
        fs::write(dir.path().join("a.txt"), b"x").unwrap();

        let listing = read_dir(dir.path(), Detail::Names, usize::MAX).unwrap();
        let hidden: Vec<(&str, bool)> = listing
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.is_hidden()))
            .collect();
        assert_eq!(hidden, vec![(".env", true), ("a.txt", false)]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_hidden_attribute_marks_an_entry_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.txt");
        fs::write(&path, b"x").unwrap();
        assert!(
            std::process::Command::new("attrib")
                .arg("+h")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );

        let listing = read_dir(dir.path(), Detail::Names, usize::MAX).unwrap();
        assert!(listing.entries.iter().all(|entry| entry.is_hidden()));
    }

    #[test]
    fn names_skips_metadata_but_still_reports_directories() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("file.txt"), b"xyz").unwrap();

        let listing = read_dir(dir.path(), Detail::Names, usize::MAX).unwrap();
        let sub = listing.entries.iter().find(|entry| entry.name == "sub");
        let file = listing
            .entries
            .iter()
            .find(|entry| entry.name == "file.txt");
        assert!(sub.is_some_and(|entry| entry.dir));
        assert!(file.is_some_and(|entry| !entry.dir && entry.len == 0));
    }

    #[test]
    fn truncation_counts_what_the_limit_dropped() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        let listing = read_dir(dir.path(), Detail::Names, 2).unwrap();
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.truncated, 1);
        assert_eq!(listing.entries[0].name, "a.txt", "截断只砍尾部");
    }

    #[test]
    fn full_detail_fills_metadata_only_for_the_kept_entries() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        let listing = read_dir(dir.path(), Detail::Full, 2).unwrap();
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.truncated, 1);
        assert!(listing.entries.iter().all(|entry| entry.len == 1));
        assert!(
            listing
                .entries
                .iter()
                .all(|entry| entry.modified_ms.is_some())
        );
    }

    #[test]
    fn is_dir_reports_kind_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"abc").unwrap();
        assert!(!is_dir(&dir.path().join("a.txt")).unwrap());
        assert!(is_dir(dir.path()).unwrap());
        assert!(is_dir(&dir.path().join("missing")).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn mounts_skip_pseudo_filesystems_and_unescape_paths() {
        let text = "proc /proc proc rw 0 0\n\
                    tmpfs /run tmpfs rw 0 0\n\
                    /dev/sda1 / ext4 rw 0 0\n\
                    /dev/sdb1 /mnt/My\\040Disk vfat rw 0 0\n";
        assert_eq!(
            parse_mounts(text),
            vec![PathBuf::from("/"), PathBuf::from("/mnt/My Disk")]
        );
    }
}
