//! Font programs and the two independent mappings required by a Type 0 font: CID to glyph
//! for painting and character code to UTF-16BE for text extraction.

use super::{unavailable, Code, Fonts, Glyph};
use crate::{chinese_pdf::compressed, reflow::Typeface};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId};
use rd_core::{Result, Revision};
use std::io::Write;
use subsetter::GlyphRemapper;
use ttf_parser::{name_id, Face};

impl Fonts {
    pub(super) fn add_face(
        &mut self,
        doc: &mut Document,
        font: &Typeface,
        face: &Face<'_>,
        data: &[u8],
        index: u32,
        glyphs: &[Glyph],
    ) -> Result<()> {
        let mut remap = GlyphRemapper::new();
        let subset = if face.is_subsetting_allowed() {
            remap.remap(0);
            for glyph in glyphs {
                remap.remap(glyph.id.0);
            }
            subsetter::subset(data, index, &remap).ok()
        } else {
            None
        };
        // Some licenses require the entire program. Never label a collection as a single sfnt.
        let bytes = match subset.as_deref() {
            Some(bytes) => bytes,
            None if index == 0 && !data.starts_with(b"ttcf") => data,
            None => return Err(unavailable()),
        };
        let mut name = face
            .names()
            .into_iter()
            .filter(|n| n.name_id == name_id::POST_SCRIPT_NAME)
            .find_map(|n| n.to_string())
            .ok_or_else(unavailable)?;
        if subset.is_some() {
            let prefix: String = Revision::of(bytes).0[..6]
                .iter()
                .map(|v| char::from(b'A' + v % 26))
                .collect();
            name = format!("{prefix}+{name}");
        }
        let name = Object::Name(name.into_bytes());
        let descriptor = descriptor(doc, face, &name, bytes)?;
        let scale = 1000. / f32::from(face.units_per_em());
        // Identity-H codes are two bytes, with CID 0 reserved for .notdef. Large repertoires
        // can use several code spaces, all sharing one embedded program and descriptor.
        for chars in glyphs.chunks(u16::MAX as usize) {
            let bank = self.banks.len();
            let mut gids = Vec::with_capacity(2 + 2 * chars.len());
            gids.extend_from_slice(&[0, 0]);
            let mut widths = Vec::new();
            let mut cid = 0u16;
            for chunk in chars.chunks(4096) {
                widths.push(Object::Integer(i64::from(cid) + 1));
                let mut advances = Vec::with_capacity(chunk.len());
                for glyph in chunk {
                    cid += 1;
                    let gid = if subset.is_some() {
                        remap.remap(glyph.id.0)
                    } else {
                        glyph.id.0
                    };
                    gids.extend_from_slice(&gid.to_be_bytes());
                    let target = font.advance(glyph.ch, 1000.);
                    let natural =
                        f32::from(face.glyph_hor_advance(glyph.id).ok_or_else(unavailable)?)
                            * scale;
                    // A fallback font may have a different em or advance. Keep its native /W and
                    // fit its glyph to the same distance the shared line breaker allocated.
                    let (width, horizontal_scale) = if (natural - target).abs() < 0.001 {
                        (natural, 100.)
                    } else if natural > 0. && target > 0. {
                        (natural, 100. * target / natural)
                    } else {
                        (target, 100.)
                    };
                    advances.push(Object::Real(width));
                    self.codes.insert(
                        glyph.ch,
                        Code {
                            bank,
                            cid,
                            horizontal_scale,
                            advance: target * 0.001,
                            show_code: glyph.show_code,
                        },
                    );
                }
                widths.push(Object::Array(advances));
            }
            let gid_map = compressed(doc, Dictionary::new(), &gids)?;
            let descendant = doc.add_object(dictionary! {
                "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => name.clone(),
                "CIDSystemInfo" => dictionary! {
                    "Registry" => Object::string_literal("Adobe"),
                    "Ordering" => Object::string_literal("Identity"), "Supplement" => 0,
                },
                "FontDescriptor" => descriptor, "CIDToGIDMap" => gid_map, "W" => widths,
            });
            let unicode = compressed(doc, Dictionary::new(), &cmap(bank, chars)?)?;
            let id = doc.add_object(dictionary! {
                "Type" => "Font", "Subtype" => "Type0", "BaseFont" => name.clone(),
                "Encoding" => "Identity-H", "DescendantFonts" => vec![Object::Reference(descendant)],
                "ToUnicode" => unicode,
            });
            self.banks.push((format!("F{bank}"), id));
        }
        Ok(())
    }
}

fn descriptor(
    doc: &mut Document,
    face: &Face<'_>,
    name: &Object,
    bytes: &[u8],
) -> Result<ObjectId> {
    let file = compressed(doc, dictionary! { "Length1" => bytes.len() as i64 }, bytes)?;
    let units = 1000. / f32::from(face.units_per_em());
    let metric = |n: i16| Object::Integer((f32::from(n) * units).round() as i64);
    let b = face.global_bounding_box();
    let flags = 4 | i32::from(face.is_monospaced()) | (i32::from(face.is_italic()) << 6);
    Ok(doc.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => name.clone(), "Flags" => flags,
        "FontBBox" => vec![metric(b.x_min), metric(b.y_min), metric(b.x_max), metric(b.y_max)],
        "Ascent" => metric(face.ascender()), "Descent" => metric(face.descender()),
        "CapHeight" => metric(face.capital_height().unwrap_or(face.ascender())),
        "ItalicAngle" => face.italic_angle(), "StemV" => 80, "FontFile2" => file,
    }))
}

fn cmap(bank: usize, glyphs: &[Glyph]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(320 + 15 * glyphs.len());
    writeln!(
        out,
        "/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /RD{bank}-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange"
    )?;
    let mut cid = 0usize;
    for chunk in glyphs.chunks(100) {
        writeln!(out, "{} beginbfchar", chunk.len())?;
        for glyph in chunk {
            cid += 1;
            write!(out, "<{cid:04X}> <")?;
            for unit in glyph.ch.encode_utf16(&mut [0; 2]) {
                write!(out, "{unit:04X}")?;
            }
            out.extend_from_slice(b">\n");
        }
        out.extend_from_slice(b"endbfchar\n");
    }
    out.extend_from_slice(b"endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    Ok(out)
}
