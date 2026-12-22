//! The protocol-free half of a remote file layer: the volume's contract, the
//! entry shape and the content sniff — Go's `sftpfs` surface minus every SFTP
//! call. The exec arm is live; the sftp arm awaits a client-crate admission.

use std::future::Future;
use std::ops::BitOr;
use std::pin::Pin;

use crate::error::ExecError;
use crate::exec::Cancel;

/// How a volume's bytes travel. Go spells these as strings on the wire, so the
/// spelling is kept: it is what a peer reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
// Go: sftpfs.go:33 Mode, :37 ModeExec.
pub enum Mode {
    Sftp,
    Exec,
}

impl Mode {
    /// The wire spelling of this mode.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Sftp => "sftp",
            Mode::Exec => "exec",
        }
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The part of a remote filesystem the kernel bootstrap needs: state files,
/// tokens and the installed binary. Anything answering these eight calls can
/// host a kernel, whichever channel carries the bytes.
///
/// `mode` is Go's `ModeOf` type assertion folded into the trait: a `Files` that
/// does not say how its bytes travel answers `None`, exactly as Go answers the
/// empty `Mode`.
// Go: sftpfs.go:73 Files.
pub trait Files: Send + Sync {
    fn stat<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> StatFuture<'a>;
    fn read_file<'a>(&'a self, path: &'a str, max_size: i64, cancel: &'a Cancel) -> ReadFuture<'a>;
    fn write_file_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        cancel: &'a Cancel,
    ) -> CallFuture<'a>;
    fn mkdir_all<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> CallFuture<'a>;
    fn mkdir_exclusive<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> CallFuture<'a>;
    fn chmod<'a>(&'a self, path: &'a str, perm: FileMode, cancel: &'a Cancel) -> CallFuture<'a>;
    fn remove<'a>(&'a self, path: &'a str, recursive: bool, cancel: &'a Cancel) -> CallFuture<'a>;
    fn real_path<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> RealPathFuture<'a>;
    fn mode(&self) -> Option<Mode> {
        None
    }
}

/// A machine's whole file layer: what bootstrap needs, plus listing and
/// whole-file transfer. SFTP is one implementation and scripts under `/bin/sh`
/// the other, for a server that refuses the subsystem.
// Go: sftpfs.go:43 Volume.
pub trait Volume: Files {
    fn list<'a>(&'a self, dir: &'a str, cancel: &'a Cancel) -> ListFuture<'a>;
    /// The sink is `Send` because the boxed future it is borrowed into is `Send`.
    fn download<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn std::io::Write + Send),
        cancel: &'a Cancel,
    ) -> CountFuture<'a>;
    fn upload_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        cancel: &'a Cancel,
    ) -> CountFuture<'a>;
    fn close<'a>(&'a self, cancel: &'a Cancel) -> CallFuture<'a>;
}

pub type StatFuture<'a> = Pin<Box<dyn Future<Output = Result<Entry, ExecError>> + Send + 'a>>;
pub type ReadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(Vec<u8>, bool, Kind), ExecError>> + Send + 'a>>;
pub type CallFuture<'a> = Pin<Box<dyn Future<Output = Result<(), ExecError>> + Send + 'a>>;
pub type CountFuture<'a> = Pin<Box<dyn Future<Output = Result<i64, ExecError>> + Send + 'a>>;
pub type RealPathFuture<'a> = Pin<Box<dyn Future<Output = Result<String, ExecError>> + Send + 'a>>;
pub type ListFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<Entry>, ExecError>> + Send + 'a>>;

/// How `f`'s bytes travel, or `None` when `f` does not say.
// Go: sftpfs.go:53 ModeOf.
pub fn mode_of(f: &dyn Files) -> Option<Mode> {
    f.mode()
}

/// Resolves `dir` on `v` and lists what is inside it, in that machine's own
/// spelling. Blank means the login home, and the machine resolves the path:
/// `~` belongs to the account that logged in, and a symlinked project is listed
/// under the path it really has, or stepping up from it would leave the tree it
/// was reached through.
// Go: sftpfs.go:145 Dirs.
pub async fn dirs(
    v: &dyn Volume,
    dir: &str,
    cancel: &Cancel,
) -> Result<(String, Vec<Entry>), ExecError> {
    let wanted = if dir.trim().is_empty() { "~" } else { dir };
    let at = v.real_path(wanted, cancel).await?;
    match v.list(&at, cancel).await {
        Ok(entries) => Ok((at, entries)),
        Err(source) => {
            let exists = v
                .stat(&at, cancel)
                .await
                .map(|entry| entry.is_dir)
                .unwrap_or(false);
            if exists {
                return Err(ExecError::NotListable {
                    path: at,
                    source: Box::new(source),
                });
            }
            Err(source)
        }
    }
}

/// One directory entry. `is_dir` and `symlink` mirror Go's `Entry`: they are
/// redundant with `mode`, and callers read them without decoding the bits.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
// Go: sftpfs.go:87 Entry.
pub struct Entry {
    pub name: String,
    pub path: String,
    pub size: i64,
    pub mode: FileMode,
    /// Unix seconds.
    pub mod_time: i64,
    pub is_dir: bool,
    pub symlink: bool,
}

/// Classifies file content for preview purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// Go: sftpfs/detect.go:9 Kind, :13 KindText, :15 KindBinary.
pub enum Kind {
    /// UTF-8 (or ASCII) text safe to render and edit.
    Text,
    /// Contains NUL bytes or invalid UTF-8; not editable as text.
    Binary,
}

/// Bounds a text preview to keep memory and transfer sane.
pub const DEFAULT_READ_CAP: i64 = 4 << 20;
/// How many leading bytes `detect_kind` inspects.
pub const SNIFF_LEN: usize = 8 << 10;
/// A UTF-8 sequence is at most this many bytes, so this many trailing bytes can
/// be the split half of one.
const UTF_MAX_MINUS_ONE: usize = 3;

/// Classifies a leading sample of file content. A NUL byte marks binary
/// immediately; otherwise the sample must be valid UTF-8, allowing a trailing
/// rune cut by the sample boundary.
pub fn detect_kind(sample: &[u8]) -> Kind {
    // Go: sftpfs/detect.go:28-46.
    let sample = if sample.len() > SNIFF_LEN {
        &sample[..SNIFF_LEN]
    } else {
        sample
    };
    if sample.contains(&0) {
        return Kind::Binary;
    }
    if std::str::from_utf8(sample).is_ok() {
        return Kind::Text;
    }
    // The sample may have split a multi-byte rune at the tail, which is the cut
    // the reader makes, not the file's own content.
    for drop in 1..=UTF_MAX_MINUS_ONE {
        if drop > sample.len() {
            break;
        }
        if std::str::from_utf8(&sample[..sample.len() - drop]).is_ok() {
            return Kind::Text;
        }
    }
    Kind::Binary
}

/// The bit layout of a file mode, mirroring Go's `io/fs.FileMode` exactly so a
/// later wire port stays comparable: the permissions in the low nine bits, the
/// type bits above them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
// Go: execfs.go:171 FileMode's fs.FileMode.
pub struct FileMode(u32);

impl FileMode {
    // The layout of Go's `io/fs.FileMode`, measured off the reference: one bit
    // per flag running down from `Dir` at 1<<31 to `Irregular` at 1<<19, with
    // the nine permission bits below them. A wire port has to agree bit for
    // bit, so these are values, not a ranking.
    pub const DIR: FileMode = FileMode(1 << 31);
    pub const APPEND: FileMode = FileMode(1 << 30);
    pub const EXCLUSIVE: FileMode = FileMode(1 << 29);
    pub const TEMPORARY: FileMode = FileMode(1 << 28);
    pub const SYMLINK: FileMode = FileMode(1 << 27);
    pub const DEVICE: FileMode = FileMode(1 << 26);
    pub const NAMED_PIPE: FileMode = FileMode(1 << 25);
    pub const SOCKET: FileMode = FileMode(1 << 24);
    pub const SETUID: FileMode = FileMode(1 << 23);
    pub const SETGID: FileMode = FileMode(1 << 22);
    pub const CHAR_DEVICE: FileMode = FileMode(1 << 21);
    pub const STICKY: FileMode = FileMode(1 << 20);
    pub const IRREGULAR: FileMode = FileMode(1 << 19);
    pub const PERM: FileMode = FileMode(0o777);

    /// A mode from already-decoded flag bits.
    pub const fn from_bits(bits: u32) -> FileMode {
        FileMode(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    /// The nine permission bits, which is all `chmod` accepts.
    pub const fn perm(self) -> u32 {
        self.0 & 0o777
    }

    pub const fn is_dir(self) -> bool {
        self.0 & FileMode::DIR.0 != 0
    }

    pub const fn is_symlink(self) -> bool {
        self.0 & FileMode::SYMLINK.0 != 0
    }
}

impl BitOr for FileMode {
    type Output = FileMode;

    fn bitor(self, rhs: FileMode) -> FileMode {
        FileMode(self.0 | rhs.0)
    }
}

impl std::fmt::Debug for FileMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FileMode({:#o})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_spells_the_two_wires() {
        assert_eq!(Mode::Sftp.as_str(), "sftp");
        assert_eq!(Mode::Exec.as_str(), "exec");
        assert_eq!(Mode::Exec.to_string(), "exec");
    }

    #[test]
    fn detect_kind_reads_a_leading_sample() {
        // Ported from Go sftpfs/detect_test.go TestDetectKind.
        let cases: &[(&[u8], &[u8], Kind)] = &[
            (b"ascii", b"hello world\n", Kind::Text),
            (b"utf8", "héllo 世界".as_bytes(), Kind::Text),
            (b"empty", b"", Kind::Text),
            (b"nul", b"abc\0def", Kind::Binary),
            (b"invalid-utf8", &[0xff, 0xfe, 0xfd, 0xfc], Kind::Binary),
        ];
        for (name, input, want) in cases {
            assert_eq!(detect_kind(input), *want, "case {name:?}");
        }
        let long = vec![b'a'; 20_000];
        assert_eq!(detect_kind(&long), Kind::Text, "case \"long-text\"");
    }

    #[test]
    fn a_rune_split_at_the_sniff_boundary_is_still_text() {
        // Ported from Go TestDetectKindTruncatedRune.
        let mut body = vec![b'a'; SNIFF_LEN - 1];
        body.push("世".as_bytes()[0]);
        assert_eq!(detect_kind(&body), Kind::Text);
    }

    #[test]
    fn bytes_past_the_sniff_window_do_not_change_the_verdict() {
        // Go cuts the sample at sniffLen before it looks, so a NUL far past the
        // window cannot make text binary.
        let mut body = vec![b'a'; SNIFF_LEN + 64];
        let nul = body.len() - 1;
        body[nul] = 0;
        assert_eq!(detect_kind(&body), Kind::Text);
    }

    #[test]
    fn a_trailing_garbage_run_is_binary_even_short_of_the_window() {
        // Only a split final rune is forgiven; three bytes of it are not.
        assert_eq!(detect_kind(b"ok\xff\xfe\xfd\xfc"), Kind::Binary);
    }

    #[test]
    fn mode_of_says_nothing_for_a_files_that_does_not_tell() {
        // Go's interface assertion has no "unsupported" tier; a `Files` that
        // says nothing is what the silent stub is, and nothing more.
        fn unrunnable() -> ExecError {
            ExecError::Transport {
                op: "silent".into(),
                message: "the stub runs no script".into(),
            }
        }
        struct Silent;
        impl Files for Silent {
            fn stat<'a>(&'a self, _: &'a str, _: &'a Cancel) -> StatFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn read_file<'a>(&'a self, _: &'a str, _: i64, _: &'a Cancel) -> ReadFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn write_file_atomic<'a>(
                &'a self,
                _: &'a str,
                _: &'a [u8],
                _: FileMode,
                _: &'a Cancel,
            ) -> CallFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn mkdir_all<'a>(&'a self, _: &'a str, _: &'a Cancel) -> CallFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn mkdir_exclusive<'a>(&'a self, _: &'a str, _: &'a Cancel) -> CallFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn chmod<'a>(&'a self, _: &'a str, _: FileMode, _: &'a Cancel) -> CallFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn remove<'a>(&'a self, _: &'a str, _: bool, _: &'a Cancel) -> CallFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
            fn real_path<'a>(&'a self, _: &'a str, _: &'a Cancel) -> RealPathFuture<'a> {
                Box::pin(std::future::ready(Err(unrunnable())))
            }
        }
        let silent = Silent;
        assert_eq!(mode_of(&silent), None);
    }

    #[test]
    fn the_volume_trait_is_object_safe_and_carries_the_mode() {
        // A later lane hands these around as dyn Volume; the shape must stay
        // usable behind one reference.
        fn _object_safe(_: &dyn Volume, _: &dyn Files) {}
        assert_eq!(Mode::Exec.as_str(), "exec");
    }

    #[test]
    fn file_mode_bits_mirror_go_io_fs() {
        // Measured off the reference's `io/fs` constants rather than read back
        // out of this file: a wire port has to agree with them number for number.
        let flags: &[(&str, FileMode, u32)] = &[
            ("Dir", FileMode::DIR, 1 << 31),
            ("Append", FileMode::APPEND, 1 << 30),
            ("Exclusive", FileMode::EXCLUSIVE, 1 << 29),
            ("Temporary", FileMode::TEMPORARY, 1 << 28),
            ("Symlink", FileMode::SYMLINK, 1 << 27),
            ("Device", FileMode::DEVICE, 1 << 26),
            ("NamedPipe", FileMode::NAMED_PIPE, 1 << 25),
            ("Socket", FileMode::SOCKET, 1 << 24),
            ("Setuid", FileMode::SETUID, 1 << 23),
            ("Setgid", FileMode::SETGID, 1 << 22),
            ("CharDevice", FileMode::CHAR_DEVICE, 1 << 21),
            ("Sticky", FileMode::STICKY, 1 << 20),
            ("Irregular", FileMode::IRREGULAR, 1 << 19),
        ];
        for (name, mode, want) in flags {
            assert_eq!(mode.bits(), *want, "{name}");
            assert_eq!(mode.bits().count_ones(), 1, "{name} is one flag");
        }
        assert_eq!(FileMode::PERM.bits(), 0o777);
        assert_eq!((FileMode::DIR | FileMode::from_bits(0o755)).perm(), 0o755);
        assert!((FileMode::DIR | FileMode::from_bits(0o755)).is_dir());
        assert!(!FileMode::from_bits(0o644).is_dir());
        assert!(FileMode::from_bits(0o777 | FileMode::SYMLINK.bits()).is_symlink());
        assert_eq!(FileMode::from_bits(0o1777).perm(), 0o777);
    }
}
