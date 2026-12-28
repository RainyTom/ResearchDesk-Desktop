use rd_core::{BlockId, DeskError, Rect10000, Result, Revision};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// One Unicode scalar with display-space geometry (top left, 0..10000) and size in points.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Glyph {
    pub ch: char,
    pub bounds: Rect10000,
    pub baseline: u16,
    pub size_pt: f32,
}

/// A text line, or a single OCR word with its original word box.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Line {
    pub bounds: Rect10000,
    pub glyphs: Vec<Glyph>,
    pub text: String,
}

/// Replacement policy. Ambiguous graphics and numerical tables stay on the source bitmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockKind {
    Body,
    Protected,
    Original,
    Manual,
    Ocr,
}

/// A paragraph with reading-order lines and a stable content/location fingerprint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Block {
    pub id: BlockId,
    pub text: String,
    pub lines: Vec<Line>,
    pub kind: BlockKind,
}

impl Block {
    fn build(lines: Vec<Line>, kind: BlockKind, sha: Revision, page: u32) -> Self {
        let mut text = String::new();
        let mut hash = Sha256::new();
        hash.update(sha.0);
        hash.update(page.to_be_bytes());
        hash.update((lines.len() as u64).to_be_bytes());
        for line in &lines {
            for c in line.bounds.0 {
                hash.update(c.to_be_bytes());
            }
            join_line(&mut text);
            text.push_str(line.text.trim());
        }
        if text.ends_with('\u{ad}') {
            text.pop();
            text.push('-');
        }
        hash.update(Revision::of(text.as_bytes()).0);
        Self {
            id: Revision(hash.finalize().into()),
            lines,
            text,
            kind,
        }
    }

    /// Whether a request can be staged for this block, including explicit OCR/manual selections.
    pub fn translatable(&self) -> bool {
        matches!(
            self.kind,
            BlockKind::Body | BlockKind::Manual | BlockKind::Ocr
        ) && !self.text.trim().is_empty()
    }

    /// Painting is more restrictive than queueing: a manual transcription may refer to a figure.
    pub fn can_overlay(&self, obstacles: &[Rect10000]) -> bool {
        self.translatable()
            && self.kind != BlockKind::Ocr
            && !self
                .lines
                .iter()
                .any(|line| obstacles.iter().any(|&o| intersects(line.bounds, o)))
    }

    /// Returns one box per original line, not the union across column gaps.
    pub fn boxes(&self) -> Vec<Rect10000> {
        self.lines.iter().map(|l| l.bounds).collect()
    }
}

/// Stable display-space layout shared by both panes and all zoom levels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageLayout {
    pub sha: Revision,
    pub page: u32,
    pub blocks: Vec<Block>,
    pub obstacles: Vec<Rect10000>,
}

/// Center of a normalized rectangle for hit testing.
pub fn center(Rect10000([l, t, r, b]): Rect10000) -> [u16; 2] {
    [(l + r) / 2, (t + b) / 2]
}

/// Tests positive area overlap, excluding adjacent line edges.
pub fn intersects(a: Rect10000, b: Rect10000) -> bool {
    a.0[0] < b.0[2] && a.0[2] > b.0[0] && a.0[1] < b.0[3] && a.0[3] > b.0[1]
}

pub(crate) fn contains(Rect10000([l, t, r, b]): Rect10000, [x, y]: [u16; 2]) -> bool {
    (l..=r).contains(&x) && (t..=b).contains(&y)
}

fn combine(a: Rect10000, b: Rect10000) -> Rect10000 {
    Rect10000([
        a.0[0].min(b.0[0]),
        a.0[1].min(b.0[1]),
        a.0[2].max(b.0[2]),
        a.0[3].max(b.0[3]),
    ])
}

impl PageLayout {
    /// Segments one page and binds its blocks to the immutable PDF revision and one-based page.
    pub fn new(sha: Revision, page: u32, glyphs: &[Glyph], obstacles: Vec<Rect10000>) -> Self {
        let blocks = segment_bound(glyphs, &obstacles, sha, page);
        Self {
            sha,
            page,
            blocks,
            obstacles,
        }
    }

    /// Original text in column order, including unmodified equations and captions.
    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Looks up a source or mirror hit without using the reflowed translation as a source.
    pub fn hit(&self, point: [u16; 2]) -> Option<&Block> {
        self.blocks
            .iter()
            .find(|b| b.lines.iter().any(|l| contains(l.bounds, point)))
    }

    fn find(&self, id: BlockId) -> Result<usize> {
        self.blocks.iter().position(|b| b.id == id).ok_or_else(|| {
            DeskError::Missing(
                rd_core::tr!(
                    "The paragraph changed. Select it again.",
                    "段落已改变，请重新选取"
                )
                .into(),
            )
        })
    }

    /// Splits before a zero-based line. The former block's translations cannot silently attach.
    pub fn split(&mut self, id: BlockId, at: usize) -> Result<()> {
        let i = self.find(id)?;
        if at == 0 || at >= self.blocks[i].lines.len() {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Split the paragraph between two lines.",
                    "请在两行之间拆分段落"
                )
                .into(),
            ));
        }
        let mut b = self.blocks.remove(i);
        let tail = b.lines.split_off(at);
        self.blocks
            .insert(i, Block::build(tail, b.kind, self.sha, self.page));
        self.blocks
            .insert(i, Block::build(b.lines, b.kind, self.sha, self.page));
        Ok(())
    }

    /// Joins adjacent blocks, retaining all original line bounds and conservative replacement policy.
    pub fn merge_next(&mut self, id: BlockId) -> Result<()> {
        let i = self.find(id)?;
        if i + 1 == self.blocks.len() {
            return Err(DeskError::Invalid(
                rd_core::tr!("This is the last paragraph.", "已是末段").into(),
            ));
        }
        let mut first = self.blocks.remove(i);
        let next = self.blocks.remove(i);
        if next.kind != first.kind {
            first.kind = BlockKind::Protected;
        }
        first.lines.extend(next.lines);
        self.blocks.insert(
            i,
            Block::build(first.lines, first.kind, self.sha, self.page),
        );
        Ok(())
    }

    /// Assigns a user-provided transcription to a precisely drawn region. No fabricated glyph boxes.
    pub fn designate(&mut self, bounds: Rect10000, text: &str) -> Result<BlockId> {
        if text.trim().is_empty() || bounds.0[0] >= bounds.0[2] || bounds.0[1] >= bounds.0[3] {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Select a valid area and check the original text.",
                    "请框选有效区域并核对原文"
                )
                .into(),
            ));
        }
        let line = Line {
            bounds,
            glyphs: Vec::new(),
            text: text.trim().to_owned(),
        };
        let block = Block::build(vec![line], BlockKind::Manual, self.sha, self.page);
        let id = block.id;
        self.blocks
            .retain(|b| !b.lines.iter().all(|l| contains(bounds, center(l.bounds))));
        for b in &mut self.blocks {
            if b.lines.iter().any(|l| intersects(l.bounds, bounds)) {
                b.kind = BlockKind::Original;
            }
        }
        self.blocks.insert(0, block);
        Ok(id)
    }
}

/// Segments unbound glyphs. Use `PageLayout::new` for cacheable, document-bound IDs.
pub fn segment(glyphs: &[Glyph], obstacles: &[Rect10000]) -> Vec<Block> {
    segment_bound(glyphs, obstacles, Revision::of(&[]), 0)
}

/// The same break handling is used for translation, character selections and restored excerpts.
pub(crate) fn join_line(text: &mut String) {
    if text.ends_with('\u{ad}') {
        text.pop();
    } else if !text.is_empty() && !text.ends_with('-') {
        text.push(' ');
    }
}

/// A drop cap shares its top with the first lowercase line and its baseline with a later one.
/// Change the clustering coordinate only. Its original ink box still belongs to the PDF.
fn attach_initials(sorted: &mut [Glyph], h: u16) {
    let mut moved = Vec::new();
    for (i, g) in sorted.iter().enumerate() {
        let [_, top, right, bottom] = g.bounds.0;
        if !g.ch.is_uppercase() || bottom - top < 2 * h {
            continue;
        }
        let start = sorted[..i].partition_point(|other| other.baseline < top);
        let first = sorted[start..i].iter().find(|other| {
            let [x, y, _, _] = other.bounds.0;
            other.ch.is_lowercase()
                && x.abs_diff(right) <= h
                && y.abs_diff(top) <= h
                && other.baseline + h < g.baseline
                && other.size_pt > 0.
                && g.size_pt >= 1.65 * other.size_pt
        });
        if let Some(first) = first {
            let end = sorted.partition_point(|other| other.baseline <= g.baseline + h);
            if sorted[start..end].iter().any(|other| {
                other.ch.is_alphabetic()
                    && other.baseline.abs_diff(g.baseline) < h
                    && other.bounds.0[0].abs_diff(first.bounds.0[0]) < h
                    && other.size_pt < 0.75 * g.size_pt
            }) {
                moved.push((i, first.baseline));
            }
        }
    }
    if !moved.is_empty() {
        for (index, base) in moved {
            sorted[index].baseline = base;
        }
        sorted.sort_by_key(|g| g.baseline);
    }
}

pub(crate) fn body_size(line: &Line) -> f32 {
    let first = line.glyphs[0].size_pt.max(1.);
    line.glyphs.get(1).map_or(first, |next| {
        if next.size_pt > 0. && first > next.size_pt * 1.65 {
            next.size_pt
        } else {
            first
        }
    })
}

struct Row {
    line: Line,
    baseline: u16,
    kind: BlockKind,
}

fn line_from(glyphs: &[Glyph], height: u16) -> Option<Line> {
    let a = glyphs.iter().position(|g| !g.ch.is_whitespace())?;
    let b = glyphs.iter().rposition(|g| !g.ch.is_whitespace())?;
    let glyphs = &glyphs[a..=b];
    let mut bounds = glyphs[0].bounds;
    let mut text = String::new();
    // PDFium reports both encoded and generated word separators. Inferring more from the
    // page-wide body size breaks the wider side bearings of large headings into fake words.
    let infer_spaces = !glyphs.iter().any(|g| g.ch.is_whitespace());
    let gap = glyphs
        .iter()
        .fold(height, |h, g| h.max(g.bounds.0[3] - g.bounds.0[1]))
        * 3
        / 10;
    let mut out = Vec::with_capacity(glyphs.len());
    for g in glyphs {
        if infer_spaces
            && !text.is_empty()
            && !g.ch.is_ascii_punctuation()
            && g.bounds.0[0].saturating_sub(bounds.0[2]) > gap
        {
            let mut space = *g;
            space.ch = ' ';
            space.bounds.0[0] = bounds.0[2];
            space.bounds.0[2] = g.bounds.0[0];
            text.push(' ');
            out.push(space);
        }
        bounds = combine(bounds, g.bounds);
        text.push(g.ch);
        out.push(*g);
    }
    Some(Line {
        bounds,
        glyphs: out,
        text,
    })
}

fn protected(line: &Line, obstacles: &[Rect10000], cells: usize) -> bool {
    let s = line.text.trim();
    let digits = s.chars().filter(char::is_ascii_digit).count();
    let letters = s.chars().filter(|c| c.is_alphabetic()).count();
    let symbols = s
        .chars()
        .filter(|c| "∑∫∏√∞≤≥≠≈±×÷⊕^=∂∇⇒→".contains(*c))
        .count();
    (cells >= 3 && s.split_whitespace().count() < 5)
        || (digits > 0 && letters < digits && cells > 1)
        || (symbols > 0 && (letters < 12 || symbols * 4 >= letters))
        || (digits > 0 && letters <= 2 && !s.starts_with('['))
        || obstacles.iter().any(|&o| intersects(line.bounds, o))
}

fn segment_bound(
    glyphs: &[Glyph],
    obstacles: &[Rect10000],
    sha: Revision,
    page: u32,
) -> Vec<Block> {
    if glyphs.is_empty() {
        return vec![];
    }
    let mut sorted = glyphs.to_vec();
    let mid = sorted.len() / 2;
    let height = sorted
        .select_nth_unstable_by_key(mid, |g| g.bounds.0[3] - g.bounds.0[1])
        .1
        .bounds;
    let h = (height.0[3] - height.0[1]).max(1);
    sorted.sort_by_key(|g| g.baseline);
    attach_initials(&mut sorted, h);
    let mut rows = Vec::new();
    let mut rest = sorted.as_mut_slice();
    while let Some(first) = rest.first() {
        let base = first.baseline;
        let count = rest.partition_point(|g| (g.baseline - base) * 2 < h);
        let (band, tail) = rest.split_at_mut(count);
        rest = tail;
        band.sort_by_key(|g| g.bounds.0[0]);
        let start = rows.len();
        let mut from = 0;
        for j in 1..=band.len() {
            if j != band.len()
                && band[j].bounds.0[0].saturating_sub(band[j - 1].bounds.0[2])
                    <= (2 * h).max(
                        (band[j].bounds.0[3] - band[j].bounds.0[1])
                            .min(band[j - 1].bounds.0[3] - band[j - 1].bounds.0[1]),
                    )
            {
                continue;
            }
            if let Some(line) = line_from(&band[from..j], h) {
                rows.push(Row {
                    line,
                    baseline: base,
                    kind: BlockKind::Body,
                });
            }
            from = j;
        }
        // A table in the other column can share a baseline with ordinary prose.
        // Its enclosed cells are already protected by their graphic. Do not
        // let them turn an independent paragraph into a row of a second table.
        let cells = rows[start..]
            .iter()
            .filter(|r| !obstacles.iter().any(|&o| intersects(r.line.bounds, o)))
            .count();
        let header = start == 0
            && base < 700
            && rows.len() == 2
            && rows
                .iter()
                .any(|r| r.line.text.trim().parse::<u16>().is_ok());
        for row in &mut rows[start..] {
            if header || protected(&row.line, obstacles, cells) {
                row.kind = BlockKind::Protected;
            }
        }
    }
    // Detect repeated white gutters rather than splitting every page down its geometric middle.
    let mut ordered = Vec::with_capacity(rows.len());
    let mut input = rows.into_iter().peekable();
    let mut region = Vec::new();
    while let Some(row) = input.next() {
        let [l, _, r, _] = row.line.bounds.0;
        if l < 4000 && r > 6000 {
            order_columns(&mut region, &mut ordered, h);
            ordered.push(row);
        } else {
            region.push(row);
        }
        if input.peek().is_none() {
            order_columns(&mut region, &mut ordered, h);
        }
    }
    let mut out = Vec::new();
    let mut lines: Vec<Line> = Vec::new();
    let mut prev = 0;
    let mut kind = BlockKind::Body;
    for row in ordered {
        let merge = lines.last().is_some_and(|last| {
            let [l, t, r, b] = last.bounds.0;
            let [x, y, right, bottom] = row.line.bounds.0;
            let advance = row.baseline.saturating_sub(prev);
            let line_height = (b - t).max(bottom - y).max(h);
            let size = body_size(last);
            let next_size = body_size(&row.line);
            let centered = t < 2600
                && size > 13.
                && (l + r).abs_diff(x + right) <= 380
                && (l + r).abs_diff(10_000) < 1500;
            let first = &lines[0];
            let initial = lines.len() <= 2
                && first.glyphs[0].size_pt > 1.65 * size
                && (x.abs_diff(first.bounds.0[0]) <= h
                    || x.abs_diff(first.glyphs[0].bounds.0[2]) <= h);
            let aligned = x.abs_diff(l) <= h * 2
                && ((r - l).abs_diff(right - x) <= ((r - l).max(right - x) / 2).max(3 * h)
                    || (right < r && !last.text.ends_with(['.', '!', '?', ':'])));
            row.kind == BlockKind::Body
                && kind == row.kind
                && row.baseline > prev
                && advance * 4 <= line_height * 7
                && x < r
                && right > l
                && size.max(next_size) <= 1.25 * size.min(next_size)
                && (centered || initial || aligned)
        });
        if !merge && !lines.is_empty() {
            out.push(Block::build(std::mem::take(&mut lines), kind, sha, page));
        }
        prev = row.baseline;
        kind = row.kind;
        lines.push(row.line);
    }
    if !lines.is_empty() {
        out.push(Block::build(lines, kind, sha, page));
    }
    out
}

fn order_columns(rows: &mut Vec<Row>, out: &mut Vec<Row>, h: u16) {
    let mut best = (0, 0, 0, 0);
    // Look for a white vertical strip with repeated content on both sides. Titles and full-width
    // paragraphs were already split off, so asynchronous column baselines remain independent.
    for cut in (2500..=7500u16).step_by(50) {
        let mut counts = [0usize; 2];
        let mut range = [[10_000u16, 0]; 2];
        for row in rows.iter() {
            let [x, _, right, _] = row.line.bounds.0;
            if x < cut + h / 2 && right > cut.saturating_sub(h / 2) {
                counts = [0, 0];
                break;
            }
            if row.kind != BlockKind::Body {
                continue;
            }
            let side = usize::from(x >= cut);
            counts[side] += 1;
            range[side][0] = range[side][0].min(row.baseline);
            range[side][1] = row.baseline;
        }
        let balance = counts[0].min(counts[1]);
        if balance >= 2
            && balance > best.0
            && range[0][0].max(range[1][0]) < range[0][1].min(range[1][1])
        {
            best = (
                balance,
                cut,
                range[0][0].min(range[1][0]),
                range[0][1].max(range[1][1]),
            );
        }
    }
    if best.0 > 0 {
        let (_, cut, top, bottom) = best;
        rows.sort_by_key(|r| {
            if r.baseline < top {
                0
            } else if r.baseline > bottom {
                3
            } else if r.line.bounds.0[0] < cut {
                1
            } else {
                2
            }
        });
    }
    out.append(rows);
}

/// Parses Tesseract word TSV without fabricating character precision. Coordinates are image pixels.
pub fn parse_tsv(
    sha: Revision,
    page: u32,
    width: u32,
    height: u32,
    tsv: &str,
) -> Result<PageLayout> {
    let bad = || {
        DeskError::Protocol(
            rd_core::tr!(
                "OCR returned no valid word boxes. Check Tesseract and the eng language pack.",
                "OCR 未返回有效词框，请核对 Tesseract 与 eng 语言包"
            )
            .into(),
        )
    };
    let mut blocks = Vec::new();
    let mut words = Vec::new();
    let mut previous = None;
    for raw in tsv.lines() {
        let parts: Vec<_> = raw.splitn(12, '\t').collect();
        if parts[0] != "5" {
            continue;
        }
        if parts.len() != 12 {
            return Err(bad());
        }
        if parts[11].trim().is_empty() {
            continue;
        }
        let pos = |i: usize| parts[i].parse::<u32>().map_err(|_| bad());
        let (l, t, w, h) = (pos(6)?, pos(7)?, pos(8)?, pos(9)?);
        let r = l.checked_add(w).ok_or_else(bad)?;
        let b = t.checked_add(h).ok_or_else(bad)?;
        if w == 0 || h == 0 || r > width || b > height {
            return Err(bad());
        }
        let f = |v: u32, max: u32| ((u64::from(v) * 10_000) / u64::from(max)) as u16;
        let bounds = Rect10000([f(l, width), f(t, height), f(r, width), f(b, height)]);
        if bounds.0[2] <= bounds.0[0] || bounds.0[3] <= bounds.0[1] {
            continue;
        }
        let key = (pos(2)?, pos(3)?, pos(4)?);
        if previous.replace(key).is_some_and(|p| p != key) {
            blocks.push(Block::build(
                std::mem::take(&mut words),
                BlockKind::Ocr,
                sha,
                page,
            ));
        }
        words.push(Line {
            bounds,
            text: parts[11].trim().into(),
            glyphs: Vec::new(),
        });
    }
    if !words.is_empty() {
        blocks.push(Block::build(words, BlockKind::Ocr, sha, page));
    }
    if blocks.is_empty() {
        return Err(bad());
    }
    Ok(PageLayout {
        sha,
        page,
        blocks,
        obstacles: vec![],
    })
}
