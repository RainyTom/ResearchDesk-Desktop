use super::{Job, chosen_file};
use crate::desk::Desk;
use rd_core::*;
use rd_platform::open_local_file;
use rd_writing::{Candidate, bind};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// A user-selected location is a lookup hint, never proof of verification or a permanent read permit.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub anchor: PortableAnchor,
    pub source: Source,
    pub local_log: Option<PathBuf>,
}

pub(crate) struct Location {
    pub binding: Binding,
    pub excerpt: String,
}

pub(crate) fn pdf_key<'a>(cx: &'a Desk, history: &super::Owners, sha: Revision) -> Option<&'a str> {
    let recorded = history.get(&sha);
    if recorded == Some(&None) {
        return None;
    }
    let mut owners = cx
        .papers
        .iter()
        .filter(|p| p.sha == Some(sha) || recorded == Some(&Some(p.id)));
    let paper = owners.next()?;
    if owners.next().is_some()
        || cx
            .papers
            .iter()
            .any(|p| p.key == paper.key && p.id != paper.id)
    {
        return None;
    }
    Some(&paper.key)
}

pub(crate) fn source_key<'a>(
    cx: &'a Desk,
    history: &super::Owners,
    source: &Source,
) -> Option<&'a str> {
    let Source::Pdf { sha, .. } = source else {
        return None;
    };
    pdf_key(cx, history, *sha)
}

pub(crate) fn anchor_caption(anchor: &PortableAnchor) -> String {
    match anchor {
        PortableAnchor::Pdf {
            key, page, boxes, ..
        } => trf!("{key} · Page {page} · Selections: {}", "{key} · 第 {page} 页 · {} 处选区", boxes.len()),
        PortableAnchor::Text { name, lines, .. } => {
            trf!("{name} · Lines {}–{}", "{name} · 第 {}–{} 行", lines.start, lines.end)
        }
        PortableAnchor::Run {
            id, stream, lines, ..
        } => {
            let channel = match stream {
                Stream::Stdout => tr!("Standard output", "标准输出").to_owned(),
                Stream::Stderr => tr!("Standard error", "错误输出").to_owned(),
                Stream::Artifact(path) => path.to_string(),
            };
            trf!(
                "Run {id} · {channel} · Lines {}–{}",
                "运行 {id} · {channel} · 第 {}–{} 行",
                lines.start, lines.end
            )
        }
    }
}

fn matches(anchor: &PortableAnchor, source: &Source) -> bool {
    match (anchor, source) {
        (
            PortableAnchor::Pdf {
                sha, page, boxes, ..
            },
            Source::Pdf {
                sha: s,
                page: p,
                boxes: b,
            },
        ) => (sha, page, boxes) == (s, p, b),
        (
            PortableAnchor::Text { sha, lines, .. },
            Source::Text {
                sha: s, lines: l, ..
            },
        ) => (sha, lines) == (s, l),
        (
            PortableAnchor::Run {
                id,
                stream,
                sha,
                lines,
            },
            Source::Run {
                id: i,
                stream: st,
                sha: s,
                lines: l,
            },
        ) => (id, stream, sha, lines) == (i, st, s, l),
        _ => false,
    }
}

pub(crate) fn locate(cx: &Desk, links: &[Binding], anchor: &PortableAnchor) -> Option<Binding> {
    if let Some(link) = links
        .iter()
        .find(|item| &item.anchor == anchor && matches(anchor, &item.source))
    {
        return Some(link.clone());
    }
    let mut candidates = cx.evidence.iter().filter(|e| matches(anchor, &e.source));
    let source = if let Some(e) = candidates.next() {
        if candidates.any(|other| other.source != e.source) {
            return None;
        }
        e.source.clone()
    } else if let PortableAnchor::Pdf {
        sha, page, boxes, ..
    } = anchor
        && cx.papers.iter().any(|p| p.sha == Some(*sha))
    {
        Source::Pdf {
            sha: *sha,
            page: *page,
            boxes: boxes.clone(),
        }
    } else {
        return None;
    };
    Some(Binding {
        anchor: anchor.clone(),
        source,
        local_log: None,
    })
}

fn run_identity(path: &Path, stream: &Stream) -> Result<(RunId, Stream)> {
    let relative = match stream {
        Stream::Stdout => PathBuf::from("stdout.log"),
        Stream::Stderr => PathBuf::from("stderr.log"),
        Stream::Artifact(name) => Path::new("artifacts").join(name),
    };
    let err = || {
        DeskError::Conflict(trf!(
            "Choose <run ID>/{} from the original run. A matching filename alone isn’t enough.",
            "请选择原运行目录 <运行 ID>/{}，不可只按文件名替换",
            relative.display()
        ))
    };
    if !path.ends_with(&relative) {
        return Err(err());
    }
    let parent = path
        .ancestors()
        .nth(relative.components().count())
        .ok_or_else(err)?;
    let raw = parent
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(err)?;
    Ok((raw.parse::<RunId>().map_err(|_| err())?, stream.clone()))
}

fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    open_local_file(path)?.read_to_end(&mut data)?;
    Ok(data)
}

/// The reader validates the actual page count; the object store pins only a matching PDF.
/// Standalone log jumps revalidate the whole log, not merely the displayed rows.
pub(crate) fn rebind(
    cx: &Desk,
    ctx: &egui::Context,
    anchor: PortableAnchor,
    path: PathBuf,
) -> Result<Job<Location>> {
    let store = cx.store.clone();
    let roots = cx.roots.clone();
    let note = if matches!(&anchor, PortableAnchor::Text { .. }) {
        Some(chosen_file(cx, &path)?)
    } else {
        None
    };
    Ok(Job::blocking(cx, ctx, move || {
        let mut local_log = None;
        let evidence = match &anchor {
            PortableAnchor::Pdf { sha, .. } => {
                let _guard = open_local_file(&path)?;
                let worker = rd_reader::PdfWorker::new()?;
                let info = worker.open(&path, Some(*sha), None)?;
                let value = bind(
                    &anchor,
                    Candidate::Pdf {
                        sha: info.sha,
                        pages: info.pages,
                    },
                )?;
                if store.put_object(&path)? != *sha {
                    return Err(DeskError::Conflict(tr!("The PDF changed while its source was being recorded.", "PDF 在固定来源时已改变").into()));
                }
                value
            }
            PortableAnchor::Text { .. } => {
                let file = note.ok_or_else(|| DeskError::Missing(tr!("Select the original note first.", "请先选择原笔记").into()))?;
                let bytes = read_bytes(&roots.resolve(&file)?)?;
                bind(
                    &anchor,
                    Candidate::Text {
                        file: &file,
                        bytes: &bytes,
                    },
                )?
            }
            PortableAnchor::Run { stream, .. } => {
                let (id, stream) = run_identity(&path, stream)?;
                let bytes = read_bytes(&path)?;
                let result = bind(
                    &anchor,
                    Candidate::Run {
                        id,
                        stream: &stream,
                        bytes: &bytes,
                    },
                )?;
                local_log = Some(path);
                result
            }
        };
        Ok(Location {
            binding: Binding {
                anchor,
                source: evidence.source,
                local_log,
            },
            excerpt: evidence.excerpt,
        })
    }))
}
