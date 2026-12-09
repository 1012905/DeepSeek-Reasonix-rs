//! `upgrade` release selection: the stable tag shape, the asset set a release
//! must carry, platform asset naming, and the SHA256SUMS entry a download is
//! held to (CLI-043).
//!
//! Parity target: `internal/frontend/cli/upgrade.go:60-72, 352-470, 610-640`.
//! The network fetch and the archive extraction are the backend's; which tag,
//! which asset and which checksum line are trusted is decided here.

use crate::text::{UPGRADE_CHECKSUM_MISMATCH_FMT, UPGRADE_CHECKSUM_NOT_FOUND_FMT};

/// The release namespace tags belong to.
pub const GH_OWNER: &str = "esengine";
pub const GH_REPO: &str = "DeepSeek-Reasonix";
/// A release asset bigger than this is not the binary we publish.
pub const MAX_ASSET_SIZE: i64 = 1 << 30;

/// Assets a complete CLI release carries.
pub const REQUIRED_ASSETS: [&str; 7] = [
    "reasonix-darwin-amd64.tar.gz",
    "reasonix-darwin-arm64.tar.gz",
    "reasonix-linux-amd64.tar.gz",
    "reasonix-linux-arm64.tar.gz",
    "reasonix-windows-amd64.zip",
    "reasonix-windows-arm64.zip",
    "SHA256SUMS",
];

/// The only channel the official release answers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseChannel {
    Stable,
}

/// `parseCLIReleaseChannel`: every legacy spelling normalizes to stable, and
/// anything else is refused with the quoted value.
pub fn parse_channel(value: &str) -> Result<ReleaseChannel, String> {
    match value.trim().to_lowercase().as_str() {
        "" | "stable" | "preview" | "canary" | "beta" | "next" => Ok(ReleaseChannel::Stable),
        _ => Err(crate::text::UPGRADE_CHANNEL_UNSUPPORTED.replace("%q", &format!("{value:?}"))),
    }
}

/// `stableCLITagPattern`: `vX.Y.Z` with no leading zeros, digits only.
pub fn is_stable_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let parts: Vec<&str> = rest.split('.').collect();
    parts.len() == 3 && parts.iter().all(|part| is_version_number(part))
}

fn is_version_number(part: &str) -> bool {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    part == "0" || !part.starts_with('0')
}

/// `isCLITag`: the tag belongs to the CLI namespace rather than desktop/npm.
pub fn is_cli_tag(tag: &str) -> bool {
    let tag = tag.trim();
    tag.len() >= 2 && tag.starts_with('v') && tag.as_bytes()[1].is_ascii_digit()
}

/// `releaseBelongsToCLIChannel`: a CLI tag on the stable shape, not a
/// prerelease.
pub fn release_matches_channel(tag: &str, channel: ReleaseChannel) -> bool {
    match channel {
        ReleaseChannel::Stable => is_cli_tag(tag) && is_stable_tag(tag),
    }
}

/// `cliPlatformAssetName`.
pub fn platform_asset_name(goos: &str, goarch: &str) -> String {
    let suffix = if goos == "windows" { ".zip" } else { ".tar.gz" };
    format!("reasonix-{goos}-{goarch}{suffix}")
}

/// `validCLIAssetSize`.
pub fn valid_asset_size(size: i64) -> bool {
    size > 0 && size <= MAX_ASSET_SIZE
}

/// One published asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub size: i64,
    pub download_url: String,
}

/// One release as the API describes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Release {
    pub tag_name: String,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

/// `isHTTPSDownloadURL`: https, a host, and no credentials.
pub fn is_https_download_url(raw: &str) -> bool {
    let Some(rest) = raw.trim().strip_prefix("https://") else {
        return false;
    };
    let Some((authority, _)) = rest.split_once('/') else {
        return false;
    };
    !authority.is_empty() && !authority.contains('@') && !authority.is_empty()
}

/// `isExpectedCLIAssetURL`: this release's own asset on github.com, no port,
/// no query or fragment.
pub fn is_expected_asset_url(raw: &str, tag: &str, name: &str) -> bool {
    if !is_https_download_url(raw) {
        return false;
    }
    let rest = raw.trim().trim_start_matches("https://");
    let Some((authority, path)) = rest.split_once('/') else {
        return false;
    };
    if !authority.eq_ignore_ascii_case("github.com") {
        return false;
    }
    if path.contains('?') || path.contains('#') {
        return false;
    }
    let expected = format!("/{GH_OWNER}/{GH_REPO}/releases/download/{tag}/{name}");
    path == expected.trim_start_matches('/')
}

/// `releaseHasCompleteCLIAssets`: every required asset present once, sized,
/// and served from this release's own URL.
pub fn release_has_complete_assets(release: &Release) -> bool {
    for name in REQUIRED_ASSETS {
        let mut seen = 0;
        let mut serves = false;
        for asset in &release.assets {
            if asset.name != name {
                continue;
            }
            seen += 1;
            serves = valid_asset_size(asset.size)
                && is_expected_asset_url(&asset.download_url, &release.tag_name, name);
        }
        if seen != 1 || !serves {
            return false;
        }
    }
    true
}

/// `findCLIReleaseAsset`: the named asset, if it is sized and served from this
/// release.
pub fn find_asset<'a>(release: &'a Release, name: &str) -> Option<&'a ReleaseAsset> {
    release.assets.iter().find(|asset| {
        asset.name == name
            && valid_asset_size(asset.size)
            && is_expected_asset_url(&asset.download_url, &release.tag_name, name)
    })
}

/// `verifyChecksum` against a digest the caller hashed: the entry for
/// `file_name` must exist and match. The SHA-256 itself is computed where a
/// digest implementation lives; which line is trusted is this module's call.
pub fn verify_checksum(
    digest_hex: &str,
    file_name: &str,
    checksum_file: &str,
) -> Result<(), String> {
    for line in checksum_file.trim().split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 2 && fields[1] == file_name {
            if !fields[0].eq_ignore_ascii_case(digest_hex) {
                return Err(crate::text::fill_slots(
                    UPGRADE_CHECKSUM_MISMATCH_FMT,
                    &[digest_hex, fields[0]],
                ));
            }
            return Ok(());
        }
    }
    Err(UPGRADE_CHECKSUM_NOT_FOUND_FMT.replace("%s", file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str, tag: &str) -> ReleaseAsset {
        ReleaseAsset {
            name: name.to_owned(),
            size: 1024,
            download_url: format!(
                "https://github.com/{GH_OWNER}/{GH_REPO}/releases/download/{tag}/{name}"
            ),
        }
    }

    fn complete_release(tag: &str) -> Release {
        Release {
            tag_name: tag.to_owned(),
            prerelease: false,
            assets: REQUIRED_ASSETS.iter().map(|n| asset(n, tag)).collect(),
        }
    }

    #[test]
    fn legacy_channel_spellings_normalize_to_stable() {
        for value in [
            "", "stable", "preview", "canary", "beta", "next", " STABLE ",
        ] {
            assert_eq!(parse_channel(value), Ok(ReleaseChannel::Stable), "{value}");
        }
        assert_eq!(
            parse_channel("nightly"),
            Err(
                "release channel \"nightly\" is unsupported; Reasonix now uses the official release"
                    .to_owned()
            )
        );
    }

    #[test]
    fn stable_tags_have_three_unpadded_numbers() {
        for tag in ["v0.3.0", "v10.0.1", "v1.2.3"] {
            assert!(is_stable_tag(tag), "{tag}");
        }
        for tag in [
            "v01.2.3", "v1.02.3", "v1.2.03", "1.2.3", "v1.2", "v1.2.3.4", "v1.2.x", "v",
        ] {
            assert!(!is_stable_tag(tag), "{tag}");
        }
        assert!(release_matches_channel("v1.2.3", ReleaseChannel::Stable));
        assert!(!release_matches_channel(
            "desktop-v1.2.3",
            ReleaseChannel::Stable
        ));
        assert!(!release_matches_channel(
            "npm-v1.2.3",
            ReleaseChannel::Stable
        ));
        assert!(!release_matches_channel(
            "v1.2.3-beta.1",
            ReleaseChannel::Stable
        ));
        assert!(is_cli_tag("v0"));
        assert!(!is_cli_tag("v"));
        assert!(!is_cli_tag("x1.0.0"));
    }

    #[test]
    fn platform_asset_names_track_the_archive_suffix() {
        assert_eq!(
            platform_asset_name("windows", "amd64"),
            "reasonix-windows-amd64.zip"
        );
        assert_eq!(
            platform_asset_name("linux", "arm64"),
            "reasonix-linux-arm64.tar.gz"
        );
        assert_eq!(
            platform_asset_name("darwin", "arm64"),
            "reasonix-darwin-arm64.tar.gz"
        );
    }

    #[test]
    fn asset_urls_must_be_this_release_on_github() {
        let ok = format!(
            "https://github.com/{GH_OWNER}/{GH_REPO}/releases/download/v1.2.3/reasonix-linux-amd64.tar.gz"
        );
        assert!(is_expected_asset_url(
            &ok,
            "v1.2.3",
            "reasonix-linux-amd64.tar.gz"
        ));
        for bad in [
            ok.replace("github.com", "evil.example"),
            format!("{ok}?x=1"),
            format!("{ok}#frag"),
            ok.replace("https://", "http://"),
            ok.replace("/v1.2.3/", "/v9.9.9/"),
            "https://user@github.com/esengine/DeepSeek-Reasonix/releases/download/v1.2.3/x"
                .to_owned(),
        ] {
            assert!(
                !is_expected_asset_url(&bad, "v1.2.3", "reasonix-linux-amd64.tar.gz"),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_complete_release_needs_every_asset_once_with_a_valid_size() {
        let release = complete_release("v1.2.3");
        assert!(release_has_complete_assets(&release));

        let mut missing = complete_release("v1.2.3");
        missing.assets.retain(|a| a.name != "SHA256SUMS");
        assert!(!release_has_complete_assets(&missing));

        let mut duplicated = complete_release("v1.2.3");
        duplicated
            .assets
            .push(asset("reasonix-linux-amd64.tar.gz", "v1.2.3"));
        assert!(!release_has_complete_assets(&duplicated));

        let mut oversized = complete_release("v1.2.3");
        oversized.assets[0].size = MAX_ASSET_SIZE + 1;
        assert!(!release_has_complete_assets(&oversized));

        assert!(find_asset(&release, "SHA256SUMS").is_some());
        assert!(find_asset(&release, "reasonix-windows-arm64.zip").is_some());
        assert!(find_asset(&release, "nothing.zip").is_none());
    }

    #[test]
    fn checksum_entries_are_matched_case_insensitively() {
        let sums = "aaa111  reasonix-linux-amd64.tar.gz\nBBB222  SHA256SUMS\n";
        assert_eq!(
            verify_checksum("AAA111", "reasonix-linux-amd64.tar.gz", sums),
            Ok(())
        );
        assert_eq!(verify_checksum("bbb222", "SHA256SUMS", sums), Ok(()));
        assert_eq!(
            verify_checksum("ccc333", "reasonix-linux-amd64.tar.gz", sums),
            Err("SHA256 mismatch: got ccc333, want aaa111".to_owned())
        );
        assert_eq!(
            verify_checksum("aaa111", "reasonix-linux-arm64.tar.gz", sums),
            Err("reasonix-linux-arm64.tar.gz not found in SHA256SUMS".to_owned())
        );
    }
}
