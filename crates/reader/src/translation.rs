use rd_core::{BlockId, BlockRequest, DeskError, Result, Revision, RouteSnapshot, TaskId};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{Block, PageLayout};

mod language;
mod review;
pub use language::TargetLanguage;

/// Explicit source-term to approved rendering. Unmatched terms never leave the project.
pub type Glossary = BTreeMap<String, String>;

/// Parses one `source=translation` per line without guessing malformed entries.
pub fn parse_glossary(text: &str) -> Result<Glossary> {
    let mut terms = Glossary::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let bad = || {
            DeskError::Invalid(rd_core::trf!(
                "Glossary line {}: use term=translation with a unique term.",
                "术语表第 {} 行：请使用不重复的 原词=译法",
                index + 1
            ))
        };
        let (word, translation) = line.split_once('=').ok_or_else(bad)?;
        if word.trim().is_empty()
            || translation.trim().is_empty()
            || terms
                .insert(word.trim().into(), translation.trim().into())
                .is_some()
        {
            return Err(bad());
        }
    }
    Ok(terms)
}

/// Exact cache identity. Endpoint and credential revisions are part of the frozen route.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct TranslationKey {
    pub block: BlockId,
    pub route: RouteSnapshot,
    pub source_language: String,
    pub target_language: String,
    pub prompt_version: u32,
    pub glossary: Revision,
}

fn terms_for(text: &str, glossary: &Glossary) -> Vec<(String, String)> {
    glossary
        .iter()
        .filter(|(term, _)| !term.is_empty() && text.contains(term.as_str()))
        .map(|(term, rendering)| (term.clone(), rendering.clone()))
        .collect()
}

impl TranslationKey {
    fn matches(&self, other: &Self) -> bool {
        if self.route.kind != rd_core::ProviderKind::ManagedGguf || self.route.weights.is_none() {
            return self == other;
        }
        // The managed process binds a fresh loopback port on each restart; the authenticated
        // weights and provider revision, not that transient port, identify its translations.
        self.block == other.block
            && self.source_language == other.source_language
            && self.target_language == other.target_language
            && self.prompt_version == other.prompt_version
            && self.glossary == other.glossary
            && self.route.kind == other.route.kind
            && self.route.provider_id == other.route.provider_id
            && self.route.model_id == other.route.model_id
            && self.route.revision == other.route.revision
            && self.route.weights == other.route.weights
            && self.route.workspace == other.route.workspace
    }
    fn new(
        block: BlockId,
        route: &RouteSnapshot,
        terms: &[(String, String)],
        language: TargetLanguage,
    ) -> Self {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for (a, b) in terms {
            for s in [a, b] {
                hash.update((s.len() as u64).to_be_bytes());
                hash.update(s.as_bytes());
            }
        }
        Self {
            block,
            route: route.clone(),
            source_language: "en".into(),
            target_language: language.prompt().into(),
            prompt_version: 1,
            glossary: Revision(hash.finalize().into()),
        }
    }
}

/// A persisted translation or an explicitly flagged response that failed span checks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Translation {
    pub id: TaskId,
    pub key: TranslationKey,
    pub page: u32,
    pub original: String,
    pub text: String,
    /// Internal sentence ends, in UTF-8 bytes of (original, restored translation).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sentence_boundaries: Vec<(usize, usize)>,
    pub terms: Vec<(String, String)>,
    pub manual_version: u32,
    pub needs_review: bool,
    #[serde(default)]
    pub reported_model: Option<String>,
    pub created_ms: u64,
}

fn residual_marker(text: &str) -> Option<&str> {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"⟦RD[0-9]+⟧").expect("constant placeholder expression")
    });
    if !text.contains('⟦') {
        return None;
    }
    MARKER.find(text).map(|m| m.as_str())
}

impl Translation {
    /// Only these records are eligible for automatic projection and resume.
    pub fn complete(&self) -> bool {
        !self.needs_review && !self.text.trim().is_empty() && residual_marker(&self.text).is_none()
    }
}

/// History keeps old routes and manual revisions accessible without reusing stale results.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(transparent)]
pub struct TranslationCache {
    history: Vec<Translation>,
    #[serde(skip)]
    index: HashMap<BlockId, Vec<usize>>,
    #[serde(skip)]
    language: TargetLanguage,
}

impl<'de> Deserialize<'de> for TranslationCache {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Ok(Self::from(Vec::<Translation>::deserialize(d)?))
    }
}

impl From<Vec<Translation>> for TranslationCache {
    fn from(mut rows: Vec<Translation>) -> Self {
        rows.sort_by_key(|r| (r.created_ms, r.manual_version));
        let mut cache = Self::default();
        for row in rows {
            cache.insert(row);
        }
        cache
    }
}

impl TranslationCache {
    /// Returns the active view, independent of persisted history and the UI locale.
    pub fn language(&self) -> TargetLanguage {
        self.language
    }

    /// Switches the view without rebuilding the index or touching outstanding requests.
    pub fn set_language(&mut self, target: TargetLanguage) {
        self.language = target;
    }

    /// Adds a finished or review-required record, retaining its exact source profile.
    pub fn insert(&mut self, record: Translation) {
        let indexes = self.index.entry(record.key.block).or_default();
        if indexes.iter().any(|&i| self.history[i].id == record.id) {
            return;
        }
        indexes.push(self.history.len());
        self.history.push(record);
    }

    /// Lists even incompatible versions, newest first, solely for the history viewer.
    pub fn versions(&self, block: BlockId) -> impl Iterator<Item = &Translation> {
        self.index
            .get(&block)
            .into_iter()
            .flatten()
            .rev()
            .map(|&i| &self.history[i])
    }

    /// Returns latest exact-profile record. Call `complete` before displaying as a translation.
    pub fn current(
        &self,
        block: &Block,
        route: &RouteSnapshot,
        glossary: &Glossary,
    ) -> Option<&Translation> {
        if !self.index.contains_key(&block.id) {
            return None;
        }
        let key = TranslationKey::new(
            block.id,
            route,
            &terms_for(&block.text, glossary),
            self.language,
        );
        self.versions(block.id).find(|v| v.key.matches(&key))
    }

    /// Provides all stored records in chronological order for browsing earlier configurations.
    pub fn history(&self) -> &[Translation] {
        &self.history
    }
}

/// One approval unit per paragraph. Only `request` and matched terms enter the prompt builder.
#[derive(Clone, Debug)]
pub struct TranslationJob {
    pub key: TranslationKey,
    pub request: BlockRequest,
    pub terms: Vec<(String, String)>,
    pub page: u32,
    pub original: String,
}

pub(super) static SPANS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"https?://[^\s<>]+|\$\$[^$\n]+\$\$|\$[^$\n]+\$|\\\([^\n]*?\\\)|\\\[[^\n]*?\\\]",
        r"|\[\s*\d+(?:\s*[,;–—-]\s*\d+)*\s*\]|(?:[a-zA-Z]\w*\s*=\s*[-+\w^*/().]+)",
        r"|[+−-]?\d+(?:[,.]\d+)*(?:[eE][+-]?\d+)?%?"
    ))
    .expect("constant span expression")
});

fn protect(text: &str, id: BlockId, target_language: String) -> BlockRequest {
    use std::fmt::Write as _;
    let protected: Vec<_> = SPANS.find_iter(text).map(|m| m.range()).collect();
    let mut spans = Vec::with_capacity(protected.len());
    let mut masked = String::with_capacity(text.len());
    let mut end = 0;
    let mut mask = |start: usize, stop: usize| {
        masked.push_str(&text[end..start]);
        let _ = write!(masked, "⟦RD{}⟧", spans.len());
        spans.push(text[start..stop].to_owned());
        end = stop;
    };
    // Zero-width placeholders are optional correspondence hints. Every real protected
    // span is nonempty and retains its original order and strict validation.
    let mut remaining = protected.iter().peekable();
    for stop in crate::align::sentence_ends(text, &protected) {
        while let Some(span) = remaining.next_if(|r| r.end <= stop) {
            mask(span.start, span.end);
        }
        mask(stop, stop);
    }
    for span in remaining {
        mask(span.start, span.end);
    }
    masked.push_str(&text[end..]);
    BlockRequest {
        id,
        text: masked,
        protected_spans: spans,
        target_language,
    }
}

fn restore(request: &BlockRequest, reply: &str) -> Option<(String, Vec<(usize, usize)>)> {
    let spans = &request.protected_spans;
    let mut required = spans.iter().enumerate().filter(|(_, s)| !s.is_empty());
    let mut tail = reply.trim();
    let mut text = String::with_capacity(tail.len());
    let mut plain_start = 0;
    let mut boundaries = Vec::new();
    let mut exact = spans.iter().any(String::is_empty);
    let mut masked = request.text.as_str();
    let (mut source_end, mut seen) = (0, 0);
    while let Some((plain, tag)) = tail.split_once("⟦RD") {
        let (digits, rest) = tag.split_once('⟧')?;
        if digits.starts_with('+') || (digits.starts_with('0') && digits.len() > 1) {
            return None;
        }
        let index = digits.parse::<usize>().ok()?;
        let span = spans.get(index)?;
        text.push_str(plain);
        if !span.is_empty() {
            // Validate joined plain text, so an optional marker cannot hide an invented URL
            // or formula by splitting it in two. Real values must still occur exactly once.
            if required.next()?.0 != index || SPANS.is_match(&text[plain_start..]) {
                return None;
            }
            text.push_str(span);
            plain_start = text.len();
        }

        exact &= index == seen;
        if exact {
            // Walk the already-approved input in lockstep to recover original byte offsets
            // without storing a second position table on each queued job.
            let marker = &tail[plain.len()..tail.len() - rest.len()];
            let (before, after) = masked.split_once(marker)?;
            source_end += before.len() + span.len();
            masked = after;
            if span.is_empty() {
                boundaries.push((source_end, text.len()));
            }
        }
        seen += 1;
        tail = rest;
    }
    text.push_str(tail);
    if required.next().is_some() || SPANS.is_match(&text[plain_start..]) || text.trim().is_empty() {
        return None;
    }
    if !exact || seen != spans.len() {
        boundaries.clear();
    }
    Some((text, boundaries))
}

impl TranslationJob {
    /// Creates a Simplified Chinese request on a one-based page.
    pub fn new(block: &Block, page: u32, route: &RouteSnapshot, glossary: &Glossary) -> Self {
        Self::for_language(block, page, route, glossary, TargetLanguage::default())
    }

    /// Freezes the selected original, one-based page, target and terms before disclosure.
    pub fn for_language(
        block: &Block,
        page: u32,
        route: &RouteSnapshot,
        glossary: &Glossary,
        language: TargetLanguage,
    ) -> Self {
        let terms = terms_for(&block.text, glossary);
        let key = TranslationKey::new(block.id, route, &terms, language);
        let request = protect(&block.text, block.id, key.target_language.clone());
        Self {
            key,
            request,
            terms,
            page,
            original: block.text.clone(),
        }
    }

    fn record(&self, text: String, manual_version: u32, needs_review: bool) -> Translation {
        Translation {
            id: TaskId::new(),
            key: self.key.clone(),
            page: self.page,
            original: self.original.clone(),
            sentence_boundaries: Vec::new(),
            terms: self.terms.clone(),
            manual_version,
            text,
            needs_review,
            reported_model: None,
            created_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        }
    }

    /// Rejects missing, repeated, modified or newly invented numbers, citations, formulas and URLs.
    pub fn finish(&self, reply: &str) -> Translation {
        match restore(&self.request, reply) {
            Some((text, boundaries)) => {
                let mut record = self.record(text, 0, false);
                if crate::align::valid_boundaries(&record.original, &record.text, &boundaries) {
                    record.sentence_boundaries = boundaries;
                }
                record
            }
            None => self.record(reply.to_owned(), 0, true),
        }
    }

    /// Retains a distinct user correction. Automatic checks are not relabeled as human proofing.
    pub fn correct(&self, text: &str, cache: &TranslationCache) -> Result<Translation> {
        if self.key.target_language != cache.language().prompt() {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "The target language changed. Reopen the paragraph to proofread it.",
                    "目标语言已改变，请重新打开段落校译。"
                )
                .into(),
            ));
        }
        let text = text.trim();
        if text.is_empty() {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "The revised translation cannot be empty.",
                    "校译内容不能为空"
                )
                .into(),
            ));
        }
        if let Some(marker) = residual_marker(text) {
            return Err(DeskError::Invalid(rd_core::trf!(
                "Replace or remove the placeholder {marker} before saving the translation.",
                "译文中仍有占位符 {marker}，请替换或删除后再保存。"
            )));
        }
        let mut versions = cache.versions(self.key.block)
            .filter(|r| r.key.matches(&self.key))
            .peekable();
        let current = versions.peek().copied();
        let n = versions.map(|r| r.manual_version).max().unwrap_or(0);
        let mut corrected = self.record(text.to_owned(), n + 1, false);
        if let Some(previous) = current
            && previous.page == self.page
            && previous.original == self.original
            && previous.text == text
            && previous.complete()
            && crate::align::valid_boundaries(&self.original, text, &previous.sentence_boundaries)
        {
            corrected.sentence_boundaries.clone_from(&previous.sentence_boundaries);
        }
        Ok(corrected)
    }
}

/// A proofread draft is bound to its original block and configuration, not the current pointer.
pub struct ProofreadDraft {
    original: TranslationJob,
    glossary: Glossary,
    pub text: String,
}

impl ProofreadDraft {
    /// Freeze the exact paragraph, route and term settings shown when the editor opened.
    pub fn open(
        block: &Block,
        page: u32,
        route: &RouteSnapshot,
        glossary: &Glossary,
        cache: &TranslationCache,
    ) -> Self {
        let original = TranslationJob::for_language(block, page, route, glossary, cache.language());
        let text = cache
            .versions(block.id)
            .find(|r| r.key.matches(&original.key))
            .map_or_else(String::new, |r| {
                if r.needs_review {
                    r.review_candidate().unwrap_or_default()
                } else {
                    r.text.clone()
                }
            });
        Self {
            original,
            glossary: glossary.clone(),
            text,
        }
    }

    /// Refuse to commit against a different selection, a new model endpoint or a changed glossary.
    pub fn save(
        &self,
        block: &Block,
        page: u32,
        route: &RouteSnapshot,
        glossary: &Glossary,
        cache: &TranslationCache,
    ) -> Result<Translation> {
        if self.original.key.block != block.id
            || self.original.page != page
            || &self.original.key.route != route
            || &self.glossary != glossary
        {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "The paragraph or translation settings changed. Select the paragraph again.",
                    "校译段落或翻译配置已改变，请重新选择要校译的段落"
                )
                .into(),
            ));
        }
        self.original.correct(&self.text, cache)
    }
}

/// What the user explicitly selected to translate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    Selection,
    Document,
}

/// Immutable page set; `current` is one-based. The selection has priority over the visible page.
pub struct Selection<'a> {
    pub pages: &'a [Arc<PageLayout>],
    pub current: u32,
    pub selected: Option<BlockId>,
    pub extent: Extent,
    pub cache: &'a TranslationCache,
}

/// Builds a deduplicated, resumable queue, omitting protected graphics and successful exact hits.
pub fn plan_translation(
    scope: Selection<'_>,
    route: &RouteSnapshot,
    glossary: &Glossary,
) -> Vec<TranslationJob> {
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    for page in scope.pages {
        if scope.extent != Extent::Document && page.page != scope.current {
            continue;
        }
        for b in &page.blocks {
            if !b.translatable()
                || (scope.extent == Extent::Selection && scope.selected != Some(b.id))
                || !seen.insert(b.id)
                || scope
                    .cache
                    .current(b, route, glossary)
                    .is_some_and(Translation::complete)
            {
                continue;
            }
            jobs.push(TranslationJob::for_language(
                b,
                page.page,
                route,
                glossary,
                scope.cache.language(),
            ));
        }
    }
    jobs.sort_by_key(|j| {
        (
            Some(j.request.id) != scope.selected,
            j.page != scope.current,
            j.page,
        )
    });
    jobs
}

/// Request-only projection for callers that retain their own metadata.
pub fn queue_translation(
    scope: Selection<'_>,
    route: RouteSnapshot,
    glossary: Glossary,
) -> Vec<BlockRequest> {
    plan_translation(scope, &route, &glossary)
        .into_iter()
        .map(|j| j.request)
        .collect()
}
