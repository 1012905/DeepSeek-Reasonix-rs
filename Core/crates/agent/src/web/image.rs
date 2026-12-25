//! The raster facts and the confined save (Go `builtin/webimage.go`'s
//! `image.DecodeConfig` + `os.OpenRoot` write). Divergence, recorded in the
//! PR: the kernel sniffs the header for format and dimensions; it does not
//! run a full decode, so a corrupt body past the header is not caught here.

use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) struct Sniffed {
    pub format: &'static str,
    pub width: i64,
    pub height: i64,
}

/// PNG/JPEG/GIF/WebP from header bytes (Go `image.DecodeConfig` over the
/// registered formats; webp is registered as a config-only decode there).
pub(super) fn sniff(data: &[u8]) -> Result<Sniffed, String> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let at = data.get(16..24).ok_or("truncated PNG header")?;
        let width = be_u32(&at[0..4]) as i64;
        let height = be_u32(&at[4..8]) as i64;
        return Ok(Sniffed {
            format: "png",
            width,
            height,
        });
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        let at = data.get(6..10).ok_or("truncated GIF header")?;
        return Ok(Sniffed {
            format: "gif",
            width: u16::from_le_bytes([at[0], at[1]]) as i64,
            height: u16::from_le_bytes([at[2], at[3]]) as i64,
        });
    }
    if data.starts_with(b"RIFF") && data.get(8..12).is_some_and(|tag| tag == b"WEBP") {
        return sniff_webp(data).ok_or_else(|| "unrecognized WEBP chunk".to_owned());
    }
    if data.starts_with(&[0xFF, 0xD8]) {
        return sniff_jpeg(data).ok_or_else(|| "no JPEG SOF marker".to_owned());
    }
    Err("unsupported image format".to_owned())
}

fn be_u32(at: &[u8]) -> u32 {
    u32::from_be_bytes([at[0], at[1], at[2], at[3]])
}

/// Walks JPEG segments to a start-of-frame marker (the ITU-T T.81 scan the
/// Go decoder does before reporting dimensions).
fn sniff_jpeg(data: &[u8]) -> Option<Sniffed> {
    let mut at = 2;
    while at + 9 < data.len() && data[at] == 0xFF {
        let marker = data[at + 1];
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            let height = be_u32_short(&data[at + 5..at + 7]) as i64;
            let width = be_u32_short(&data[at + 7..at + 9]) as i64;
            return Some(Sniffed {
                format: "jpeg",
                width,
                height,
            });
        }
        if matches!(marker, 0x01 | 0xD0..=0xD9) {
            at += 2;
            continue;
        }
        let len = be_u32_short(&data[at + 2..at + 4]) as usize;
        if len < 2 {
            return None;
        }
        at += 2 + len;
    }
    None
}

fn be_u32_short(at: &[u8]) -> u32 {
    u16::from_be_bytes([at[0], at[1]]) as u32
}

/// Finds the VP8/VP8L/VP8X chunk and reads the canvas size.
fn sniff_webp(data: &[u8]) -> Option<Sniffed> {
    let mut at = 12;
    while at + 8 <= data.len() {
        let tag = &data[at..at + 4];
        let size =
            u32::from_le_bytes([data[at + 4], data[at + 5], data[at + 6], data[at + 7]]) as usize;
        let body = data.get(at + 8..at + 8 + size)?;
        match tag {
            b"VP8 " => {
                // Frame tag at body[3..6], then 14-bit LE dimensions.
                let w = u16::from_le_bytes([body[6], body[7]]) & 0x3F_FF;
                let h = u16::from_le_bytes([body[8], body[9]]) & 0x3F_FF;
                return Some(Sniffed {
                    format: "webp",
                    width: w as i64,
                    height: h as i64,
                });
            }
            b"VP8X" => {
                let w = 1 + (body[4] as i64 | (body[5] as i64) << 8 | (body[6] as i64) << 16);
                let h = 1 + (body[7] as i64 | (body[8] as i64) << 8 | (body[9] as i64) << 16);
                return Some(Sniffed {
                    format: "webp",
                    width: w,
                    height: h,
                });
            }
            b"VP8L" => {
                // `0x2F` signature, then 14-bit canvas dims minus one.
                let bits = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
                let w = 1 + (bits & 0x3F_FF);
                let h = 1 + ((bits >> 14) & 0x3F_FF);
                return Some(Sniffed {
                    format: "webp",
                    width: w as i64,
                    height: h as i64,
                });
            }
            _ => at += 8 + size + (size % 2),
        }
    }
    None
}

/// Writes the image under the workspace root, failing on an existing path
/// (Go `root.OpenFile(O_CREATE|O_EXCL)`), removing the partial file if the
/// write itself fails. `path` was validated at the tool layer: forward
/// slashes, no empty or dot segments.
pub(super) fn save(root: &str, path: &str, data: &[u8]) -> Result<(), String> {
    let dir = if root.is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(root)
    };
    let joined = path_parts(path)
        .into_iter()
        .fold(dir.clone(), |acc, segment| acc.join(segment));
    if let Some(parent) = joined.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("create dir: {err}"))?;
    }
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&joined)
    {
        Ok(file) => file,
        Err(err) => return Err(err.to_string()),
    };
    if let Err(err) = file.write_all(data).and_then(|()| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&joined);
        return Err(format!("save image: {err}"));
    }
    Ok(())
}

fn path_parts(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .collect()
}

pub(super) fn extension_matches(path: &str, format: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let normalized = if ext == "jpg" { "jpeg" } else { &ext };
    normalized == format
}

pub(super) fn sha256_hex(data: &[u8]) -> String {
    // Reuse the tool layer's digest helper so receipt hashes share one
    // implementation (Go sha256.Sum256 formatted with %x).
    reasonix_tools::builtin::web::sha256_hex(data)
}
