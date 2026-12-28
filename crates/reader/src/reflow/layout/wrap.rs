use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

// Prefer breaks outside a word. Han and kana admit breaks between letters; punctuation
// restrictions still apply. An overlong token can break at any safe grapheme boundary.
fn word(c: char) -> bool {
    match c {
        '\u{2e80}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}'
        | '\u{ff66}'..='\u{ff9f}' | '\u{20000}'..='\u{323af}' => false,
        '_' | '.' | '\'' | '’' => true,
        _ => c.is_alphanumeric(),
    }
}

fn allowed(left: char, right: char) -> bool {
    !"([{（〔【《〈「『“‘\u{a0}".contains(left)
        && !"!%),.:;?]}、。，．：；？！％）〕】》〉」』”’…\u{a0}".contains(right)
}

/// Emits original byte slices, omitting only hard line separators. Breakpoints carry
/// absolute advances, so moving a trailing word never remeasures it or copies its text.
pub(super) fn lines(
    text: &str,
    size: f32,
    limit: f32,
    advance: &impl Fn(char, f32) -> f32,
    mut emit: impl FnMut(Range<usize>, f32),
) {
    let mut start = (0, 0.0);
    let mut position = 0.0_f64;
    let mut previous = None;
    let mut preferred = None;
    let mut fallback = None;
    for (at, unit) in text.grapheme_indices(true) {
        let c = unit.chars().next().unwrap();
        if matches!(c, '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}') {
            // CRLF is a single grapheme. Empty rows still carry vertical space.
            emit(start.0..at, (position - start.1) as f32);
            start = (at + unit.len(), position);
            previous = None;
            preferred = None;
            fallback = None;
            continue;
        }
        if let Some(left) = previous
            && allowed(left, c)
        {
            fallback = Some((at, position));
            if !word(left) || !word(c) {
                preferred = fallback;
            }
        }
        let width: f64 = unit.chars().map(|ch| f64::from(advance(ch, size))).sum();
        while start.0 < at && position + width - start.1 > f64::from(limit) {
            let end = preferred
                .take()
                .or_else(|| fallback.take().filter(|p| p.0 > start.0))
                .unwrap_or((at, position));
            emit(start.0..end.0, (end.1 - start.1) as f32);
            start = end;
        }
        position += width;
        previous = Some(c);
    }
    if start.0 < text.len() {
        emit(start.0..text.len(), (position - start.1) as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::lines;

    #[test]
    fn wraps_before_whole_words_and_moves_punctuation_with_its_neighbor() {
        let text = "A BCD\n甲乙丙丁。\n甲乙丙（丁）\nabcdef\nword xyz";
        let mut result = Vec::new();
        lines(text, 1.0, 4.0, &|_, size| size, |range, _| result.push(&text[range]));
        assert_eq!(
            result,
            ["A ", "BCD", "甲乙丙", "丁。", "甲乙丙", "（丁）", "abcd", "ef", "word", " xyz"]
        );
    }
}
