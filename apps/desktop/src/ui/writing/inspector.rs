use super::{Desk, Intent, Location, Panel, flow};
use crate::ui::kit::{self, icons};
use crate::ui::source;
use egui::{RichText, ScrollArea, Ui};
use rd_core::*;
use std::path::PathBuf;

impl Panel {
    pub(super) fn bound(&mut self, cx: &mut Desk, location: Location) {
        self.session
            .links
            .retain(|item| item.anchor != location.binding.anchor);
        self.session.links.push(location.binding.clone());
        self.persist(cx);
        cx.status(tr!("Original located and hash checked. Review the imported source manually.", "已核对原件摘要并定位，迁入出处仍需人工复核"));
        if location.binding.local_log.is_some() {
            self.local_lines = Some(location);
        } else {
            cx.open_source(location.binding.source);
        }
    }

    fn bind_path(&mut self, cx: &mut Desk, ui: &Ui, anchor: PortableAnchor, path: Option<PathBuf>) {
        let file = path.or_else(|| {
            let dialog = rfd::FileDialog::new().set_title(tr!("Choose the original file with the exact hash in the marker", "选择与标记摘要完全相同的原件"));
            match &anchor {
                PortableAnchor::Pdf { .. } => dialog.add_filter(tr!("Original PDF", "原版 PDF"), &["pdf"]).pick_file(),
                PortableAnchor::Text { .. } => dialog.pick_file(),
                PortableAnchor::Run { .. } => dialog
                    .set_title(tr!("Choose stdout.log, stderr.log or the matching artifact in the original run ID folder", "从原运行 ID 目录选择 stdout.log、stderr.log 或对应产物"))
                    .pick_file(),
            }
        });
        if let Some(path) = file {
            self.local_lines = None;
            match flow::rebind(cx, ui.ctx(), anchor, path) {
                Ok(job) => self.rebinding = Some(job),
                Err(error) => self.fail(cx, error),
            }
        }
    }

    fn marker_rows(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.horizontal_wrapped(|ui| {
            kit::section(ui, tr!("Chapter sources", "本章出处"));
            if ui
                .add_enabled_ui(self.restoring.is_none(), |ui| {
                    kit::tool(ui, icons::ARROWS_CLOCKWISE, tr!("Recheck paper versions", "复验文献版本"))
                })
                .inner
                .clicked()
            {
                self.needs_restore = true;
                ui.ctx().request_repaint();
            }
        });
        if let Some(location) = &self.local_lines {
            ui.vertical(|ui| {
                ui.add(egui::Label::new(kit::emphasis(flow::anchor_caption(&location.binding.anchor), 14.)).wrap());
                kit::muted(ui, tr!("Original log hash checked · Verification status not inherited", "已复验原始日志摘要 · 未继承核验状态"));
                if let Source::Run { lines, .. } = &location.binding.source {
                    for (i, text) in location.excerpt.lines().enumerate() {
                        ui.label(
                            RichText::new(format!("{}  {text}", lines.start as usize + i))
                                .monospace(),
                        );
                    }
                }
            });
            if kit::action(ui, icons::X, tr!("Hide log", "收起日志")).clicked() {
                self.local_lines = None;
            }
        }
        if self.rebinding.is_some() {
            ui.spinner();
        }
        let Some(opened) = &self.active else {
            kit::muted(ui, tr!("Select a manuscript file to inspect its sources.", "选择稿件文件查看出处。"));
            return;
        };
        let file = &opened.document.file;
        let mut bind = None;
        let mut review = None;
        let mut open_source = None;
        if opened.scan.markers.is_empty() && opened.scan.issues.is_empty() {
            kit::muted(ui, tr!("No source markers in this file.", "此文件没有出处标记。"));
        }
        for line in &opened.scan.issues {
            ui.colored_label(ui.visuals().warn_fg_color,
                trf!("Line {line} · Invalid or unsupported marker", "第 {line} 行 · 出处标记损坏或版本未知"));
        }
        for marker in &opened.scan.markers {
            let anchor = &marker.anchor;
            let linked = flow::locate(cx, &self.session.links, anchor);
            let owner = match anchor {
                PortableAnchor::Pdf { sha, .. } => flow::pdf_key(cx, &self.owners, *sha),
                _ => None,
            };
            let conflict =
                matches!(anchor, PortableAnchor::Pdf { key, .. } if owner != Some(key.as_str()));
            let verified = !conflict
                && linked.as_ref().is_some_and(|link| {
                    cx.evidence
                        .iter()
                        .any(|e| e.verified && e.source == link.source)
                });
            let needs_review = marker.needs_review(self.session.reviewed(file));
            ui.push_id(("marker", marker.line), |ui| {
                ui.separator();
                ui.add_space(3.);
                ui.add(egui::Label::new(kit::emphasis(
                    trf!("Line {} · {}", "第 {} 行 · {}", marker.line, flow::anchor_caption(anchor)), 14.
                )).wrap()).on_hover_ui(|ui| { ui.monospace(encode_marker(anchor)); });
                if linked.is_none() {
                    kit::muted(ui, tr!("Not linked · Unverified", "待关联 · 未核验"));
                } else if !verified {
                    kit::muted(ui, tr!("Located · Source unverified", "已定位 · 来源未核验"));
                }
                if conflict {
                    if let Some(key) = owner {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            trf!("This PDF belongs to {key}. Check the citation and source for this paragraph.", "此 PDF 属于 {key}。请核对本段引文与出处。"),
                        );
                    } else {
                        kit::muted(
                            ui,
                            tr!("Link this PDF version to a paper in Library.", "请在文献库关联该 PDF 版本。"),
                        );
                    }
                }
                if needs_review {
                    ui.colored_label(ui.visuals().warn_fg_color, tr!("Text needs review", "正文需复核"));
                } else if verified {
                    kit::muted(ui, tr!("Paragraph reviewed", "本段已复核"));
                }
                ui.horizontal_wrapped(|ui| {
                    if let Some(link) = &linked {
                        if kit::action(ui, icons::ARROW_SQUARE_OUT, tr!("View original", "回到原件")).clicked() {
                            if let Some(log) = &link.local_log {
                                bind = Some((anchor.clone(), Some(log.clone())));
                            } else {
                                open_source = Some(link.source.clone());
                            }
                        }
                        if needs_review
                            && verified
                            && kit::action(ui, icons::CHECK_CIRCLE, tr!("Confirm source match", "确认本段与原件相符")).clicked()
                        {
                            review = Some(marker.clone());
                        }
                    } else if let PortableAnchor::Run {
                        id,
                        stream,
                        sha,
                        lines,
                    } = anchor
                        && kit::action(ui, icons::TERMINAL, tr!("Link past run", "关联历史运行")).clicked()
                    {
                        open_source = Some(Source::Run {
                            id: *id,
                            stream: stream.clone(),
                            sha: *sha,
                            lines: *lines,
                        });
                    }
                    if kit::action(ui, icons::LINK_SIMPLE, tr!("Recheck original…", "选择原件复验")).clicked() {
                        bind = Some((anchor.clone(), None));
                    }
                });
            });
        }
        if let Some(mark) = review {
            self.session.review(file, mark);
            self.persist(cx);
        }
        if let Some(source) = open_source {
            cx.open_source(source);
        }
        if let Some((anchor, path)) = bind {
            self.bind_path(cx, ui, anchor, path);
        }
    }

    fn evidence_rows(&mut self, ui: &mut Ui, cx: &mut Desk) {
        kit::section(ui, &trf!("Project evidence · {}", "课题证据 · {}", cx.evidence.len()));
        ui.add(
            egui::TextEdit::singleline(&mut self.evidence_search)
                .id_salt("evidence-filter")
                .desired_width(f32::INFINITY)
                .hint_text(tr!("Filter text, notes or metrics", "筛选原文、笔记或指标")),
        );
        let search = self.evidence_search.trim();
        let mut selected = None;
        let mut jump = None;
        let mut found = false;
        for item in &cx.evidence {
            if !search.is_empty() && !item.excerpt.contains(search) {
                continue;
            }
            found = true;
            ui.push_id(item.id, |ui| {
                ui.separator();
                ui.add_space(3.);
                if source::link(ui, &item.source) {
                    jump = Some(item.source.clone());
                }
                let excerpt = item.excerpt.as_str();
                let caption = kit::caption(ui, egui::RichText::new(excerpt), ui.available_width(), 6);
                ui.add(egui::Label::new(caption).selectable(true)).on_hover_text(excerpt);
                if matches!(&item.source, Source::Run { .. }) && !item.verified {
                    kit::muted(ui, tr!("Verify the original lines in Experiments first.", "请先在实验中核验原始行。"));
                } else if kit::action(ui, icons::COPY, tr!("Copy with source", "复制片段和出处")).clicked() {
                    selected = Some(item.clone());
                }
            });
        }
        if !found {
            kit::muted(
                ui,
                if search.is_empty() {
                    tr!("No evidence in this project yet", "本课题暂无证据")
                } else {
                    tr!("No matching evidence", "未找到匹配的证据")
                },
            );
        }
        if let Some(source) = jump {
            cx.open_source(source);
        }
        if let Some(evidence) = selected {
            cx.emit(Intent::InsertEvidence(evidence));
        }
    }

    pub fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.current(cx) { return; }
        ui.horizontal_wrapped(|ui| {
            for (evidence, glyph, label) in [
                (false, icons::LINK_SIMPLE, tr!("Sources", "出处")),
                (true, icons::QUOTES, tr!("Evidence", "证据")),
            ] {
                if kit::choice(ui, self.show_evidence == evidence, glyph, label).clicked() {
                    self.show_evidence = evidence;
                }
            }
        });
        ui.separator();
        ScrollArea::vertical()
            .id_salt(("writing-details", &self.session.active, self.show_evidence))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.show_evidence {
                    self.evidence_rows(ui, cx);
                } else {
                    self.marker_rows(ui, cx);
                }
            });
    }
}
