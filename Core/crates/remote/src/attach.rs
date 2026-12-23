//! The browse projection: one directory on a far machine, in that machine's own
//! spelling. Go's `attach` package pairs this with a connection pool that dials,
//! supervises and releases a client; the pool is not ported, so what lives here
//! is the half that needs no connection to own — the answer a picker renders and
//! the rule that turns a volume's listing into it.

use crate::error::ExecError;
use crate::exec::Cancel;
use crate::volume::{Entry, Volume, dirs};

/// How many folders one answer carries. A home directory on a shared box holds
/// tens of thousands of entries, and a picker showing the first few hundred with
/// a note is the one that stays usable; silently cutting it would read as "that
/// folder is not there".
// Go: attach/browse.go:17 browseCap.
pub const BROWSE_CAP: usize = 500;

/// One directory inside a [`Listing`]. The name comes from the machine that owns
/// it for the same reason the parent does.
// Go: attach/browse.go:37 Folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub path: String,
}

/// One directory on the far machine, in that machine's own spelling.
// Go: attach/browse.go:24 Listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub path: String,
    /// Carried rather than cut from `path`: neither side's path rules describe
    /// the other's, and a Windows host answers a mac with a drive letter. Empty
    /// when the path is its own parent.
    pub parent: String,
    pub folders: Vec<Folder>,
    pub truncated: bool,
    /// The folder exists and is a directory, but the machine would not list what
    /// is inside. It can still be chosen.
    pub unlisted: bool,
}

/// Lists the directories under `dir` on `v`, resolving a blank `dir` to the
/// login home. An unlistable directory is an answer, not a failure.
// Go: attach/browse.go:47 Pool.Browse, minus the pool's dial and linger.
pub async fn browse(v: &dyn Volume, dir: &str, cancel: &Cancel) -> Result<Listing, ExecError> {
    match dirs(v, dir, cancel).await {
        Ok((at, entries)) => Ok(listing_of(&at, &entries)),
        Err(ExecError::NotListable { path, .. }) => {
            let mut out = listing_of(&path, &[]);
            out.unlisted = true;
            Ok(out)
        }
        Err(err) => Err(err),
    }
}

/// Projects a listing: directories only, in name order, cut at [`BROWSE_CAP`].
// Go: attach/browse.go:75 listingOf.
fn listing_of(at: &str, entries: &[Entry]) -> Listing {
    let mut out = Listing {
        path: at.to_string(),
        ..Default::default()
    };
    let up = parent_dir(at);
    if up != at {
        out.parent = up;
    }
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        out.folders.push(Folder {
            name: entry.name.clone(),
            path: entry.path.clone(),
        });
    }
    // The far filesystem answers in whatever order it holds them.
    out.folders.sort_by(|a, b| a.name.cmp(&b.name));
    if out.folders.len() > BROWSE_CAP {
        out.folders.truncate(BROWSE_CAP);
        out.truncated = true;
    }
    out
}

/// The directory part of a resolved POSIX path: `/a/b` steps up to `/a`, the
/// root is its own parent, and a bare name has no parent to carry.
fn parent_dir(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        None if trimmed.is_empty() => "/".to_string(),
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(index) => trimmed[..index].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::volume::{
        CallFuture, CountFuture, FileMode, ListFuture, ReadFuture, RealPathFuture, StatFuture,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Answers {
        real_path: Result<String, ExecError>,
        list: Result<Vec<Entry>, ExecError>,
        stat: Result<Entry, ExecError>,
    }

    /// A volume that answers from a fixed set and remembers what it was asked,
    /// so the tests name the call sequence the projection depends on.
    struct Stub {
        answers: Answers,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Stub {
        fn new(answers: Answers) -> Self {
            Self {
                answers,
                asked: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().expect("asked").clone()
        }

        fn take(&self, op: &str) -> Answers {
            self.asked.lock().expect("asked").push(op.to_string());
            self.answers.clone()
        }
    }

    fn dir_entry(name: &str, path: &str) -> Entry {
        Entry {
            name: name.to_string(),
            path: path.to_string(),
            is_dir: true,
            mode: FileMode::DIR,
            ..Default::default()
        }
    }

    fn file_entry(name: &str, path: &str) -> Entry {
        Entry {
            name: name.to_string(),
            path: path.to_string(),
            ..Default::default()
        }
    }

    fn refused(path: &str) -> ExecError {
        ExecError::PermissionDenied {
            op: path.to_string(),
        }
    }

    impl crate::volume::Files for Stub {
        fn stat<'a>(&'a self, _path: &'a str, _: &'a Cancel) -> StatFuture<'a> {
            Box::pin(async move { self.take("stat").stat })
        }
        fn read_file<'a>(&'a self, _: &'a str, _: i64, _: &'a Cancel) -> ReadFuture<'a> {
            Box::pin(std::future::ready(Err(ExecError::Transport {
                op: "read".into(),
                message: "unused".into(),
            })))
        }
        fn write_file_atomic<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: FileMode,
            _: &'a Cancel,
        ) -> CallFuture<'a> {
            Box::pin(std::future::ready(Ok(())))
        }
        fn mkdir_all<'a>(&'a self, _: &'a str, _: &'a Cancel) -> CallFuture<'a> {
            Box::pin(std::future::ready(Ok(())))
        }
        fn mkdir_exclusive<'a>(&'a self, _: &'a str, _: &'a Cancel) -> CallFuture<'a> {
            Box::pin(std::future::ready(Ok(())))
        }
        fn chmod<'a>(&'a self, _: &'a str, _: FileMode, _: &'a Cancel) -> CallFuture<'a> {
            Box::pin(std::future::ready(Ok(())))
        }
        fn remove<'a>(&'a self, _: &'a str, _: bool, _: &'a Cancel) -> CallFuture<'a> {
            Box::pin(std::future::ready(Ok(())))
        }
        fn real_path<'a>(&'a self, _path: &'a str, _: &'a Cancel) -> RealPathFuture<'a> {
            Box::pin(async move { self.take("realpath").real_path })
        }
    }

    impl Volume for Stub {
        fn list<'a>(&'a self, _: &'a str, _: &'a Cancel) -> ListFuture<'a> {
            Box::pin(async move { self.take("list").list })
        }
        fn download<'a>(
            &'a self,
            _: &'a str,
            _: &'a mut (dyn std::io::Write + Send),
            _: &'a Cancel,
        ) -> CountFuture<'a> {
            Box::pin(std::future::ready(Ok(0)))
        }
        fn upload_atomic<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: FileMode,
            _: &'a Cancel,
        ) -> CountFuture<'a> {
            Box::pin(std::future::ready(Ok(0)))
        }
        fn close<'a>(&'a self, _: &'a Cancel) -> CallFuture<'a> {
            Box::pin(std::future::ready(Ok(())))
        }
    }

    fn home_listing() -> Answers {
        Answers {
            real_path: Ok("/home/me".to_string()),
            list: Ok(vec![
                dir_entry("training", "/home/me/training"),
                dir_entry("eval", "/home/me/eval"),
                file_entry("notes.md", "/home/me/notes.md"),
            ]),
            stat: Ok(dir_entry("me", "/home/me")),
        }
    }

    #[tokio::test]
    async fn a_blank_dir_browses_the_login_home() {
        let stub = Stub::new(home_listing());
        let got = browse(&stub, "", &Cancel::new())
            .await
            .expect("browse the home");
        assert_eq!(stub.asked(), vec!["realpath", "list"]);
        assert_eq!(got.path, "/home/me");
        assert_eq!(got.parent, "/home");
        let names: Vec<&str> = got.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["eval", "training"], "dirs only, in name order");
        assert!(!got.truncated);
        assert!(!got.unlisted);
    }

    #[tokio::test]
    async fn an_unlistable_directory_is_an_answer_not_a_failure() {
        let stub = Stub::new(Answers {
            real_path: Ok("/home/me/locked".to_string()),
            list: Err(refused("/home/me/locked")),
            stat: Ok(dir_entry("locked", "/home/me/locked")),
        });
        let got = browse(&stub, "~/locked", &Cancel::new())
            .await
            .expect("an unlistable folder still answers");
        assert!(got.unlisted);
        assert_eq!(got.path, "/home/me/locked");
        assert!(got.folders.is_empty());
        assert_eq!(stub.asked(), vec!["realpath", "list", "stat"]);
    }

    #[tokio::test]
    async fn a_listing_that_failed_elsewhere_keeps_its_own_identity() {
        // The refusal tier is decided by what `stat` says, so a missing path
        // travels as the listing's own error rather than becoming "unlisted".
        let stub = Stub::new(Answers {
            real_path: Ok("/home/me/gone".to_string()),
            list: Err(ExecError::NotFound {
                op: "list /home/me/gone".into(),
            }),
            stat: Err(ExecError::NotFound {
                op: "stat /home/me/gone".into(),
            }),
        });
        let err = browse(&stub, "gone", &Cancel::new())
            .await
            .expect_err("a missing folder is not a listing");
        assert!(matches!(err, ExecError::NotFound { .. }), "{err:?}");
        assert_eq!(stub.asked(), vec!["realpath", "list", "stat"]);
    }

    #[tokio::test]
    async fn a_refused_resolution_never_reaches_the_listing() {
        let stub = Stub::new(Answers {
            real_path: Err(refused("~")),
            list: Ok(vec![]),
            stat: Ok(dir_entry("me", "/home/me")),
        });
        let err = browse(&stub, "  ", &Cancel::new())
            .await
            .expect_err("an unresolvable home is the failure");
        assert!(matches!(err, ExecError::PermissionDenied { .. }), "{err:?}");
        assert_eq!(stub.asked(), vec!["realpath"]);
    }

    #[test]
    fn the_cap_leaves_a_truncated_answer_at_the_boundary() {
        // Go cuts and flags only past the cap, so a full-but-not-overflowing
        // answer reads as complete.
        let at_cap: Vec<Entry> = (0..BROWSE_CAP)
            .map(|i| dir_entry(&format!("d{i:04}"), &format!("/home/me/d{i:04}")))
            .collect();
        let got = listing_of("/home/me", &at_cap);
        assert_eq!(got.folders.len(), BROWSE_CAP);
        assert!(!got.truncated);

        let mut over = at_cap;
        over.push(dir_entry("zz", "/home/me/zz"));
        let got = listing_of("/home/me", &over);
        assert!(got.truncated);
        assert_eq!(got.folders.len(), BROWSE_CAP);
        assert_eq!(got.folders.last().expect("tail").name, "d0499");
    }

    #[test]
    fn the_root_carries_no_parent() {
        let got = listing_of("/", &[dir_entry("srv", "/srv")]);
        assert_eq!(got.path, "/");
        assert_eq!(got.parent, "");
        assert_eq!(got.folders.len(), 1);
    }

    #[test]
    fn parent_dir_walks_up_one_posix_level() {
        let cases: &[(&str, &str)] = &[
            ("/home/me/project", "/home/me"),
            ("/home", "/"),
            ("/", "/"),
            ("//", "/"),
            ("project", "."),
        ];
        for (path, want) in cases {
            assert_eq!(parent_dir(path), *want, "{path}");
        }
    }
}
