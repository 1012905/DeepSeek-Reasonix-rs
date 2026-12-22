//! The ACP additional-directories vet backing: `config.VetExtraRoot` composed
//! behind [`reasonix_acp::dirs_vet::ExtraRootVetter`] (additional_dirs.go:38-67
//! over workspace_roots.go). The seam stays acp's; this is the composition the
//! host ruling puts in the assembly root, reaching the config machine through
//! serve's boot re-export because the deps graph gives assembly no direct
//! config edge.

use std::path::Path;

use reasonix_acp::dirs_vet::{ExtraRootVetter, RootRefusal};
use reasonix_serve::boot::reasonix_config::RootEnv;
use reasonix_serve::boot::reasonix_config::root_load::{LoadForRootOptions, load_for_root};
use reasonix_serve::boot::reasonix_config::workspace_roots::vet_extra_root;

/// Vets one declared extra root through the config machine, `cwd` its primary.
/// Nothing is written to the user's grants: the result is the session's alone
/// (additional_dirs.go:44-46).
pub struct ConfigRootVetter {
    binding: RootEnv,
}

impl ConfigRootVetter {
    /// The process environment's roots, as a live host composes it.
    pub fn process() -> Self {
        Self {
            binding: RootEnv::process(),
        }
    }

    /// A declared environment, for hosts that resolve roots themselves.
    pub fn with_env(binding: RootEnv) -> Self {
        Self { binding }
    }
}

impl ExtraRootVetter for ConfigRootVetter {
    fn vet_extra_root(
        &self,
        cwd: &str,
        dir: &str,
        existing: &[String],
    ) -> Result<String, RootRefusal> {
        let config = load_for_root(
            &self.binding,
            Path::new(cwd),
            LoadForRootOptions {
                with_project: true,
                migrate_on_disk: false,
            },
        );
        vet_extra_root(&config, &self.binding, cwd, dir, existing).map_err(|err| RootRefusal {
            code: err.code.as_str(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use tempfile::{Builder, TempDir};

    /// The config machine judged through the seam: a home, a distinct user home
    /// holding the key directories, and a primary workspace, with the extra
    /// folders created beside the crate so no fixture can overlap temp or the
    /// tool caches.
    struct Fixture {
        _home: TempDir,
        _user_home: TempDir,
        _primary: TempDir,
        home: PathBuf,
        user_home: PathBuf,
        primary: String,
        vetter: ConfigRootVetter,
    }

    fn fixture() -> Fixture {
        let home = TempDir::new().unwrap();
        let user_home = TempDir::new().unwrap();
        let primary = TempDir::new().unwrap();
        for dir in [".ssh", ".gnupg", ".aws"] {
            std::fs::create_dir_all(user_home.path().join(dir)).unwrap();
        }
        std::fs::write(user_home.path().join(".ssh").join("id_ed25519"), "k").unwrap();
        let home_path = home.path().to_path_buf();
        let user_home_path = user_home.path().to_path_buf();
        let primary_text = primary.path().to_string_lossy().into_owned();
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        vars.insert(
            "REASONIX_HOME".to_owned(),
            home_path.to_string_lossy().into_owned(),
        );
        vars.insert(
            "HOME".to_owned(),
            user_home_path.to_string_lossy().into_owned(),
        );
        vars.insert(
            "USERPROFILE".to_owned(),
            user_home_path.to_string_lossy().into_owned(),
        );
        let binding = RootEnv {
            env: reasonix_serve::boot::reasonix_config::paths::DirEnv::with_vars(
                vars,
                std::env::current_dir().unwrap_or_default(),
            ),
            stated_home: home_path.clone(),
            configured: Vec::new(),
        };
        Fixture {
            _home: home,
            _user_home: user_home,
            _primary: primary,
            home: home_path,
            user_home: user_home_path,
            primary: primary_text,
            vetter: ConfigRootVetter::with_env(binding),
        }
    }

    fn extra_folder() -> (TempDir, String) {
        let dir = Builder::new().prefix("vetback-").tempdir_in(".").unwrap();
        let real = match std::fs::canonicalize(dir.path()) {
            Ok(real) => strip_win_namespace(real.to_string_lossy().as_ref()),
            Err(_) => dir.path().to_string_lossy().into_owned(),
        };
        (dir, real)
    }

    /// Canonicalize's `\\?\`-prefixed answer is the Win32 file namespace, not a
    /// distinct location; the vet machine strips it and so does this fixture.
    fn strip_win_namespace(text: &str) -> String {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        text.strip_prefix(r"\\?\")
            .map(String::from)
            .unwrap_or_else(|| text.to_owned())
    }

    #[test]
    fn an_ordinary_folder_resolves_and_a_key_directory_refuses_through_the_seam() {
        let f = fixture();
        let (_aside, extra) = extra_folder();
        let resolved = f
            .vetter
            .vet_extra_root(&f.primary, &extra, &[])
            .expect("an ordinary folder is admitted");
        let expected = strip_win_namespace(
            std::fs::canonicalize(Path::new(&extra))
                .unwrap()
                .to_string_lossy()
                .as_ref(),
        );
        assert_eq!(resolved, expected);

        let err = f
            .vetter
            .vet_extra_root(&f.primary, &f.user_home.join(".ssh").to_string_lossy(), &[])
            .expect_err("the key directory is refused");
        assert_eq!(err.code, "workspace_roots.protected");

        let err = f
            .vetter
            .vet_extra_root(&f.primary, &f.primary, &[])
            .expect_err("the primary already covers the folder");
        assert_eq!(err.code, "workspace_roots.covered_by_primary");
    }

    #[test]
    fn a_refused_code_is_the_static_identity_the_machine_declares() {
        let f = fixture();
        let skills = f.home.join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        let err = f
            .vetter
            .vet_extra_root(&f.primary, &skills.to_string_lossy(), &[])
            .expect_err("the skill store is refused");
        assert_eq!(err.code, "workspace_roots.skill_store");
    }
}
