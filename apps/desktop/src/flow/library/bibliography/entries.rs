//! Recognize entry boundaries before inspecting identifiers. A page is not a citation unit.
use super::{CancellationToken, Index, Key, Result, check};
use regex::Regex;

pub(super) struct Rules {
    heading: Regex,
    end: Regex,
    number: Regex,
    author: Regex,
    year: Regex,
    identifier: Regex,
}

struct Entry {
    start: usize,
    number: Option<u16>,
    follows: bool,
}

impl Rules {
    pub(super) fn new() -> Self {
        let person = r"(?:\p{Lu}(?:\.|[\p{L}’-]+)?\s+){1,4}\p{Lu}[\p{L}’-]+";
        let inverted = r"\p{Lu}[\p{L}’-]+,\s*\p{Lu}";
        Self {
            heading: Regex::new(r"(?i)^(?:[0-9]+[.)]?\s+)?(?:references|bibliography|参考文献)\s*[:：]?$").unwrap(),
            end: Regex::new(concat!(
                r"(?i)^(?:[0-9]+[.)]?\s+)?(?:appendi(?:x|ces)\b|supplement(?:ary)?\b|",
                r"acknowledg(?:e)?ments?\b|author biographies\b|abstract\b|introduction\b|附录|致谢|补充材料)"
            )).unwrap(),
            // A wrapped publication year such as "2014. Title" is not a new entry.
            number: Regex::new(r"^(?:\[([1-9][0-9]{0,3})\]|[1-9][0-9]{0,2}[.)]\s)\s*").unwrap(),
            author: Regex::new(&format!(
                r"^(?:{person}(?:(?:,\s*(?:and\s+)?|\s+and\s+){person})*(?:,?\s+et al)?|{inverted})\.\s+"
            )).unwrap(),
            year: Regex::new(r"(?:^|[\s,(])(?:18|19|20)[0-9]{2}[a-z]?(?:[.,;:)\s]|$)").unwrap(),
            // Consume the entire token, including invalid continuations, before validation.
            // In particular an unrecognized URL or longer suffix cannot yield a shorter ID.
            identifier: Regex::new(concat!(
                r#"(?i)(?:^|[\s(\[<“"])(?:(?:https?://(?:dx\.)?doi\.org/|doi:\s*)?"#,
                r"(10\.[0-9]{4,9}/\S+)|(?:arxiv:\s*|https?://arxiv\.org/(?:abs|pdf)/)(\S+))"
            )).unwrap(),
        }
    }

    // Require the entire author list, not a prefix ending in the next author's initial.
    // A lone title-cased phrase also needs a publication year immediately after it.
    fn author_fields<'a>(&self, entry: &'a str) -> Option<&'a str> {
        let authors = self.author.find(entry)?;
        let names = authors.as_str().trim_end().strip_suffix('.')?;
        let fields = &entry[authors.end()..];
        (names.contains(['.', ','])
            || names.contains(" and ")
            || self.year.find(fields).is_some_and(|year| year.start() == 0))
        .then_some(fields)
    }

    // A number alone can introduce ordinary prose. Require the candidate itself
    // to carry a bibliographic signature, not just its neighbor on the page.
    fn unheaded(&self, entry: &str, adjacent: bool) -> bool {
        if !adjacent && entry.contains('\n') {
            return false;
        }
        if self
            .identifier
            .find(entry)
            .is_some_and(|id| id.range() == (0..entry.len()))
        {
            return true;
        }
        let Some(fields) = self.author_fields(entry) else {
            return false;
        };
        // An identifier in the middle of a sentence is not a bibliographic field.
        self.identifier
            .find(fields)
            .is_some_and(|id| fields[..id.start()].trim_end().ends_with('.'))
            || (adjacent
                && self
                    .year
                    .find(fields)
                    .is_some_and(|year| year.start() == 0 || fields[..year.start()].contains('.')))
    }

    /// Keep one pending span so the first and last items of a continuation list
    /// can each use an adjacent increasing bracket number without copying text.
    pub(super) fn visit<'a>(
        &self,
        page: &'a str,
        cancel: &CancellationToken,
        mut visit: impl FnMut(&'a str),
    ) -> Result<()> {
        let mut inside = false;
        let mut pending: Option<Entry> = None;
        let mut offset = 0;
        for raw in page.split_inclusive('\n').chain(std::iter::once("")) {
            check(cancel)?;
            let line = raw.trim();
            let heading = self.heading.is_match(line);
            let end = raw.is_empty() || ((inside || pending.is_some()) && self.end.is_match(line));
            let marker = self.number.captures(line);
            let number = marker
                .as_ref()
                .and_then(|m| m.get(1)?.as_str().parse::<u16>().ok());
            // Unnumbered lines can wrap from title to DOI. Resolve them together
            // unless a new complete author field or an explicit separator intervenes.
            let new_author = inside
                && pending.as_ref().is_some_and(|entry| entry.number.is_none())
                && self.author_fields(line).is_some();
            let mut follows = false;
            if (heading || end || marker.is_some() || line.is_empty() || new_author)
                && let Some(previous) = pending.take()
            {
                follows = previous.number.is_some_and(|n| number == Some(n + 1));
                let entry = page[previous.start..offset].trim();
                if inside || self.unheaded(entry, previous.follows || follows) {
                    visit(entry);
                }
            }
            offset += raw.len();
            if heading || end {
                inside = heading;
            } else if let Some(marker) = marker {
                if inside || number.is_some() {
                    pending = Some(Entry {
                        start: offset - raw.trim_start().len() + marker[0].len(),
                        number,
                        follows,
                    });
                }
            } else if inside && pending.is_none() && !line.is_empty() {
                pending = Some(Entry {
                    start: offset - raw.trim_start().len(),
                    number: None,
                    follows: false,
                });
            }
        }
        Ok(())
    }

    /// Resolve whole fields through one catalog index. A disagreement inside one
    /// entry is not a second reference, and an ambiguous key cannot break a tie.
    pub(super) fn resolve<'a>(&self, index: &Index, entry: &'a str) -> Option<(usize, &'a str)> {
        let mut found = None;
        let mut record = |key: Key, literal: &'a str| {
            if let Some(owner) = index.keys.get(&key) {
                let pos = (*owner)?;
                if let Some((previous, _)) = found {
                    if previous != pos {
                        return None;
                    }
                } else {
                    found = Some((pos, literal));
                }
            }
            Some(())
        };
        for fields in self.identifier.captures_iter(entry) {
            if let Some(doi) = fields.get(1) {
                let literal = identifier(doi.as_str());
                record(Key::doi(literal)?, literal)?;
            } else if let Some(arxiv) = fields.get(2) {
                let literal = identifier(arxiv.as_str());
                // The label/resolver was consumed above; accept only a bare preprint ID.
                if literal.contains(':') || literal.starts_with("10.48550/") {
                    return None;
                }
                record(Key::arxiv(literal)?, literal)?;
            }
        }
        for field in entry.split(['.', '。', '!', '?', '“', '”', '"', '《', '》']) {
            let literal = field.trim().trim_end_matches([',', '，']);
            if let Some(key) = Key::title(literal) {
                record(key, literal)?;
            }
        }
        found
    }
}

fn identifier(token: &str) -> &str {
    let token = token.trim_end_matches(['.', ',', ';', '。', '，', '；', ']', '>', '”', '"']);
    if token.ends_with(')') && !token.contains('(') {
        &token[..token.len() - 1]
    } else {
        token
    }
}
