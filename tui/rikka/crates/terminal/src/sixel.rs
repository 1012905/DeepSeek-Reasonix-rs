//! 索引图到 Sixel 的写入器。
//!
//! 通用 `icy_sixel` 编码器总是先做量化；已经确定的有限色图不必再走这一步。
//! 这里只接收调色板和索引，调色板长度 1–256 共用同一条写出路径，不按颜色数
//! 分支。`mono` 只是“两色输入”的前端；严格二值图另有直接写带的快速路径。

use std::collections::HashMap;
use std::fmt::Write as _;

/// 一张已索引的图：调色板 + 每像素索引
#[derive(Debug, Clone)]
pub(crate) struct IndexedImage {
    width: u32,
    height: u32,
    palette: Vec<[u8; 4]>,
    indices: Vec<u8>,
}

/// 精确调色板前端：图像本身不超过 `max_colors` 种不透明颜色时直接建索引
pub(crate) fn exact_indexed(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_colors: usize,
) -> Option<IndexedImage> {
    let (width, height, pixels) = validate(rgba, width, height)?;
    let max_colors = max_colors.clamp(1, 256);
    let mut palette = Vec::with_capacity(max_colors);
    let mut indices = Vec::with_capacity(pixels);

    if max_colors == 2 {
        let mut first = None;
        let mut second = None;
        for pixel in rgba.as_chunks::<4>().0 {
            let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
            if color[3] != 255 {
                return None;
            }
            let index = if first == Some(color) {
                0
            } else if second == Some(color) {
                1
            } else if first.is_none() {
                first = Some(color);
                0
            } else if second.is_none() {
                second = Some(color);
                1
            } else {
                return None;
            };
            indices.push(index);
        }
        if let Some(color) = first {
            palette.push(color);
        }
        if let Some(color) = second {
            palette.push(color);
        }
    } else if max_colors <= 16 {
        for pixel in rgba.as_chunks::<4>().0 {
            let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
            if color[3] != 255 {
                return None;
            }
            let index = palette
                .iter()
                .position(|entry| *entry == color)
                .or_else(|| {
                    if palette.len() >= max_colors {
                        None
                    } else {
                        palette.push(color);
                        Some(palette.len() - 1)
                    }
                })?;
            indices.push(u8::try_from(index).ok()?);
        }
    } else {
        let mut lookup: HashMap<[u8; 4], u8> = HashMap::new();
        for pixel in rgba.as_chunks::<4>().0 {
            let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
            if color[3] != 255 {
                return None;
            }
            let index = if let Some(&index) = lookup.get(&color) {
                index
            } else {
                if palette.len() >= max_colors {
                    return None;
                }
                let index = u8::try_from(palette.len()).ok()?;
                palette.push(color);
                lookup.insert(color, index);
                index
            };
            indices.push(index);
        }
    }

    Some(IndexedImage {
        width,
        height,
        palette,
        indices,
    })
}

/// 严格二值图的直接写出：扫出两个颜色后按带生成两条 mask，不再物化索引图
pub(crate) fn two_tone_sixel(rgba: &[u8], width: u32, height: u32) -> Option<String> {
    let (width, height, _) = validate(rgba, width, height)?;

    let mut first = None;
    let mut second = None;
    for pixel in rgba.as_chunks::<4>().0 {
        let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
        if color[3] != 255 {
            return None;
        }
        if first == Some(color) || second == Some(color) {
            continue;
        }
        if first.is_none() {
            first = Some(color);
        } else if second.is_none() {
            second = Some(color);
        } else {
            return None;
        }
    }
    let first = first?;
    let second = second?;

    let width_usize = width as usize;
    let height_usize = height as usize;
    let mut out = String::new();
    out.push_str("\x1bP9;1;0q\"1;1;");
    let _ = write!(out, "{width};{height}");
    push_palette(&mut out, 0, first);
    push_palette(&mut out, 1, second);

    let mut masks = [vec![0u8; width_usize], vec![0u8; width_usize]];
    for band in 0..height.div_ceil(6) {
        let y0 = (band * 6) as usize;
        let rows = (height_usize - y0).min(6);
        for mask in &mut masks {
            mask.fill(0);
        }
        for row in 0..rows {
            let bit = 1u8 << row;
            let start = (y0 + row) * width_usize;
            for (x, pixel) in rgba[start * 4..(start + width_usize) * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
            {
                let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
                let index = usize::from(color == second);
                masks[index][x] |= bit;
            }
        }
        for (index, mask) in masks.iter().enumerate() {
            let Some(end) = mask.iter().rposition(|&bits| bits != 0) else {
                continue;
            };
            let _ = write!(out, "#{index}");
            push_sixel_run(&mut out, &mask[..=end]);
            out.push('$');
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    Some(out)
}

/// Mono 前端：原图严格两色时直接建索引；缩放插值出中间色时按亮度阈值收回两色
pub(crate) fn mono_indexed(rgba: &[u8], width: u32, height: u32) -> Option<IndexedImage> {
    if let Some(indexed) = exact_indexed(rgba, width, height, 2) {
        return Some(indexed);
    }
    threshold_indexed(rgba, width, height)
}

/// 把超过两色的 Mono 图按最暗/最亮两色重新分类，丢掉缩放产生的中间色
fn threshold_indexed(rgba: &[u8], width: u32, height: u32) -> Option<IndexedImage> {
    let (width, height, pixels) = validate(rgba, width, height)?;

    let mut darkest = [0u8; 4];
    let mut lightest = [0u8; 4];
    let mut min_luma = u32::MAX;
    let mut max_luma = 0u32;
    for pixel in rgba.as_chunks::<4>().0 {
        let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
        if color[3] != 255 {
            return None;
        }
        let luma = luma(color);
        if luma < min_luma {
            min_luma = luma;
            darkest = color;
        }
        if luma > max_luma {
            max_luma = luma;
            lightest = color;
        }
    }
    if min_luma == max_luma {
        return None;
    }
    let threshold = (min_luma + max_luma) / 2;

    let mut dark_count = 0usize;
    let mut light_count = 0usize;
    for pixel in rgba.as_chunks::<4>().0 {
        let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
        if luma(color) <= threshold {
            dark_count += 1;
        } else {
            light_count += 1;
        }
    }
    let (palette, dark_index) = if dark_count >= light_count {
        (vec![darkest, lightest], 0)
    } else {
        (vec![lightest, darkest], 1)
    };
    let light_index = 1 - dark_index;

    let mut indices = Vec::with_capacity(pixels);
    for pixel in rgba.as_chunks::<4>().0 {
        let color = [pixel[0], pixel[1], pixel[2], pixel[3]];
        indices.push(if luma(color) <= threshold {
            dark_index
        } else {
            light_index
        });
    }

    Some(IndexedImage {
        width,
        height,
        palette,
        indices,
    })
}

fn validate(rgba: &[u8], width: u32, height: u32) -> Option<(u32, u32, usize)> {
    let pixels = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if width == 0 || height == 0 || rgba.len() != pixels.checked_mul(4)? {
        return None;
    }
    Some((width, height, pixels))
}

fn luma(color: [u8; 4]) -> u32 {
    299 * u32::from(color[0]) + 587 * u32::from(color[1]) + 114 * u32::from(color[2])
}

/// 把调色板和索引写成 Sixel；调色板长度可以是 1–256 的任意值
pub(crate) fn indexed_sixel(image: &IndexedImage) -> String {
    let width = image.width as usize;
    let height = image.height as usize;
    let mut out = String::new();
    out.push_str("\x1bP9;1;0q\"1;1;");
    let _ = write!(out, "{width};{height}");
    for (index, color) in image.palette.iter().enumerate() {
        push_palette(&mut out, index, *color);
    }

    let bands = height.div_ceil(6);
    let mut masks = vec![vec![0u8; width]; image.palette.len()];
    for band in 0..bands {
        let y0 = band * 6;
        let rows = (height - y0).min(6);
        for mask in &mut masks {
            mask.fill(0);
        }
        for row in 0..rows {
            let bit = 1u8 << row;
            let start = (y0 + row) * width;
            for x in 0..width {
                let index = image.indices[start + x] as usize;
                if let Some(mask) = masks.get_mut(index) {
                    mask[x] |= bit;
                }
            }
        }
        for (index, mask) in masks.iter().enumerate() {
            let Some(end) = mask.iter().rposition(|&bits| bits != 0) else {
                continue;
            };
            let _ = write!(out, "#{index}");
            push_sixel_run(&mut out, &mask[..=end]);
            out.push('$');
        }
        out.push('-');
    }
    out.push_str("\x1b\\");
    out
}

fn push_palette(out: &mut String, index: usize, color: [u8; 4]) {
    let percent = |value: u8| (u32::from(value) * 100 + 127) / 255;
    let _ = write!(
        out,
        "#{index};2;{};{};{}",
        percent(color[0]),
        percent(color[1]),
        percent(color[2])
    );
}

fn push_sixel_run(out: &mut String, mask: &[u8]) {
    let mut x = 0;
    while x < mask.len() {
        let bits = mask[x];
        let mut run = 1;
        while run < 65535 && x + run < mask.len() && mask[x + run] == bits {
            run += 1;
        }
        let symbol = char::from(63 + bits);
        if run > 3 {
            let _ = write!(out, "!{run}");
            out.push(symbol);
        } else {
            for _ in 0..run {
                out.push(symbol);
            }
        }
        x += run;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_tone_writer_round_trips_binary() {
        let mut rgba = Vec::new();
        for tone in [247u8, 43, 43, 247] {
            rgba.extend_from_slice(&[tone, tone, tone, 255]);
        }
        let sixel = two_tone_sixel(&rgba, 4, 1).expect("binary");
        let decoded = icy_sixel::SixelImage::decode(sixel.as_bytes()).expect("decode");
        assert_eq!(
            &decoded.pixels[..16],
            &[
                247, 247, 247, 255, 43, 43, 43, 255, 43, 43, 43, 255, 247, 247, 247, 255
            ]
        );
    }

    #[test]
    fn two_tone_writer_rejects_a_third_tone() {
        let mut rgba = Vec::new();
        for tone in [247u8, 43, 128] {
            rgba.extend_from_slice(&[tone, tone, tone, 255]);
        }
        assert!(two_tone_sixel(&rgba, 3, 1).is_none());
    }

    #[test]
    fn indexed_writer_round_trips_three_colors() {
        let mut rgba = Vec::new();
        for tone in [247u8, 43, 128] {
            rgba.extend_from_slice(&[tone, tone, tone, 255]);
        }
        let indexed = exact_indexed(&rgba, 3, 1, 4).expect("three colors");
        assert_eq!(indexed.palette.len(), 3);
        let sixel = indexed_sixel(&indexed);
        let decoded = icy_sixel::SixelImage::decode(sixel.as_bytes()).expect("decode");
        assert_eq!(decoded.width, 3);
        assert_eq!(
            &decoded.pixels[..12],
            &[247, 247, 247, 255, 43, 43, 43, 255, 128, 128, 128, 255]
        );
    }

    #[test]
    fn indexed_writer_supports_a_full_256_color_palette() {
        let width = 32u32;
        let height = 8u32;
        let mut rgba = Vec::new();
        for i in 0..width * height {
            let value = u8::try_from(i).unwrap();
            rgba.extend_from_slice(&[value, value, value, 255]);
        }
        let indexed = exact_indexed(&rgba, width, height, 256).expect("256 colors");
        assert_eq!(indexed.palette.len(), 256);
        let sixel = indexed_sixel(&indexed);
        assert!(sixel.contains("#255;2;"), "{sixel:?}");
        let decoded = icy_sixel::SixelImage::decode(sixel.as_bytes()).expect("decode");
        assert_eq!(decoded.width, width as usize);
        assert!(decoded.height >= height as usize);
    }

    #[test]
    fn exact_palette_rejects_a_new_color_beyond_the_limit() {
        let mut rgba = vec![247, 247, 247, 255];
        rgba.extend_from_slice(&[43, 43, 43, 255]);
        rgba.extend_from_slice(&[128, 128, 128, 255]);
        assert!(exact_indexed(&rgba, 1, 3, 2).is_none());
    }

    #[test]
    fn mono_threshold_absorbs_resampling_intermediate_colors() {
        let mut rgba = vec![247, 247, 247, 255];
        rgba.extend_from_slice(&[43, 43, 43, 255]);
        rgba.extend_from_slice(&[128, 128, 128, 255]);
        let indexed = mono_indexed(&rgba, 1, 3).expect("mono");
        assert_eq!(indexed.palette.len(), 2);
        let sixel = indexed_sixel(&indexed);
        let decoded = icy_sixel::SixelImage::decode(sixel.as_bytes()).expect("decode");
        assert_eq!(
            &decoded.pixels[..12],
            &[247, 247, 247, 255, 43, 43, 43, 255, 43, 43, 43, 255]
        );
    }
}
