//! 校验注册格式 `PNG` 给的字节：裁掉分配器尾巴，挡住解压炸弹。
//!
//! Windows 剪贴板里的这段数据由别的进程写，长度是 `GlobalSize` 而不是 PNG 自身
//! 的长度，尾随零字节很常见；严格的解码器会把它当损坏。这里按 IEND 截断，再完整
//! 走一遍解码，确认尺寸与数据都对得上才放行

use std::io::Cursor;

use super::image::{MAX_IMAGE_BYTES, Reject, check_dimensions};

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

pub(super) fn validate(bytes: &[u8]) -> Result<Vec<u8>, Reject> {
    let length = logical_length(bytes).ok_or(Reject::Malformed)?;
    if length > MAX_IMAGE_BYTES {
        return Err(Reject::Oversized);
    }
    let png = &bytes[..length];

    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(png),
        png::Limits {
            bytes: MAX_IMAGE_BYTES,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().map_err(|_| Reject::Malformed)?;
    check_dimensions(reader.info().width, reader.info().height)?;
    if reader.info().animation_control.is_some() {
        return Err(Reject::Malformed);
    }
    // 完整解一遍：截断或 CRC 错的图不该等到模型侧才报错
    while reader
        .next_interlaced_row()
        .map_err(|_| Reject::Malformed)?
        .is_some()
    {}
    reader.finish().map_err(|_| Reject::Malformed)?;
    Ok(png.to_vec())
}

/// 走到 IEND 为止的长度；中间任何一块越界都算损坏
fn logical_length(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(SIGNATURE) {
        return None;
    }
    let mut offset = SIGNATURE.len();
    while offset < bytes.len() {
        let length = usize::try_from(read_u32_be(bytes, offset)?).ok()?;
        let kind_start = offset.checked_add(4)?;
        let data_start = kind_start.checked_add(4)?;
        let data_end = data_start.checked_add(length)?;
        let chunk_end = data_end.checked_add(4)?;
        if chunk_end > bytes.len() {
            return None;
        }
        if bytes.get(kind_start..data_start)? == b"IEND" {
            return (length == 0).then_some(chunk_end);
        }
        offset = chunk_end;
    }
    None
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(pixel: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(&pixel).expect("data");
        writer.finish().expect("finish");
        bytes
    }

    #[test]
    fn accepts_a_complete_png() {
        let png = encoded([1, 2, 3, 255]);
        assert_eq!(validate(&png), Ok(png));
    }

    #[test]
    fn trims_the_allocator_tail() {
        let png = encoded([1, 2, 3, 255]);
        let mut padded = png.clone();
        padded.extend_from_slice(&[0; 64]);
        assert_eq!(validate(&padded), Ok(png));
    }

    #[test]
    fn rejects_foreign_or_truncated_bytes() {
        assert_eq!(validate(b"not a png"), Err(Reject::Malformed));
        let png = encoded([1, 2, 3, 255]);
        assert_eq!(validate(&png[..png.len() - 4]), Err(Reject::Malformed));
    }

    /// 长度闸门在解码之前就要拦住：一个超过上限的块流不该交给解码器
    #[test]
    fn rejects_a_payload_over_the_byte_limit() {
        let mut bytes = SIGNATURE.to_vec();
        bytes.extend_from_slice(&((MAX_IMAGE_BYTES + 1) as u32).to_be_bytes());
        bytes.extend_from_slice(b"IDAT");
        bytes.resize(bytes.len() + MAX_IMAGE_BYTES + 1, 0);
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(b"IEND");
        bytes.extend_from_slice(&[0; 4]);
        assert_eq!(validate(&bytes), Err(Reject::Oversized));
    }
}
