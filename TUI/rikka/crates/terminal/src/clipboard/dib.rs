//! DIB（剪贴板里的无文件头位图）转 PNG。
//!
//! 只认 24/32 位非压缩与带掩码的 32 位：这三种覆盖了截图工具、浏览器与 GDI 的
//! 实际产出。像素逐行解码后直接喂给 PNG 编码器，不为整图分配 RGBA；编码输出超过
//! [`MAX_IMAGE_BYTES`] 就地失败，不把半张图交给上层

use std::io::{self, Write as _};

use super::image::{MAX_IMAGE_BYTES, Reject, check_dimensions};

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

/// `CF_DIB` / `CF_DIBV5` 里的位图本体
pub(super) fn to_png(bytes: &[u8]) -> Result<Vec<u8>, Reject> {
    Dib::parse(bytes)?.encode_png()
}

struct Dib<'a> {
    width: u32,
    height: u32,
    top_down: bool,
    stride: usize,
    pixels: &'a [u8],
    format: PixelFormat,
}

#[derive(Clone, Copy)]
enum PixelFormat {
    Bgr24,
    Bgrx32,
    Masked32 {
        red: ChannelMask,
        green: ChannelMask,
        blue: ChannelMask,
        alpha: Option<ChannelMask>,
    },
}

#[derive(Clone, Copy)]
struct ChannelMask {
    mask: u32,
    shift: u32,
    maximum: u32,
}

impl ChannelMask {
    fn parse(mask: u32) -> Result<Self, Reject> {
        if mask == 0 {
            return Err(Reject::Malformed);
        }
        let shift = mask.trailing_zeros();
        let maximum = mask >> shift;
        // 掩码必须是连续的几位，否则提取出来的通道没有意义
        if maximum & maximum.wrapping_add(1) != 0 {
            return Err(Reject::Malformed);
        }
        Ok(Self {
            mask,
            shift,
            maximum,
        })
    }

    fn extract(self, pixel: u32) -> u8 {
        let value = (pixel & self.mask) >> self.shift;
        ((u64::from(value) * 255 + u64::from(self.maximum) / 2) / u64::from(self.maximum)) as u8
    }
}

impl<'a> Dib<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, Reject> {
        let header_size = usize::try_from(read_u32_le(bytes, 0)?).map_err(|_| Reject::Malformed)?;
        if !matches!(header_size, 40 | 52 | 56 | 108 | 124) || bytes.len() < header_size {
            return Err(Reject::Malformed);
        }
        let signed_width = read_i32_le(bytes, 4)?;
        let signed_height = read_i32_le(bytes, 8)?;
        if signed_width <= 0 || signed_height == 0 || signed_height == i32::MIN {
            return Err(Reject::Malformed);
        }
        let width = u32::try_from(signed_width).map_err(|_| Reject::Malformed)?;
        let height = signed_height.unsigned_abs();
        check_dimensions(width, height)?;
        if read_u16_le(bytes, 12)? != 1 {
            return Err(Reject::Malformed);
        }

        let bit_count = read_u16_le(bytes, 14)?;
        let compression = read_u32_le(bytes, 16)?;
        let colors_used =
            usize::try_from(read_u32_le(bytes, 32)?).map_err(|_| Reject::Malformed)?;
        let (format, external_mask_bytes) =
            pixel_format(bytes, header_size, bit_count, compression)?;
        let palette_bytes = colors_used.checked_mul(4).ok_or(Reject::Malformed)?;
        let pixel_offset = header_size
            .checked_add(external_mask_bytes)
            .and_then(|offset| offset.checked_add(palette_bytes))
            .ok_or(Reject::Malformed)?;
        let row_bits = usize::try_from(width)
            .ok()
            .and_then(|width| width.checked_mul(usize::from(bit_count)))
            .ok_or(Reject::Malformed)?;
        // 每行按 4 字节对齐
        let stride = row_bits
            .checked_add(31)
            .map(|bits| bits / 32)
            .and_then(|words| words.checked_mul(4))
            .ok_or(Reject::Malformed)?;
        let image_size = stride
            .checked_mul(usize::try_from(height).map_err(|_| Reject::Malformed)?)
            .ok_or(Reject::Malformed)?;
        let pixels = bytes
            .get(
                pixel_offset
                    ..pixel_offset
                        .checked_add(image_size)
                        .ok_or(Reject::Malformed)?,
            )
            .ok_or(Reject::Malformed)?;

        Ok(Self {
            width,
            height,
            top_down: signed_height < 0,
            stride,
            pixels,
            format,
        })
    }

    fn encode_png(&self) -> Result<Vec<u8>, Reject> {
        let mut output = LimitedWriter::new(MAX_IMAGE_BYTES);
        let encoded = self.encode_into(&mut output);
        match encoded {
            Ok(()) => Ok(output.into_inner()),
            Err(()) if output.exceeded() => Err(Reject::Oversized),
            Err(()) => Err(Reject::Malformed),
        }
    }

    fn encode_into(&self, output: &mut LimitedWriter) -> Result<(), ()> {
        let mut encoder = png::Encoder::new(output, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|_| ())?;
        let mut rgba = vec![0_u8; self.width as usize * 4];
        {
            let mut stream = writer.stream_writer().map_err(|_| ())?;
            for row in 0..self.height as usize {
                // DIB 默认底行在前；top-down 由负高度表示
                let source_row = if self.top_down {
                    row
                } else {
                    self.height as usize - row - 1
                };
                let start = source_row * self.stride;
                let source = self.pixels.get(start..start + self.stride).ok_or(())?;
                self.decode_row(source, &mut rgba)?;
                stream.write_all(&rgba).map_err(|_| ())?;
            }
            stream.finish().map_err(|_| ())?;
        }
        writer.finish().map_err(|_| ())?;
        Ok(())
    }

    fn decode_row(&self, source: &[u8], output: &mut [u8]) -> Result<(), ()> {
        let width = self.width as usize;
        let rows = output.as_chunks_mut::<4>().0;
        match self.format {
            PixelFormat::Bgr24 => {
                for (pixel, rgba) in source.as_chunks::<3>().0.iter().take(width).zip(rows) {
                    *rgba = [pixel[2], pixel[1], pixel[0], 255];
                }
            }
            PixelFormat::Bgrx32 => {
                for (pixel, rgba) in source.as_chunks::<4>().0.iter().take(width).zip(rows) {
                    *rgba = [pixel[2], pixel[1], pixel[0], 255];
                }
            }
            PixelFormat::Masked32 {
                red,
                green,
                blue,
                alpha,
            } => {
                for (pixel, rgba) in source.as_chunks::<4>().0.iter().take(width).zip(rows) {
                    let pixel = u32::from_le_bytes(*pixel);
                    *rgba = [
                        red.extract(pixel),
                        green.extract(pixel),
                        blue.extract(pixel),
                        alpha.map_or(255, |mask| mask.extract(pixel)),
                    ];
                }
            }
        }
        Ok(())
    }
}

/// 位深与压缩方式决定像素布局；`BI_BITFIELDS` 的掩码可能在头里也可能在头后
fn pixel_format(
    bytes: &[u8],
    header_size: usize,
    bit_count: u16,
    compression: u32,
) -> Result<(PixelFormat, usize), Reject> {
    match (bit_count, compression) {
        (24, BI_RGB) => return Ok((PixelFormat::Bgr24, 0)),
        (32, BI_RGB) => {
            // 浏览器把真 alpha 塞在 BI_RGB 头里（Chrome/Electron）；GDI 截图则是
            // 全零 alpha。只在前者认 alpha，否则整张截图会变成全透明
            if header_size >= 56 && read_u32_le(bytes, 52)? == 0xff00_0000 {
                return masked(bytes, header_size, compression, true);
            }
            return Ok((PixelFormat::Bgrx32, 0));
        }
        (32, BI_BITFIELDS | BI_ALPHABITFIELDS) => {}
        _ => return Err(Reject::Malformed),
    }
    masked(bytes, header_size, compression, false)
}

fn masked(
    bytes: &[u8],
    header_size: usize,
    compression: u32,
    default_rgb: bool,
) -> Result<(PixelFormat, usize), Reject> {
    // 40 字节头没有掩码位，三个（或四个）DWORD 紧跟在头后
    let (offset, external_mask_bytes) = if header_size == 40 {
        let count = if compression == BI_ALPHABITFIELDS {
            4
        } else {
            3
        };
        (40, count * 4)
    } else {
        if header_size < 52 || (compression == BI_ALPHABITFIELDS && header_size < 56) {
            return Err(Reject::Malformed);
        }
        (40, 0)
    };

    let mut red = read_u32_le(bytes, offset)?;
    let mut green = read_u32_le(bytes, offset + 4)?;
    let mut blue = read_u32_le(bytes, offset + 8)?;
    if default_rgb && red == 0 && green == 0 && blue == 0 {
        (red, green, blue) = (0x00ff_0000, 0x0000_ff00, 0x0000_00ff);
    }
    let red = ChannelMask::parse(red)?;
    let green = ChannelMask::parse(green)?;
    let blue = ChannelMask::parse(blue)?;
    if red.mask & green.mask != 0 || red.mask & blue.mask != 0 || green.mask & blue.mask != 0 {
        return Err(Reject::Malformed);
    }

    let alpha = if compression == BI_ALPHABITFIELDS || header_size >= 56 {
        match read_u32_le(bytes, offset + 12)? {
            0 => None,
            mask => Some(ChannelMask::parse(mask)?),
        }
    } else {
        None
    };
    if alpha.is_some_and(|alpha| alpha.mask & (red.mask | green.mask | blue.mask) != 0) {
        return Err(Reject::Malformed);
    }

    Ok((
        PixelFormat::Masked32 {
            red,
            green,
            blue,
            alpha,
        },
        external_mask_bytes,
    ))
}

/// 编码上限就地截断：PNG 写到一半超限时，错误不在调用方可见的位置
struct LimitedWriter {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl LimitedWriter {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            exceeded: false,
        }
    }

    fn exceeded(&self) -> bool {
        self.exceeded
    }

    fn into_inner(self) -> Vec<u8> {
        self.bytes
    }
}

impl io::Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            self.exceeded = true;
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, Reject> {
    let slice = bytes.get(offset..offset + 2).ok_or(Reject::Malformed)?;
    <[u8; 2]>::try_from(slice)
        .map(u16::from_le_bytes)
        .map_err(|_| Reject::Malformed)
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, Reject> {
    let slice = bytes.get(offset..offset + 4).ok_or(Reject::Malformed)?;
    <[u8; 4]>::try_from(slice)
        .map(u32::from_le_bytes)
        .map_err(|_| Reject::Malformed)
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32, Reject> {
    let slice = bytes.get(offset..offset + 4).ok_or(Reject::Malformed)?;
    <[u8; 4]>::try_from(slice)
        .map(i32::from_le_bytes)
        .map_err(|_| Reject::Malformed)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const BI_JPEG: u32 = 4;

    fn header(width: i32, height: i32, bit_count: u16, compression: u32) -> Vec<u8> {
        let mut header = vec![0_u8; 40];
        header[0..4].copy_from_slice(&40_u32.to_le_bytes());
        header[4..8].copy_from_slice(&width.to_le_bytes());
        header[8..12].copy_from_slice(&height.to_le_bytes());
        header[12..14].copy_from_slice(&1_u16.to_le_bytes());
        header[14..16].copy_from_slice(&bit_count.to_le_bytes());
        header[16..20].copy_from_slice(&compression.to_le_bytes());
        header
    }

    fn v5_header(
        width: i32,
        height: i32,
        bit_count: u16,
        compression: u32,
        masks: [u32; 4],
    ) -> Vec<u8> {
        let mut header = vec![0_u8; 124];
        header[0..4].copy_from_slice(&124_u32.to_le_bytes());
        header[4..8].copy_from_slice(&width.to_le_bytes());
        header[8..12].copy_from_slice(&height.to_le_bytes());
        header[12..14].copy_from_slice(&1_u16.to_le_bytes());
        header[14..16].copy_from_slice(&bit_count.to_le_bytes());
        header[16..20].copy_from_slice(&compression.to_le_bytes());
        for (index, mask) in masks.iter().enumerate() {
            header[40 + index * 4..44 + index * 4].copy_from_slice(&mask.to_le_bytes());
        }
        header
    }

    fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(Cursor::new(png));
        let mut reader = decoder.read_info().expect("png info");
        let mut output = vec![0; reader.output_buffer_size().expect("buffer size")];
        let info = reader.next_frame(&mut output).expect("png frame");
        output.truncate(info.buffer_size());
        (info.width, info.height, output)
    }

    #[test]
    fn converts_bottom_up_24_bit_dib_to_png() {
        let mut dib = header(2, 2, 24, BI_RGB);
        dib.extend_from_slice(&[
            255, 0, 0, 255, 255, 255, 0, 0, // 底行：蓝、白、补位
            0, 0, 255, 0, 255, 0, 0, 0, // 顶行：红、绿、补位
        ]);

        let (width, height, rgba) = decode(&to_png(&dib).expect("png"));
        assert_eq!((width, height), (2, 2));
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, // 红、绿
                0, 0, 255, 255, 255, 255, 255, 255, // 蓝、白
            ]
        );
    }

    #[test]
    fn keeps_top_down_rows_in_order() {
        let mut dib = header(1, -2, 32, BI_RGB);
        dib.extend_from_slice(&[30, 20, 10, 0, 3, 2, 1, 255]);

        let (_, _, rgba) = decode(&to_png(&dib).expect("png"));
        assert_eq!(rgba, vec![10, 20, 30, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn applies_masks_from_the_header() {
        let mut dib = v5_header(
            2,
            1,
            32,
            BI_BITFIELDS,
            [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000],
        );
        // 半透明红、不透明黄
        dib.extend_from_slice(&0x80ff_0000_u32.to_le_bytes());
        dib.extend_from_slice(&0xff00_ff00_u32.to_le_bytes());

        let (_, _, rgba) = decode(&to_png(&dib).expect("png"));
        assert_eq!(rgba, vec![255, 0, 0, 128, 0, 255, 0, 255]);
    }

    #[test]
    fn reads_masks_that_follow_a_info_header() {
        let mut dib = header(1, 1, 32, BI_BITFIELDS);
        for mask in [0x00ff_0000_u32, 0x0000_ff00, 0x0000_00ff] {
            dib.extend_from_slice(&mask.to_le_bytes());
        }
        dib.extend_from_slice(&0x0012_3456_u32.to_le_bytes());

        let (_, _, rgba) = decode(&to_png(&dib).expect("png"));
        assert_eq!(rgba, vec![0x12, 0x34, 0x56, 255]);
    }

    /// 浏览器把真 alpha 塞在 BI_RGB 头里；GDI 截图则是全零 alpha，不能被当成全透明
    #[test]
    fn honours_alpha_mask_written_under_rgb_compression() {
        let mut dib = v5_header(2, 1, 32, BI_RGB, [0, 0, 0, 0xff00_0000]);
        dib.extend_from_slice(&0x00ff_ffff_u32.to_le_bytes());
        dib.extend_from_slice(&0xff00_ff00_u32.to_le_bytes());

        let (_, _, rgba) = decode(&to_png(&dib).expect("png"));
        assert_eq!(rgba, vec![255, 255, 255, 0, 0, 255, 0, 255]);
    }

    #[test]
    fn treats_zero_alpha_rgb_as_opaque() {
        let mut dib = v5_header(1, 1, 32, BI_RGB, [0, 0, 0, 0]);
        dib.extend_from_slice(&0x0000_0000_u32.to_le_bytes());

        let (_, _, rgba) = decode(&to_png(&dib).expect("png"));
        assert_eq!(rgba, vec![0, 0, 0, 255]);
    }

    #[test]
    fn rejects_unusable_headers() {
        assert_eq!(to_png(&[]), Err(Reject::Malformed));
        assert_eq!(to_png(&header(2, 2, 16, BI_RGB)), Err(Reject::Malformed));
        assert_eq!(to_png(&header(2, 2, 32, BI_JPEG)), Err(Reject::Malformed));
        assert_eq!(to_png(&header(0, 2, 32, BI_RGB)), Err(Reject::Malformed));
    }

    #[test]
    fn rejects_truncated_pixels() {
        let mut dib = header(2, 2, 24, BI_RGB);
        dib.extend_from_slice(&[0; 8]);
        assert_eq!(to_png(&dib), Err(Reject::Malformed));
    }

    #[test]
    fn rejects_dimensions_over_the_limit() {
        assert_eq!(
            to_png(&header(16_385, 1, 24, BI_RGB)),
            Err(Reject::Oversized)
        );
        assert_eq!(
            to_png(&header(4096, 4097, 24, BI_RGB)),
            Err(Reject::Oversized)
        );
    }

    #[test]
    fn encoding_stops_at_the_byte_limit() {
        let mut writer = LimitedWriter::new(8);
        assert!(writer.write_all(&[0; 8]).is_ok());
        assert!(writer.write_all(&[0; 1]).is_err());
        assert!(writer.exceeded());
    }
}
