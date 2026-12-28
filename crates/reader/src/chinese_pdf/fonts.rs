//! A character code identifies a Unicode scalar, not a glyph. Several scalars can share an
//! outline (or have none on this system) without overwriting each other's copy/search text.

mod program;

use crate::TargetLanguage;
use crate::reflow::{HEIGHT, Sheet, TextLine, Typeface};
use lopdf::{Dictionary, Document, ObjectId};
use rd_core::{DeskError, Result, tr};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Component, PathBuf, Prefix},
};
use ttf_parser::{Face, GlyphId, Permissions};

struct Glyph {
    ch: char,
    id: GlyphId,
    show_code: bool,
}

struct Code {
    bank: usize,
    cid: u16,
    horizontal_scale: f32,
    advance: f32,
    show_code: bool,
}

pub(super) struct Fonts {
    codes: HashMap<char, Code>,
    banks: Vec<(String, ObjectId)>,
    ascent: f32,
}

fn unavailable() -> DeskError {
    DeskError::Unavailable(tr!(
        "The selected font cannot be embedded. Install an embeddable TrueType font and retry.",
        "所选字体无法嵌入，请安装允许嵌入的 TrueType 字体后重试。"
    ).into())
}

fn embeddable(face: &Face<'_>, data: &[u8]) -> bool {
    // A TTC is not itself a FontFile2. Only a permitted subset can extract a member.
    face.tables().glyf.is_some()
        && matches!(face.permissions(), Some(Permissions::Installable | Permissions::Editable | Permissions::PreviewAndPrint))
        && face.is_outline_embedding_allowed()
        && (face.is_subsetting_allowed() || !data.starts_with(b"ttcf"))
        && !face.has_non_default_variation_coordinates()
}

fn system_fonts() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("SystemRoot")?);
    let Component::Prefix(prefix) = root.components().next()? else { return None };
    (root.is_absolute() && matches!(prefix.kind(), Prefix::Disk(_))).then(|| root.join("Fonts"))
}

fn blank(ch: char) -> bool {
    ch.is_whitespace() || ch.is_control() || matches!(ch,
        '\u{ad}' | '\u{34f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{e0100}'..='\u{e01ef}'
    )
}

fn lookup(face: &Face<'_>, ch: char) -> Option<Glyph> {
    let id = face.glyph_index(ch)?;
    if id.0 == 0 || (!blank(ch) && face.glyph_bounding_box(id).is_none()) {
        return None;
    }
    Some(Glyph { ch, id, show_code: false })
}

// Prefer the target's regional outlines for shared Han characters. Do not read large
// optional language packs for a document missing only math or symbol glyphs.
fn fallback_files(
    target: TargetLanguage,
    missing: &[char],
) -> impl Iterator<Item = &'static str> + use<> {
    use TargetLanguage::{Japanese, Korean, TraditionalChinese};
    let japanese: &[&str] = &["YuGothM.ttc", "YuGothR.ttc", "meiryo.ttc", "msgothic.ttc"];
    let korean: &[&str] = &["malgun.ttf", "gulim.ttc"];
    let traditional: &[&str] = &["msjh.ttc", "mingliu.ttc"];
    let mut groups = [(Japanese, japanese), (Korean, korean), (TraditionalChinese, traditional)];
    if let Some(first) = groups.iter().position(|(language, _)| *language == target) {
        groups.swap(0, first);
    }
    let han = missing.iter().any(|&c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'));
    let kana = missing.iter().any(|&c| {
        matches!(c, '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff65}'..='\u{ff9f}')
    });
    let hangul = missing.iter().any(|&c| {
        matches!(c, '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{ac00}'..='\u{d7ff}')
    });
    groups.into_iter()
        .filter(move |(language, _)| han || (*language == Japanese && kana) || (*language == Korean && hangul))
        .flat_map(|(_, files)| files.iter().copied())
        .chain(["cambria.ttc", "seguisym.ttf", "simsunb.ttf", "simsunextg.ttf", "seguiemj.ttf"])
}

impl Fonts {
    pub(super) fn embed(
        doc: &mut Document,
        sheets: &[Sheet],
        font: &Typeface,
        target: TargetLanguage,
    ) -> Result<Self> {
        let face = font.face();
        let mut result = Self {
            codes: HashMap::new(),
            banks: Vec::new(),
            ascent: f32::from(face.ascender()) / f32::from(face.units_per_em()),
        };
        let mut primary = Vec::new();
        let mut missing = Vec::new();
        let mut seen = HashSet::new();
        for ch in sheets.iter().flat_map(|s| &s.lines).flat_map(|l| l.text.chars()) {
            if seen.insert(ch) {
                match lookup(face, ch) {
                    Some(glyph) => primary.push(glyph),
                    None => missing.push(ch),
                }
            }
        }
        if seen.is_empty() {
            return Ok(result);
        }
        if !embeddable(face, font.bytes()) {
            return Err(unavailable());
        }
        result.codes.reserve(seen.len());
        drop(seen);
        if missing.iter().any(|&c| !blank(c)) && let Some(dir) = system_fonts() {
            // Only fixed local candidates, and only when the layout face lacks an outline.
            // Cambria Math lives in a collection; SimSun-ExtB covers supplementary ideographs.
            'files: for name in fallback_files(target, &missing) {
                let Ok(data) = std::fs::read(dir.join(name)) else { continue };
                for index in 0..ttf_parser::fonts_in_collection(&data).unwrap_or(1) {
                    let Ok(fallback) = Face::parse(&data, index) else { continue };
                    if !embeddable(&fallback, &data) {
                        continue;
                    }
                    let mut glyphs = Vec::new();
                    missing.retain(|&ch| {
                        if !blank(ch) && let Some(glyph) = lookup(&fallback, ch) {
                            glyphs.push(glyph);
                            return false;
                        }
                        true
                    });
                    if !glyphs.is_empty() {
                        result.add_face(doc, font, &fallback, &data, index, &glyphs)?;
                    }
                    if missing.iter().all(|&c| blank(c)) {
                        break 'files;
                    }
                }
            }
        }
        if !missing.is_empty() {
            let space = face.glyph_index(' ').filter(|id| id.0 != 0).ok_or_else(unavailable)?;
            primary.extend(missing.into_iter().map(|ch| Glyph { ch, id: space, show_code: !blank(ch) }));
        }
        if !primary.is_empty() {
            result.add_face(doc, font, face, font.bytes(), font.index(), &primary)?;
        }
        Ok(result)
    }

    pub(super) fn draw(&self, out: &mut Vec<u8>, resources: &mut Dictionary, lines: &[TextLine]) -> Result<()> {
        let mut used = Dictionary::new();
        let mut marks = Vec::new();
        for line in lines.iter().filter(|l| !l.text.is_empty()) {
            let mut x = line.x;
            let baseline = HEIGHT - line.y - self.ascent * line.size;
            writeln!(out, "BT 1 0 0 1 {x:.4} {baseline:.4} Tm")?;
            let mut current = None;
            for ch in line.text.chars() {
                let code = &self.codes[&ch];
                let run = (code.bank, code.horizontal_scale);
                if current != Some(run) {
                    if current.is_some() {
                        out.extend_from_slice(b"> Tj\n");
                    }
                    let (name, id) = &self.banks[code.bank];
                    if !used.has(name.as_bytes()) {
                        used.set(name.as_bytes(), *id);
                    }
                    write!(out, "/{name} {:.4} Tf {:.4} Tz <", line.size, code.horizontal_scale)?;
                    current = Some(run);
                }
                write!(out, "{:04X}", code.cid)?;
                let width = code.advance * line.size;
                if code.show_code {
                    marks.push((ch, x, width));
                }
                x += width;
            }
            out.extend_from_slice(b"> Tj ET\n");
            for (ch, left, width) in marks.drain(..) {
                draw_codepoint(out, ch, left, HEIGHT - line.y - line.size, width, line.size)?;
            }
        }
        if !used.is_empty() {
            resources.set("Font", used);
        }
        Ok(())
    }
}

/// No installed outline: show the exact four/six hex digits as paths, not a misleading glyph or
/// another text run. The original scalar still occupies its own selectable CID and ToUnicode entry.
fn draw_codepoint(out: &mut Vec<u8>, ch: char, x: f32, y: f32, width: f32, size: f32) -> Result<()> {
    // Three by five cells per hex digit, two rows, most significant digit first.
    const HEX: [u16; 16] = [
        0b111_101_101_101_111, 0b010_110_010_010_111, 0b111_001_111_100_111, 0b111_001_111_001_111,
        0b101_101_111_001_001, 0b111_100_111_001_111, 0b111_100_111_101_111, 0b111_001_001_001_001,
        0b111_101_111_101_111, 0b111_101_111_001_111, 0b010_101_111_101_101, 0b110_101_110_101_110,
        0b111_100_100_100_111, 0b110_101_101_101_110, 0b111_100_110_100_111, 0b111_100_110_100_100,
    ];
    let cols = if ch.len_utf16() == 1 { 2 } else { 3 };
    let dx = width / (cols * 4 + 1) as f32;
    let dy = size / 13.;
    writeln!(out, "q {dx:.4} 0 0 {dy:.4} {x:.4} {y:.4} cm")?;
    for i in 0..cols * 2 {
        let digit = (ch as usize >> (4 * i)) & 15;
        let x0 = 1 + (cols - 1 - i % cols) * 4;
        let y0 = 1 + (i / cols) * 6;
        for bit in 0..15 {
            if HEX[digit] & (1 << bit) != 0 {
                write!(out, "{} {} 1 1 re ", x0 + 2 - bit % 3, y0 + bit / 3)?;
            }
        }
    }
    out.extend_from_slice(b"f Q\n");
    Ok(())
}
