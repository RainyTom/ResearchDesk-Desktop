use super::write_pdf;
use crate::{
    reflow::{Figure, Sheet, TextLine, Typeface},
    PageFrame, PageLayout, TargetLanguage,
};
use lopdf::{Dictionary, Document, Object};
use rd_core::{Rect10000, Revision};
use std::sync::Arc;

fn sheet(page: u32, text: &str, crop: Option<[u16; 4]>) -> Sheet {
    let font = Typeface::load().unwrap();
    Sheet {
        source_page: page,
        columns: 2,
        lines: vec![TextLine {
            block: Revision::of(text.as_bytes()),
            range: 0..text.len(),
            text: text.into(),
            x: 32.,
            y: 36.,
            size: 11.,
            width: text.chars().map(|c| font.advance(c, 11.)).sum(),
            translated: true,
        }],
        images: crop
            .map(|r| Figure {
                source: Rect10000::try_from(r).unwrap(),
                x: 32.,
                y: 70.,
                width: 80.,
                height: 160.,
            })
            .into_iter()
            .collect(),
    }
}

fn frame(page: u32) -> PageFrame {
    let sha = Revision::of(b"source");
    PageFrame {
        sha,
        page,
        width: 2,
        height: 2,
        full_width: 2,
        full_height: 2,
        left: 0,
        top: 0,
        rgba: Arc::from([198, 32, 8, 255, 7, 24, 66, 255, 24, 8, 44, 255, 3, 77, 4, 0]),
        layout: Arc::new(PageLayout::new(sha, page, &[], vec![])),
    }
}

fn indirect<'a>(doc: &'a Document, dict: &Dictionary, key: &[u8]) -> &'a Object {
    doc.get_object(dict.get(key).unwrap().as_reference().unwrap())
        .unwrap()
}

fn stream(doc: &Document, dict: &Dictionary, key: &[u8]) -> Vec<u8> {
    indirect(doc, dict, key)
        .as_stream()
        .unwrap()
        .decompressed_content()
        .unwrap()
}

#[test]
fn translated_document_uses_the_target_language_and_preserves_mixed_scripts() {
    let text = "검색 · 検索 · поиск · búsqueda";
    let mut bytes = Vec::new();
    write_pdf(
        &mut bytes,
        &[sheet(1, text, None)],
        Typeface::load().unwrap(),
        TargetLanguage::Korean,
        |_| panic!("Text-only sheets must not request a raster"),
    )
    .unwrap();
    let doc = Document::load_mem(&bytes).unwrap();
    let lang = doc
        .catalog()
        .unwrap()
        .get(b"Lang")
        .unwrap()
        .as_str()
        .unwrap();
    assert_eq!(lang, TargetLanguage::Korean.tag().as_bytes());
    assert_eq!(
        doc.extract_text(&[1]).unwrap().replace(['\r', '\n'], ""),
        text
    );
}

#[test]
fn copy_preserves_distinct_scalars_and_math_across_embedded_fonts_and_continuations() {
    // Even private-use scalars without a local outline must round-trip independently.
    let text = "中文 A(\\) ∑𝑥ᵢ²≤∞ 𠀀𠮷\u{10fffd}\u{10fffc}𠀀";
    // Cross a 100-entry bfchar boundary in the same font.
    let alphabet: String = ('一'..='乿').collect();
    let mut last = sheet(5, &alphabet, None);
    last.columns = 1;
    last.lines[0].size = 4.;
    last.lines[0].width = 512.;
    let sheets = [
        sheet(4, text, Some([5000, 0, 10000, 10000])),
        sheet(4, "续页", Some([1250, 5000, 4300, 6800])),
        last,
    ];
    let mut rendered = Vec::new();
    let mut bytes = Vec::new();
    write_pdf(
        &mut bytes,
        &sheets,
        Typeface::load().unwrap(),
        TargetLanguage::SimplifiedChinese,
        |page| {
            rendered.push(page);
            Ok(frame(page))
        },
    )
    .unwrap();
    assert_eq!(rendered, [4]);
    let doc = Document::load_mem(&bytes).unwrap();
    let pages = doc.get_pages();
    assert_eq!(pages.len(), 3);
    for (number, expected) in [(1, text), (2, "续页"), (3, alphabet.as_str())] {
        let copied = doc.extract_text(&[number]).unwrap();
        assert_eq!(copied.replace(['\r', '\n'], ""), expected);
    }

    let mut embedded = std::collections::HashSet::new();
    for font in doc.objects.values().filter_map(|obj| obj.as_dict().ok()) {
        if font.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Type0") {
            continue;
        }
        assert_eq!(
            font.get(b"Encoding").unwrap().as_name().unwrap(),
            b"Identity-H"
        );
        let id = font.get(b"DescendantFonts").unwrap().as_array().unwrap()[0]
            .as_reference()
            .unwrap();
        let cid = doc.get_object(id).unwrap().as_dict().unwrap();
        assert_eq!(
            cid.get(b"Subtype").unwrap().as_name().unwrap(),
            b"CIDFontType2"
        );
        let descriptor = indirect(&doc, cid, b"FontDescriptor").as_dict().unwrap();
        let file = stream(&doc, descriptor, b"FontFile2");
        let face = ttf_parser::Face::parse(&file, 0).unwrap();
        assert!(face.tables().glyf.is_some());
        assert!(
            embedded.insert(Revision::of(&file)),
            "duplicated font program"
        );
        let map = stream(&doc, cid, b"CIDToGIDMap");
        assert!(map.len() >= 4 && map.len().is_multiple_of(2));
        for pair in map[2..].chunks_exact(2) {
            let gid = u16::from_be_bytes([pair[0], pair[1]]);
            assert!((1..face.number_of_glyphs()).contains(&gid));
        }
    }
    assert!(!embedded.is_empty());

    for (number, rgb) in [(1, vec![7, 24, 66, 255, 255, 255]), (2, vec![24, 8, 44])] {
        let id = pages[&number];
        let page = doc.get_object(id).unwrap().as_dict().unwrap();
        let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
        let images = resources.get(b"XObject").unwrap().as_dict().unwrap();
        let content = lopdf::content::Content::decode(&doc.get_page_content(id).unwrap()).unwrap();
        let draw = content
            .operations
            .iter()
            .find(|op| op.operator == "Do")
            .unwrap();
        let key = draw.operands[0].as_name().unwrap();
        let image = indirect(&doc, images, key).as_stream().unwrap();
        assert_eq!(
            image.dict.get(b"ColorSpace").unwrap().as_name().unwrap(),
            b"DeviceRGB"
        );
        assert_eq!(image.decompressed_content().unwrap(), rgb);
    }
}

#[test]
fn incomplete_source_raster_cannot_silently_change_a_figure() {
    let sheets = [sheet(3, "", Some([5000, 0, 10000, 10000]))];
    let mut bytes = Vec::new();
    let result = write_pdf(
        &mut bytes,
        &sheets,
        Typeface::load().unwrap(),
        TargetLanguage::SimplifiedChinese,
        |page| {
            Ok(PageFrame {
                full_width: 4,
                ..frame(page)
            })
        },
    );
    assert!(result.is_err());
    assert!(bytes.is_empty());
}
