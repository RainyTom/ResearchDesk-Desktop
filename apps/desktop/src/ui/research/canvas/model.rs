use crate::desk::PaperInfo;
use rd_core::{Evidence, PaperId, ProjectId, Revision, Source, tr, trf};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

pub(super) type Id = u64;
pub(super) const LIMIT: f32 = 1_000_000.;

#[derive(Serialize, Deserialize)]
pub(super) enum Content {
    Idea(String),
    Paper { id: PaperId, title: String, sha: Option<Revision> },
    Evidence(Evidence),
}

impl Content {
    pub(super) fn paper(paper: &PaperInfo, project: ProjectId) -> Option<Self> {
        paper.projects.contains(&project).then(|| Self::Paper {
            id: paper.id,
            title: paper.title.clone(),
            sha: paper.sha,
        })
    }

    pub(super) fn text(&self) -> &str {
        match self {
            Self::Idea(text) => text,
            Self::Paper { title, .. } => title,
            Self::Evidence(evidence) => &evidence.excerpt,
        }
    }

    pub(super) fn anchor(&self) -> Option<Source> {
        match self {
            Self::Evidence(e) => Some(e.source.clone()),
            Self::Paper { sha: Some(sha), .. } => Some(Source::Pdf { sha: *sha, page: 1, boxes: vec![] }),
            _ => None,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Idea(_) => tr!("Idea", "想法"),
            Self::Paper { sha: None, .. } => tr!("Paper · No PDF", "论文 · 无 PDF"),
            Self::Paper { .. } => tr!("Paper", "论文"),
            Self::Evidence(e) if e.verified => tr!("Verified evidence", "已核验证据"),
            Self::Evidence(_) => tr!("Lead", "待核验线索"),
        }
    }

    pub(super) fn caption(&self) -> String {
        match self {
            Self::Idea(_) => tr!("Double-click to edit", "双击编辑").into(),
            Self::Paper { sha: Some(sha), .. } => format!("PDF  ·  {}", &sha.to_string()[..8]),
            Self::Paper { sha: None, .. } => tr!("Metadata only", "仅题录").into(),
            Self::Evidence(e) => location(&e.source),
        }
    }
}

pub(super) fn location(source: &Source) -> String {
    match source {
        Source::Pdf { page, sha, .. } => trf!("Page {page}  ·  {}", "第 {page} 页  ·  {}", &sha.to_string()[..8]),
        Source::Text { file, lines, .. } => {
            let name = file.path.as_path().file_name().unwrap_or_default().to_string_lossy();
            trf!("Lines {}–{}  ·  {name}", "第 {}–{} 行  ·  {name}", lines.start, lines.end)
        }
        Source::Run { id, lines, .. } => trf!("Run {}  ·  Lines {}–{}", "运行 {}  ·  第 {}–{} 行", &id.to_string()[..8], lines.start, lines.end),
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Card {
    pub at: [f32; 2],
    pub content: Arc<Content>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Map {
    pub cards: BTreeMap<Id, Card>,
    pub links: BTreeSet<(Id, Id)>,
}

impl Map {
    pub(super) fn connected(&self, a: Id, b: Id) -> bool {
        self.links.contains(&(a.min(b), a.max(b)))
    }
}

/// One reversible checkpoint per edit. Navigation and selection never displace it.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Book {
    pub version: u8,
    pub scope: String,
    pub map: Arc<Map>,
    pub previous: Option<Arc<Map>>,
}

impl Book {
    pub(super) fn new(scope: &str) -> Self {
        Self { version: 1, scope: scope.to_owned(), map: Arc::default(), previous: None }
    }

    pub(super) fn checkpoint(&mut self) -> &mut Map {
        self.previous = Some(self.map.clone());
        Arc::make_mut(&mut self.map)
    }

    pub(super) fn swap_previous(&mut self) {
        if let Some(previous) = &mut self.previous {
            std::mem::swap(&mut self.map, previous);
        }
    }

    pub(super) fn insert(&mut self, content: Content, at: [f32; 2]) -> Id {
        let id = self.map.cards.last_key_value().map_or(1, |(&id, _)| id + 1);
        self.checkpoint().cards.insert(id, Card { at, content: Arc::new(content) });
        id
    }

    pub(super) fn edit(&mut self, id: Id, text: String) {
        if let Some(card) = self.map.cards.get(&id)
            && let Content::Idea(original) = card.content.as_ref()
            && original != &text
        {
            self.checkpoint().cards.get_mut(&id).unwrap().content = Arc::new(Content::Idea(text));
        }
    }

    pub(super) fn toggle(&mut self, a: Id, b: Id) {
        if a == b || !self.map.cards.contains_key(&a) || !self.map.cards.contains_key(&b) {
            return;
        }
        let edge = (a.min(b), a.max(b));
        let map = self.checkpoint();
        if !map.links.remove(&edge) {
            map.links.insert(edge);
        }
    }

    pub(super) fn remove(&mut self, id: Id) {
        let map = self.checkpoint();
        map.cards.remove(&id);
        map.links.retain(|&(a, b)| a != id && b != id);
    }
}
