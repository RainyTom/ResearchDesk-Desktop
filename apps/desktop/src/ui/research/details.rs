//! Contextual project properties, separate from the shared assistant composer.
use super::{
    assistant::{excerpt_preview, source_line},
    tasks::{stage, state},
    *,
};
use crate::ui::source;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::PaperInfo;
    use egui::{Context, Pos2, RawInput, Rect, Shape, vec2};

    fn fixture() -> (tempfile::TempDir, Desk, Context) {
        let dir = tempfile::Builder::new()
            .prefix("rd-details-")
            .tempdir()
            .unwrap();
        let mut cx = Desk::new(
            rd_store::Store::open(&dir.path().join("store")).unwrap(),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        cx.queue.clear();
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        (dir, cx, ctx)
    }

    #[tokio::test]
    async fn paper_actions_fit_beside_the_heading_or_wrap_below_it() {
        let (_dir, mut cx, ctx) = fixture();
        let pid = cx.add_project("Search".into());
        cx.project_id = pid;
        let title = "Indexing papers with graph search";
        cx.papers.push(PaperInfo {
            id: Default::default(),
            title: title.into(),
            key: "baseline".into(),
            bibtex: String::new(),
            report: None,
            pdf: None,
            sha: None,
            projects: vec![pid],
        });
        let mut papers = super::super::papers::ProjectPapers::default();
        for width in [290., 450., 900.] {
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| papers.show(ui, &mut cx));
            let heading = scene.full_text(tr!("Project papers", "课题论文"));
            let add = scene.button(tr!("Add paper", "添加论文"));
            assert!(!heading.intersects(add));
            if width >= 450. {
                assert!(scene.full_text(title).top() > add.bottom());
            }
        }
    }

    #[tokio::test]
    async fn narrow_inspector_fits_at_265_and_320() {
        const TITLE: &str = "Efficient and Robust Approximate Nearest Neighbor Search Using the Hierarchical Navigable Small World Graphs";
        for width in [265.0, 320.0] {
            let (_dir, mut cx, ctx) = fixture();
            let pid = cx.add_project("HNSW narrow inspector".to_owned());
            cx.project_id = pid;
            let sha = Revision::of(b"paper");
            cx.papers.push(PaperInfo {
                id: Default::default(),
                title: TITLE.to_owned(),
                key: String::new(),
                bibtex: String::new(),
                report: None,
                pdf: None,
                sha: Some(sha),
                projects: vec![pid],
            });
            cx.evidence.push(Evidence {
                id: Default::default(),
                source: Source::Pdf {
                    sha,
                    page: 6,
                    boxes: vec![],
                },
                excerpt: format!("HNSW excerpt. {}", "0123456789abcdef".repeat(128)),
                verified: true,
            });
            cx.project_roots.push((
                Default::default(),
                std::path::PathBuf::from("D:/fixture/hnsw-folder"),
            ));
            let mut panel = Panel::default();
            let mut lab = crate::ui::lab::Panel::default();
            panel.loaded = true;
            for (idx, page) in [Page::Chat, Page::Versions].into_iter().enumerate() {
                panel.page = page;
                let mut visible = None;
                for _ in 0..2 {
                    let mut rect = Rect::ZERO;
                    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1420., 900.));
                    let output = ctx.run_ui(
                        RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| {
                            rect = egui::Panel::right("inspector-narrow-test")
                                .exact_size(width)
                                .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(16)))
                                .show(ui, |ui| panel.details(ui, &mut cx, &mut lab))
                                .response
                                .rect;
                        },
                    );
                    let texts: Vec<String> = output
                        .shapes
                        .iter()
                        .filter_map(|shape| {
                            let Shape::Text(text) = &shape.shape else {
                                return None;
                            };
                            let bounds = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                            (rect
                                .intersect(shape.clip_rect)
                                .expand(1.0)
                                .contains_rect(bounds))
                            .then(|| text.galley.text().to_owned())
                        })
                        .collect();
                    visible = Some((rect, texts));
                    output.drop_without_applying_deltas();
                }
                let (rect, texts) = visible.unwrap();
                assert!(
                    rect.width() <= width + 0.5,
                    "panel width {} exceeds {width} case {idx}: {texts:?}",
                    rect.width()
                );
                assert!(
                    texts
                        .iter()
                        .any(|t| t.contains("p. 6") || t.contains("第 6 页")),
                    "missing p. 6 caption in case {idx}: {texts:?}"
                );
                assert!(
                    texts
                        .iter()
                        .any(|t| t.contains("Linked folders") || t.contains("关联文件夹")),
                    "missing linked folders heading in case {idx}: {texts:?}"
                );
            }
        }
    }
}

impl Panel {
    /// Inspect the active project page without changing selections or granting consent.
    pub(crate) fn details(&mut self, ui: &mut Ui, cx: &mut Desk, lab: &mut crate::ui::lab::Panel) {
        let review = self
            .pending
            .as_ref()
            .map(|p| p.task)
            .or_else(|| self.preview.as_ref().map(|p| p.0));
        let width = ui.available_width();
        ScrollArea::vertical()
            .max_width(width)
            .id_salt((
                "project-details",
                cx.project_id,
                self.page,
                self.selected,
                review,
            ))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(width));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                if self.page == Page::Hub
                    && let Some(new) = &self.creating
                {
                    kit::section(ui, tr!("New project", "待创建课题"));
                    ui.label(&new.name);
                    return;
                }
                ui.add(egui::Label::new(kit::emphasis(&cx.project_name, 17.)).wrap());
                if !self.loaded {
                    if self.load_failed {
                        kit::muted(ui, tr!("Project records not open", "课题记录未打开"));
                    } else {
                        ui.spinner();
                    }
                    return;
                }
                if let Some(id) = review {
                    kit::muted(
                        ui,
                        tr!(
                            "Review and decide on this action in Projects.",
                            "请在课题页核对并决定本次操作。"
                        ),
                    );
                    self.task_info(ui, cx, id);
                    return;
                }
                match self.page {
                    Page::Tool(_) => (),
                    Page::Papers => self.paper_view.inspector(ui, cx, lab),
                    Page::Chat
                    | Page::Hub
                    | Page::Versions
                    | Page::Trajectory
                    | Page::Setup
                    | Page::Watch => {
                        self.project_info(ui, cx);
                        self.source_shelf(ui, cx);
                    }
                    Page::Materials | Page::Assistant => {
                        egui::CollapsingHeader::new(self.selection_title())
                            .id_salt("selected-materials")
                            .default_open(self.page == Page::Materials)
                            .show(ui, |ui| self.material_info(ui, cx));
                    }
                    Page::Tasks => {
                        if let Some(id) = self.active_task() {
                            self.task_info(ui, cx, id);
                        } else {
                            kit::muted(ui, tr!("No research tasks yet", "暂无研究任务"));
                        }
                    }
                    Page::Draft => {
                        let draft = &self.board.draft;
                        kit::section(ui, tr!("Draft outside vault", "库外草稿"));
                        if let Some(original) = &draft.target {
                            source_line(ui, cx, original, false);
                        } else if draft.input.kind == NoteKind::Report {
                            ui.label(&draft.input.report.title);
                        } else {
                            ui.label(&draft.input.name);
                        }
                        egui::CollapsingHeader::new(trf!(
                            "Paragraph sources · {}",
                            "段落出处 · {}",
                            draft.sources.len()
                        ))
                        .id_salt("note-evidence")
                        .show(ui, |ui| {
                            for (index, item) in draft.sources.iter().enumerate() {
                                ui.strong(format!("[S{}]", index + 1));
                                source_line(ui, cx, item, false);
                            }
                        });
                    }
                }
            });
    }

    fn project_info(&mut self, ui: &mut Ui, cx: &Desk) {
        let prefs = &self.board.prefs;
        let papers = cx
            .papers
            .iter()
            .filter(|paper| paper.projects.contains(&cx.project_id))
            .count();
        kit::muted(
            ui,
            &trf!(
                "Papers: {papers}  ·  Evidence: {}  ·  Tasks: {}",
                "论文 {papers}  ·  证据 {}  ·  任务 {}",
                cx.evidence.len(),
                self.board.records.len()
            ),
        );
        if !prefs.metric.is_empty() {
            kit::section(ui, tr!("Primary metric and constraints", "主指标与约束"));
            ui.label(&prefs.metric);
        }
        let mut pending = self
            .board
            .records
            .iter()
            .rev()
            .filter(|r| r.task.state == TaskState::AwaitingUser || r.awaiting_import())
            .peekable();
        if pending.peek().is_some() {
            kit::section(ui, tr!("Pending", "待确认"));
        }
        let mut next = None;
        for record in pending {
            let label = if record.awaiting_import() {
                tr!("Awaiting manual reply", "待手动回传")
            } else {
                stage(record.task.stage)
            };
            ui.push_id(record.task.id, |ui| {
                ui.label(
                    egui::RichText::new(label)
                        .size(13.)
                        .color(ui.visuals().warn_fg_color),
                );
                if kit::nav_row(ui, false, icons::LIST_CHECKS, &tasks::title(record), None)
                    .clicked()
                {
                    next = Some(record.task.id);
                }
            });
        }
        if let Some(id) = next {
            self.select_task(id);
            self.page = Page::Tasks;
        }
    }

    fn source_shelf(&self, ui: &mut egui::Ui, cx: &mut Desk) {
        let mut open: Option<Source> = None;
        let mut folder: Option<Intent> = None;
        let mut seen = [None; 4];
        let mut count = 0;
        for e in cx.evidence.iter().rev() {
            let Source::Pdf { sha, page, .. } = &e.source else {
                continue;
            };
            if e.excerpt.trim().is_empty() {
                continue;
            }
            if count == 0 {
                ui.separator();
                kit::section(ui, tr!("Paper evidence", "论文证据"));
            }
            let title = cx
                .papers
                .iter()
                .find(|p| p.sha == Some(*sha))
                .map(|p| p.title.as_str())
                .unwrap_or(tr!("Archived PDF", "历史版本 PDF"));
            let label = trf!("p. {page} · {title}", "第 {page} 页 · {title}");
            ui.push_id(e.id, |ui| {
                if kit::document_row(ui, false, icons::FILE_PDF, &label, None).clicked() {
                    open = Some(e.source.clone());
                }
                excerpt_preview(ui, &e.excerpt);
                ui.add_space(4.);
            });
            seen[count] = Some(*sha);
            count += 1;
            if count == seen.len() {
                break;
            }
        }
        let linked = cx.papers.iter().filter(|p| {
            p.sha.is_some() && p.projects.contains(&cx.project_id) && !seen.contains(&p.sha)
        });
        for (i, paper) in linked.take(4).enumerate() {
            if i == 0 {
                ui.separator();
                kit::section(ui, tr!("Linked papers", "关联论文"));
            }
            if kit::document_row(ui, false, icons::FILE_PDF, &paper.title, None).clicked()
                && let Some(sha) = paper.sha
            {
                open = Some(Source::Pdf {
                    sha,
                    page: 1,
                    boxes: vec![],
                });
            }
        }
        if !cx.project_roots.is_empty() {
            ui.separator();
            kit::section(ui, tr!("Linked folders", "关联文件夹"));
            for (root, path) in &cx.project_roots {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let resp = kit::nav_row(ui, false, icons::FOLDER, &name, None)
                    .on_hover_text(path.display().to_string());
                let mut reveal = resp.clicked();
                resp.context_menu(|ui| {
                    if kit::action(
                        ui,
                        icons::FOLDER_OPEN,
                        tr!("Open in Explorer", "在资源管理器中打开"),
                    )
                    .clicked()
                    {
                        reveal = true;
                        ui.close();
                    }
                });
                if reveal {
                    folder = Some(Intent::Explorer(
                        crate::flow::tools::ExplorerTarget::Folder(*root, None),
                    ));
                }
            }
        }
        if let Some(source) = open {
            cx.open_source(source);
        }
        if let Some(intent) = folder {
            cx.emit(intent);
        }
    }
    fn material_info(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let mut pdf = None;
        for id in &self.choices.papers {
            if let Some(paper) = cx.papers.iter().find(|p| p.id == *id) {
                if let Some(sha) = paper.sha {
                    if kit::document_row(ui, false, icons::FILE_PDF, &paper.title, None).clicked() {
                        pdf = Some(sha);
                    }
                } else {
                    ui.add(egui::Label::new(&paper.title).wrap());
                }
            }
        }
        if let Some(sha) = pdf {
            cx.open_source(Source::Pdf {
                sha,
                page: 1,
                boxes: vec![],
            });
        }
        let mut open = None;
        for range in &self.choices.files {
            if ui
                .add_enabled(
                    range.shared_revision.is_none() || !self.busy(),
                    egui::Link::new(range.label()),
                )
                .clicked()
            {
                open = Some((range.file.clone(), range.shared_revision));
            }
            let end = if range.end == 0 {
                tr!("end", "文末").into()
            } else {
                range.end.to_string()
            };
            let mode = if range.editable {
                tr!("Replacement proposals allowed", "可提议替换")
            } else {
                tr!("Read-only", "只读")
            };
            kit::muted(
                ui,
                &trf!(
                    "Lines {}–{end} · {mode}",
                    "第 {} 行至 {end} · {mode}",
                    range.start
                ),
            );
        }
        for item in &self.choices.evidence {
            ui.separator();
            source_line(ui, cx, item, false);
        }
        if let Some((file, revision)) = open {
            self.open_material(ui.ctx(), cx, file, revision);
        }
        kit::muted(
            ui,
            tr!(
                "Selecting materials does not send them. Review the exact list before approval.",
                "选材不等于发送，实际内容以待确认清单为准。"
            ),
        );
    }

    fn task_info(&self, ui: &mut Ui, cx: &mut Desk, id: TaskId) {
        let Ok(record) = self.board.find(id) else {
            return;
        };
        if record.awaiting_import() {
            kit::section(
                ui,
                tr!("Handed off · Awaiting manual reply", "已交接 · 待手动回传"),
            );
        } else {
            kit::section(
                ui,
                &format!(
                    "{} · {}",
                    state(record.task.state),
                    stage(record.task.stage)
                ),
            );
        }
        ui.add(egui::Label::new(kit::emphasis(tasks::title(record).as_ref(), 15.)).wrap());
        kit::muted(ui, &tasks::note(record));
        if let Some(round) = record.rounds.last() {
            if let Some(route) = &round.route {
                kit::section(ui, tr!("Model and provider", "模型与服务"));
                ui.label(&round.label);
                kit::muted(ui, &route.base_url);
            }
            ui.collapsing(tr!("Sources this round", "本轮来源"), |ui| {
                for (key, title) in &round.context.papers {
                    kit::muted(
                        ui,
                        &trf!(
                            "{key} · {title} (metadata only)",
                            "{key} · {title}（题录线索）"
                        ),
                    );
                }
                for item in &round.context.items {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&item.token);
                        if source::link(ui, &item.evidence.source) {
                            cx.open_source(item.evidence.source.clone());
                        }
                    });
                }
            });
        }
        if let Some(file) = &record.saved {
            kit::section(ui, tr!("Saved", "已保存"));
            if ui.link(file.path.to_string()).clicked() {
                cx.emit(Intent::OpenFile(file.clone()));
            }
        }
    }
}
