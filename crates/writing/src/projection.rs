//! Build copies never become editor originals. Every staged item is create-only and fingerprinted.
mod latex;
mod markdown;

use crate::{Manuscript, Mode, assets, manuscript::extension};
use biblatex::Bibliography;
use rd_core::{
    DeskError, Document, FileManifest, FileRef, PaperId, PortableAnchor, ProjectId, RelPath,
    Result, Revision, TaskId,
};
use rd_platform::{Roots, open_local_file, validate_local_dir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    ops::Range,
    path::{Path, PathBuf},
};

/// A record supplied by the library. No key generation or metadata guessing happens here.
#[derive(Clone, Copy)]
pub struct Reference<'a> {
    pub id: PaperId,
    pub key: &'a str,
    pub bibtex: &'a str,
    /// Includes earlier PDF versions still owned by this paper.
    pub versions: &'a [Revision],
}

fn pdf_owner<'a>(sha: Revision, papers: &'a [Reference<'_>]) -> Option<(PaperId, &'a str)> {
    let mut matches = papers.iter().filter(|paper| paper.versions.contains(&sha));
    let first = matches.next()?;
    if matches.any(|p| (p.id, p.key) != (first.id, first.key)) {
        return None;
    }
    Some((first.id, first.key))
}

fn reference_revision(key: &str, papers: &[Reference<'_>]) -> Result<Option<(PaperId, Revision)>> {
    let mut matches = papers.iter().filter(|p| p.key == key);
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    if matches.any(|p| p.id != first.id || p.bibtex != first.bibtex) {
        return Err(DeskError::Conflict(rd_core::trf!(
            "Citation key {key} matches multiple papers.",
            "引用键 {key} 指向多个文献条目"
        )));
    }
    Ok(Some((first.id, Revision::of(first.bibtex.as_bytes()))))
}

/// Review identity for the exact ordered manuscript and the subset of library records it used.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BuildIdentity {
    pub(crate) manuscript: Manuscript,
    citations: BTreeMap<String, Option<(PaperId, Revision)>>,
    pdfs: BTreeMap<Revision, (PaperId, String)>,
}

impl BuildIdentity {
    pub(crate) fn check(&self, papers: &[Reference<'_>]) -> Result<()> {
        for (key, original) in &self.citations {
            if reference_revision(key, papers)? != *original {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "The paper version for {key} changed. Assemble the manuscript again.",
                    "引用 {key} 的文献版本已改变，请重新合稿"
                )));
            }
        }
        for (sha, (id, key)) in &self.pdfs {
            if pdf_owner(*sha, papers) != Some((*id, key.as_str()))
                || !reference_revision(key, papers)?.is_some_and(|(owner, _)| owner == *id)
            {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "The association between the PDF version and citation key {key} changed. Check it again.",
                    "PDF 版本与引用键 {key} 的归属已变化，请重新核对"
                )));
            }
        }
        Ok(())
    }
}

/// Authorized roots, private data directory, editor versions and library metadata, borrowed for projection.
pub struct Revisions<'a> {
    pub roots: &'a Roots,
    pub data_root: &'a Path,
    pub expected: &'a [(FileRef, Revision)],
    pub papers: &'a [Reference<'a>],
}

/// A source-located reason why a copy is a draft, not a deliverable.
#[derive(Debug, Clone)]
pub struct Issue {
    pub file: FileRef,
    pub line: u32,
    pub message: String,
}

/// The private, revision-pinned copy presented for a single build or explicit export approval.
#[derive(Debug)]
pub struct BuildInput {
    pub directory: PathBuf,
    pub mode: Mode,
    pub sources: Vec<(FileRef, Revision)>,
    pub issues: Vec<Issue>,
    pub(crate) project: ProjectId,
    pub(crate) identity: BuildIdentity,
    pub(crate) files: Vec<(RelPath, PathBuf, Revision)>,
    pub(crate) has_citations: bool,
}

pub(crate) fn hash(path: &Path) -> Result<Revision> {
    Revision::reader(open_local_file(path)?)
}

fn private_child(parent: &Path, child: &str) -> Result<PathBuf> {
    let path = parent.join(child);
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    validate_local_dir(&path)
}

pub(crate) fn check_target(target: &Path) -> Result<()> {
    if !target.is_absolute() || target.file_name().is_none() {
        return Err(DeskError::Invalid(rd_core::tr!("Choose a new export folder.", "请指定一个全新的导出目录").into()));
    }
    validate_local_dir(
        target
            .parent()
            .ok_or_else(|| DeskError::Invalid(rd_core::tr!("The export folder has no parent directory.", "缺少导出父目录").into()))?,
    )?;
    match fs::symlink_metadata(target) {
        Ok(_) => Err(DeskError::Conflict(rd_core::tr!("The export destination already exists. Choose a different folder name.", "导出位置已存在，请更换目录名").into())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn check_sources(roots: &Roots, sources: &[(FileRef, Revision)]) -> Result<()> {
    for (file, expected) in sources {
        if hash(&roots.resolve(file)?)? != *expected {
            return Err(DeskError::Conflict(rd_core::trf!(
                "{} changed after assembly. Compare and assemble the manuscript again.",
                "{} 在合稿后改变，请重新比对并合稿",
                file.path
            )));
        }
    }
    Ok(())
}

impl BuildInput {
    pub(crate) fn ready(&self) -> Result<()> {
        if let Some(first) = self.issues.first() {
            return Err(DeskError::Invalid(rd_core::trf!(
                "{}, line {}: {}\nFix the issue and assemble the manuscript again.",
                "{} 第 {} 行：{}。请修正后重新合稿",
                first.file.path, first.line, first.message
            )));
        }
        Ok(())
    }

    /// Re-hash original sources and private copies just before using a permit.
    pub fn revalidate(&self, roots: &Roots) -> Result<()> {
        check_sources(roots, &self.sources)?;
        self.validate_copy()
    }

    /// Check current paper versions and key ownership again at approval time.
    pub fn check_library(&self, papers: &[Reference<'_>]) -> Result<()> {
        self.identity.check(papers)
    }

    pub(crate) fn validate_copy(&self) -> Result<()> {
        for (name, path, expected) in &self.files {
            if hash(path)? != *expected {
                return Err(DeskError::Conflict(rd_core::trf!(
                    "Build copy {name} changed. Assemble the manuscript again.",
                    "构建副本 {name} 已修改，请重新合稿"
                )));
            }
        }
        Ok(())
    }

    /// Preview an export to a new absolute target. Only the editable sources, bibliography and figures leave the cache.
    pub fn export_manifest(&self, target: PathBuf) -> Result<FileManifest> {
        self.ready()?;
        check_target(&target)?;
        self.validate_copy()?;
        Ok(FileManifest {
            target,
            files: self.files.clone(),
        })
    }

    fn write(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        let name = RelPath::new(name)?;
        let mut dir = self.directory.clone();
        if let Some(parent) = name.as_path().parent() {
            for item in parent.iter() {
                dir = private_child(
                    &dir,
                    item.to_str()
                        .ok_or_else(|| DeskError::Invalid(rd_core::tr!("Invalid dependency path.", "依赖路径无效").into()))?,
                )?;
            }
        }
        let path = self.directory.join(&name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(bytes)?;
        file.flush()?;
        self.files.push((name, path, Revision::of(bytes)));
        Ok(())
    }
}

struct Projection<'a> {
    roots: &'a Roots,
    manuscript: &'a Manuscript,
    papers: &'a [Reference<'a>],
    rejected: BTreeSet<String>,
    output: BuildInput,
    figures: BTreeMap<FileRef, String>,
    citations: BTreeMap<String, Vec<(FileRef, u32)>>,
    bibs: Vec<Bibliography>,
}

impl Projection<'_> {
    fn issue(&mut self, file: &FileRef, line: u32, reason: impl Into<String>) {
        self.output.issues.push(Issue {
            file: file.clone(),
            line,
            message: reason.into(),
        });
    }

    // A PDF locator is not an alias for a bibliography key, even after importing a new database.
    fn marker(&mut self, file: &FileRef, mark: &crate::Marker) -> bool {
        let PortableAnchor::Pdf { sha, key, .. } = &mark.anchor else {
            return true;
        };
        let message = match pdf_owner(*sha, self.papers) {
            Some((owner, actual))
                if actual == key
                    && matches!(reference_revision(key, self.papers), Ok(Some((id, _))) if id == owner) =>
            {
                self.output.identity.pdfs.insert(*sha, (owner, key.clone()));
                return true;
            }
            Some((_, actual)) => rd_core::trf!(
                "The PDF belongs to {actual}, not {key}. Check and correct both the inline citation and the source key.",
                "PDF 对应文献键 {actual}，与当前引用 {key} 的归属冲突。请确认后同时修正文中引用和出处键"
            ),
            None => rd_core::trf!("Could not uniquely match this PDF version to {key}. Link the correct version in Library first.", "无法唯一确认 PDF 版本属于 {key}，请先在文献库关联正确版本"),
        };
        self.rejected.insert(key.clone());
        self.issue(file, mark.line, message);
        false
    }

    fn cite(&mut self, key: &str, file: &FileRef, line: u32) {
        self.citations
            .entry(key.to_owned())
            .or_default()
            .push((file.clone(), line));
    }

    fn stage_figure(&mut self, file: &FileRef, raw: &str) -> Result<String> {
        let asset = assets::figure_ref(file, raw)?;
        if let Some(name) = self.figures.get(&asset) {
            return Ok(name.clone());
        }
        let (sha, image) = assets::load(self.roots, &asset)?;
        let name = format!("figures/{sha}.png");
        if !self.figures.values().any(|value| *value == name) {
            self.output.write(&name, &assets::png(image)?)?;
        }
        self.output.sources.push((asset.clone(), sha));
        self.figures.insert(asset, name.clone());
        Ok(name)
    }

    fn bibliography(&mut self, papers: &[Reference<'_>]) -> Result<()> {
        let mut bib = String::new();
        self.output.has_citations = !self.citations.is_empty();
        for (key, locations) in std::mem::take(&mut self.citations) {
            if self.rejected.contains(&key) {
                continue;
            }
            match reference_revision(&key, papers) {
                Ok(version) => {
                    self.output.identity.citations.insert(key.clone(), version);
                }
                Err(error) => {
                    for (file, line) in locations {
                        self.issue(&file, line, error.to_string());
                    }
                    continue;
                }
            }
            let mut chosen: Option<String> = None;
            let mut conflict = false;
            let mut consider = |record: &Bibliography| {
                let value = record.get(&key).and_then(|e| e.to_bibtex_string().ok());
                match value {
                    Some(value) if chosen.is_none() => chosen = Some(value),
                    other if other.is_none() || other != chosen => conflict = true,
                    _ => {}
                }
            };
            let mut invalid = false;
            for paper in papers.iter().filter(|paper| paper.key == key) {
                match Bibliography::parse(paper.bibtex) {
                    Ok(record) => consider(&record),
                    Err(_) => invalid = true,
                }
            }
            for b in &self.bibs {
                if b.get(&key).is_some() {
                    consider(b);
                }
            }
            if !conflict
                && !invalid
                && let Some(value) = chosen
            {
                bib.push_str(&value);
                bib.push_str("\n\n");
            } else {
                let reason = if conflict || invalid {
                    rd_core::tr!("Conflicting or malformed bibliography entry.", "文献条目冲突或格式错误")
                } else {
                    rd_core::tr!("No matching paper.", "没有匹配文献")
                };
                for (file, line) in locations {
                    self.issue(&file, line, rd_core::trf!("{key}: {reason}", "{key}：{reason}"));
                }
            }
        }
        self.output.write("references.bib", bib.as_bytes())
    }
}

fn apply(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for (range, replacement) in edits {
        if range.start < pos {
            continue;
        }
        out.push_str(&text[pos..range.start]);
        out.push_str(&replacement);
        pos = range.end;
    }
    out.push_str(&text[pos..]);
    out
}

/// Read originals through authorized roots, then create a new draft under the private exports directory.
/// An unresolved citation or figure yields a located issue and keeps the editable draft available.
pub fn project_manuscript(ms: &Manuscript, rev: Revisions<'_>) -> Result<BuildInput> {
    let main = ms
        .main
        .as_ref()
        .filter(|file| ms.chapters.contains(file))
        .ok_or_else(|| DeskError::Missing(rd_core::tr!("Add chapters and set the main file first.", "请先添加章节并指定主文件").into()))?;
    let mut docs = Vec::<Document>::new();
    let mut sources = Vec::new();
    for file in ms.files() {
        if file.root != main.root || Mode::for_file(file)? != ms.mode {
            return Err(DeskError::Denied(
                rd_core::tr!("Some documents use a different folder or mode. Select them again.", "合稿包含其他目录或模式的文档，请重新选择").into(),
            ));
        }
        let doc = rev.roots.read_text(file)?;
        let sha = doc
            .revision
            .ok_or_else(|| DeskError::Missing(rd_core::trf!("Save {} first.", "请先保存 {}", file.path)))?;
        if rev
            .expected
            .iter()
            .any(|(f, expected)| f == file && *expected != sha)
        {
            return Err(DeskError::Conflict(rd_core::trf!(
                "{} changed externally. Compare it with the version on disk first.",
                "{} 已由外部修改，请先与磁盘版本比对",
                file.path
            )));
        }
        sources.push((file.clone(), sha));
        docs.push(doc);
    }
    let root = rev.roots.validate_data_dir(rev.data_root)?;
    let directory = private_child(&root, "exports")?.join(TaskId::new().to_string());
    fs::create_dir(&directory)?;
    validate_local_dir(&directory)?;
    let mut ctx = Projection {
        roots: rev.roots,
        manuscript: ms,
        papers: rev.papers,
        rejected: BTreeSet::new(),
        output: BuildInput {
            directory,
            mode: ms.mode,
            sources,
            project: ms.project_id,
            files: Vec::new(),
            issues: Vec::new(),
            has_citations: false,
            identity: BuildIdentity {
                manuscript: ms.clone(),
                citations: BTreeMap::new(),
                pdfs: BTreeMap::new(),
            },
        },
        figures: BTreeMap::new(),
        citations: BTreeMap::new(),
        bibs: Vec::new(),
    };
    let (chapters, deps) = docs.split_at(ms.chapters.len());
    for doc in deps {
        if extension(&doc.file) == "bib" {
            match Bibliography::parse(&doc.text) {
                Ok(bib) => ctx.bibs.push(bib),
                Err(_) => ctx.issue(&doc.file, 1, rd_core::tr!("Conflicting BibTeX keys or unreadable entries.", "BibTeX 键冲突或内容无法解析")),
            }
        } else {
            let name = latex::relative(main, &doc.file)?;
            ctx.output.write(&name, doc.text.as_bytes())?;
        }
    }
    let body = match ms.mode {
        Mode::Markdown => markdown::combine(&mut ctx, chapters),
        Mode::Latex => latex::combine(&mut ctx, chapters, main)?,
    };
    ctx.output.write(ms.mode.main_name(), body.as_bytes())?;
    ctx.bibliography(rev.papers)?;
    if ms.mode == Mode::Latex
        && ctx.output.has_citations
        && body.contains("\\bibliographystyle{plain}")
        && !ctx
            .output
            .files
            .iter()
            .any(|(name, _, _)| name.as_path().as_os_str().eq_ignore_ascii_case("plain.bst"))
        && let Some(style) = crate::build::installed_plain()
    {
        ctx.output.write("plain.bst", &style)?;
    }
    Ok(ctx.output)
}
