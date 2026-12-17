//! 文件系统读取与路径换算：文件选择器、文件树与落地页共用的唯一入口
//!
//! 这里只做数据与 IO、不认识 UI；git 的 stdout/stderr 各用一个短命线程，
//! 免得管道写满、卡住子进程。目录读取按显示需要分两档：
//! `Names` 不取元数据，`Full` 带大小与修改时间；排序与截断都在读完之后做，
//! 前 N 条因此稳定。路径归一化只做词法折叠，不解析符号链接

mod entry;
mod path;

pub mod git;

pub use entry::{Detail, FsEntry, Listing, is_dir, read_dir, roots};
pub use path::{display_path, display_slash, expand_tilde, home_dir, normalize, relative_to};
