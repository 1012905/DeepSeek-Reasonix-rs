//! Command studio-manifest writes Studio's latest.json from a directory of
//! built artifacts, every one addressed as a GitHub release asset of the tag.
//!
//! Downloads is what a person is offered, so it lists only what installs
//! itself. Platforms and native packages are what the updater resolves,
//! which is why a portable archive never appears in either.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const ARTIFACT_PREFIX: &str = "ReasonixStudio-";
const STUDIO_RELEASES: &str = "https://github.com/1012905/DeepSeek-Reasonix-rs/releases";
const DELTA_INDEX_NAME: &str = "index.json.zst";

/// One platform's downloadable artifact plus the metadata the updater needs
/// to verify and report on it. JSON names mirror internal/platform/update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Asset {
    #[serde(rename = "url")]
    url: String,
    #[serde(rename = "sig")]
    sig: String,
    #[serde(rename = "size")]
    size: i64,
    #[serde(rename = "sha256")]
    sha256: String,
    #[serde(
        default,
        rename = "install_layout",
        skip_serializing_if = "String::is_empty"
    )]
    install_layout: String,
    #[serde(default, rename = "fallback", skip_serializing_if = "String::is_empty")]
    fallback: String,
    #[serde(
        default,
        rename = "fallback_sig",
        skip_serializing_if = "String::is_empty"
    )]
    fallback_sig: String,
}

/// One platform's chunked update: the signed, zstd-compressed index of the
/// release tree, and the store its chunks are fetched from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Delta {
    #[serde(rename = "index")]
    index: Asset,
    #[serde(rename = "chunks")]
    chunks: String,
}

/// The latest.json published alongside a desktop release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    #[serde(rename = "version")]
    version: String,
    #[serde(rename = "notes")]
    notes: String,
    #[serde(rename = "pub_date")]
    pub_date: String,
    #[serde(rename = "download_page")]
    download_page: String,
    #[serde(
        default,
        rename = "release_notes_url",
        skip_serializing_if = "String::is_empty"
    )]
    release_notes_url: String,
    #[serde(default, rename = "platforms")]
    platforms: BTreeMap<String, Asset>,
    #[serde(
        default,
        rename = "native_packages",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    native_packages: BTreeMap<String, Asset>,
    #[serde(
        default,
        rename = "downloads",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    downloads: BTreeMap<String, Asset>,
    #[serde(default, rename = "deltas", skip_serializing_if = "BTreeMap::is_empty")]
    deltas: BTreeMap<String, Delta>,
}

fn studio_chunks(tag: &str) -> String {
    format!("{STUDIO_RELEASES}/download/{tag}")
}

fn platform_key(goos: &str, goarch: &str) -> String {
    format!("{goos}-{goarch}")
}

fn rpm_package_key(goos: &str, goarch: &str) -> String {
    format!("{}-rpm", platform_key(goos, goarch))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 3 && args.len() != 4 {
        eprintln!("usage: studio-manifest <dir> <version> <tag> [delta-dir]");
        return ExitCode::from(2);
    }
    let delta_dir = if args.len() == 4 {
        args[3].clone()
    } else {
        String::new()
    };
    if let Err(err) = run(&args[0], &args[1], &args[2], &delta_dir) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn run(dir: &str, version: &str, tag: &str, delta_dir: &str) -> Result<(), String> {
    let repo = std::env::var("GITHUB_REPOSITORY").unwrap_or_default();
    if repo.trim().is_empty() {
        return Err(
            "studio-manifest: GITHUB_REPOSITORY is unset, so asset URLs cannot be built".into(),
        );
    }
    run_with_repo(dir, version, tag, delta_dir, &repo)
}

fn run_with_repo(
    dir: &str,
    version: &str,
    tag: &str,
    delta_dir: &str,
    repo: &str,
) -> Result<(), String> {
    let page = format!("https://github.com/{repo}/releases/tag/{tag}");
    let mut manifest = Manifest {
        version: version.to_owned(),
        notes: String::new(),
        pub_date: String::new(),
        download_page: page.clone(),
        release_notes_url: page,
        platforms: BTreeMap::new(),
        native_packages: BTreeMap::new(),
        downloads: BTreeMap::new(),
        deltas: BTreeMap::new(),
    };

    let entries = sorted_entries(dir)?;
    let mut seen = 0usize;
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map_err(|err| err.to_string())?.is_dir();
        if is_dir || !name.starts_with(ARTIFACT_PREFIX) || name.ends_with(".minisig") {
            continue;
        }
        seen += 1;
        let path = Path::new(dir).join(&name);
        let (size, sum) = hash_file(&path)?;
        let mut asset = release_asset(repo, tag, &name);
        asset.size = size;
        asset.sha256 = sum;

        // Downloads names what installs itself; a portable archive stays a
        // release asset without being offered beside the installer.
        if installable(&name) {
            manifest.downloads.insert(name.clone(), asset.clone());
            println!("download: {name} ({size} bytes)");
        }
        // A .deb installs through dpkg, which carries the binary and the SPA
        // tree alike, so Linux updates through its package.
        if let Some(key) = native_package_key(&name) {
            manifest.native_packages.insert(key.clone(), asset.clone());
            println!("native package: {name} -> {key}");
        }
        // The .rpm rides beside the .deb under its own key: the deb's key is
        // the one every installed client already reads.
        if let Some(key) = rpm_artifact_key(&name) {
            manifest.native_packages.insert(key.clone(), asset.clone());
            println!("native package: {name} -> {key}");
        }
        // Windows updates by running the next installer; the portable archive
        // is never listed as a platform asset.
        if let Some(key) = windows_installer_key(&name) {
            manifest.platforms.insert(key.clone(), asset.clone());
            println!("platform: {name} -> {key}");
        }
        // One universal macOS archive serves both architectures, so it
        // answers to both keys rather than asking for two identical downloads.
        for key in mac_archive_keys(&name) {
            manifest.platforms.insert(key.clone(), asset.clone());
            println!("platform: {name} -> {key}");
        }
    }

    if seen == 0 {
        return Err(format!(
            "studio-manifest: no {ARTIFACT_PREFIX}* artifacts in {dir}"
        ));
    }

    if !delta_dir.is_empty() {
        manifest.deltas = deltas(delta_dir, tag)?;
    }

    let mut bytes = serde_json::to_string_pretty(&manifest).map_err(|err| err.to_string())?;
    bytes.push('\n');
    fs::write(Path::new(dir).join("latest.json"), bytes).map_err(|err| err.to_string())?;
    Ok(())
}

fn sorted_entries(dir: &str) -> Result<Vec<fs::DirEntry>, String> {
    let entries = fs::read_dir(dir).map_err(|err| err.to_string())?;
    let mut entries: Vec<fs::DirEntry> = entries.filter_map(|entry| entry.ok()).collect();
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries)
}

/// One artifact addressed as a release asset of the tag, its detached
/// signature beside it under the same name.
fn release_asset(repo: &str, tag: &str, name: &str) -> Asset {
    let url = format!("https://github.com/{repo}/releases/download/{tag}/{name}");
    Asset {
        sig: format!("{url}.minisig"),
        url,
        size: 0,
        sha256: String::new(),
        install_layout: String::new(),
        fallback: String::new(),
        fallback_sig: String::new(),
    }
}

/// Whether an artifact is a download a person is offered: a disk image, an
/// installer, a dpkg/rpm package, or an AppImage to run in place. The
/// AppImage is a download only; no native package key names it.
fn installable(name: &str) -> bool {
    name.ends_with(".dmg")
        || name.ends_with("-installer.exe")
        || name.ends_with(".deb")
        || name.ends_with(".rpm")
        || name.ends_with(".AppImage")
}

/// The platforms a macOS archive can install. The bundle swap extracts a zip,
/// so the .dmg is a human download only; a universal archive answers for both
/// architectures because the slices ride in one file.
fn mac_archive_keys(name: &str) -> Vec<String> {
    let Some(base) = name.strip_suffix(".zip") else {
        return Vec::new();
    };
    let prefix = format!("{ARTIFACT_PREFIX}darwin-");
    let Some(arch) = base.strip_prefix(&prefix) else {
        return Vec::new();
    };
    if arch.is_empty() {
        return Vec::new();
    }
    if arch == "universal" {
        return vec![
            platform_key("darwin", "amd64"),
            platform_key("darwin", "arm64"),
        ];
    }
    vec![platform_key("darwin", arch)]
}

/// The platform a Windows installer artifact upgrades. Artifacts are named
/// ReasonixStudio-windows-<arch>-installer.exe.
fn windows_installer_key(name: &str) -> Option<String> {
    let base = name.strip_suffix("-installer.exe")?;
    let prefix = format!("{ARTIFACT_PREFIX}windows-");
    let arch = base.strip_prefix(&prefix)?;
    if arch.is_empty() {
        return None;
    }
    Some(platform_key("windows", arch))
}

/// The platform whose dpkg install a .deb artifact upgrades. Artifacts are
/// named ReasonixStudio-linux-<arch>.deb; a tarball is a download, not an
/// install.
fn native_package_key(name: &str) -> Option<String> {
    let base = name.strip_suffix(".deb")?;
    let prefix = format!("{ARTIFACT_PREFIX}linux-");
    let arch = base.strip_prefix(&prefix)?;
    if arch.is_empty() {
        return None;
    }
    Some(platform_key("linux", arch))
}

/// The native_packages key of a ReasonixStudio-linux-<arch>.rpm artifact.
fn rpm_artifact_key(name: &str) -> Option<String> {
    let base = name.strip_suffix(".rpm")?;
    let prefix = format!("{ARTIFACT_PREFIX}linux-");
    let arch = base.strip_prefix(&prefix)?;
    if arch.is_empty() {
        return None;
    }
    Some(rpm_package_key("linux", arch))
}

/// Each platform's chunked update under deltaDir, laid out by studio-delta as
/// <platform>/index.json.zst beside its signature. The index and the chunks it
/// names ride as release assets of the same tag.
fn deltas(delta_dir: &str, tag: &str) -> Result<BTreeMap<String, Delta>, String> {
    let entries = sorted_entries(delta_dir)?;
    let mut out: BTreeMap<String, Delta> = BTreeMap::new();
    for entry in entries {
        let platform = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map_err(|err| err.to_string())?.is_dir();
        if !is_dir || platform == "chunks" {
            continue;
        }
        let index = PathBuf::from(delta_dir)
            .join(&platform)
            .join(DELTA_INDEX_NAME);
        let sig_path = format!("{}.minisig", index.display());
        if fs::metadata(&sig_path).is_err() {
            return Err(format!(
                "studio-manifest: {platform} delta index is not signed: missing {sig_path}"
            ));
        }
        let (size, sum) = hash_file(&index)?;
        let url = format!("{}/delta-{platform}-{DELTA_INDEX_NAME}", studio_chunks(tag));
        out.insert(
            platform.clone(),
            Delta {
                index: Asset {
                    sig: format!("{url}.minisig"),
                    url,
                    size,
                    sha256: sum,
                    install_layout: String::new(),
                    fallback: String::new(),
                    fallback_sig: String::new(),
                },
                chunks: studio_chunks(tag),
            },
        );
        println!("delta: {platform} ({size} bytes index)");
    }
    Ok(out)
}

fn hash_file(path: &Path) -> Result<(i64, String), String> {
    let mut file = fs::File::open(path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size: i64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as i64;
    }
    Ok((size, hex_encode(&hasher.finalize())))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const REPO: &str = "esengine/DeepSeek-Reasonix";

    fn write_file(dir: &Path, name: &str, body: &[u8]) {
        fs::write(dir.join(name), body).expect("write artifact");
    }

    fn generate(dir: &Path, version: &str, tag: &str, delta_dir: &str) -> Manifest {
        run_with_repo(dir.to_str().expect("dir"), version, tag, delta_dir, REPO)
            .expect("run the manifest generator");
        let raw = fs::read_to_string(dir.join("latest.json")).expect("read latest.json");
        serde_json::from_str(&raw).expect("parse the manifest the updater reads")
    }

    #[test]
    fn records_every_artifact_with_its_signature() {
        let dir = tempfile::tempdir().expect("temp dir");
        let body = b"studio archive bytes";
        for name in [
            "ReasonixStudio-windows-amd64-installer.exe",
            "ReasonixStudio-darwin-universal.dmg",
            "ReasonixStudio-linux-amd64.deb",
            "ReasonixStudio-windows-amd64.zip",
        ] {
            write_file(dir.path(), name, body);
            write_file(dir.path(), &format!("{name}.minisig"), b"sig");
        }
        let m = generate(dir.path(), "v0.1.0", "studio-v0.1.0", "");

        assert_eq!(m.downloads.len(), 3, "installer, disk image and package");
        for name in m.downloads.keys() {
            assert!(
                !name.ends_with(".zip") && !name.ends_with(".tar.gz"),
                "downloads offers {name}, which the reader has to place themselves"
            );
        }
        let sum = hex_encode(&Sha256::digest(body));
        for asset in m.downloads.values() {
            assert_eq!(asset.sig, format!("{}.minisig", asset.url));
            assert_eq!(asset.size, body.len() as i64);
            assert_eq!(asset.sha256, sum);
        }
    }

    #[test]
    fn resolves_only_what_can_install_itself() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in [
            "ReasonixStudio-linux-amd64.tar.gz",
            "ReasonixStudio-windows-amd64.zip",
            "ReasonixStudio-windows-amd64-installer.exe",
            "ReasonixStudio-linux-amd64.deb",
            "ReasonixStudio-darwin-universal.zip",
            "ReasonixStudio-darwin-universal.dmg",
        ] {
            write_file(dir.path(), name, b"x");
        }
        let m = generate(dir.path(), "v0.1.0", "studio-v0.1.0", "");

        let win = &m.platforms[&platform_key("windows", "amd64")];
        assert!(win.url.ends_with("-installer.exe"));
        for arch in ["amd64", "arm64"] {
            let got = &m.platforms[&platform_key("darwin", arch)];
            assert!(got.url.ends_with("-universal.zip"));
        }
        assert_eq!(m.platforms.len(), 3, "installer and both macOS keys");
        assert!(
            m.native_packages
                .contains_key(&platform_key("linux", "amd64"))
        );
        assert!(!m.platforms.contains_key(&platform_key("linux", "amd64")));
        assert!(!m.download_page.is_empty());
    }

    #[test]
    fn empty_dir_is_a_failed_release() {
        let dir = tempfile::tempdir().expect("temp dir");
        let err = run_with_repo(
            dir.path().to_str().unwrap(),
            "v0.1.0",
            "studio-v0.1.0",
            "",
            REPO,
        );
        assert!(err.is_err(), "a release with no artifacts must fail");
    }

    #[test]
    fn every_asset_names_the_github_release() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in [
            "ReasonixStudio-windows-amd64-installer.exe",
            "ReasonixStudio-darwin-universal.zip",
            "ReasonixStudio-linux-amd64.deb",
        ] {
            write_file(dir.path(), name, b"x");
        }
        let m = generate(dir.path(), "v0.1.0", "studio-v0.1.0", "");

        let mut all: Vec<&Asset> = Vec::new();
        all.extend(m.platforms.values());
        all.extend(m.downloads.values());
        all.extend(m.native_packages.values());
        assert_eq!(all.len(), 6, "3 platforms, 2 downloads, 1 package");
        for asset in all {
            let name = asset.url.rsplit('/').next().expect("asset name");
            let github =
                format!("https://github.com/{REPO}/releases/download/studio-v0.1.0/{name}");
            assert_eq!(asset.url, github);
            assert_eq!(asset.sig, format!("{github}.minisig"));
            assert!(asset.fallback.is_empty() && asset.fallback_sig.is_empty());
        }
        assert!(m.download_page.starts_with("https://github.com/"));
    }

    #[test]
    fn release_asset_names_only_github() {
        let asset = release_asset("o/r", "studio-v1", "ReasonixStudio-linux-amd64.deb");
        assert!(asset.url.starts_with("https://github.com/o/r/"));
        assert!(asset.fallback.is_empty() && asset.fallback_sig.is_empty());
    }

    #[test]
    fn windows_architectures_resolve_to_their_own_installers() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in [
            "ReasonixStudio-windows-amd64-installer.exe",
            "ReasonixStudio-windows-amd64.zip",
            "ReasonixStudio-windows-arm64-installer.exe",
            "ReasonixStudio-windows-arm64.zip",
        ] {
            write_file(dir.path(), name, name.as_bytes());
        }
        let m = generate(dir.path(), "v0.1.0", "studio-v0.1.0", "");

        assert_eq!(m.platforms.len(), 2);
        assert_eq!(m.downloads.len(), 2);
        for (arch, name) in [
            ("amd64", "ReasonixStudio-windows-amd64-installer.exe"),
            ("arm64", "ReasonixStudio-windows-arm64-installer.exe"),
        ] {
            let asset = &m.platforms[&platform_key("windows", arch)];
            assert!(asset.url.ends_with(&format!("/{name}")));
        }
        assert!(m.deltas.is_empty());
    }

    #[test]
    fn rpm_rides_beside_the_deb_without_moving_its_key() {
        let deb_only = tempfile::tempdir().expect("temp dir");
        let both = tempfile::tempdir().expect("temp dir");
        write_file(deb_only.path(), "ReasonixStudio-linux-amd64.deb", b"deb");
        write_file(both.path(), "ReasonixStudio-linux-amd64.deb", b"deb");
        write_file(both.path(), "ReasonixStudio-linux-amd64.rpm", b"rpm");

        let before = generate(deb_only.path(), "v0.1.0", "studio-v0.1.0", "");
        let after = generate(both.path(), "v0.1.0", "studio-v0.1.0", "");

        assert_eq!(
            after.native_packages[&platform_key("linux", "amd64")],
            before.native_packages[&platform_key("linux", "amd64")]
        );
        assert!(
            after.native_packages[&platform_key("linux", "amd64")]
                .url
                .ends_with("linux-amd64.deb")
        );
        let rpm = &after.native_packages[&rpm_package_key("linux", "amd64")];
        assert!(rpm.url.ends_with("ReasonixStudio-linux-amd64.rpm"));
        assert_eq!(rpm.sig, format!("{}.minisig", rpm.url));
        assert_eq!(after.native_packages.len(), 2);
        assert!(
            !after
                .platforms
                .contains_key(&platform_key("linux", "amd64"))
        );
        assert!(
            after
                .downloads
                .contains_key("ReasonixStudio-linux-amd64.rpm")
        );
        assert_eq!(after.downloads.len(), before.downloads.len() + 1);
    }

    #[test]
    fn linux_arm64_packages_are_keyed_beside_amd64() {
        let dir = tempfile::tempdir().expect("temp dir");
        for arch in ["amd64", "arm64"] {
            for ext in ["deb", "rpm"] {
                let name = format!("ReasonixStudio-linux-{arch}.{ext}");
                write_file(dir.path(), &name, name.as_bytes());
            }
        }
        let m = generate(dir.path(), "v2.39.0", "studio-v2.39.0", "");

        assert_eq!(m.native_packages.len(), 4);
        assert_eq!(m.downloads.len(), 4);
        assert_eq!(m.platforms.len(), 0);
        for (ext, key) in [("deb", "linux-arm64"), ("rpm", "linux-arm64-rpm")] {
            let name = format!("ReasonixStudio-linux-arm64.{ext}");
            let asset = &m.native_packages[key];
            assert_eq!(m.downloads[&name], *asset);
            let github =
                format!("https://github.com/{REPO}/releases/download/studio-v2.39.0/{name}");
            assert_eq!(asset.url, github);
            assert_eq!(asset.sig, format!("{github}.minisig"));
            assert!(asset.fallback.is_empty() && asset.fallback_sig.is_empty());
        }
    }

    #[test]
    fn appimage_is_offered_but_never_resolved_as_an_update() {
        let dir = tempfile::tempdir().expect("temp dir");
        for name in [
            "ReasonixStudio-linux-amd64.deb",
            "ReasonixStudio-linux-amd64.AppImage",
            "ReasonixStudio-linux-arm64.AppImage",
        ] {
            write_file(dir.path(), name, name.as_bytes());
        }
        let m = generate(dir.path(), "v0.1.0", "studio-v0.1.0", "");

        for name in [
            "ReasonixStudio-linux-amd64.AppImage",
            "ReasonixStudio-linux-arm64.AppImage",
        ] {
            let asset = &m.downloads[name];
            assert_eq!(asset.sig, format!("{}.minisig", asset.url));
        }
        assert_eq!(m.native_packages.len(), 1);
        assert!(
            m.native_packages[&platform_key("linux", "amd64")]
                .url
                .ends_with("linux-amd64.deb")
        );
        assert!(m.platforms.is_empty());
    }

    #[test]
    fn lists_each_signed_delta_from_the_release() {
        let dir = tempfile::tempdir().expect("temp dir");
        let delta_dir = tempfile::tempdir().expect("temp dir");
        write_file(
            dir.path(),
            "ReasonixStudio-windows-amd64-installer.exe",
            b"x",
        );
        fs::create_dir_all(delta_dir.path().join("chunks")).expect("chunks dir");
        let platform = delta_dir.path().join("windows-amd64");
        fs::create_dir_all(&platform).expect("platform dir");
        write_file(&platform, DELTA_INDEX_NAME, b"index bytes");

        let unsigned = run_with_repo(
            dir.path().to_str().unwrap(),
            "v0.1.0",
            "studio-v0.1.0",
            delta_dir.path().to_str().unwrap(),
            REPO,
        );
        assert!(unsigned.is_err(), "an unsigned delta index was published");

        write_file(&platform, &format!("{DELTA_INDEX_NAME}.minisig"), b"sig");
        let m = generate(
            dir.path(),
            "v0.1.0",
            "studio-v0.1.0",
            delta_dir.path().to_str().unwrap(),
        );

        let want = "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v0.1.0/delta-windows-amd64-index.json.zst";
        let d = &m.deltas["windows-amd64"];
        assert_eq!(d.index.url, want);
        assert_eq!(d.index.sig, format!("{want}.minisig"));
        assert_eq!(d.index.size, 11);
        assert_eq!(d.chunks, studio_chunks("studio-v0.1.0"));
        assert_eq!(m.deltas.len(), 1);
    }

    #[test]
    fn universal_darwin_archive_answers_for_both_architectures() {
        let keys = mac_archive_keys("ReasonixStudio-darwin-universal.zip");
        assert_eq!(
            keys,
            vec![
                platform_key("darwin", "amd64"),
                platform_key("darwin", "arm64")
            ]
        );
    }

    #[test]
    fn packaged_archs_resolve_to_their_own_keys() {
        for arch in ["amd64", "arm64"] {
            assert_eq!(
                mac_archive_keys(&format!("{ARTIFACT_PREFIX}darwin-{arch}.zip")),
                vec![platform_key("darwin", arch)]
            );
            assert_eq!(
                windows_installer_key(&format!("{ARTIFACT_PREFIX}windows-{arch}-installer.exe")),
                Some(platform_key("windows", arch))
            );
            assert_eq!(
                native_package_key(&format!("{ARTIFACT_PREFIX}linux-{arch}.deb")),
                Some(platform_key("linux", arch))
            );
        }
    }

    #[test]
    fn fpm_spellings_of_an_rpm_are_not_release_keys() {
        let canonical: BTreeSet<&str> = ["amd64", "arm64", "universal"].into_iter().collect();
        for spelling in ["x86_64", "aarch64"] {
            let (key, ok) = rpm_artifact_key(&format!("{ARTIFACT_PREFIX}linux-{spelling}.rpm"))
                .map(|k| (k, true))
                .unwrap_or_default();
            assert!(ok);
            let arch = key
                .strip_prefix("linux-")
                .and_then(|k| k.strip_suffix("-rpm"))
                .expect("rpm arch");
            assert!(!canonical.contains(arch));
        }
    }
}
