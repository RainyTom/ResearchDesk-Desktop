//! Original Markdown line spans; the catalog authorizes a path, the live file authorizes its version.
use super::*;
use crate::flow::library::noted;
use rd_core::{DeskError, FileRef, Result, trf};
use tokio::sync::oneshot;

const WINDOW: usize = 96;
struct Content {
    text: String,
    starts: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Viewer {
    pending: Option<oneshot::Receiver<Result<Content>>>,
    loaded: Option<Content>,
    error: Option<String>,
    offset: usize,
    jump: bool,
    unlink: Option<TaskId>,
}

pub(super) fn excerpt_matches(text: &str, span: LineSpan, excerpt: &str) -> bool {
    if span.start == 0 || span.end < span.start || excerpt.trim().is_empty() {
        return false;
    }
    let rows = text
        .lines()
        .skip(span.start as usize - 1)
        .take((span.end - span.start + 1) as usize);
    let mut expected = excerpt.lines();
    let mut count = 0;
    for row in rows {
        let Some(sample) = expected.next() else {
            return false;
        };
        if row != sample && !(span.start == span.end && row.contains(sample)) {
            return false;
        }
        count += 1;
    }
    count == span.end - span.start + 1 && expected.next().is_none()
}

fn changed() -> DeskError {
    DeskError::Conflict(
        tr!(
            "The linked note changed. Refresh the library and search it again.",
            "笔记版本或归属已改变，请刷新知识库后重新检索。"
        )
        .into(),
    )
}

fn read(
    roots: rd_platform::Roots,
    file: FileRef,
    sha: Revision,
    span: LineSpan,
    excerpt: String,
    owner: Option<String>,
    report: bool,
) -> Result<Content> {
    let doc = roots.read_text(&file)?;
    if doc.revision != Some(sha)
        || !excerpt_matches(&doc.text, span, &excerpt)
        || !noted::belongs(&doc.text, report, owner.as_deref())?
    {
        return Err(changed());
    }
    let mut starts = vec![0];
    starts.extend(
        doc.text
            .match_indices('\n')
            .map(|(n, _)| n + 1)
            .filter(|&n| n < doc.text.len()),
    );
    Ok(Content {
        text: doc.text,
        starts,
    })
}

impl Viewer {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        source: &Source,
        excerpt: &str,
    ) -> Option<TaskId> {
        let Source::Text { file, sha, lines } = source else {
            return None;
        };
        let member = cx.note_catalog.as_ref().and_then(|book| {
            book.notes.iter().find(|n| {
                file.root == cx.vault_id
                    && n.path == file.path
                    && n.revision == *sha
                    && noted::visible(n, cx.has_project())
            })
        });
        let Some(report) = member.map(|n| n.report) else {
            *self = Self::default();
            ui.weak(changed().to_string());
            return None;
        };
        if self.loaded.is_none() && self.pending.is_none() && self.error.is_none() {
            let roots = cx.roots.clone();
            let (path, sha, span, text) = (file.clone(), *sha, *lines, excerpt.to_owned());
            let owner = cx.has_project().then(|| cx.project_name.clone());
            let ctx = ui.ctx().clone();
            let (tx, rx) = oneshot::channel();
            self.pending = Some(rx);
            cx.runtime.spawn_blocking(move || {
                if !tx.is_closed()
                    && tx
                        .send(read(roots, path, sha, span, text, owner, report))
                        .is_ok()
                {
                    ctx.request_repaint();
                }
            });
        }
        if let Some(rx) = &mut self.pending {
            let reply = match rx.try_recv() {
                Ok(value) => value,
                Err(oneshot::error::TryRecvError::Empty) => {
                    ui.spinner();
                    return None;
                }
                Err(oneshot::error::TryRecvError::Closed) => Err(DeskError::Cancelled),
            };
            self.pending = None;
            match reply {
                Ok(note) => {
                    self.offset = (lines.start as usize).saturating_sub(12);
                    self.loaded = Some(note);
                    self.jump = true;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let Some(content) = &self.loaded else {
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().warn_fg_color, error);
            }
            if kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Reload", "重新读取")).clicked() {
                self.error = None;
            }
            return None;
        };
        let all = cx.note_discussions(ui.ctx(), file, *sha);
        let mut selected = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().button_padding.x = 5.;
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let label = if lines.start == lines.end {
                trf!("Line {}", "第 {} 行", lines.start)
            } else {
                trf!("Lines {}–{}", "第 {}–{} 行", lines.start, lines.end)
            };
            if kit::action(ui, icons::TEXT_ALIGN_LEFT, &label).clicked() {
                self.offset = (lines.start as usize).saturating_sub(12);
                self.jump = true;
            }
            if !all.is_empty() {
                ui.menu_button(
                    trf!("Discussions · {}", "关联讨论 · {}", all.len()),
                    |ui| {
                        ui.set_width(280_f32.min(ui.ctx().content_rect().width() - 60.));
                        egui::ScrollArea::vertical()
                            .max_height(240.)
                            .show(ui, |ui| {
                                for turn in all.iter() {
                                    let Some(anchor) = turn
                                        .anchors
                                        .iter()
                                        .filter_map(|a| match &a.source {
                                            Source::Text {
                                                file: f,
                                                sha: rev,
                                                lines: span,
                                            } if f == file && rev == sha => Some((
                                                (
                                                    &a.source != source,
                                                    span.start.abs_diff(lines.start),
                                                ),
                                                a,
                                            )),
                                            _ => None,
                                        })
                                        .min_by_key(|(distance, _)| *distance)
                                        .map(|(_, a)| a)
                                    else {
                                        continue;
                                    };
                                    if kit::nav_row(
                                        ui,
                                        &anchor.source == source,
                                        icons::CHAT_CIRCLE_TEXT,
                                        &turn.query,
                                        None,
                                    )
                                    .clicked()
                                    {
                                        cx.paired = Some((
                                            Some(turn.id),
                                            anchor.source.clone(),
                                            anchor.excerpt.clone(),
                                        ));
                                        selected = Some(turn.id);
                                        ui.close();
                                    }
                                }
                            });
                    },
                );
            }
            if let Some((Some(id), _, _)) = &cx.paired
                && all.iter().any(|turn| turn.id == *id)
            {
                let label = tr!("Unlink discussion…", "解除讨论关联…");
                let unlink = if ui.available_size_before_wrap().x
                    >= kit::text_width(ui, egui::RichText::new(label)) + 36.
                {
                    kit::action(ui, icons::LINK_BREAK, label)
                } else {
                    kit::tool(ui, icons::LINK_BREAK, label)
                };
                if unlink.clicked() {
                    self.unlink = Some(*id);
                }
            }
        });
        if let Some(id) = self.unlink {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(
                    "Unlink this discussion from all sources?",
                    "解除本条讨论与所有来源的关联？"
                ));
                if ui.button(tr!("Unlink", "解除关联")).clicked() {
                    cx.unlink_discussion(ui.ctx(), id);
                    self.unlink = None;
                }
                if ui.button(tr!("Cancel", "取消")).clicked() {
                    self.unlink = None;
                }
            });
        }
        let total = content.starts.len();
        if total > WINDOW {
            ui.horizontal_wrapped(|ui| {
                let compact = ui.available_width() < 320.;
                let navigate = |ui: &mut Ui, glyph, label: &str| {
                    if compact {
                        kit::tool(ui, glyph, label)
                    } else {
                        kit::action(ui, glyph, label)
                    }
                };
                if ui
                    .add_enabled_ui(self.offset > 0, |ui| {
                        navigate(ui, icons::CARET_LEFT, tr!("Previous", "上一段"))
                    })
                    .inner
                    .clicked()
                {
                    self.offset = self.offset.saturating_sub(WINDOW);
                }
                ui.weak(format!(
                    "{}–{} / {total}",
                    self.offset + 1,
                    (self.offset + WINDOW).min(total)
                ));
                if ui
                    .add_enabled_ui(self.offset + WINDOW < total, |ui| {
                        navigate(ui, icons::CARET_RIGHT, tr!("Next", "下一段"))
                    })
                    .inner
                    .clicked()
                {
                    self.offset += WINDOW;
                }
            });
        }
        let offset = if total <= WINDOW {
            0
        } else {
            self.offset.min(total - 1)
        };
        let start = content.starts[offset];
        let end = content
            .starts
            .get(offset + WINDOW)
            .copied()
            .unwrap_or(content.text.len());
        ui.push_id((file, sha, offset), |ui| {
            super::prose::body(
                ui,
                offset as u32 + 1,
                content.text[start..end].lines(),
                *lines,
                std::mem::take(&mut self.jump),
            );
        });
        selected
    }
}
