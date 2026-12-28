use crate::manuscript::extension;
use image::{ImageFormat, ImageReader, RgbaImage};
use percent_encoding::percent_decode_str;
use rd_core::{DeskError, FileRef, RelPath, Result, Revision};
use rd_platform::{open_local_file, Roots};
use resvg::{tiny_skia, usvg};
use std::{
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub(crate) fn resolve_relative(parent: &Path, raw: &str) -> Result<RelPath> {
    let path = percent_decode_str(raw.trim()).decode_utf8().map_err(|_| {
        DeskError::Invalid(
            rd_core::tr!(
                "Invalid path encoding for an image or dependency.",
                "图片或依赖路径编码无效"
            )
            .into(),
        )
    })?;
    let mut result = PathBuf::from(parent);
    for part in path.split(['/', '\\']) {
        match part {
            "." => continue,
            ".." if result.pop() => continue,
            ".." | "" => {
                return Err(DeskError::Denied(
                    rd_core::tr!(
                        "Only relative paths inside the authorized folder are allowed.",
                        "仅支持授权目录内的相对路径"
                    )
                    .into(),
                ))
            }
            _ => result.push(RelPath::new(part)?.as_path()),
        }
    }
    RelPath::new(result)
}

pub(crate) fn figure_ref(file: &FileRef, raw: &str) -> Result<FileRef> {
    let parent = if extension(file) == "md" && raw.starts_with("附件/") {
        Path::new("")
    } else {
        file.path.as_path().parent().unwrap_or(Path::new(""))
    };
    let path = resolve_relative(parent, raw)?;
    if extension(file) == "md"
        && !["论文写作", "附件"]
            .iter()
            .any(|dir| path.as_path().starts_with(dir))
    {
        return Err(DeskError::Denied(
            rd_core::tr!(
                "Markdown images must come from the 论文写作 or 附件 folder.",
                "Markdown 图片只能来自论文写作或附件目录"
            )
            .into(),
        ));
    }
    let object = FileRef {
        root: file.root,
        path,
    };
    if !matches!(extension(&object).as_str(), "svg" | "png" | "jpg" | "jpeg") {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Only local PNG, JPEG and SVG images are supported.",
                "仅支持本地 PNG、JPEG 或 SVG 图件"
            )
            .into(),
        ));
    }
    Ok(object)
}

fn check_size(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 || w > 16_384 || h > 16_384 || u64::from(w) * u64::from(h) > 32_000_000 {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Invalid or oversized image. Reduce its dimensions and try again.",
                "图件尺寸无效或过大，请缩小后重试"
            )
            .into(),
        ));
    }
    Ok(())
}

fn svg(bytes: &[u8]) -> Result<RgbaImage> {
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);
    let options = usvg::Options::default();
    let resolvers = usvg::Resolvers {
        font: &*FONTS,
        image_href: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _, _| None),
            resolve_string: Box::new(|_, _, _| None),
        },
    };
    let input = std::str::from_utf8(bytes).map_err(|_| {
        DeskError::Invalid(rd_core::tr!("The SVG is not UTF-8 text.", "SVG 不是 UTF-8 文本").into())
    })?;
    let tree = usvg::Tree::from_str(input, &options, &resolvers).map_err(|_| {
        DeskError::Invalid(
            rd_core::tr!("Could not parse the SVG image.", "无法解析 SVG 图件").into(),
        )
    })?;
    let size = tree.size().to_int_size();
    let (w, h) = (size.width(), size.height());
    check_size(w, h)?;
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or_else(|| {
        DeskError::Unavailable(
            rd_core::tr!("Could not allocate an image canvas.", "无法分配图件画布").into(),
        )
    })?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    RgbaImage::from_raw(w, h, pixmap.take_demultiplied()).ok_or_else(|| {
        DeskError::Invalid(rd_core::tr!("Invalid SVG rendering result.", "SVG 渲染结果无效").into())
    })
}

pub(crate) fn load(roots: &Roots, object: &FileRef) -> Result<(Revision, RgbaImage)> {
    const LIMIT: u64 = 48 * 1024 * 1024;
    let file = open_local_file(&roots.resolve(object)?)?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "An image exceeds 48 MiB. Reduce its size and try again.",
                "单个图件超过 48 MiB，请缩小后重试"
            )
            .into(),
        ));
    }
    let image = if extension(object) == "svg" {
        svg(&bytes)?
    } else {
        let format = match image::guess_format(&bytes) {
            Ok(kind @ (ImageFormat::Png | ImageFormat::Jpeg)) => kind,
            _ => {
                return Err(DeskError::Invalid(
                    rd_core::tr!(
                        "The image format does not match the file extension.",
                        "图件格式与扩展名不匹配"
                    )
                    .into(),
                ))
            }
        };
        let (w, h) = ImageReader::with_format(Cursor::new(&bytes), format)
            .into_dimensions()
            .map_err(|_| {
                DeskError::Invalid(
                    rd_core::tr!("Could not read the image dimensions.", "无法读取图片尺寸").into(),
                )
            })?;
        check_size(w, h)?;
        image::load_from_memory_with_format(&bytes, format)
            .map_err(|_| {
                DeskError::Invalid(
                    rd_core::tr!("The image data is corrupt.", "图件数据损坏").into(),
                )
            })?
            .into_rgba8()
    };
    Ok((Revision::of(&bytes), image))
}

pub(crate) fn png(image: RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).map_err(|_| {
        DeskError::Unavailable(
            rd_core::tr!("Could not export the PNG image.", "无法输出 PNG 图件").into(),
        )
    })?;
    Ok(out.into_inner())
}

pub(crate) fn split_size(text: &str) -> (&str, Option<u32>) {
    if let Some((label, size)) = text.rsplit_once('|') {
        let width = size
            .trim()
            .split('x')
            .next()
            .unwrap_or_default()
            .parse::<u32>();
        if let Ok(w @ 1..=16384) = width {
            return (label, Some(w));
        }
    }
    (text, None)
}
