use rd_core::{
    AnnotationId, BlockId, Evidence, EvidenceId, ProjectId, Rect10000, Revision, Source,
};
use serde::{Deserialize, Serialize};

use crate::{center, intersects, Block, BlockKind, PageLayout};

/// Selection precision reflects the clicked side, not the language of the stored excerpt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectMode {
    Text,
    Translated,
    Region,
}

/// Versioned original-language location, independent of transient segmentation and font metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub sha: Revision,
    pub page: u32,
    pub boxes: Vec<Rect10000>,
    pub excerpt: String,
    pub block: Option<BlockId>,
    pub needs_review: bool,
}

/// Non-persisted user verification of exactly one excerpt, including its complete source geometry.
#[derive(Default)]
pub struct SelectionReview {
    checked: Option<Anchor>,
}

impl SelectionReview {
    /// Bind a user checkbox to the currently displayed anchor, not its surrounding paragraph.
    pub fn confirm(&mut self, anchor: &Anchor, checked: bool) {
        self.checked = checked.then(|| anchor.clone());
    }

    /// Navigating away, dragging or changing the excerpt invalidates the previous confirmation.
    pub fn selection_changed(&mut self, anchor: Option<&Anchor>) {
        if self.checked.as_ref() != anchor {
            self.checked = None;
        }
    }

    /// True only for the exact selection whose bounds and original language the user checked.
    pub fn checked(&self, anchor: &Anchor) -> bool {
        self.checked.as_ref() == Some(anchor)
    }

    /// Issue an evidence value without ever applying a stale verification to a different excerpt.
    pub fn evidence(&self, anchor: &Anchor) -> Evidence {
        let mut evidence = anchor.evidence();
        evidence.verified = self.checked(anchor);
        evidence
    }
}

impl Anchor {
    /// An excerpt is available for review, not a claim that an arbitrary statement is verified.
    pub fn evidence(&self) -> Evidence {
        Evidence {
            id: EvidenceId::new(),
            source: Source::Pdf {
                sha: self.sha,
                page: self.page,
                boxes: self.boxes.clone(),
            },
            excerpt: self.excerpt.clone(),
            verified: false,
        }
    }
}

impl PageLayout {
    /// A click on either side selects exactly the original paragraph and its source glyphs.
    pub fn paragraph(&self, block: &Block) -> Anchor {
        let boxes = block
            .lines
            .iter()
            .flat_map(|l| {
                l.glyphs
                    .iter()
                    .map(|g| g.bounds)
                    .chain(l.glyphs.is_empty().then_some(l.bounds))
            })
            .collect();
        Anchor {
            sha: self.sha,
            page: self.page,
            boxes,
            excerpt: block.text.clone(),
            block: Some(block.id),
            needs_review: matches!(block.kind, BlockKind::Manual | BlockKind::Ocr),
        }
    }

    /// Restores an exact page/box link, never redirecting by title or by closest paragraph ID.
    pub fn at_boxes(&self, boxes: Vec<Rect10000>) -> Option<Anchor> {
        if boxes.is_empty() {
            return None;
        }
        let mut excerpt = String::new();
        let mut block = None;
        let mut needs_review = false;
        for b in &self.blocks {
            for line in &b.lines {
                if !boxes.iter().any(|&r| intersects(r, line.bounds)) {
                    continue;
                }
                let text = if line.glyphs.is_empty() {
                    line.text.clone()
                } else {
                    line.glyphs
                        .iter()
                        .filter(|g| {
                            boxes
                                .iter()
                                .any(|&r| crate::layout::contains(r, center(g.bounds)))
                        })
                        .map(|g| g.ch)
                        .collect()
                };
                if text.is_empty() {
                    continue;
                }
                crate::layout::join_line(&mut excerpt);
                excerpt.push_str(text.trim());
                block.get_or_insert(b.id);
                needs_review |= matches!(b.kind, BlockKind::Ocr | BlockKind::Manual);
            }
        }
        Some(Anchor {
            sha: self.sha,
            page: self.page,
            boxes,
            excerpt,
            block,
            needs_review,
        })
    }

    /// Builds a page-local anchor from pointer positions in normalized display coordinates.
    pub fn select(&self, from: [u16; 2], to: [u16; 2], mode: SelectMode) -> Option<Anchor> {
        if mode == SelectMode::Region {
            let rect = Rect10000([
                from[0].min(to[0]),
                from[1].min(to[1]),
                from[0].max(to[0]),
                from[1].max(to[1]),
            ]);
            return (rect.0[0] < rect.0[2] && rect.0[1] < rect.0[3])
                .then(|| self.at_boxes(vec![rect]))
                .flatten();
        }
        let start = self.hit(from)?;
        if from == to || mode == SelectMode::Translated || start.lines[0].glyphs.is_empty() {
            return Some(self.paragraph(start));
        }
        // Lexicographic order follows the segmented columns, not physical Y across the gutter.
        let nearest = |point: [u16; 2]| {
            let mut best = (u32::MAX, (0usize, 0usize, 0usize));
            for (i, block) in self.blocks.iter().enumerate() {
                for (j, line) in block.lines.iter().enumerate() {
                    for (k, g) in line.glyphs.iter().enumerate() {
                        let [x, y] = center(g.bounds);
                        let d = u32::from(point[0].abs_diff(x)).pow(2)
                            + u32::from(point[1].abs_diff(y)).pow(2);
                        if d < best.0 {
                            best = (d, (i, j, k));
                        }
                    }
                }
            }
            best.1
        };
        let (a, b) = (nearest(from), nearest(to));
        let (first, last) = (a.min(b), a.max(b));
        let mut boxes = Vec::new();
        let mut excerpt = String::new();
        for (i, block) in self
            .blocks
            .iter()
            .enumerate()
            .take(last.0 + 1)
            .skip(first.0)
        {
            for (j, line) in block.lines.iter().enumerate() {
                let mut touched = false;
                for (k, glyph) in line.glyphs.iter().enumerate() {
                    if (first..=last).contains(&(i, j, k)) {
                        if !touched {
                            crate::layout::join_line(&mut excerpt);
                        }
                        touched = true;
                        boxes.push(glyph.bounds);
                        excerpt.push(glyph.ch);
                    }
                }
            }
        }
        (!boxes.is_empty()).then_some(Anchor {
            sha: self.sha,
            page: self.page,
            boxes,
            excerpt,
            block: Some(start.id),
            needs_review: false,
        })
    }
}

/// Persistent visual annotation, anchored to source geometry rather than translated line wrapping.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MarkStyle {
    Highlight,
    Underline,
    Note,
}

/// One annotation has exactly one owner; sharing does not copy a project's other notes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Annotation {
    pub id: AnnotationId,
    pub owner: ProjectId,
    pub shared: bool,
    pub anchor: Anchor,
    pub style: MarkStyle,
    pub note: String,
}

impl Annotation {
    /// Creates a private annotation in the given project.
    pub fn new(owner: ProjectId, anchor: Anchor, style: MarkStyle, note: String) -> Self {
        Self {
            id: AnnotationId::new(),
            owner,
            shared: false,
            anchor,
            style,
            note,
        }
    }

    /// Requires exact PDF identity even if the annotation is explicitly shared.
    pub fn visible_to(&self, project: ProjectId, sha: Revision) -> bool {
        self.anchor.sha == sha && (self.owner == project || self.shared)
    }
}
