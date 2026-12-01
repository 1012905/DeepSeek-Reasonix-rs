use std::io::{self, Read};
use std::path::Path;

use cap_fs_ext::{DirExt, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::ambient_authority;
#[cfg(unix)]
use cap_std::fs::DirBuilderExt as _;
use cap_std::fs::{Dir, DirBuilder, OpenOptions};

use super::error::Error;

pub(crate) struct Root {
    dir: Dir,
}

impl Root {
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        #[cfg(test)]
        if let Err(source) = super::fault::fault("open-root", path) {
            return Err(Error::io("open memory root", path, source));
        }
        let dir = Dir::open_ambient_dir(path, ambient_authority())
            .map_err(|source| Error::io("open memory root", path, source))?;
        Ok(Self { dir })
    }

    pub(crate) fn as_dir(&self) -> &Dir {
        &self.dir
    }

    pub(crate) fn entries(&self) -> Result<Vec<cap_std::fs::DirEntry>, Error> {
        let mut entries = self
            .dir
            .entries()
            .map_err(|source| Error::io("read memory directory", ".", source))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| Error::io("read memory directory", ".", source))?;
        entries.sort_by_key(|entry| entry.file_name());
        Ok(entries)
    }

    pub(crate) fn child_dir(&self, path: &str, create: bool) -> Result<Dir, Error> {
        match self.dir.open_dir_nofollow(path) {
            Ok(dir) => Ok(dir),
            Err(source) if create && source.kind() == io::ErrorKind::NotFound => {
                #[allow(unused_mut)]
                let mut builder = DirBuilder::new();
                #[cfg(unix)]
                builder.mode(0o755);
                match self.dir.create_dir_with(Path::new(path), &builder) {
                    Ok(()) => {}
                    Err(source) if source.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(source) => {
                        return Err(Error::io("create memory subdirectory", path, source));
                    }
                }
                self.dir
                    .open_dir_nofollow(path)
                    .map_err(|source| Error::io("open memory subdirectory", path, source))
            }
            Err(source) => Err(Error::io("open memory subdirectory", path, source)),
        }
    }

    pub(crate) fn child_root(&self, path: &str, create: bool) -> Result<Self, Error> {
        Ok(Self {
            dir: self.child_dir(path, create)?,
        })
    }

    pub(crate) fn private_child_root(&self, path: &str) -> Result<Self, Error> {
        #[allow(unused_mut)]
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match self.dir.create_dir_with(Path::new(path), &builder) {
            Ok(()) => {}
            Err(source) if source.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => return Err(Error::io("create memory subdirectory", path, source)),
        }
        let info = self
            .dir
            .symlink_metadata(path)
            .map_err(|source| Error::io("stat memory subdirectory", path, source))?;
        if info.file_type().is_symlink() || !info.is_dir() {
            return Err(Error::io(
                "open memory subdirectory",
                path,
                io::Error::from(io::ErrorKind::InvalidInput),
            ));
        }
        self.dir
            .open_dir_nofollow(path)
            .map(|dir| Self { dir })
            .map_err(|source| Error::io("open memory subdirectory", path, source))
    }

    pub(crate) fn read_regular(&self, path: &str, absolute: &Path) -> Result<Vec<u8>, Error> {
        let mut options = OpenOptions::new();
        options.read(true).follow(cap_fs_ext::FollowSymlinks::No);
        options.nonblock(true);
        let mut file = match self.dir.open_with(path, &options) {
            Ok(file) => file,
            Err(source) => {
                if self.nonregular(path)? {
                    return Err(Error::ArtifactNotRegular {
                        path: absolute.to_path_buf(),
                    });
                }
                return Err(Error::io("read memory file", absolute, source));
            }
        };
        let info = file
            .metadata()
            .map_err(|source| Error::io("stat memory file", absolute, source))?;
        if !info.is_file() {
            return Err(Error::ArtifactNotRegular {
                path: absolute.to_path_buf(),
            });
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|source| Error::io("read memory file", absolute, source))?;
        Ok(bytes)
    }

    pub(crate) fn mode_nofollow(&self, path: &str, absolute: &Path) -> Result<u32, Error> {
        let info = self
            .dir
            .symlink_metadata(path)
            .map_err(|source| Error::io("stat memory file", absolute, source))?;
        if info.file_type().is_symlink() || !info.is_file() {
            return Err(Error::ArtifactNotRegular {
                path: absolute.to_path_buf(),
            });
        }
        #[cfg(unix)]
        {
            use cap_std::fs::PermissionsExt;
            Ok(info.permissions().mode() & 0o777)
        }
        #[cfg(not(unix))]
        {
            let _ = absolute;
            Ok(0o644)
        }
    }

    fn nonregular(&self, path: &str) -> Result<bool, Error> {
        match self.dir.symlink_metadata(path) {
            Ok(info) => Ok(info.file_type().is_symlink() || !info.is_file()),
            Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(Error::io("stat memory file", path, source)),
        }
    }

    pub(crate) fn stat(&self, path: &str, absolute: &Path) -> Result<cap_fs_ext::Metadata, Error> {
        self.dir
            .metadata(path)
            .map_err(|source| Error::io("stat memory file", absolute, source))
    }

    pub(crate) fn remove(&self, path: impl AsRef<Path>, absolute: &Path) -> Result<(), Error> {
        self.dir
            .remove_file(path)
            .map_err(|source| Error::io("remove memory file", absolute, source))
    }

    pub(crate) fn rename(
        &self,
        from: impl AsRef<Path>,
        to_dir: &Dir,
        to: impl AsRef<Path>,
    ) -> Result<(), Error> {
        let from = from.as_ref();
        let to = to.as_ref();
        let result = self.dir.rename(from, to_dir, to);
        if result
            .as_ref()
            .is_err_and(|source| source.kind() == io::ErrorKind::PermissionDenied)
        {
            Self::repair_owner_write(&self.dir, from, false);
            Self::repair_owner_write(&self.dir, Path::new("."), true);
            Self::repair_owner_write(to_dir, Path::new("."), true);
            self.dir
                .rename(from, to_dir, to)
                .map_err(|source| Error::io("rename memory file", from.to_path_buf(), source))
        } else {
            result.map_err(|source| Error::io("rename memory file", from.to_path_buf(), source))
        }
    }

    pub(crate) fn rename_within(
        &self,
        from: impl AsRef<Path>,
        to: impl AsRef<Path>,
    ) -> Result<(), Error> {
        self.rename(from, &self.dir, to)
    }

    fn repair_owner_write(dir: &Dir, path: &Path, directory: bool) {
        #[cfg(unix)]
        {
            use cap_std::fs::PermissionsExt;

            let Ok(info) = dir.metadata(path) else {
                return;
            };
            let owner_mode = if directory { 0o700 } else { 0o600 };
            let mut permissions = info.permissions();
            let mode = permissions.mode() | owner_mode;
            permissions.set_mode(mode);
            let _ = dir.set_permissions(path, permissions);
        }
        #[cfg(not(unix))]
        {
            let _ = (dir, path, directory);
        }
    }
}

pub(crate) fn link(root: &Path, temporary: &Path, path: &Path) -> io::Result<()> {
    let source =
        Root::open(temporary.parent().unwrap_or(Path::new(""))).map_err(|error| error.into_io())?;
    let destination = Root::open(root).map_err(|error| error.into_io())?;
    source.dir.hard_link(
        temporary.file_name().unwrap_or_default(),
        &destination.dir,
        path.file_name().unwrap_or_default(),
    )
}

pub(crate) fn read_nofollow(path: &Path) -> Result<Vec<u8>, Error> {
    let parent = path.parent().ok_or_else(|| Error::PathEscapesStore {
        path: path.to_path_buf(),
    })?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::PathEscapesStore {
            path: path.to_path_buf(),
        })?;
    Root::open(parent)?.read_regular(name, path)
}

pub(crate) fn rename_nofollow(from: &Path, to: &Path) -> Result<(), Error> {
    let from_dir = from.parent().ok_or_else(|| Error::PathEscapesStore {
        path: from.to_path_buf(),
    })?;
    let to_dir = to.parent().ok_or_else(|| Error::PathEscapesStore {
        path: to.to_path_buf(),
    })?;
    let from_name = from.file_name().ok_or_else(|| Error::PathEscapesStore {
        path: from.to_path_buf(),
    })?;
    let to_name = to.file_name().ok_or_else(|| Error::PathEscapesStore {
        path: to.to_path_buf(),
    })?;
    let source = Root::open(from_dir)?;
    let destination = Root::open(to_dir)?;
    source.rename(from_name, &destination.dir, to_name)
}

pub(crate) fn remove_nofollow(path: &Path) -> Result<(), Error> {
    let parent = path.parent().ok_or_else(|| Error::PathEscapesStore {
        path: path.to_path_buf(),
    })?;
    let name = path.file_name().ok_or_else(|| Error::PathEscapesStore {
        path: path.to_path_buf(),
    })?;
    Root::open(parent)?.remove(name, path)
}
