use rd_core::{DeskError, Document, FileRef, ManuscriptId, ProjectId, RelPath, Result, RootId};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Source syntax; native TeX files always live outside the vault.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Markdown,
    Latex,
}

impl Mode {
    /// Classify a source or auxiliary file without reading it.
    pub fn for_file(file: &FileRef) -> Result<Self> {
        match extension(file).as_str() {
            "md" => Ok(Self::Markdown),
            "tex" | "bib" | "sty" | "cls" | "bst" => Ok(Self::Latex),
            _ => Err(DeskError::Invalid(
                rd_core::tr!(
                    "Choose a Markdown chapter, TeX manuscript or typesetting dependency.",
                    "请选择 Markdown 章节、TeX 稿件或排版依赖"
                )
                .into(),
            )),
        }
    }

    pub(crate) fn main_name(self) -> &'static str {
        match self {
            Self::Markdown => "main.md",
            Self::Latex => "main.tex",
        }
    }
}

pub(crate) fn extension(file: &FileRef) -> String {
    file.path
        .as_path()
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// A project-local ordered list of source references, never a second copy of the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manuscript {
    pub id: ManuscriptId,
    pub project_id: ProjectId,
    pub mode: Mode,
    pub chapters: Vec<FileRef>,
    pub main: Option<FileRef>,
    pub dependencies: Vec<FileRef>,
}

impl Manuscript {
    /// Start an empty ordering, without creating files or directories.
    pub fn new(project_id: ProjectId, mode: Mode) -> Self {
        Self {
            id: ManuscriptId::new(),
            project_id,
            mode,
            chapters: Vec::new(),
            main: None,
            dependencies: Vec::new(),
        }
    }

    /// Register a chapter or an explicitly selected dependency; TeX inputs must share a root.
    pub fn add(&mut self, file: FileRef) -> Result<()> {
        if Mode::for_file(&file)? != self.mode {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "The file type does not match the manuscript mode.",
                    "合稿模式与文件类型不一致"
                )
                .into(),
            ));
        }
        if self.files().any(|other| other.root != file.root) {
            return Err(DeskError::Denied(
                rd_core::tr!("All files must be in the same authorized folder. Create a separate manuscript.", "一份合稿只能包含同一授权目录内的文件，请另建合稿").into(),
            ));
        }
        if self.files().any(|other| other == &file) {
            return Ok(());
        }
        if matches!(extension(&file).as_str(), "md" | "tex") {
            if self.main.is_none() {
                self.main = Some(file.clone());
            }
            self.chapters.push(file);
        } else {
            self.dependencies.push(file);
        }
        Ok(())
    }

    /// All explicitly selected input files in processing order.
    pub fn files(&self) -> impl Iterator<Item = &FileRef> {
        self.chapters.iter().chain(&self.dependencies)
    }

    /// Move a chapter between zero-based positions without changing files on disk.
    pub fn move_chapter(&mut self, from: usize, to: usize) -> Result<()> {
        if from >= self.chapters.len() || to >= self.chapters.len() {
            return Err(DeskError::Invalid(
                rd_core::tr!("The chapter position changed.", "章节位置已改变").into(),
            ));
        }
        let chapter = self.chapters.remove(from);
        self.chapters.insert(to, chapter);
        if self.mode == Mode::Markdown {
            self.main = self.chapters.first().cloned();
        }
        Ok(())
    }

    /// Unlink a file; the original and its editor buffer are untouched.
    pub fn remove(&mut self, file: &FileRef) {
        self.chapters.retain(|chapter| chapter != file);
        self.dependencies.retain(|dep| dep != file);
        if self.main.as_ref() == Some(file) {
            self.main = self.chapters.first().cloned();
        }
    }
}

/// Construct a draft with create-only semantics. No filename is inferred for an existing file.
pub fn new_document(
    root: RootId,
    project: &str,
    name: &str,
    mode: Mode,
    entry: bool,
) -> Result<Document> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\']) || project.contains(['/', '\\']) {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "Enter a single file name and a valid project name.",
                "请填写单个文件名和合法课题名"
            )
            .into(),
        ));
    }
    let path = match mode {
        Mode::Markdown => {
            RelPath::new(project)?;
            let stem = name.strip_suffix(".md").unwrap_or(name);
            RelPath::new(
                Path::new("论文写作")
                    .join(project)
                    .join(format!("{stem}.md")),
            )?
        }
        Mode::Latex => RelPath::new(format!("{}.tex", name.strip_suffix(".tex").unwrap_or(name)))?,
    };
    let text = match mode {
        Mode::Markdown => format!("---\ntype: writing\nstatus: draft\nproject: '{}'\n---\n\n# {}\n\n", project.replace('\'', "''"), name.trim_end_matches(".md")),
        Mode::Latex if entry => "\\documentclass{ctexart}\n\\usepackage{graphicx}\n\\begin{document}\n\n\\bibliographystyle{plain}\n\\bibliography{references}\n\\end{document}\n".to_owned(),
        Mode::Latex => "\\section{}\n".to_owned(),
    };
    Ok(Document {
        file: FileRef { root, path },
        text,
        revision: None,
        bom: false,
        crlf: false,
    })
}

/// Return an insertion for a library key; never interpolate TeX control or grouping characters.
pub fn insert_citation(key: &str, mode: Mode) -> Result<String> {
    if key.is_empty()
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:.+-/".contains(c))
    {
        return Err(DeskError::Invalid(
            rd_core::tr!(
                "The citation key is empty or unsafe to insert. Check it in Library.",
                "引用键为空或不适合直接插入，请在文献库中核对"
            )
            .into(),
        ));
    }
    Ok(match mode {
        Mode::Markdown => format!("[@{key}]"),
        Mode::Latex => format!("\\cite{{{key}}}"),
    })
}
