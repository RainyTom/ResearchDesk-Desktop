//! The reader and the PDF publisher consume the same line boxes, in points from the top left.
mod layout;
pub use layout::{caption_label, caption_regions, compose, evidence_lines};

use rd_core::{tr, BlockId, DeskError, Rect10000, Result};
use std::{ops::Range, path::PathBuf, sync::OnceLock};
use ttf_parser::{Face, Permissions};

pub const WIDTH: f32 = 595.;
pub const HEIGHT: f32 = 842.;

#[derive(Clone, Debug)]
pub struct Sheet {
    pub source_page: u32,
    pub columns: u8,
    pub lines: Vec<TextLine>,
    pub images: Vec<Figure>,
}

#[derive(Clone, Debug)]
pub struct TextLine {
    pub block: BlockId,
    /// UTF-8 byte interval in the complete displayed paragraph, across columns and continuations.
    pub range: Range<usize>,
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub width: f32,
    pub translated: bool,
}

#[derive(Clone, Debug)]
pub struct Figure {
    pub source: Rect10000,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Parse the actual embeddable system font once. No font or paper is sent to a service.
pub struct Typeface {
    face: Face<'static>,
    bytes: &'static [u8],
    em: f32,
}

static FONT: OnceLock<Option<Typeface>> = OnceLock::new();

impl Typeface {
    /// Call on a worker before opening the translated view, never during paint.
    pub fn load() -> Result<&'static Self> {
        FONT.get_or_init(Self::system).as_ref().ok_or_else(|| {
            DeskError::Missing(
                tr!(
                    "Install the Windows Simplified Chinese fonts to typeset Chinese.",
                    "请安装 Windows 简体中文字体后再排版。"
                )
                .into(),
            )
        })
    }

    pub fn loaded() -> Option<&'static Self> {
        FONT.get().and_then(Option::as_ref)
    }

    fn system() -> Option<Self> {
        static DATA: OnceLock<Vec<u8>> = OnceLock::new();
        let fonts = PathBuf::from(std::env::var_os("SystemRoot")?).join("Fonts");
        for name in [
            "Deng.ttf",
            "NotoSansSC-VF.ttf",
            "simhei.ttf",
            "simfang.ttf",
            "msyh.ttc",
            "simsun.ttc",
        ] {
            let Ok(data) = std::fs::read(fonts.join(name)) else {
                continue;
            };
            let Ok(face) = Face::parse(&data, 0) else {
                continue;
            };
            if !matches!(
                face.permissions(),
                Some(
                    Permissions::Installable | Permissions::Editable | Permissions::PreviewAndPrint
                )
            ) || !face.is_outline_embedding_allowed()
                || !face.is_subsetting_allowed()
                || face.tables().glyf.is_none()
                || face.glyph_index('译').is_none()
            {
                continue;
            }
            let bytes = DATA.get_or_init(|| data);
            let face = Face::parse(bytes, 0).ok()?;
            let em = f32::from(face.units_per_em());
            return Some(Self { face, bytes, em });
        }
        None
    }

    pub fn bytes(&self) -> &'static [u8] {
        self.bytes
    }
    pub fn face(&self) -> &Face<'static> {
        &self.face
    }
    pub fn index(&self) -> u32 {
        0
    }

    /// Logical advance, before line breaking. Unrepresented code points occupy one em.
    pub fn advance(&self, c: char, size: f32) -> f32 {
        self.face
            .glyph_index(c)
            .and_then(|glyph| self.face.glyph_hor_advance(glyph))
            .map_or(size, |units| size * f32::from(units) / self.em)
    }
}
