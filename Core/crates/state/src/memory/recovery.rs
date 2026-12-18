use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

use super::Store;
use super::error::Error;
use super::index;
use super::model::Memory;
use super::paths::{blank_directory, safe_join, slug};
use super::read::{find_active_in_dir, load_memory_nofollow, read_directory};
use super::root;
use super::save::{rename, write_create};

#[derive(Clone)]
struct Artifact {
    dir: PathBuf,
    file: String,
    name: String,
    stamp: i64,
    memory: Option<Memory>,
}

impl Artifact {
    fn path(&self) -> PathBuf {
        self.dir.join(&self.file)
    }
}

pub(crate) fn recover(store: &Store, id: &str) -> Result<(Memory, PathBuf, bool), Error> {
    let (staged, retired) = publish_artifacts(store)?;
    let mut picked: Option<(Artifact, Artifact)> = None;
    for candidate in staged {
        if candidate
            .memory
            .as_ref()
            .is_none_or(|memory| memory.id != id)
        {
            continue;
        }
        let Some(old) = retired.get(&candidate.stamp) else {
            continue;
        };
        if picked
            .as_ref()
            .is_some_and(|(best, _)| candidate.stamp <= best.stamp)
        {
            continue;
        }
        picked = Some((candidate, old.clone()));
    }
    let Some((staged, retired)) = picked else {
        return Ok((Memory::default(), PathBuf::new(), false));
    };
    if retired.memory.is_some() {
        roll_back(store, id, &retired, &staged)
    } else {
        finish(store, id, &staged, &retired)
    }
}

fn publish_artifacts(store: &Store) -> Result<(Vec<Artifact>, BTreeMap<i64, Artifact>), Error> {
    let mut staged = Vec::new();
    let mut retired = BTreeMap::new();
    for dir in store.dirs() {
        if blank_directory(&dir) {
            continue;
        }
        for entry in read_directory(&dir)? {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(hidden) = entry.file_name().into_string().ok() else {
                continue;
            };
            let is_staged = hidden.starts_with(".staged-");
            let prefix = if is_staged {
                ".staged-"
            } else if hidden.starts_with(".retired-") {
                ".retired-"
            } else {
                continue;
            };
            let Some((name, stamp)) = parse_artifact_name(&hidden, prefix) else {
                continue;
            };
            let path = dir.join(&hidden);
            let memory = match load_memory_nofollow(&path) {
                Ok(Some(memory)) => Some(memory),
                Ok(None) => None,
                Err(_) => None,
            };
            let artifact = Artifact {
                dir: dir.clone(),
                file: hidden,
                name,
                stamp,
                memory,
            };
            if is_staged {
                if artifact.memory.is_some() {
                    staged.push(artifact);
                }
            } else {
                retired.entry(stamp).or_insert(artifact);
            }
        }
    }
    Ok((staged, retired))
}

fn parse_artifact_name(hidden: &str, prefix: &str) -> Option<(String, i64)> {
    let stem = hidden.strip_prefix(prefix)?;
    let cut = stem.rfind('-')?;
    if cut == 0 {
        return None;
    }
    let stamp = stem[cut + 1..].parse::<i64>().ok()?;
    (stamp > 0).then(|| (stem[..cut].to_owned(), stamp))
}

fn roll_back(
    store: &Store,
    id: &str,
    retired: &Artifact,
    staged: &Artifact,
) -> Result<(Memory, PathBuf, bool), Error> {
    let (raw, mode) = read_artifact(retired)?;
    let name = slug(&retired.name);
    let path = safe_join(&retired.dir, &format!("{name}.md"))?;
    match write_create(&path, &raw, mode) {
        Ok(()) => {}
        Err(cause) if cause.io_kind() == Some(io::ErrorKind::AlreadyExists) => {
            return Err(Error::RecoveryNameCollision {
                id: id.to_owned(),
                name,
                active_id: None,
            });
        }
        Err(cause) => return Err(cause),
    }
    drop_artifacts(retired, staged);
    let mut restored = retired.memory.clone().unwrap_or_default();
    restored.id = id.to_owned();
    restored.name = name.clone();
    if restored.scope.is_none() {
        restored.scope = Some(store.scope_for_dir(&retired.dir));
    }
    index::reindex(&retired.dir, &name, &restored)?;
    Ok((restored, path, true))
}

fn finish(
    store: &Store,
    id: &str,
    staged: &Artifact,
    retired: &Artifact,
) -> Result<(Memory, PathBuf, bool), Error> {
    let name = slug(&staged.name);
    let path = safe_join(&staged.dir, &format!("{name}.md"))?;
    let (active, _, active_exists) =
        find_active_in_dir(&staged.dir, &name, store.scope_for_dir(&staged.dir))?;
    if active_exists && active.id != id {
        return Err(Error::RecoveryNameCollision {
            id: id.to_owned(),
            name,
            active_id: Some(active.id),
        });
    }
    rename(&staged.path(), &path)?;
    drop_artifacts(staged, retired);
    let mut restored = staged.memory.clone().unwrap_or_default();
    restored.id = id.to_owned();
    restored.name = name.clone();
    if restored.scope.is_none() {
        restored.scope = Some(store.scope_for_dir(&staged.dir));
    }
    index::reindex(&staged.dir, &name, &restored)?;
    Ok((restored, path, true))
}

fn read_artifact(artifact: &Artifact) -> Result<(Vec<u8>, u32), Error> {
    let path = artifact.path();
    if let Err(source) = super::fault::fault("read-fact", &path) {
        return Err(Error::FactRead(super::FactReadError {
            path: path.clone(),
            source,
        }));
    }
    let raw = root::read_nofollow(&path)?;
    let root = root::Root::open(&artifact.dir)?;
    let mode = root.mode_nofollow(&artifact.file, &path)?;
    Ok((raw, mode))
}

fn drop_artifacts(first: &Artifact, second: &Artifact) {
    for artifact in [first, second] {
        let path = artifact.path();
        let Some(parent) = path.parent() else {
            continue;
        };
        let Some(name) = path.file_name() else {
            continue;
        };
        if let Ok(root) = root::Root::open(parent) {
            let _ = root.remove(name, &path);
        }
    }
}
