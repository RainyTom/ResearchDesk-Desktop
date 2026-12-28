use std::io::Cursor;
use std::io::Read as _;

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_EDGE: u32 = 8192;
const MAX_PIXELS: u64 = 20_000_000;
const MAX_ALLOC_BYTES: u64 = MAX_PIXELS * 4;

fn invalid(message: impl AsRef<str>) -> rd_core::DeskError {
    rd_core::DeskError::Invalid(message.as_ref().to_owned())
}

pub(super) fn decode(path: &std::path::Path) -> rd_core::Result<egui::ColorImage> {
    let file = rd_platform::open_local_file(path)?;
    let len = file.metadata()?.len();
    if len > MAX_BYTES as u64 {
        return Err(invalid(rd_core::tr!(
            "The file exceeds 16 MiB.",
            "文件超过 16 MiB。"
        )));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            invalid(rd_core::tr!(
                "Background image could not be read.",
                "背景图片无法读取。"
            ))
        })?;
    decode_bytes(&bytes)
}

fn decode_bytes(bytes: &[u8]) -> rd_core::Result<egui::ColorImage> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(invalid(rd_core::tr!(
            "Background image is empty or too large.",
            "背景图片为空或过大。"
        )));
    }
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| {
            invalid(rd_core::tr!(
                "Background image format is not supported.",
                "背景图片格式不受支持。"
            ))
        })?;
    let Some(format) = reader.format() else {
        return Err(invalid(rd_core::tr!(
            "Background image format is not supported.",
            "背景图片格式不受支持。"
        )));
    };
    if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
        return Err(invalid(rd_core::tr!(
            "Background image must be PNG or JPEG.",
            "背景图片必须是 PNG 或 JPEG。"
        )));
    }
    let (width, height) = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| {
            invalid(rd_core::tr!(
                "Background image dimensions are invalid.",
                "背景图片尺寸无效。"
            ))
        })?;
    if width == 0
        || height == 0
        || width > MAX_EDGE
        || height > MAX_EDGE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(invalid(rd_core::tr!(
            "Background image dimensions are not allowed.",
            "背景图片尺寸不符合要求。"
        )));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_ALLOC_BYTES);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| {
        invalid(rd_core::tr!(
            "Background image could not be decoded.",
            "背景图片无法解码。"
        ))
    })?;
    let rgba = if width > 1920 || height > 1080 {
        decoded.thumbnail(1920, 1080)
    } else {
        decoded
    }
    .into_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(pixels: &[[u8; 4]]) -> Vec<u8> {
        let mut buffer = image::RgbaImage::new(pixels.len() as u32, 1);
        for (index, pixel) in pixels.iter().enumerate() {
            buffer.put_pixel(index as u32, 0, image::Rgba(*pixel));
        }
        let mut cursor = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    #[test]
    fn decodes_png_pixels() {
        let image = decode_bytes(&png_bytes(&[[255, 0, 0, 255], [0, 255, 0, 255]])).unwrap();
        assert_eq!(image.resolution(), [2, 1]);
        assert_eq!(
            image.pixels(),
            &[
                egui::Color32::from_rgba_unmultiplied(255, 0, 0, 255),
                egui::Color32::from_rgba_unmultiplied(0, 255, 0, 255)
            ]
        );
    }

    #[test]
    fn rejects_corrupt_bytes() {
        assert!(decode_bytes(b"not an image").is_err());
        assert!(decode_bytes(&png_bytes(&[[255, 0, 0, 255]])[..20]).is_err());
    }

    #[test]
    fn rejects_oversized_header() {
        let bytes = png_bytes(&[[255, 0, 0, 255]; 8193]);
        assert!(decode_bytes(&bytes).is_err());
    }
}
