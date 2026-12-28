use super::{Index, Pairs, Signal};
use rd_library::Catalog;
use std::{borrow::Cow, cmp::Reverse};

mod titles;

const NEIGHBORS: usize = 6;

#[derive(Clone, Copy)]
enum Kind {
    Tag,
    Category,
    Author,
    Term,
}

struct Feature<'a> {
    kind: Kind,
    name: &'a str,
    members: Cow<'a, [usize]>,
}

fn useful(key: &str) -> bool {
    key.chars().take(81).count() <= 80
        && key.chars().any(char::is_alphabetic)
        && !matches!(
            key,
            "all"
                | "default"
                | "general"
                | "misc"
                | "other"
                | "others"
                | "unknown"
                | "uncategorized"
                | "unfiled"
                | "inbox"
                | "paper"
                | "papers"
                | "research"
                | "article"
                | "articles"
                | "read"
                | "unread"
                | "review"
                | "survey"
                | "methods"
                | "论文"
                | "论文精读"
                | "文献"
                | "全部"
                | "默认"
                | "通用"
                | "其他"
                | "其它"
                | "未分类"
                | "收件箱"
                | "已读"
                | "未读"
                | "待精读"
                | "已略读"
                | "已精读"
                | "综述"
        )
}

/// Keep the rarest spelling per kind and at most two distinct title fragments.
/// The features arrive in rarity order, independent of map iteration order.
#[derive(Clone, Default)]
struct Vote<'a> {
    score: u32,
    author: Option<&'a str>,
    tag: Option<&'a str>,
    category: Option<&'a str>,
    terms: [Option<&'a str>; 2],
}

impl<'a> Vote<'a> {
    fn add(&mut self, feature: &Feature<'a>) {
        let (slot, weight) = match feature.kind {
            Kind::Author => (&mut self.author, 4),
            Kind::Tag => (&mut self.tag, 3),
            Kind::Category => (&mut self.category, 1),
            Kind::Term if self.terms[0].is_none() => (&mut self.terms[0], 1),
            Kind::Term => (&mut self.terms[1], 1),
        };
        if slot.is_none() {
            *slot = Some(feature.name);
            self.score += weight * (64 - feature.members.len() as u32);
        }
    }

    fn supported(&self) -> bool {
        self.author.is_some()
            || self.tag.is_some()
            || self.category.is_some()
            || self.terms[1].is_some()
            || self.terms[0].is_some_and(titles::distinctive)
    }

    fn append(&self, signals: &mut Vec<Signal>) {
        if let Some(author) = self.author {
            signals.push(Signal::Author(author.to_owned()));
        }
        if let Some(tag) = self.tag {
            signals.push(Signal::Tag(tag.to_owned()));
        }
        if let Some(category) = self.category {
            signals.push(Signal::Category(category.to_owned()));
        }
        for term in self.terms.iter().flatten() {
            signals.push(Signal::Term((*term).to_owned()));
        }
    }
}

pub(super) fn connect(book: &Catalog, index: &Index, shared: &[bool], pairs: &mut Pairs) {
    let count = shared.iter().filter(|&&ok| ok).count();
    if count < 2 {
        return;
    }
    // Discard broad postings before expanding a single neighborhood. Categories
    // are especially broad; a folder containing most of the library is not a topic.
    let limit = (count / 4).clamp(2, 32);
    let terms = titles::postings(book, shared, limit);
    let mut features = Vec::new();
    for (kind, map, cap) in [
        (Kind::Author, &index.author_postings, 32),
        (Kind::Tag, &index.tag_postings, limit),
        (
            Kind::Category,
            &index.folder_postings,
            (count / 6).clamp(2, 12),
        ),
    ] {
        for (key, posting) in map {
            if posting.papers.len() < 2 || !useful(key) {
                continue;
            }
            let members = if count == shared.len() || posting.papers.iter().all(|&p| shared[p]) {
                Cow::Borrowed(posting.papers.as_slice())
            } else {
                Cow::Owned(
                    posting
                        .papers
                        .iter()
                        .copied()
                        .filter(|&p| shared[p])
                        .take(cap + 1)
                        .collect(),
                )
            };
            if (2..=cap).contains(&members.len()) {
                features.push(Feature {
                    kind,
                    name: &posting.display,
                    members,
                });
            }
        }
    }
    for term in terms.values() {
        if (2..=limit).contains(&term.papers.len()) {
            features.push(Feature {
                kind: Kind::Term,
                name: &term.name,
                members: Cow::Borrowed(&term.papers),
            });
        }
    }
    if features.is_empty() {
        return;
    }
    features.sort_unstable_by_key(|f| (f.members.len(), f.name));
    let mut rows = vec![Vec::new(); shared.len()];
    for feature in &features {
        for &member in feature.members.iter() {
            rows[member].push(feature);
        }
    }

    // A single reusable score row, reset only at touched positions. Reciprocal
    // choices cap both endpoints, including a hub in many different small postings.
    let mut scores = vec![Vote::default(); shared.len()];
    let mut touched = Vec::new();
    let mut picks = vec![Vec::new(); shared.len()];
    let mut best = Vec::with_capacity(NEIGHBORS);
    for (a, row) in rows.iter().enumerate() {
        for feature in row {
            for &b in feature.members.iter() {
                if a == b {
                    continue;
                }
                if scores[b].score == 0 {
                    touched.push(b);
                }
                scores[b].add(feature);
            }
        }
        for &b in &touched {
            let vote = &scores[b];
            if !vote.supported() {
                continue;
            }
            if let Some(signals) = pairs.get_mut(&(a.min(b), a.max(b))) {
                if a < b {
                    vote.append(signals);
                }
                continue;
            }
            let key = (Reverse(vote.score), index.ids[b], b);
            let slot = best.partition_point(|prior| *prior < key);
            if slot < NEIGHBORS {
                best.truncate(NEIGHBORS - 1);
                best.insert(slot, key);
            }
        }
        for (_, _, b) in best.drain(..) {
            if b > a {
                picks[a].push(b);
            } else if picks[b].contains(&a) {
                scores[b].append(pairs.entry((b, a)).or_default());
            }
        }
        for b in touched.drain(..) {
            scores[b] = Vote::default();
        }
    }
}
