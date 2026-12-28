//! Version-aware link captions. Resolution and access checks belong to `open_source`.

use egui::{RichText, Ui};
use rd_core::{tr, trf, LineSpan, Source, Stream};

fn lines(span: &LineSpan) -> String {
    if span.start == span.end {
        trf!("Line {}", "第 {} 行", span.start)
    } else {
        trf!("Lines {}–{}", "第 {}–{} 行", span.start, span.end)
    }
}

/// Return true only when the user activates this exact source. The owner must pass
/// the original `Source` to `open_source` rather than resolving the displayed name.
pub fn link(ui: &mut Ui, source: &Source) -> bool {
    let (caption, version) = match source {
        Source::Pdf { sha, page, .. } => {
            (trf!("Original · Page {page}", "原文 · 第 {page} 页"), sha)
        }
        Source::Text {
            file,
            sha,
            lines: span,
        } => {
            let path = file.path.as_path();
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            (format!("{name} · {}", lines(span)), sha)
        }
        Source::Run {
            stream,
            sha,
            lines: span,
            ..
        } => {
            let stream = match stream {
                Stream::Stdout => tr!("Standard output", "标准输出").to_owned(),
                Stream::Stderr => tr!("Standard error", "错误输出").to_owned(),
                Stream::Artifact(file) => file.as_path().display().to_string(),
            };
            (
                trf!("Run · {stream} · {}", "运行 · {stream} · {}", lines(span)),
                sha,
            )
        }
    };
    ui.link(RichText::new(caption).size(13.0))
        .on_hover_ui(|ui| {
            ui.strong(tr!("View original source", "查看原始出处"));
            match source {
                Source::Pdf { page, boxes, .. } => {
                    ui.label(trf!(
                        "Page {page} · Regions: {}",
                        "第 {page} 页 · {} 个定位框",
                        boxes.len()
                    ));
                }
                Source::Text { file, .. } => {
                    ui.label(file.path.as_path().display().to_string());
                    ui.weak(trf!("Root: {}", "根目录：{}", file.root));
                }
                Source::Run { id, .. } => {
                    ui.label(trf!("Run ID: {id}", "运行标识：{id}"));
                }
            }
            ui.weak(trf!("SHA-256: {version}", "SHA-256：{version}"));
        })
        .clicked()
}
