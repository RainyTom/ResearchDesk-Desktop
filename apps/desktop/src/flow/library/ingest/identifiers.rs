use rd_library::{arxiv_id, normalize_doi};
use rd_reader::Line;
use regex::Regex;
use std::sync::LazyLock;

// Require the entire line, never a substring of a citation or another URL.
static STAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^arxiv:\s*([a-z0-9./-]+)(?:\s*\[[a-z.-]+\])?(?:\s*[0-9]{1,2}\s*[a-z]{3}\s*[0-9]{4})?$",
    )
    .unwrap()
});
static BODY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:\d+\.?\s*)?(?:abstract\b|introduction\b|references\b|bibliography\b|摘要|参考文献)",
    )
    .unwrap()
});

#[derive(Default)]
struct Identifiers {
    doi: Option<String>,
    arxiv: Option<String>,
    doi_conflict: bool,
    arxiv_conflict: bool,
}

impl Identifiers {
    fn record_arxiv(&mut self, id: String) {
        let Some(prev) = &self.arxiv else {
            self.arxiv = Some(id);
            return;
        };
        if prev.eq_ignore_ascii_case(&id) {
            return;
        }
        // Both inputs already passed arxiv_id, including its version grammar.
        let version_of = |long: &str, short: &str| {
            long.rsplit_once(['v', 'V'])
                .is_some_and(|(base, _)| base.eq_ignore_ascii_case(short))
        };
        if version_of(&id, prev) {
            self.arxiv = Some(id);
        } else if !version_of(prev, &id) {
            self.arxiv_conflict = true;
        }
    }

    fn record(&mut self, text: &str, metadata: bool) {
        let text = text.trim();
        if text.is_empty() || text.len() > 256 {
            return;
        }
        if let Some(doi) = normalize_doi(text) {
            if !doi.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._;()/:".contains(&b))
                || doi.contains("//")
                || doi.contains("/10.")
            {
                return;
            }
            if doi.starts_with("10.48550/arxiv.") {
                let Some(id) = arxiv_id(&doi) else { return };
                self.record_arxiv(id);
            }
            self.doi_conflict |= self.doi.as_ref().is_some_and(|old| *old != doi);
            self.doi = Some(doi);
        } else if let Some(stamp) = STAMP.captures(text) {
            if let Some(id) = arxiv_id(&stamp[1]) {
                self.record_arxiv(id);
            }
        } else if (metadata || text.contains("://")) && let Some(id) = arxiv_id(text) {
            self.record_arxiv(id);
        }
    }
}

pub(super) fn extract<'a>(
    metadata: Option<&str>,
    stem: Option<&str>,
    lines: impl IntoIterator<Item = &'a Line>,
) -> (String, String) {
    let mut ids = Identifiers::default();
    if let Some(text) = metadata {
        ids.record(text, true);
    }
    if let Some(stem) = stem
        && let Some(id) = arxiv_id(stem)
        && id == stem
    {
        ids.record_arxiv(id);
    }
    let mut margin: Vec<&rd_reader::Glyph> = Vec::new();
    let mut header = true;
    for line in lines {
        let [left, top, _, _] = line.bounds.0;
        if header && top < 2800 {
            header = !BODY.is_match(line.text.trim_start());
            if header {
                ids.record(&line.text, false);
            }
        }
        // The rotated arXiv stamp is split across horizontal lines. Recover
        // only the outer strip, using glyph origins in bottom-to-top order.
        if left < 800 {
            margin.extend(line.glyphs.iter().filter(|g| g.bounds.0[2] <= 800));
        }
    }
    if !margin.is_empty() {
        margin.sort_unstable_by_key(|g| std::cmp::Reverse(g.baseline));
        let stamp: String = margin.iter().map(|g| g.ch).collect();
        if stamp.contains('[')
            && let Some(captures) = STAMP.captures(stamp.trim())
            && let Some(id) = arxiv_id(&captures[1])
        {
            ids.record_arxiv(id);
        }
    }
    if ids.arxiv_conflict {
        ids.arxiv = None;
        if ids.doi.as_deref().is_some_and(|doi| doi.starts_with("10.48550/arxiv.")) {
            ids.doi = None;
        }
    }
    if ids.doi_conflict {
        ids.doi = None;
    }
    (ids.doi.unwrap_or_default(), ids.arxiv.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_core::Rect10000;

    fn line(top: u16, text: &str) -> Line {
        Line {
            bounds: Rect10000([1000, top, 7000, top + 100]),
            glyphs: vec![],
            text: text.into(),
        }
    }

    #[test]
    fn reads_rotated_arxiv_stamp_without_treating_body_text_as_metadata() {
        let lines: Vec<_> = "arXiv:1603.09320v4[cs.DS]21Aug2018"
            .bytes()
            .enumerate()
            .rev()
            .map(|(i, byte)| {
                let ch = char::from(byte);
                let baseline = 7500 - i as u16 * 100;
                let bounds = Rect10000([300, baseline - 80, 480, baseline]);
                Line {
                    bounds,
                    glyphs: vec![rd_reader::Glyph { ch, bounds, baseline, size_pt: 16.0 }],
                    text: ch.to_string(),
                }
            })
            .collect();
        assert_eq!(extract(None, None, &lines).1, "1603.09320v4");
    }

    #[test]
    fn keeps_printed_version_with_an_unversioned_resolver() {
        let lines = [line(600, "arXiv:1603.09320v4 [cs.DS] 21 Aug 2018")];
        let (doi, id) = extract(
            Some("https://doi.org/10.48550/arXiv.1603.09320"),
            None,
            &lines,
        );
        assert_eq!(doi, "10.48550/arxiv.1603.09320");
        assert_eq!(id, "1603.09320v4");
    }

    #[test]
    fn keeps_only_unambiguous_document_identifiers() {
        let lines = [
            line(100, "DOI: 10.1234/ABC.123"),
            line(200, "https://doi.org/10.1234/abc.123"),
        ];
        let (doi, id) = extract(None, Some("2301.12345v2"), &lines);
        assert_eq!(doi, "10.1234/abc.123");
        assert_eq!(id, "2301.12345v2");
        let (doi, id) = extract(Some("doi:10.5678/other"), None, &lines);
        assert!(doi.is_empty() && id.is_empty());
        for other in ["2301.12345v3", "2101.22222"] {
            let (doi, id) = extract(Some("10.48550/arXiv.2301.12345v2"), Some(other), &[]);
            assert!(doi.is_empty() && id.is_empty());
        }
    }

    #[test]
    fn rejects_private_names_citations_body_and_reference_lines() {
        let lines = [
            line(200, "See https://doi.org/10.1234/cited"),
            line(300, "[1] arXiv:2301.12345v1"),
            line(400, "DOI: 10.1234/path?key=secret"),
            line(500, "arXiv:2301.12345v0"),
            line(600, "References"),
            line(700, "DOI: 10.1234/cited"),
            line(800, "arXiv:2301.12345"),
        ];
        for name in [
            "private-2101.12345",
            "2101.12345 draft",
            "2101.12345.pdf",
            "private",
        ] {
            let (doi, id) = extract(Some("Comment on arXiv:2101.12345"), Some(name), &lines);
            assert!(doi.is_empty() && id.is_empty());
        }
        let body = [line(5500, "DOI: 10.5678/cited")];
        assert!(extract(None, None, &body).0.is_empty());
    }
}
