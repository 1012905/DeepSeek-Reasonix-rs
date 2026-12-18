//! 成品条目的溢出格式：只留像素类成品
//!
//! 文本成品（公式、流程图、宿主 SVG 的字符画）重算比解压更便宜，`encode` 直接
//! 返回 `None`，溢出池因此只装像素。像素是这两类里唯一压得动、也唯一贵的部分
//!
//! 格式全小端，前置一字节种类；解压后的长度一律校验，坏数据按丢失处理

use std::io::{Read, Write};
use std::sync::Arc;

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use tui_cache::{Codec, Scope};
use tui_media::Artwork;
use tui_media::image::ResolvedImage;
use tui_render::{ImageQuality, ImageSurface};

use super::Entry;

const KIND_RASTER: u8 = 1;
const KIND_IMAGE: u8 = 2;
const SCOPE_GLOBAL: u8 = 0;
const SCOPE_SESSION: u8 = 1;

pub(super) fn codec() -> Codec<Entry> {
    Codec::new(encode, decode)
}

fn encode(entry: &Entry) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match entry.artwork.as_deref()? {
        Artwork::Lines(_) => return None,
        Artwork::Raster(surface) => {
            out.push(KIND_RASTER);
            write_scope(&mut out, &entry.scope)?;
            write_cells(&mut out, entry.cells);
            write_surface(&mut out, surface);
        }
        Artwork::Image(image) => {
            out.push(KIND_IMAGE);
            write_scope(&mut out, &entry.scope)?;
            write_cells(&mut out, entry.cells);
            write_surface(&mut out, &image.surface);
            out.extend_from_slice(&image.source.0.to_le_bytes());
            out.extend_from_slice(&image.source.1.to_le_bytes());
            write_quality(&mut out, image.quality);
            write_ladder(&mut out, image.ladder);
            write_sixel(&mut out, image.sixel.as_deref())?;
        }
    }
    compress(&out)
}

fn decode(bytes: &[u8]) -> Option<Entry> {
    let raw = decompress(bytes)?;
    let mut read = Reader::new(&raw);
    let kind = read.u8()?;
    let scope = read_scope(&mut read)?;
    let cells = read_cells(&mut read)?;
    let artwork = match kind {
        KIND_RASTER => Artwork::Raster(Arc::new(read_surface(&mut read)?)),
        KIND_IMAGE => {
            let surface = Arc::new(read_surface(&mut read)?);
            let source = (read.u32()?, read.u32()?);
            let quality = read_quality(&mut read)?;
            let ladder = read_ladder(&mut read)?;
            let sixel = read_sixel(&mut read)?;
            Artwork::Image(Arc::new(ResolvedImage {
                surface,
                source,
                sixel,
                ladder,
                quality,
            }))
        }
        _ => return None,
    };
    if !read.finished() {
        return None;
    }
    Some(Entry {
        scope,
        artwork: Some(Arc::new(artwork)),
        error: None,
        // 回填的成品按已编码算：终端那边以内容身份做键，同一份像素多半还在
        encode: super::EncodeState::Ready,
        cells,
    })
}

fn compress(raw: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(raw).ok()?;
    encoder.finish().ok()
}

fn decompress(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    ZlibDecoder::new(bytes).read_to_end(&mut out).ok()?;
    Some(out)
}

/// 作用域编码；名字长度放不进 u16 时整条不写，别产出字段对不上的记录
fn write_scope(out: &mut Vec<u8>, scope: &Scope) -> Option<()> {
    match scope {
        Scope::Global => out.push(SCOPE_GLOBAL),
        Scope::Session(session) => {
            let name = session.as_str().as_bytes();
            let len = u16::try_from(name.len()).ok()?;
            out.push(SCOPE_SESSION);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(name);
        }
    }
    Some(())
}

fn write_cells(out: &mut Vec<u8>, cells: (u16, u16)) {
    out.extend_from_slice(&cells.0.to_le_bytes());
    out.extend_from_slice(&cells.1.to_le_bytes());
}

fn write_surface(out: &mut Vec<u8>, surface: &ImageSurface) {
    out.extend_from_slice(&surface.width.to_le_bytes());
    out.extend_from_slice(&surface.height.to_le_bytes());
    out.extend_from_slice(&surface.rgba);
}

fn write_quality(out: &mut Vec<u8>, quality: ImageQuality) {
    out.push(match quality {
        ImageQuality::Icon => 0,
        ImageQuality::Photo => 1,
        ImageQuality::Mono => 2,
    });
}

fn write_ladder(out: &mut Vec<u8>, ladder: Option<u32>) {
    match ladder {
        Some(ladder) => {
            out.push(1);
            out.extend_from_slice(&ladder.to_le_bytes());
        }
        None => out.push(0),
    }
}

fn write_sixel(out: &mut Vec<u8>, sixel: Option<&str>) -> Option<()> {
    match sixel {
        Some(sixel) => {
            let len = u32::try_from(sixel.len()).ok()?;
            out.push(1);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(sixel.as_bytes());
        }
        None => out.push(0),
    }
    Some(())
}

fn read_scope(read: &mut Reader<'_>) -> Option<Scope> {
    match read.u8()? {
        SCOPE_GLOBAL => Some(Scope::Global),
        SCOPE_SESSION => {
            let len = usize::from(read.u16()?);
            let name = std::str::from_utf8(read.take(len)?).ok()?;
            Some(Scope::session(name))
        }
        _ => None,
    }
}

fn read_cells(read: &mut Reader<'_>) -> Option<(u16, u16)> {
    Some((read.u16()?, read.u16()?))
}

fn read_surface(read: &mut Reader<'_>) -> Option<ImageSurface> {
    let width = read.u32()?;
    let height = read.u32()?;
    let len = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
    let rgba = read.take(len)?.to_vec();
    Some(ImageSurface {
        width,
        height,
        rgba,
    })
}

fn read_quality(read: &mut Reader<'_>) -> Option<ImageQuality> {
    match read.u8()? {
        0 => Some(ImageQuality::Icon),
        1 => Some(ImageQuality::Photo),
        2 => Some(ImageQuality::Mono),
        _ => None,
    }
}

fn read_ladder(read: &mut Reader<'_>) -> Option<Option<u32>> {
    match read.u8()? {
        1 => Some(Some(read.u32()?)),
        0 => Some(None),
        _ => None,
    }
}

fn read_sixel(read: &mut Reader<'_>) -> Option<Option<Arc<str>>> {
    match read.u8()? {
        1 => {
            let len = usize::try_from(read.u32()?).ok()?;
            let text = std::str::from_utf8(read.take(len)?).ok()?;
            Some(Some(Arc::from(text)))
        }
        0 => Some(None),
        _ => None,
    }
}

/// 只前进的读取器：所有长度都先校验再切片，坏数据不会越界
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(len)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    fn finished(&self) -> bool {
        self.at == self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use tui_media::MediaStyle;
    use tui_media::StyledLine;

    use super::*;

    fn surface(width: u32, height: u32) -> Arc<ImageSurface> {
        Arc::new(ImageSurface {
            width,
            height,
            rgba: (0..width * height * 4).map(|byte| byte as u8).collect(),
        })
    }

    fn entry(artwork: Artwork, scope: Scope, cells: (u16, u16)) -> Entry {
        Entry {
            scope,
            artwork: Some(Arc::new(artwork)),
            error: None,
            encode: super::super::EncodeState::Ready,
            cells,
        }
    }

    #[test]
    fn a_raster_round_trips_with_its_scope_and_cells() {
        let original = entry(
            Artwork::Raster(surface(4, 3)),
            Scope::session("s-1"),
            (2, 1),
        );
        let bytes = encode(&original).expect("raster spills");
        assert!(bytes.len() < 4 * 3 * 4 + 64, "压缩后应比原像素小");
        let back = decode(&bytes).expect("decodes");

        assert_eq!(back.scope, Scope::session("s-1"));
        assert_eq!(back.cells, (2, 1));
        assert_eq!(back.encode, super::super::EncodeState::Ready);
        match back.artwork.as_deref() {
            Some(Artwork::Raster(surface)) => {
                assert_eq!((surface.width, surface.height), (4, 3));
                assert_eq!(surface.rgba.len(), 4 * 3 * 4);
            }
            _ => panic!("回填的应还是栅格"),
        }
    }

    #[test]
    fn an_image_round_trips_with_ladder_sixel_and_quality() {
        let image = ResolvedImage {
            surface: surface(2, 2),
            source: (64, 48),
            sixel: Some(Arc::from("\x1bPq")),
            ladder: Some(32),
            quality: ImageQuality::Icon,
        };
        let original = entry(Artwork::Image(Arc::new(image)), Scope::Global, (1, 1));
        let back = decode(&encode(&original).expect("image spills")).expect("decodes");

        assert_eq!(back.scope, Scope::Global);
        match back.artwork.as_deref() {
            Some(Artwork::Image(image)) => {
                assert_eq!(image.source, (64, 48));
                assert_eq!(image.ladder, Some(32));
                assert_eq!(image.quality, ImageQuality::Icon);
                assert_eq!(image.sixel.as_deref(), Some("\x1bPq"));
            }
            _ => panic!("回填的应还是图片"),
        }
    }

    #[test]
    fn text_artwork_is_not_spilled() {
        let entry = entry(
            Artwork::Lines(vec![StyledLine {
                text: "E = mc²".to_owned(),
                style: MediaStyle::default(),
            }]),
            Scope::Global,
            (0, 1),
        );
        assert!(encode(&entry).is_none(), "文本成品重算更便宜");
    }

    #[test]
    fn broken_bytes_are_dropped_instead_of_panicking() {
        let original = entry(Artwork::Raster(surface(2, 2)), Scope::Global, (1, 1));
        let bytes = encode(&original).expect("raster spills");
        assert!(decode(&bytes[..bytes.len() / 2]).is_none());
        assert!(decode(&[0xff; 8]).is_none());

        // 种类字节改坏
        let mut tampered = decompress(&bytes).expect("inflate");
        tampered[0] = 9;
        assert!(decode(&compress(&tampered).expect("deflate")).is_none());
    }
}
