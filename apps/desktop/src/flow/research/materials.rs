//! Resolve explicit grants to immutable text. No workspace-wide result enters the prompt directly.
use super::{Choices, Project};
use crate::desk::{Desk, PaperInfo};
use rd_core::*;
use rd_platform::{Roots, open_local_file};
use rd_research::{Context, Goal, Material, build_context, project_links};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use tokio_util::sync::CancellationToken;

/// One selected, one-based inclusive range. `end == 0` means through the last line.
#[derive(Clone, Debug)]
pub(crate) struct Range {
    pub file: FileRef,
    pub start: u32,
    pub end: u32,
    pub editable: bool,
    pub shared_revision: Option<Revision>,
}

impl Range {
    pub fn label(&self) -> std::borrow::Cow<'_, str> {
        let path = self.file.path.as_path();
        if self.shared_revision.is_some() {
            path.file_name().unwrap_or_default().to_string_lossy()
        } else {
            path.to_string_lossy()
        }
    }

    pub fn new(file: FileRef) -> Self {
        Self {
            file,
            start: 1,
            end: 0,
            editable: false,
            shared_revision: None,
        }
    }
}

/// A private note can be shared explicitly as one revision, not as continuing directory access.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct SharedNote {
    pub file: FileRef,
    pub sha: Revision,
}

pub(crate) struct Available {
    pub label: String,
    pub file: FileRef,
    pub sha: Revision,
    pub linked: bool,
    pub shared: bool,
}

/// Handles are scoped to a project when a job is launched, not when it completes.
#[derive(Clone)]
pub(crate) struct Sources {
    pub store: Store,
    pub roots: Roots,
    pub key: String,
    pub project: ProjectId,
    pub(super) focus: Option<crate::flow::focus::Filter>,
    project_name: String,
    library: String,
    search_scope: String,
    vault: RootId,
    dirs: Vec<(RootId, PathBuf)>,
    pdfs: BTreeMap<Revision, PathBuf>,
}

fn conflict() -> DeskError {
    DeskError::Conflict(
        tr!(
            "The source version, content or project changed. Refresh and review the materials.",
            "来源版本、内容或课题归属已变化，请刷新材料后重新核对"
        )
        .into(),
    )
}

fn lines(text: &str, range: LineSpan) -> Result<&str> {
    if range.start == 0 || range.end < range.start {
        return Err(conflict());
    }
    let mut start = None;
    let mut offset = 0;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let n = (i + 1) as u32;
        if n == range.start {
            start = Some(offset);
        }
        offset += line.len();
        if n == range.end {
            return Ok(text[start.ok_or_else(conflict)?..offset].trim_end_matches('\n'));
        }
    }
    Err(DeskError::Invalid(
        tr!(
            "The selection exceeds the document. Adjust the line range.",
            "选定行超出文档范围，请调整起止行号"
        )
        .into(),
    ))
}

fn text_evidence(doc: &Document, start: u32, end: u32) -> Result<Evidence> {
    let end = if end == 0 {
        doc.text.lines().count() as u32
    } else {
        end
    };
    let span = LineSpan { start, end };
    Ok(Evidence {
        id: EvidenceId::new(),
        verified: false,
        excerpt: lines(&doc.text, span)?.to_owned(),
        source: Source::Text {
            file: doc.file.clone(),
            sha: doc.revision.ok_or_else(conflict)?,
            lines: span,
        },
    })
}

fn pdf_page(sha: Revision, page: u32, text: String) -> Evidence {
    Evidence {
        id: EvidenceId::new(),
        verified: false,
        excerpt: text,
        source: Source::Pdf {
            sha,
            page,
            boxes: vec![Rect10000([0, 0, 10000, 10000])],
        },
    }
}

impl Sources {
    pub fn from_desk(cx: &Desk) -> Self {
        let library = format!("{}/library", cx.workspace_key());
        Self {
            store: cx.store.clone(),
            roots: cx.roots.clone(),
            project: cx.project_id,
            focus: cx.focus.active().then(|| cx.focus.clone()),
            project_name: cx.project_name.clone(),
            key: cx.key(),
            search_scope: crate::flow::library::search_scope(&library),
            library,
            vault: cx.vault_id,
            dirs: cx.project_roots.clone(),
            pdfs: cx
                .papers
                .iter()
                .filter_map(|p| Some((p.sha?, p.pdf.clone()?)))
                .collect(),
        }
    }

    fn shares(&self) -> Result<Vec<SharedNote>> {
        Ok(self
            .store
            .get(Table::Session, &self.key, "research-shares")?
            .unwrap_or_default())
    }

    /// Read only the granted version; callers must not route this document to an editor.
    pub fn shared_document(&self, share: &SharedNote) -> Result<Document> {
        if !self.shares()?.contains(share) {
            return Err(conflict());
        }
        self.read_shared(share)
    }

    fn read_shared(&self, share: &SharedNote) -> Result<Document> {
        if share.file.root != self.vault || !rd_library::is_note(&share.file.path) {
            return Err(conflict());
        }
        let doc = self.roots.read_text(&share.file).map_err(|_| conflict())?;
        if doc.revision != Some(share.sha) {
            return Err(conflict());
        }
        Ok(doc)
    }

    /// Share only the exact linked page; selection and disclosure in the destination remain separate.
    pub fn share(&self, destination: String, share: SharedNote) -> Result<()> {
        let doc = self.document(&share.file)?;
        if doc.revision != Some(share.sha)
            || !project_links(&doc.text)?.contains(&self.project_name)
        {
            return Err(conflict());
        }
        let mut shares: Vec<SharedNote> = self
            .store
            .get(Table::Session, &destination, "research-shares")?
            .unwrap_or_default();
        shares.retain(|s| s.file != share.file);
        shares.push(share);
        self.store
            .put(Table::Session, &destination, "research-shares", &shares)
    }

    /// Catalog rows are only hints. A file and its authoritative YAML are rechecked before disclosure.
    pub fn notes(&self) -> Result<Vec<Available>> {
        let shared = self.shares()?;
        let mut list = Vec::new();
        for note in self
            .store
            .list::<rd_library::Note>(Table::Document, &self.library)?
        {
            if !note.online || note.diagnostic.is_some() {
                continue;
            }
            let file = FileRef {
                root: self.vault,
                path: note.path,
            };
            let shared = shared
                .iter()
                .any(|s| s.file == file && s.sha == note.revision);
            let links = match project_links(&note.preview) {
                Ok(links) => links,
                Err(_) => {
                    let Ok(d) = self.roots.read_text(&file) else {
                        continue;
                    };
                    if d.revision != Some(note.revision) {
                        continue;
                    }
                    let Ok(links) = project_links(&d.text) else {
                        continue;
                    };
                    links
                }
            };
            let linked = links.contains(&self.project_name);
            if !file.path.as_path().starts_with("论文精读") && !linked && !shared {
                continue;
            }
            let label = if shared && !linked {
                note.title
            } else {
                format!("{} · {}", note.title, file.path)
            };
            list.push(Available {
                label,
                file,
                sha: note.revision,
                linked,
                shared,
            });
        }
        list.sort_by(|a, b| b.linked.cmp(&a.linked).then_with(|| a.label.cmp(&b.label)));
        Ok(list)
    }

    pub fn pick(&self, root: RootId) -> Result<Range> {
        let (_, path) = self
            .dirs
            .iter()
            .find(|(id, _)| *id == root)
            .ok_or_else(conflict)?;
        let path_selected = rfd::FileDialog::new()
            .set_title(tr!(
                "Choose a text file in a linked code folder",
                "选择本课题工程中的文本文件"
            ))
            .set_directory(path)
            .pick_file()
            .ok_or(DeskError::Cancelled)?;
        let rel = path_selected.strip_prefix(path).map_err(|_| {
            DeskError::Denied(
                tr!(
                    "Select a file inside a linked code folder.",
                    "只能选择绑定工程内的文件"
                )
                .into(),
            )
        })?;
        let file = FileRef {
            root,
            path: RelPath::new(rel)?,
        };
        self.roots.resolve(&file)?;
        Ok(Range::new(file))
    }

    pub fn document(&self, file: &FileRef) -> Result<Document> {
        if file.root == self.vault {
            if !rd_library::is_note(&file.path) {
                return Err(conflict());
            }
        } else if !self.dirs.iter().any(|(id, _)| *id == file.root)
            || !rd_lab::source_allowed(&file.path)
        {
            return Err(DeskError::Denied(
                tr!("Choose source code linked to this project. Credentials, logs and generated files cannot be sent as source code.", "请选择本课题已绑定工程中的源码；凭据、日志和生成物不能作为源码发送").into(),
            ));
        }
        let doc = self.roots.read_text(file)?;
        if file.root == self.vault {
            if !crate::flow::library::noted::belongs(
                &doc.text,
                file.path.as_path().starts_with("论文精读"),
                Some(&self.project_name),
            )? && !self
                .shares()?
                .iter()
                .any(|s| s.file == *file && Some(s.sha) == doc.revision)
            {
                return Err(DeskError::Denied(
                    tr!(
                        "The document is outside this project or this version has not been shared.",
                        "文档未归入当前课题，或尚未分享此版本"
                    )
                    .into(),
                ));
            }
        }
        Ok(doc)
    }

    pub fn selection(&self, range: &Range) -> Result<(Document, Evidence)> {
        let doc = if let Some(sha) = range.shared_revision {
            if range.editable {
                return Err(DeskError::Denied(
                    tr!(
                        "Documents shared by other projects are read-only.",
                        "其他课题分享的文档只读"
                    )
                    .into(),
                ));
            }
            self.shared_document(&SharedNote {
                file: range.file.clone(),
                sha,
            })?
        } else if range.editable {
            self.editable_document(&range.file)?
        } else {
            self.document(&range.file)?
        };
        let e = text_evidence(&doc, range.start, range.end)?;
        Ok((doc, e))
    }

    pub fn editable_document(&self, file: &FileRef) -> Result<Document> {
        let doc = self.document(file)?;
        if doc.file.root == self.vault {
            let links = project_links(&doc.text)?;
            if !links.contains(&self.project_name)
                && (!links.is_empty() || !doc.file.path.as_path().starts_with("论文精读"))
            {
                return Err(DeskError::Denied(
                    tr!(
                        "Documents shared by other projects are read-only.",
                        "其他课题分享的文档只读"
                    )
                    .into(),
                ));
            }
        }
        Ok(doc)
    }

    fn page(&self, sha: Revision, n: u32) -> Result<String> {
        self.store
            .get::<String>(
                Table::Session,
                &self.search_scope,
                &rd_library::page_key(sha, n, false),
            )?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                DeskError::Missing(trf!(
                    "Page {n} has not been extracted. Open and index the paper first.",
                    "第 {n} 页原文尚未提取，请先打开论文并建立索引"
                ))
            })
    }

    /// Check code, text and run facts against the original, not the stale editor or index buffer.
    pub fn verify<'a>(
        &self,
        sources: impl IntoIterator<Item = &'a Evidence>,
    ) -> Result<Vec<std::fs::File>> {
        let mut checked = BTreeSet::new();
        let mut pinned = Vec::new();
        for e in sources {
            match &e.source {
                Source::Text {
                    file,
                    sha,
                    lines: span,
                } => {
                    let doc = self.document(file)?;
                    if doc.revision != Some(*sha)
                        || !lines(&doc.text, *span)?.contains(e.excerpt.trim_end_matches('\n'))
                    {
                        return Err(conflict());
                    }
                }
                Source::Run { .. } => {
                    let actual = crate::flow::lab::verify_run(&self.store, &self.key, &e.source)?;
                    if !e.verified || actual.trim() != e.excerpt.trim() {
                        return Err(conflict());
                    }
                }
                Source::Pdf { sha, .. } if checked.insert(*sha) => {
                    let archived = self.store.object_path(*sha);
                    let path = if archived.is_file() {
                        &archived
                    } else {
                        self.pdfs.get(sha).ok_or_else(|| {
                            DeskError::Missing(
                                tr!("This PDF version is not linked. Relink the original in Library.", "未绑定这一版本的 PDF，请从文献页重新关联原件").into(),
                            )
                        })?
                    };
                    let file = open_local_file(path)?;
                    if Revision::reader(&file)? != *sha {
                        return Err(conflict());
                    }
                    // Keep the Windows read-only sharing handle alive across all approved page calls.
                    pinned.push(file);
                }
                Source::Pdf { .. } => {}
            }
        }
        Ok(pinned)
    }

    /// Local run bindings never authorize a network send. Independently recheck ownership,
    /// outcome, drift and exact bytes for any logs underlying a selected summary.
    pub fn verify_derived(&self, context: &Context) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for item in &context.items {
            let runs = item.derived_runs.as_ref().ok_or_else(|| {
                DeskError::Denied(tr!("Cannot verify the excerpt’s underlying sources. Local viewing only until the source markers are fixed.", "无法核实选段的衍生来源，仅可本地查看，请修复原文标记").into())
            })?;
            for source in runs {
                if seen.insert(source) {
                    crate::flow::lab::verify_run(&self.store, &self.key, source)?;
                }
            }
        }
        Ok(())
    }

    fn search(
        &self,
        prefs: &Project,
        papers: &[PaperInfo],
        term: &str,
        out: &mut Vec<Material>,
    ) -> Result<()> {
        if !prefs.local || term.trim().is_empty() {
            return Ok(());
        }
        let mut remaining = 8;
        let term = term.trim();
        let pattern = term.to_lowercase();
        let mut shares = if prefs.notes.is_empty() {
            Vec::new()
        } else {
            self.shares()?
        };
        shares.retain(|share| prefs.notes.contains(&share.file));
        let note_scope = crate::flow::library::project_note_search_scope(&self.key);
        let project_hits = self.store.search(&note_scope, term, 128)?;
        let publication_hits = self.store.search(&self.search_scope, term, 128)?;
        for (key, _) in project_hits.into_iter().chain(publication_hits) {
            let fields = key.split(':').collect::<Vec<_>>();
            let hit = match fields.as_slice() {
                ["page", sha, page, "original"] => {
                    let sha: Revision = sha.parse()?;
                    let Ok(n) = page.parse::<u32>() else {
                        continue;
                    };
                    if !papers.iter().any(|p| p.sha == Some(sha)) {
                        continue;
                    }
                    let text = self.page(sha, n)?;
                    let Some(line) = text.lines().find(|s| s.to_lowercase().contains(&pattern))
                    else {
                        continue;
                    };
                    Material::hit(self.project, pdf_page(sha, n, line.to_owned()))
                }
                ["note", id] => {
                    let Some(note) =
                        self.store
                            .get::<rd_library::Note>(Table::Document, &self.library, id)?
                    else {
                        continue;
                    };
                    if !note.online {
                        continue;
                    }
                    let file = FileRef {
                        root: self.vault,
                        path: note.path,
                    };
                    if !prefs.notes.contains(&file) {
                        continue;
                    }
                    let doc = self.document(&file)?;
                    if doc.revision != Some(note.revision) {
                        return Err(conflict());
                    }
                    let Some(i) = doc
                        .text
                        .lines()
                        .position(|s| s.to_lowercase().contains(&pattern))
                    else {
                        continue;
                    };
                    shares.retain(|share| share.file != doc.file);
                    let e = text_evidence(&doc, i as u32 + 1, i as u32 + 1)?;
                    Material::hit(self.project, e).in_document(&doc)?
                }
                ["paper", id, "note"] => {
                    let id: PaperId = id.parse()?;
                    let Some(file) = papers
                        .iter()
                        .find(|p| p.id == id)
                        .and_then(|p| p.report.as_ref())
                    else {
                        continue;
                    };
                    if !prefs.notes.contains(file) {
                        continue;
                    }
                    let doc = self.document(file)?;
                    let Some(i) = doc
                        .text
                        .lines()
                        .position(|s| s.to_lowercase().contains(&pattern))
                    else {
                        continue;
                    };
                    shares.retain(|share| share.file != doc.file);
                    let e = text_evidence(&doc, i as u32 + 1, i as u32 + 1)?;
                    Material::hit(self.project, e).in_document(&doc)?
                }
                _ => continue,
            };
            out.push(hit);
            remaining -= 1;
            if remaining == 0 {
                return Ok(());
            }
        }
        for share in shares {
            // An invalidated grant never contributes stale or replacement content.
            let Ok(doc) = self.read_shared(&share) else {
                continue;
            };
            let Some(i) = doc
                .text
                .lines()
                .position(|s| s.to_lowercase().contains(&pattern))
            else {
                continue;
            };
            let e = text_evidence(&doc, i as u32 + 1, i as u32 + 1)?;
            out.push(Material::hit(self.project, e).in_document(&doc)?);
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
        Ok(())
    }

    /// Assemble explicit selections first, then hits ranked by the library within the approved set.
    pub fn collect(
        &self,
        prefs: &Project,
        choices: &Choices,
        papers: &[PaperInfo],
        cancel: &CancellationToken,
    ) -> Result<Context> {
        let mut materials = Vec::new();
        let mut totals = BTreeMap::new();
        if choices.pages {
            if choices.goal != Goal::Notes
                || !choices.evidence.is_empty()
                || !choices.files.is_empty()
                || !choices.term.trim().is_empty()
            {
                return Err(DeskError::Invalid(
                    tr!("Page extraction uses selected PDFs only. Clear other selections, files and search terms.", "逐页提证仅使用勾选的 PDF，请清空其他选区、文件及检索词").into(),
                ));
            }
            for paper in papers {
                let missing = || {
                    DeskError::Missing(trf!(
                        "Open and index the original for “{}” first.",
                        "《{}》缺少原文索引，请先打开原件并建立索引",
                        paper.title
                    ))
                };
                let sha = paper.sha.ok_or_else(missing)?;
                let numbers: Vec<u32> = self
                    .store
                    .get(
                        Table::Session,
                        &self.search_scope,
                        &format!("page:{sha}:pages"),
                    )?
                    .filter(|v: &Vec<u32>| !v.is_empty())
                    .ok_or_else(missing)?;
                if let Some(total) = self.store.get::<u32>(
                    Table::Session,
                    &self.library,
                    &format!("page:{sha}:total"),
                )? {
                    totals.insert(sha, total);
                }
                for page in numbers {
                    if cancel.is_cancelled() {
                        return Err(DeskError::Cancelled);
                    }
                    let text = self.page(sha, page)?;
                    materials.push(Material::page(self.project, pdf_page(sha, page, text)));
                }
            }
            if materials.is_empty() {
                return Err(DeskError::Missing(
                    tr!(
                        "Select a paper with indexed full text first.",
                        "请先选择已建立原文索引的论文"
                    )
                    .into(),
                ));
            }
        } else {
            for e in &choices.evidence {
                let item = Material::selection(self.project, e.clone());
                materials.push(if let Source::Text { file, .. } = &e.source {
                    item.in_document(&self.document(file)?)?
                } else {
                    item
                });
            }
            for range in &choices.files {
                if cancel.is_cancelled() {
                    return Err(DeskError::Cancelled);
                }
                let (doc, e) = self.selection(range)?;
                let item = if range.editable {
                    Material::editable(self.project, e)
                } else {
                    Material::selection(self.project, e)
                };
                materials.push(item.in_document(&doc)?);
            }
            self.search(prefs, papers, &choices.term, &mut materials)?;
        }
        let mut context = build_context(self.project, &materials, &choices.query)?;
        context.papers = papers
            .iter()
            .map(|p| (p.key.clone(), p.title.clone()))
            .collect();
        context.page_counts = totals;
        if context.items.is_empty() && context.papers.is_empty() && !choices.term.trim().is_empty()
        {
            return Err(DeskError::Missing(
                tr!("No matches in authorized materials. Change the search terms or select a source manually.", "已授权材料中没有匹配结果，请更换关键词或手动选择来源").into(),
            ));
        }
        if choices.goal == Goal::Analyse
            && !context
                .items
                .iter()
                .any(|i| matches!(i.evidence.source, Source::Run { .. }))
        {
            return Err(DeskError::Missing(
                tr!(
                    "Select verified run evidence in Experiments first.",
                    "请先从实验页选择核验过的运行证据"
                )
                .into(),
            ));
        }
        self.verify(context.items.iter().map(|i| &i.evidence))?;
        Ok(context)
    }
}
