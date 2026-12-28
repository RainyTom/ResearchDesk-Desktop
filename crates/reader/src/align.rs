//! Project original PDF selections onto the actual displayed translation, independent of wrapping.
use crate::{Anchor, Block, center, intersects, layout::contains, reflow::TextLine, translation::SPANS};
use std::ops::Range;

/// UTF-8 byte ranges in `target` for selected sentences. The caller checks PDF identity and page.
/// A drag can cross blocks: `anchor.block` identifies only the start, not every selected glyph.
/// Unresolvable splits stay grouped rather than estimating a translation by relative text length.
pub fn target_ranges(block: &Block, target: &str, anchor: &Anchor) -> Vec<Range<usize>> {
    project(block, target, anchor, &[])
}

/// Project onto the complete translation for this block and page, using verified marker offsets
/// when present. Old records and changed text use the displayed text's own sentence stops.
pub fn record_ranges(block: &Block, record: &crate::Translation, anchor: &Anchor) -> Vec<Range<usize>> {
    if !record.complete() || record.page != anchor.page || record.key.block != block.id
        || record.original != block.text
    {
        return Vec::new();
    }
    let boundaries = &record.sentence_boundaries;
    if !valid_boundaries(&block.text, &record.text, boundaries) {
        return target_ranges(block, &record.text, anchor);
    }
    project(block, &record.text, anchor, boundaries)
}

const CLOSERS: &str = "’”」』）)]】》\"'";

pub(super) fn valid_boundaries(source: &str, target: &str, boundaries: &[(usize, usize)]) -> bool {
    if boundaries.is_empty() {
        return false;
    }
    let (mut a, mut b) = (0, 0);
    for &(s, t) in boundaries {
        // get checks monotonicity, bounds and scalar boundaries even for persisted offsets.
        let Some(original) = source.get(a..s) else { return false };
        let Some(translated) = target.get(b..t) else { return false };
        if !original.trim_end_matches(|c: char| CLOSERS.contains(c))
            .ends_with(['.', '!', '?', '。', '！', '？', '．', '…'])
            || translated.trim().is_empty()
        {
            return false;
        }
        (a, b) = (s, t);
    }
    !source[a..].trim().is_empty() && !target[b..].trim().is_empty()
}

fn project(block: &Block, target: &str, anchor: &Anchor, boundaries: &[(usize, usize)]) -> Vec<Range<usize>> {
    if anchor.boxes.is_empty() || target.trim().is_empty() {
        return Vec::new();
    }
    let hits = source_ranges(block, anchor);
    if hits.is_empty() {
        return hits;
    }
    let source = &block.text;
    let mut output = Vec::new();
    let mut remaining = hits.as_slice();
    let (mut from, mut to) = (0, 0);
    let mut pair = |source_end: usize, target_end: usize| {
        while remaining.first().is_some_and(|hit| hit.end <= from) {
            remaining = &remaining[1..];
        }
        if remaining.first().is_some_and(|hit| hit.start < source_end) {
            let part = &target[to..target_end];
            let start = target_end - part.trim_start().len();
            let end = to + part.trim_end().len();
            if start < end {
                append(&mut output, target, start..end);
            }
        }
        from = source_end;
        to = target_end;
    };
    if hits.len() != 1 || hits[0].len() != source.trim().len() {
        if boundaries.is_empty() {
            paired_boundaries(source, target, &mut pair);
        } else {
            for &(s, t) in boundaries {
                pair(s, t);
            }
        }
    }
    pair(source.len(), target.len());
    output
}

/// Intersect block-relative UTF-8 byte ranges with one reflowed line and return line-local bytes.
pub fn line_ranges(line: &TextLine, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut result = Vec::new();
    for range in ranges {
        let start = range.start.max(line.range.start);
        let end = range.end.min(line.range.end);
        if start < end {
            let local = start - line.range.start..end - line.range.start;
            if line.text.get(local.clone()).is_some() {
                result.push(local);
            }
        }
    }
    result
}

fn append(ranges: &mut Vec<Range<usize>>, text: &str, next: Range<usize>) {
    if let Some(last) = ranges.last_mut()
        && text[last.end..next.start].trim().is_empty()
    {
        last.end = next.end;
    } else {
        ranges.push(next);
    }
}

fn source_ranges(block: &Block, anchor: &Anchor) -> Vec<Range<usize>> {
    // Block::build trims lines and inserts spaces except at hyphens. Walk the stored scalars
    // in reading order, never searching for the excerpt (which may occur several times).
    let mut offsets = block.text.char_indices().filter(|(_, c)| !c.is_whitespace());
    let mut hits = Vec::new();
    let mut touched = false;
    let mut consistent = true;
    let mut visit = |ch: char, selected: bool| {
        if ch.is_whitespace() || ch == '\u{ad}' {
            return;
        }
        touched |= selected;
        if let Some((i, c)) = offsets.next()
            && c == ch
        {
            if selected {
                append(&mut hits, &block.text, i..i + ch.len_utf8());
            }
        } else {
            consistent = false;
        }
    };
    let mut boxes = Vec::new();
    for line in &block.lines {
        boxes.clear();
        boxes.extend(anchor.boxes.iter().copied().filter(|&r| intersects(r, line.bounds)));
        if line.glyphs.is_empty() {
            // Tesseract gives a word box; a manual transcription may have just one region.
            for ch in line.text.chars() {
                visit(ch, !boxes.is_empty());
            }
        } else {
            // Native drags carry an ordered run of exact boxes. Use those indices directly:
            // kerning can put a neighboring punctuation mark's center inside the first box.
            let run = boxes.first().and_then(|first| {
                let start = line.glyphs.iter().position(|g| g.bounds == *first)?;
                let run = start..start + boxes.len();
                line.glyphs.get(run.clone())?.iter().map(|g| g.bounds)
                    .eq(boxes.iter().copied()).then_some(run)
            });
            for (i, glyph) in line.glyphs.iter().enumerate() {
                let selected = match &run {
                    Some(run) => run.contains(&i),
                    None => {
                        let point = center(glyph.bounds);
                        boxes.iter().any(|&r| contains(r, point))
                    }
                };
                visit(glyph.ch, selected);
            }
        }
    }
    if touched && (!consistent || offsets.next().is_some()) {
        hits.clear();
        hits.push(0..block.text.len());
    }
    hits
}

// Protected tokens survive translation in order. They give each internal boundary a stable
// coordinate: the number of complete tokens to its left. No markers are added to stored text.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(m) = SPANS.find_at(text, from) {
        let mut value = m.as_str();
        // The translation mask conservatively includes trailing punctuation in links and
        // assignments. For alignment, keep a following sentence stop outside the opaque span.
        if value.starts_with("https://") || value.starts_with("http://") {
            value = value.split(['。', '！', '？', '；', '，', '」', '”']).next().unwrap()
                .trim_end_matches(['.', '!', '?', ';', ',']);
        } else {
            value = value.trim_end_matches('.');
        }
        from = m.start() + value.len();
        spans.push(m.start()..from);
    }
    spans
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stop {
    Sentence,
    Clause,
    Comma,
}

struct Cut {
    end: usize,
    tokens: usize,
    stop: Stop,
}

fn period(before: &str, after: &str) -> bool {
    if after.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || ",;:".contains(c)) {
        return false;
    }
    let prefix = before.trim_start();
    if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()) {
        return false; // A numbered item starts here, not after its number.
    }
    let word = before.rsplit(|c: char| !c.is_ascii_alphabetic() && c != '.').next().unwrap();
    if (word.eq_ignore_ascii_case("no") && after.trim_start().starts_with(|c: char| c.is_ascii_digit()))
        || (after.as_bytes().get(1) == Some(&b'.') && after.starts_with(|c: char| c.is_ascii_uppercase()))
    {
        return false;
    }
    if ["fig", "figs", "eq", "eqs", "sec", "secs", "tab", "ref", "refs", "pp", "vol",
        "dr", "mr", "mrs", "prof", "cf", "vs", "e.g", "i.e", "w.r.t"]
        .iter().any(|abbr| word.eq_ignore_ascii_case(abbr))
    {
        return false;
    }
    if word.eq_ignore_ascii_case("al") || word.eq_ignore_ascii_case("etc") || word.contains('.') {
        return !after.trim_start().starts_with(|c: char| c.is_ascii_lowercase() || "[(".contains(c));
    }
    true
}

fn cuts(text: &str, spans: &[Range<usize>], calibrated: bool) -> Vec<Cut> {
    let text = text.trim_end();
    let mut chars = text.char_indices().peekable();
    let mut cuts = Vec::new();
    let (mut n, mut sentence, mut last) = (0, 0, 0);
    while let Some((i, ch)) = chars.next() {
        while spans.get(n).is_some_and(|r| r.end <= i) {
            n += 1;
        }
        if spans.get(n).is_some_and(|r| r.start <= i) {
            continue;
        }
        let stop = match ch {
            '。' | '！' | '？' | '．' | '!' | '?' => Stop::Sentence,
            '.' if period(&text[sentence..i], &text[i + 1..]) => Stop::Sentence,
            ';' | '；' | '\n' => Stop::Clause,
            ',' | '，' if calibrated && n > 0 && n < spans.len() => Stop::Comma,
            _ => continue,
        };
        if text[last..i].trim_start().is_empty() {
            continue;
        }
        let mut end = i + ch.len_utf8();
        while let Some((j, close)) = chars.next_if(|&(_, c)| ".!?。！？…".contains(c) || CLOSERS.contains(c)) {
            end = j + close.len_utf8();
        }
        if end < text.len() {
            cuts.push(Cut { end, tokens: if calibrated { n } else { 0 }, stop });
        }
        if stop == Stop::Sentence {
            sentence = end;
        }
        last = end;
    }
    cuts
}

// Only strong stops outside the request's actual protected spans are safe to mark.
pub(super) fn sentence_ends(text: &str, spans: &[Range<usize>]) -> impl Iterator<Item = usize> {
    cuts(text, spans, false).into_iter()
        .filter(|cut| cut.stop == Stop::Sentence)
        .map(|cut| cut.end)
}

fn paired_boundaries(source: &str, target: &str, mut pair: impl FnMut(usize, usize)) {
    let a = tokens(source);
    let b = tokens(target);
    let calibrated = !a.is_empty() && a.iter().map(|r| &source[r.clone()])
        .eq(b.iter().map(|r| &target[r.clone()]));
    if !calibrated && !a.is_empty() && !b.is_empty() {
        // A manual correction can change or reorder citations. Do not infer an exact match
        // from the sentence count when explicit coordinates contradict it.
        return;
    }
    let mut left = cuts(source, &a, calibrated);
    let mut right = cuts(target, &b, calibrated);

    // Prefer complete sentences. Promote semicolons or token-backed commas only if doing
    // so reconciles the entire sequence, e.g. "Read 8. Rank 16." and "读取 8，排序 16。".
    let level = [Stop::Sentence, Stop::Clause, Stop::Comma].into_iter().find(|&level| {
        let take = |c: &&Cut| c.stop <= level;
        left.iter().filter(take).map(|c| c.tokens)
            .eq(right.iter().filter(take).map(|c| c.tokens))
    }).unwrap_or(Stop::Sentence);
    left.retain(|c| c.stop <= level);
    right.retain(|c| c.stop <= level);

    // A split/merge between two protected spans must not shift every later sentence.
    // Within a gap only equal numbers of stops admit an unambiguous positional pairing.
    let (mut l, mut r) = (left.as_slice(), right.as_slice());
    while let (Some(x), Some(y)) = (l.first(), r.first()) {
        let gap = x.tokens.min(y.tokens);
        let m = l.iter().take_while(|c| c.tokens == gap).count();
        let n = r.iter().take_while(|c| c.tokens == gap).count();
        if m == n {
            for (a, b) in l[..m].iter().zip(&r[..n]) {
                pair(a.end, b.end);
            }
        }
        l = &l[m..];
        r = &r[n..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{center, parse_tsv, BlockKind, Glyph, Line, PageLayout, SelectMode};
    use rd_core::{Rect10000, Revision};

    fn block(rows: &str, top: u16) -> Block {
        let lines = rows
            .lines()
            .enumerate()
            .map(|(row, text)| {
                let y = top + row as u16 * 100;
                let glyphs: Vec<_> = text
                    .chars()
                    .enumerate()
                    .map(|(i, ch)| {
                        let x = 100 + i as u16 * 50;
                        Glyph {
                            ch,
                            bounds: Rect10000([x, y, x + 48, y + 80]),
                            baseline: y + 70,
                            size_pt: 10.0,
                        }
                    })
                    .collect();
                Line {
                    bounds: Rect10000([100, y, 100 + glyphs.len() as u16 * 50, y + 80]),
                    glyphs,
                    text: text.into(),
                }
            })
            .collect();
        Block {
            id: Revision::of(&top.to_be_bytes()),
            text: rows.replace("-\n", "-").replace('\n', " "),
            lines,
            kind: BlockKind::Body,
        }
    }

    fn page(blocks: Vec<Block>) -> PageLayout {
        PageLayout {
            sha: Revision::of(b"paper"),
            page: 1,
            blocks,
            obstacles: vec![],
        }
    }

    fn line(start: usize, text: &str) -> TextLine {
        TextLine {
            block: Revision::of(&100u16.to_be_bytes()),
            range: start..start + text.len(),
            text: text.into(),
            x: 10.,
            y: 10.,
            size: 10.,
            width: 100.,
            translated: true,
        }
    }

    fn job(block: &Block) -> crate::TranslationJob {
        let route = rd_core::RouteSnapshot {
            provider_id: rd_core::ProviderId::new(),
            kind: rd_core::ProviderKind::LocalEndpoint,
            base_url: "http://127.0.0.1:7890/v1".into(),
            revision: 1,
            model_id: "translation".into(),
            weights: None,
            workspace: None,
        };
        crate::TranslationJob::new(block, 1, &route, &crate::Glossary::new())
    }

    #[test]
    fn stored_boundaries_override_merged_and_split_punctuation_for_repeated_sentences() {
        let page = page(vec![block("We search. We search. Verify 32 results.", 100)]);
        let b = &page.blocks[0];
        let job = job(b);
        let anchor = page.at_boxes(vec![b.lines[0].glyphs[11].bounds]).unwrap();
        let record = job.finish("检索，⟦RD0⟧再检索。看候选！⟦RD1⟧核验 ⟦RD2⟧ 项。");
        assert!(record.complete());
        assert_eq!(record.text, "检索，再检索。看候选！核验 32 项。");
        let saved = serde_json::to_vec(&crate::TranslationCache::from(vec![record])).unwrap();
        let cache: crate::TranslationCache = serde_json::from_slice(&saved).unwrap();
        let record = cache.current(b, &job.key.route, &crate::Glossary::new()).unwrap();
        assert_eq!(record.sentence_boundaries, [(10, 9), (21, 33)]);
        assert_eq!(record_ranges(b, record, &anchor), [9..33]);
        assert_eq!(&record.text[9..33], "再检索。看候选！");
        let corrected = job.correct(&record.text, &cache).unwrap();
        assert_eq!(record_ranges(b, &corrected, &anchor), [9..33]);
        let edited = job.correct("检索，再查询。看候选！核验 32 项。", &cache).unwrap();
        assert_eq!(record_ranges(b, &edited, &anchor), [21..33]);
        let legacy_json = serde_json::to_value(&edited).unwrap();
        assert!(legacy_json.get("sentence_boundaries").is_none());
        let mut legacy: crate::Translation = serde_json::from_value(legacy_json).unwrap();
        legacy.manual_version = 0;
        assert_eq!(record_ranges(b, &legacy, &anchor), [21..33]);
        for broken in [
            vec![(10, 10), (21, 33)], // inside a target scalar
            vec![(10, 9), (usize::MAX, 33)],
            vec![(10, 9), (21, 6)],
            vec![(10, 9), (10, 33)],
        ] {
            legacy.sentence_boundaries = broken;
            assert_eq!(record_ranges(b, &legacy, &anchor), [21..33]);
        }
    }

    #[test]
    fn proofing_cannot_publish_residual_markers_even_from_legacy_records() {
        let page = page(vec![block("Search. Verify 32 results.", 100)]);
        let b = &page.blocks[0];
        let job = job(b);
        let failed = job.finish("检索。⟦RD0⟧核验结果。");
        assert!(!failed.complete());
        let cache = crate::TranslationCache::from(vec![failed]);
        let glossary = crate::Glossary::new();
        let mut draft = crate::ProofreadDraft::open(b, 1, &job.key.route, &glossary, &cache);
        draft.text = draft.text.replace("结果", " 32 项");
        let error = draft.save(b, 1, &job.key.route, &glossary, &cache).unwrap_err();
        assert!(error.to_string().contains("⟦RD0⟧"));
        let residue = draft.text.clone();
        draft.text = draft.text.replace("⟦RD0⟧", "");
        let mut saved = draft.save(b, 1, &job.key.route, &glossary, &cache).unwrap();
        assert!(saved.complete());
        saved.text = residue;
        assert!(!saved.complete());
        assert!(record_ranges(b, &saved, &page.paragraph(b)).is_empty());
    }

    #[test]
    fn ignored_repeated_or_disordered_optional_markers_leave_clean_usable_text() {
        let page = page(vec![block("We search. We search. Verify 32 results.", 100)]);
        let b = &page.blocks[0];
        let job = job(b);
        let anchor = page.at_boxes(vec![b.lines[0].glyphs[11].bounds]).unwrap();
        for reply in [
            "检索，再检索。看候选！核验 ⟦RD2⟧ 项。",
            "检索，⟦RD1⟧再检索。看候选！⟦RD0⟧核验 ⟦RD2⟧ 项。",
            "检索，⟦RD0⟧⟦RD0⟧再检索。看候选！⟦RD1⟧核验 ⟦RD2⟧ 项。",
            "检索，⟦RD0⟧⟦RD1⟧再检索。看候选！核验 ⟦RD2⟧ 项。",
        ] {
            let record = job.finish(reply);
            assert!(record.complete());
            assert!(record.sentence_boundaries.is_empty());
            assert_eq!(record.text, "检索，再检索。看候选！核验 32 项。");
            assert_eq!(record_ranges(b, &record, &anchor), [21..33]);
        }
    }

    #[test]
    fn optional_boundary_does_not_relax_protected_values_or_allow_hidden_links() {
        let b = block("Build 16 entries. Verify 32 results.", 100);
        let job = job(&b);
        let translated = job.finish("构建 ⟦RD0⟧ 项，⟦RD1⟧核验 ⟦RD2⟧ 项。");
        assert_eq!(translated.sentence_boundaries, [(17, 16)]);
        assert_eq!(translated.text, "构建 16 项，核验 32 项。");
        assert_eq!(job.finish(&job.request.text).text, b.text);
        assert!(job.finish("构建 ⟦RD0⟧ 项，核验 ⟦RD2⟧ 项。").complete());
        for reply in [
            "构建 ⟦RD0⟧ 项，⟦RD1⟧核验。",
            "构建 ⟦RD2⟧ 项，⟦RD1⟧核验 ⟦RD0⟧ 项。",
            "构建 ⟦RD0⟧⟦RD0⟧ 项，核验 ⟦RD2⟧ 项。",
            "构建 ⟦RD0⟧ 项，核验 ⟦RD2⟧ 项 99。",
            "构建 ⟦RD0⟧ ht⟦RD1⟧tps://example.org 核验 ⟦RD2⟧ 项。",
        ] {
            let rejected = job.finish(reply);
            assert!(!rejected.complete());
            assert!(rejected.sentence_boundaries.is_empty());
        }
    }

    #[test]
    fn repeated_source_drag_follows_the_second_occurrence_across_both_wraps() {
        let page = page(vec![block("Echo again. Echo\nagain. Finish.", 100)]);
        let b = &page.blocks[0];
        let anchor = page
            .select(
                center(b.lines[1].glyphs[5].bounds),
                center(b.lines[0].glyphs[12].bounds),
                SelectMode::Text,
            )
            .unwrap();
        assert_eq!(anchor.excerpt, "Echo again.");
        let ranges = target_ranges(b, "重复。重复。结束。", &anchor);
        assert_eq!(ranges, [9..18]);
        assert_eq!(line_ranges(&line(0, "重复。重"), &ranges), [9..12]);
        assert_eq!(line_ranges(&line(12, "复。结束。"), &ranges), [0..6]);
    }

    #[test]
    fn reverse_drag_uses_every_touched_block_and_no_identical_neighbor() {
        let page = page(vec![
            block("Start. Mul-\nti line. End.", 100),
            block("Next. Last.", 500),
            block("Next. Last.", 800),
        ]);
        let [first, second, third] = &page.blocks[..] else {
            unreachable!()
        };
        let anchor = page
            .select(
                center(second.lines[0].glyphs[2].bounds),
                center(first.lines[0].glyphs[7].bounds),
                SelectMode::Text,
            )
            .unwrap();
        assert_eq!(target_ranges(first, "开头。跨行。末尾。", &anchor), [9..27]);
        assert_eq!(target_ranges(second, "下一段。最后。", &anchor), [0..12]);
        assert!(target_ranges(third, "下一段。最后。", &anchor).is_empty());
        let full = page.paragraph(first);
        assert_eq!(target_ranges(first, "开头。跨行。末尾。", &full), [0..27]);
    }

    #[test]
    fn noncontiguous_boxes_and_line_slices_do_not_fill_the_gap() {
        let page = page(vec![block("甲。乙。丙。", 100)]);
        let b = &page.blocks[0];
        let g = &b.lines[0].glyphs;
        let anchor = page.at_boxes(vec![g[0].bounds, g[4].bounds]).unwrap();
        let ranges = target_ranges(b, "One. Two. Three.", &anchor);
        assert_eq!(ranges, [0..4, 10..16]);
        assert_eq!(line_ranges(&line(2, "e. Two. Th"), &ranges), [0..2, 8..10]);
        assert_eq!(
            line_ranges(&line(8, "Café 世界"), &[0..8, 9..13, 14..30]),
            [1..5, 6..12]
        );
    }

    fn fragment<'a>(source: &str, hit: &str, target: &'a str) -> &'a str {
        let page = page(vec![block(source, 100)]);
        let b = &page.blocks[0];
        let glyph = source[..source.find(hit).unwrap()].chars().count();
        let anchor = page
            .at_boxes(vec![b.lines[0].glyphs[glyph].bounds])
            .unwrap();
        let ranges = target_ranges(b, target, &anchor);
        assert_eq!(ranges.len(), 1);
        &target[ranges[0].clone()]
    }

    #[test]
    fn academic_abbreviations_links_and_formulas_are_not_sentence_stops() {
        let source = "See Fig. 2, e.g., $x=3.14$ [7]. Visit https://a.b/x?q=2. Compare!";
        let target = "参见图 2，如 $x=3.14$ [7]。访问 https://a.b/x?q=2。比较！";
        assert_eq!(
            fragment(source, "Visit", target),
            "访问 https://a.b/x?q=2。"
        );
        assert_eq!(
            fragment("First. Next? Third.", "Next", "第一；「第二？」第三。"),
            "「第二？」"
        );
    }

    #[test]
    fn a_wide_glyph_does_not_select_overlapping_ink_from_the_previous_sentence() {
        let mut b = block("Go.Stop.", 100);
        b.lines[0].glyphs[3].bounds.0[0] = 220;
        let page = page(vec![b]);
        let b = &page.blocks[0];
        let g = &b.lines[0].glyphs;
        let anchor = page.select(center(g[3].bounds), center(g[4].bounds), SelectMode::Text).unwrap();
        assert_eq!(target_ranges(b, "走。停。", &anchor), [6..12]);
    }

    #[test]
    fn proofreading_that_reorders_citations_invalidates_positional_pairing() {
        let target = "对照组 [8]。实验组 [7]。";
        assert_eq!(fragment("Test [7]. Control [8].", "Test", target), target);
    }

    #[test]
    fn a_standalone_no_and_an_initialism_have_different_period_rules() {
        assert_eq!(fragment("No. The U.S. sample differs.", "The", "不。美国样本不同。"), "美国样本不同。");
    }

    #[test]
    fn matching_protected_spans_calibrate_splits_and_merges_even_at_equal_counts() {
        let source = "Read 8 and 16. Search 32. Rank 64.";
        let target = "读取 8。读取 16。用 32 检索并按 64 排序。";
        assert_eq!(fragment(source, "Read", target), "读取 8。读取 16。");
        assert_eq!(fragment(source, "Rank", target), "用 32 检索并按 64 排序。");
        assert_eq!(
            fragment("Read 8. Search 16.", "Search", "读取 8，检索 16。"),
            "检索 16。"
        );
    }

    #[test]
    fn ocr_uses_the_selected_word_box_without_inventing_glyphs() {
        let page = parse_tsv(
            Revision::of(b"scan"),
            1,
            100,
            100,
            concat!(
                "5\t1\t1\t1\t1\t1\t10\t10\t20\t10\t90\tAgain.\n",
                "5\t1\t1\t1\t1\t2\t40\t10\t20\t10\t90\tAgain.\n",
                "5\t1\t1\t1\t1\t3\t70\t10\t20\t10\t90\tDone.\n",
            ),
        )
        .unwrap();
        let b = &page.blocks[0];
        let anchor = page.at_boxes(vec![b.lines[1].bounds]).unwrap();
        assert_eq!(target_ranges(b, "一次。又一次。完成。", &anchor), [9..21]);
    }

    #[test]
    fn uncalibrated_lengths_fall_back_to_paragraph_but_missing_targets_stay_empty() {
        assert_eq!(
            fragment("Alpha. Beta. Gamma.", "Beta", "甲乙。丙。"),
            "甲乙。丙。"
        );
        let page = page(vec![block("One. Two.", 100)]);
        let b = &page.blocks[0];
        let mut anchor = page.paragraph(b);
        assert!(target_ranges(b, "  ", &anchor).is_empty());
        anchor.boxes.clear();
        assert!(target_ranges(b, "甲。乙。", &anchor).is_empty());
    }
}
