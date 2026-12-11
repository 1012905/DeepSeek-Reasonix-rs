//! The two images a pack may carry: the one drawn behind the window, and the
//! thumbnail a picker shows before you commit to it.

/// One pack image's bytes and the content type they are served under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
}

/// The image types a pack may ship, in the order they are tried. The list is
/// what bounds this: a pack names its image in the manifest, but what is
/// actually served is only ever `<kind>.<one of these>` beside it.
pub const ASSET_EXTENSIONS: [&str; 4] = [".webp", ".png", ".jpg", ".jpeg"];

/// Bounds what one pack can make a frontend download. The shipped backgrounds
/// are around 200KB; a pack an order of magnitude past that is either a
/// mistake or an attempt to wedge the window.
pub const MAX_ASSET_BYTES: u64 = 8 << 20;

/// Which of the two images a caller is asking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Background,
    Preview,
}

impl Kind {
    /// Maps a wire name onto a kind, refusing anything else. Callers take this
    /// string from a URL, so an unknown one must not become a file path.
    pub fn parse(raw: &str) -> Option<Kind> {
        match raw.trim() {
            "background" => Some(Kind::Background),
            "preview" => Some(Kind::Preview),
            _ => None,
        }
    }

    /// The wire name, which is also the file's stem.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Background => "background",
            Kind::Preview => "preview",
        }
    }
}

/// The content type one shipped or installed extension is served under.
pub fn content_type(extension: &str) -> Option<&'static str> {
    match extension {
        ".webp" => Some("image/webp"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_from_a_url_must_be_one_of_the_two_images() {
        assert_eq!(Kind::parse("background"), Some(Kind::Background));
        assert_eq!(Kind::parse(" preview "), Some(Kind::Preview));
        for raw in ["", "manifest", "../theme.json", "BACKGROUND"] {
            assert_eq!(Kind::parse(raw), None, "{raw:?} was accepted");
        }
    }

    #[test]
    fn every_extension_the_reader_tries_has_a_content_type() {
        for extension in ASSET_EXTENSIONS {
            assert!(content_type(extension).is_some(), "{extension} has none");
        }
        assert_eq!(content_type(".gif"), None);
    }
}
