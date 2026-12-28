//! Selectable, independently paginated translations. The original PDF is never copied into the file.

mod fonts;
#[cfg(test)]
mod tests;

use crate::{
    reflow::{Sheet, Typeface, HEIGHT, WIDTH},
    PageFrame,
};
use flate2::{write::ZlibEncoder, Compression};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use rd_core::{tr, DeskError, Rect10000, Result};
use std::io::Write;

/// Write the reader's sheets in order to a caller-owned output. Coordinates are in points.
/// `render` supplies a full RGBA page (one-based), only for sheets containing protected regions.
/// `target` is the language used to compose these sheets, including partial translations.
/// Run off the UI thread. Font, rendering and output failures are returned to the caller.
pub fn write_pdf(
    output: &mut impl Write,
    sheets: &[Sheet],
    font: &Typeface,
    target: crate::TargetLanguage,
    mut render: impl FnMut(u32) -> Result<PageFrame>,
) -> Result<()> {
    if sheets.is_empty() {
        return Err(DeskError::Invalid(
            tr!("There are no pages to export.", "没有可导出的页面。").into(),
        ));
    }
    let mut doc = Document::with_version("1.7");
    let fonts = fonts::Fonts::embed(&mut doc, sheets, font, target)?;
    let pages = doc.new_object_id();
    let mut kids = Vec::with_capacity(sheets.len());
    let mut raster: Option<PageFrame> = None;
    for sheet in sheets {
        let mut resources = Dictionary::new();
        let mut content = Vec::new();
        if raster.as_ref().is_some_and(|r| r.page != sheet.source_page) {
            raster = None;
        }
        if !sheet.images.is_empty() {
            if raster.is_none() {
                let frame = render(sheet.source_page)?;
                check_frame(&frame, sheet.source_page)?;
                raster = Some(frame);
            }
            let frame = raster.as_ref().expect("checked source page");
            let mut images = Dictionary::new();
            for (i, figure) in sheet.images.iter().enumerate() {
                let id = crop(&mut doc, frame, figure.source)?;
                images.set(format!("I{i}"), id);
                writeln!(
                    content,
                    "q {:.4} 0 0 {:.4} {:.4} {:.4} cm /I{i} Do Q",
                    figure.width,
                    figure.height,
                    figure.x,
                    HEIGHT - figure.y - figure.height
                )?;
            }
            resources.set("XObject", images);
        }
        fonts.draw(&mut content, &mut resources, &sheet.lines)?;
        let contents = compressed(&mut doc, Dictionary::new(), &content)?;
        let id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Resources" => resources, "Contents" => contents,
        });
        kids.push(Object::Reference(id));
    }
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Count" => sheets.len() as i64, "Kids" => kids,
            "MediaBox" => vec![0.into(), 0.into(), WIDTH.into(), HEIGHT.into()],
        }),
    );
    let catalog = doc.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => pages, "Lang" => Object::string_literal(target.tag()),
    });
    doc.trailer.set("Root", catalog);
    doc.save_to(output)?;
    Ok(())
}

fn compressed(doc: &mut Document, dict: Dictionary, data: &[u8]) -> Result<ObjectId> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data)?;
    add_stream(doc, dict, encoder)
}

fn add_stream(
    doc: &mut Document,
    mut dict: Dictionary,
    encoder: ZlibEncoder<Vec<u8>>,
) -> Result<ObjectId> {
    dict.set("Filter", "FlateDecode");
    Ok(doc.add_object(Stream::new(dict, encoder.finish()?)))
}

fn bad_raster() -> DeskError {
    DeskError::Invalid(
        tr!(
            "A figure needs a complete source page. Reopen the original and export again.",
            "图件需要完整的原始页面，请重新打开原文后导出。"
        )
        .into(),
    )
}

fn check_frame(frame: &PageFrame, page: u32) -> Result<()> {
    let bytes = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    if frame.page != page
        || frame.left != 0
        || frame.top != 0
        || frame.width != frame.full_width
        || frame.height != frame.full_height
        || frame.rgba.is_empty()
        || bytes != Some(frame.rgba.len())
    {
        return Err(bad_raster());
    }
    Ok(())
}

fn crop(doc: &mut Document, frame: &PageFrame, source: Rect10000) -> Result<ObjectId> {
    let Rect10000([x0, y0, x1, y1]) = Rect10000::try_from(source.0).map_err(|_| bad_raster())?;
    // Round outwards so even a thin rule intersecting a single pixel survives the crop.
    let start = |n: u16, size: u32| (u64::from(n) * u64::from(size) / 10000) as usize;
    let end = |n: u16, size: u32| (u64::from(n) * u64::from(size)).div_ceil(10000) as usize;
    let (left, right) = (start(x0, frame.width), end(x1, frame.width));
    let (top, bottom) = (start(y0, frame.height), end(y1, frame.height));
    let width = right - left;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut row = Vec::with_capacity(width * 3);
    for y in top..bottom {
        row.clear();
        let offset = (y * frame.width as usize + left) * 4;
        for pixel in frame.rgba[offset..offset + 4 * width].chunks_exact(4) {
            // PageFrame is straight RGBA. Composite onto paper white before discarding alpha.
            let alpha = pixel[3];
            if alpha == 255 {
                row.extend_from_slice(&pixel[..3]);
            } else {
                for &v in &pixel[..3] {
                    let ink = u16::from(255 - v) * u16::from(alpha);
                    row.push(255 - ((ink + 127) / 255) as u8);
                }
            }
        }
        encoder.write_all(&row)?;
    }
    add_stream(
        doc,
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceRGB",
            "Width" => width as i64, "Height" => (bottom - top) as i64, "BitsPerComponent" => 8,
        },
        encoder,
    )
}
