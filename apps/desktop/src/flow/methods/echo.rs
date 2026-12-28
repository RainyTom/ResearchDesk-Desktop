//! Literal matches only. Build once per frozen selection, not once per reply or UI frame.
use std::collections::{BTreeMap, HashSet};

const WINDOW: usize = 32;
const STEP: usize = 8;

#[derive(Default)]
pub(super) struct EchoIndex(BTreeMap<usize, HashSet<Box<[u8]>>>);

impl EchoIndex {
    pub(super) fn new<'a>(bodies: impl Iterator<Item = &'a str>) -> Self {
        let mut index = Self::default();
        for body in bodies {
            // Any literal extract of WINDOW + STEP - 1 bytes contains a full indexed window,
            // even when the extract starts mid-sentence or includes multi-byte characters.
            variants(body, |value| {
                if (8..WINDOW).contains(&value.len()) && body.contains(char::is_whitespace) {
                    index.insert(value.as_bytes());
                }
                for window in value.as_bytes().windows(WINDOW).step_by(STEP) {
                    index.insert(window);
                }
            });
            let ends = ['.', '!', '?', ';', '\n', '\r', '。', '！', '？', '；'];
            for part in body.split_inclusive(ends) {
                let sentence = part.trim().trim_end_matches(ends).trim_end();
                if !(4..WINDOW + STEP - 1).contains(&sentence.len()) {
                    continue;
                }
                // Do not censor isolated vocabulary such as “References” or “AI”.
                if sentence.is_ascii()
                    && !sentence.contains(char::is_whitespace)
                    && !sentence.contains('_')
                    && sentence.len() < 16
                {
                    continue;
                }
                // Keep the terminator on very short imperatives instead of matching part of a word.
                let sentence = if sentence.len() < 8 {
                    if sentence == part.trim() {
                        continue;
                    }
                    part.trim()
                } else {
                    sentence
                };
                variants(sentence, |value| {
                    index.insert(&value.as_bytes()[..value.len().min(WINDOW)])
                });
            }
        }
        index
    }

    fn insert(&mut self, bytes: &[u8]) {
        let group = self.0.entry(bytes.len()).or_default();
        if !group.contains(bytes) {
            group.insert(bytes.into());
        }
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        // At most one linear pass for each populated length, independent of source size.
        self.0.iter().rev().any(|(&length, fragments)| {
            text.as_bytes()
                .windows(length)
                .any(|window| fragments.contains(window))
        })
    }
}

fn variants(text: &str, mut include: impl FnMut(&str)) {
    include(text);
    if text.bytes().any(|b| matches!(b, b'"' | b'\\' | 0..=31)) {
        let quoted = serde_json::to_string(text).expect("UTF-8 string");
        let inner = &quoted[1..quoted.len() - 1];
        include(inner);
        let nested = serde_json::to_string(inner).expect("UTF-8 string");
        include(&nested[1..nested.len() - 1]);
    }
}
