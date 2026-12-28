use super::*;

impl Screen {
    pub(super) fn selected_block(&self) -> Option<&Block> {
        let id = self.book.session.selection.as_ref()?.block?;
        self.canvas
            .as_ref()?
            .layout
            .blocks
            .iter()
            .find(|b| b.id == id)
    }

    pub(super) fn current_record(&self) -> Option<&rd_reader::Translation> {
        self.book.cache.current(
            self.selected_block()?,
            self.route.as_ref()?,
            &self.book.terms,
        )
    }

    fn annotate(&mut self, cx: &Desk, style: MarkStyle) {
        let Some(a) = &self.book.session.selection else {
            return;
        };
        let note = if style == MarkStyle::Note {
            std::mem::take(&mut self.note)
        } else {
            String::new()
        };
        if self.book.marks.iter().any(|m| {
            m.owner == cx.project_id && m.anchor == *a && m.style == style && m.note == note
        }) {
            self.notice = tr!("This annotation already exists here.", "此处已有相同批注").into();
            return;
        }
        let mark = Annotation::new(cx.project_id, a.clone(), style, note);
        self.link.write_job(cx).annotate(self.book.file.clone(), mark);
    }

    fn deliver(&mut self, cx: &Desk, action: Delivery) {
        if !cx.has_project() && !matches!(&action, Delivery::Ask(_)) {
            return;
        }
        let Some(a) = &self.book.session.selection else {
            return;
        };
        let mut evidence = self.source_checked.evidence(a);
        if let Some(old) = cx
            .evidence
            .iter()
            .find(|e| e.source == evidence.source && e.excerpt == evidence.excerpt)
        {
            evidence.id = old.id;
            evidence.verified |= old.verified;
        }
        self.link
            .write_job(cx)
            .evidence(self.book.file.clone(), evidence, action);
    }

    fn mark_tools(&mut self, ui: &mut Ui, cx: &Desk, labels: bool) {
        for (style, icon, label) in [
            (MarkStyle::Highlight, icons::HIGHLIGHTER, tr!("Highlight", "高亮")),
            (MarkStyle::Underline, icons::TEXT_UNDERLINE, tr!("Underline", "下划线")),
        ] {
            let mark = if labels { kit::action(ui, icon, label) } else { kit::tool(ui, icon, label) };
            if mark.clicked() {
                self.annotate(cx, style);
            }
        }
    }

    fn copy_tools(&mut self, ui: &mut Ui, cx: &Desk, menu: bool, labels: bool) {
        let copy = |ui: &mut Ui, glyph, label: &str| {
            if labels { kit::action(ui, glyph, label) } else { kit::tool(ui, glyph, label) }
        };
        if cx.has_project() && copy(ui, icons::COPY, tr!("Copy excerpt with source", "带出处复制摘录")).clicked() {
            if menu { ui.close(); }
            self.deliver(cx, Delivery::Insert);
        }
        if copy(ui, icons::FILE_TEXT, tr!("Copy original", "复制原文")).clicked()
            && let Some(a) = &self.book.session.selection
        {
            ui.ctx().copy_text(a.excerpt.clone());
            if menu { ui.close(); }
        }
        let translation = self.current_record().filter(|r| r.complete());
        if ui.add_enabled_ui(translation.is_some(), |ui| {
            copy(ui, icons::COPY_SIMPLE, tr!("Copy translation", "复制译文"))
        }).inner.clicked() && let Some(r) = translation {
            ui.ctx().copy_text(r.text.clone());
            if menu { ui.close(); }
        }
    }

    fn selection_delivery(&mut self, ui: &mut Ui, cx: &Desk) {
        if cx.has_project()
            && kit::action(ui, icons::BOOKMARK_SIMPLE, tr!("Save evidence", "存证据")).clicked()
        {
            self.deliver(cx, Delivery::Remember);
        }
        let text = self.book.session.selection.as_ref().is_some_and(|a| !a.excerpt.is_empty());
        if text {
            if kit::primary(ui, icons::CHAT_CIRCLE_TEXT, tr!("Ask Assistant", "问助手")).clicked() {
                self.deliver(
                    cx,
                    Delivery::Ask(tr!("Explain this passage in context. What does the evidence support?", "请结合原文解释所选内容，并说明证据支持的范围。").into()),
                );
            }
        } else if kit::primary(ui, icons::SELECTION, tr!("Enter text", "录入文字")).clicked() {
            self.open_layout();
        }
    }

    pub(super) fn quick_actions(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let width = ui.available_width();
        let stacked = width < if cx.has_project() { 590. } else { 455. };
        ui.spacing_mut().item_spacing.x = 3.;
        ui.spacing_mut().button_padding.x = 5.;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.horizontal_wrapped(|ui| {
            let label = tr!("Selection", "选段与批注");
            let selection = if width < 325. {
                kit::tool(ui, icons::NOTE_PENCIL, label)
            } else {
                kit::action(ui, icons::NOTE_PENCIL, label)
            };
            if selection.on_hover_text(tr!(
                "Read both versions, annotate, revise the translation or verify the source.",
                "查看原译全文、加注、校译或核对出处"
            )).clicked() {
                self.drawer = Some(Drawer::Details);
            }
            self.mark_tools(ui, cx, width >= 820.);
            if self.book.session.selection.as_ref().is_some_and(|a| !a.excerpt.is_empty())
                && kit::tool(ui, icons::SELECTION, tr!("Edit regions, split or merge", "区域与拆合")).clicked()
            {
                self.open_layout();
            }
            let reserve = if stacked { 34. } else if cx.has_project() { 305. } else { 170. };
            let free = ui.available_size_before_wrap().x - reserve;
            let count = if cx.has_project() { 3. } else { 2. };
            if free >= 34. * count {
                self.copy_tools(ui, cx, false, free >= if cx.has_project() { 505. } else { 300. });
            } else {
                let copy = kit::tool(ui, icons::COPY, tr!("Copy", "复制"));
                egui::Popup::menu(&copy).show(|ui| self.copy_tools(ui, cx, true, true));
            }
            if !stacked {
                ui.add_space(6.);
                self.selection_delivery(ui, cx);
            }
            if kit::tool(ui, icons::X, tr!("Clear selection", "取消选区")).clicked() {
                self.book.session.selection = None;
                self.source_checked.selection_changed(None);
                self.correction = None;
                self.drawer = None;
                self.dirty();
            }
        });
        if stacked && self.book.session.selection.is_some() {
            ui.horizontal_wrapped(|ui| self.selection_delivery(ui, cx));
        }
    }

    pub(super) fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ScrollArea::vertical()
            .id_salt("reader-inspector")
            .show(ui, |ui| {
                self.details(ui, cx);
                ui.separator();
                self.marks(ui, cx);
            });
    }

    pub(super) fn details(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(anchor) = &self.book.session.selection else {
            kit::muted(ui, tr!("Select text or a region to see its source.", "选中文字或框选图像后查看出处"));
            return;
        };
        kit::heading(
            ui,
            icons::FILE_TEXT,
            &trf!("Page {} · Original", "第 {} 页 · 原文", anchor.page),
        );
        egui::CollapsingHeader::new(trf!("PDF details · Regions: {}", "原件信息 · {} 个定位框", anchor.boxes.len()))
            .id_salt("reader-origin")
            .show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(format!("SHA-256 {}", anchor.sha)).size(13.)).wrap());
            });
        if anchor.needs_review {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!("Check OCR or manually entered text word for word against the PDF.", "OCR 或手录内容，须与原件逐字核对"),
            );
        }
        if anchor.excerpt.is_empty() {
            ui.label(tr!("Only the region coordinates are saved. The image is not sent to the model.", "仅保存区域位置；不会把原图发送到模型。"));
        } else {
            ui.label(&anchor.excerpt);
        }
        ui.separator();
        ui.label(kit::emphasis(tr!("Full passage translation", "译文 · 对应原文整段"), 14.));
        let record = self.current_record();
        match record {
            Some(t) => {
                if t.needs_review {
                    if let Some(candidate) = t.review_candidate() {
                        ui.colored_label(ui.visuals().warn_fg_color, tr!(
                            "References changed order. Check the candidate against the original before saving.",
                            "引用或数值顺序有变化。请与原文对照后再保存候选译文。"
                        ));
                        ui.label(candidate);
                    } else {
                        ui.colored_label(ui.visuals().warn_fg_color, tr!(
                            "Some numbers, formulas or citations could not be matched. The original is still shown.",
                            "部分数值、公式或引用无法匹配，已保留原文。"
                        ));
                    }
                    ui.collapsing(tr!("Model response", "模型原始回复"), |ui| { ui.label(&t.text); });
                } else {
                    ui.label(&t.text);
                }
                let version = if t.manual_version > 0 {
                    trf!("Manual revision v{}", "人工校译 v{}", t.manual_version)
                } else {
                    tr!("Model output", "模型结果").into()
                };
                let registry = cx.engine.as_ref().map(|engine| engine.registry());
                ui.small(trf!(
                    "{} · {} · Settings v{}", "{} · {} · 配置 v{}",
                    version, controls::model_name(&t.key.route, registry.as_deref()), t.key.route.revision
                ));
                if t.key.route.kind != rd_core::ProviderKind::ManagedGguf
                    && let Some(model) = &t.reported_model
                    && model != &t.key.route.model_id
                {
                    ui.small(trf!("Reported by service: {model}", "服务报告：{model}"));
                }
            }
            None => {
                kit::muted(ui, tr!("No translation yet.", "暂无译文。"));
            }
        }
        let can_revise = record.is_some();
        let correction = self.selected_block().and_then(|block| controls::correction_batch(block, record));
        ui.horizontal_wrapped(|ui| {
            if let Some(batch) = correction
                && self.busy.is_none()
                && kit::action(ui, icons::TRANSLATE, tr!("Retranslate", "重译此段")).clicked()
            {
                self.translate(cx, batch);
            }
            if can_revise
                && kit::action(ui, icons::PENCIL_LINE, tr!("Revise translation", "人工校译")).clicked()
                && let (Some(block), Some(route)) = (self.selected_block(), &self.route)
            {
                self.correction = Some(ProofreadDraft::open(
                    block,
                    self.book.session.view.page,
                    route,
                    &self.book.terms,
                    &self.book.cache,
                ));
                self.drawer = Some(Drawer::Proofread);
            }
            if kit::tool(ui, icons::CLOCK_COUNTER_CLOCKWISE, tr!("Previous translations", "旧版译文")).clicked() {
                self.drawer = Some(Drawer::History);
            }
            if kit::tool(ui, icons::SELECTION, tr!("Edit regions, split or merge", "区域与拆合")).clicked() {
                self.open_layout();
            }
        });
        ui.separator();
        ui.label(kit::emphasis(tr!("Annotation", "批注"), 14.));
        ui.add(
            TextEdit::multiline(&mut self.note)
                .hint_text(if cx.has_project() {
                    tr!("Private to this project. You can share this note after saving.", "备注仅当前课题可见，保存后可单独共享")
                } else {
                    tr!("Personal annotation, not linked to a project", "个人阅读批注，不加入任何课题")
                })
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(!self.note.trim().is_empty(), |ui| {
                    kit::primary(ui, icons::FLOPPY_DISK, tr!("Save annotation", "保存批注"))
                })
                .inner
                .clicked()
            {
                self.annotate(cx, MarkStyle::Note);
            }
            let labels = ui.available_size_before_wrap().x >= 225.;
            self.mark_tools(ui, cx, labels);
        });
        ui.separator();
        ui.label(kit::emphasis(tr!("Source", "原始出处"), 14.));
        if let Some(anchor) = &self.book.session.selection {
            let mut verified = self.source_checked.checked(anchor);
            if ui
                .checkbox(&mut verified, tr!("I checked this excerpt or region against the original.", "我已对照原件核实此处摘录或选区"))
                .changed()
            {
                self.source_checked.confirm(anchor, verified);
            }
        }
        ui.horizontal_wrapped(|ui| {
            if cx.has_project() && kit::action(ui, icons::BOOKMARK_SIMPLE, tr!("Save project evidence", "存为课题证据")).clicked() {
                self.deliver(cx, Delivery::Remember);
            }
            if cx.has_project() && kit::action(ui, icons::COPY, tr!("Copy excerpt with source", "带出处复制摘录")).clicked() {
                self.deliver(cx, Delivery::Insert);
            }
        });
        ui.add(
            TextEdit::multiline(&mut self.prompt)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text(tr!("Ask about the selected passage", "围绕原文选区提出问题")),
        );
        if ui
            .add_enabled_ui(
                !self.prompt.trim().is_empty()
                    && self
                        .book
                        .session
                        .selection
                        .as_ref()
                        .is_some_and(|a| !a.excerpt.is_empty()),
                |ui| kit::action(ui, icons::CHAT_CIRCLE_TEXT, tr!("Send to Assistant", "交给研究助手")),
            )
            .inner
            .clicked()
        {
            self.deliver(cx, Delivery::Ask(self.prompt.trim().to_owned()));
        }
    }

    pub(super) fn marks(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.label(kit::emphasis(trf!("Annotations · {}", "批注与划线 · {}", self.book.marks.len()), 15.));
        if self.book.marks.is_empty() {
            kit::muted(ui, tr!("No annotations on this version.", "此版本暂无批注"));
        }
        let mut jump = None;
        for mark in &self.book.marks {
            ui.separator();
            ui.push_id(mark.id, |ui| {
                let (glyph, label) = match mark.style {
                    MarkStyle::Highlight => (icons::HIGHLIGHTER, tr!("Highlight", "高亮")),
                    MarkStyle::Underline => (icons::TEXT_UNDERLINE, tr!("Underline", "下划线")),
                    MarkStyle::Note => (icons::NOTE_PENCIL, tr!("Annotation", "批注")),
                };
                ui.horizontal_wrapped(|ui| {
                    if kit::action(ui, glyph, &trf!("Page {} · {label}", "第 {} 页 · {label}", mark.anchor.page))
                        .clicked()
                    {
                        jump = Some(mark.anchor.clone());
                    }
                    if !cx.has_project() {
                        ui.weak(tr!("Personal", "个人阅读"));
                    } else if mark.owner == cx.project_id {
                        let mut shared = mark.shared;
                        if ui.checkbox(&mut shared, tr!("Share across projects", "跨课题共享此条")).changed() {
                            let mut changed = mark.clone();
                            changed.shared = shared;
                            self.link.write_job(cx).annotate(self.book.file.clone(), changed);
                        }
                    } else {
                        ui.weak(tr!("Shared from another project", "其他课题主动共享"));
                    }
                });
                if !mark.note.is_empty() {
                    ui.label(&mark.note);
                }
                if !mark.anchor.excerpt.is_empty() {
                    ui.weak(&mark.anchor.excerpt);
                }
            });
        }
        if let Some(anchor) = jump {
            self.goto(cx, anchor.page, vec![]);
            if let Some(b) = anchor.boxes.first() {
                self.book.session.view.reveal(b.0);
            }
            self.book.session.selection = Some(anchor);
            self.drawer = None;
        }
    }

    pub(super) fn open_layout(&mut self) {
        self.manual_source = self
            .book
            .session
            .selection
            .as_ref()
            .map_or_else(String::new, |a| a.excerpt.clone());
        self.split_at = 1;
        self.drawer = Some(Drawer::Layout);
    }

    pub(super) fn layout_editor(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        let layout = canvas.layout.clone();
        let Some(selection) = self.book.session.selection.as_ref() else {
            ui.weak(tr!("Select a passage or mark a region to translate.", "请先选中段落，或用框选工具标出要翻译的区域。"));
            return;
        };
        if self.busy.is_some() {
            ui.label(tr!("Finish or cancel the current task before editing text regions.", "请先完成或取消当前任务，再修改文字区域。"));
            return;
        }
        let id = selection.block;
        let mut changed: Option<Result<PageLayout>> = None;
        if let Some(i) = layout.blocks.iter().position(|b| Some(b.id) == id) {
            let block = &layout.blocks[i];
            kit::section(ui, tr!("Original passage", "原段"));
            ui.label(&block.text);
            if matches!(block.kind, BlockKind::Protected | BlockKind::Original) {
                ui.weak(tr!("The original image is preserved. Mark a region and enter verified source text to translate it.", "当前保留原图。可手动指定要翻译的区域并提供核对后的原文。"));
            }
            ui.horizontal_wrapped(|ui| {
                if block.lines.len() > 1 {
                    ui.label(tr!("After line", "在第"));
                    ui.add(
                        egui::DragValue::new(&mut self.split_at).range(1..=block.lines.len() - 1),
                    );
                    if kit::action(ui, icons::SCISSORS, tr!("Split", "行后拆分")).clicked() {
                        let mut edited = (*layout).clone();
                        changed = Some(edited.split(block.id, self.split_at).map(|_| edited));
                    }
                }
                if ui
                    .add_enabled_ui(i + 1 < layout.blocks.len(), |ui| {
                        kit::action(ui, icons::ARROWS_MERGE, tr!("Merge with next", "与下一段合并"))
                    })
                    .inner
                    .clicked()
                {
                    let mut edited = (*layout).clone();
                    changed = Some(edited.merge_next(block.id).map(|_| edited));
                }
                let keep = block.kind == BlockKind::Original;
                let label = if keep {
                    tr!("Restore as text", "恢复为正文")
                } else {
                    tr!("Keep original", "保留原文")
                };
                if kit::action(ui, icons::FILE_TEXT, label).clicked() {
                    let mut edited = (*layout).clone();
                    edited.blocks[i].kind = if keep {
                        BlockKind::Body
                    } else {
                        BlockKind::Original
                    };
                    changed = Some(Ok(edited));
                }
            });
        }
        ui.separator();
        kit::section(ui, tr!("Manual translation region", "手动指定翻译区域"));
        if let [bounds] = &selection.boxes[..] {
            ui.weak(tr!("Check the text in the region before saving. Only this project’s regions will change, not the PDF.", "核对框内原文后保存。仅更改本课题的识别区域，不会改动 PDF 文件。"));
            ui.add(
                TextEdit::multiline(&mut self.manual_source)
                    .desired_width(f32::INFINITY)
                    .desired_rows(5),
            );
            if kit::primary(ui, icons::CHECK, tr!("Confirm source text", "确认框内原文")).clicked() {
                let mut edited = (*layout).clone();
                changed = Some(
                    edited
                        .designate(*bounds, &self.manual_source)
                        .map(|_| edited),
                );
            }
        } else if kit::action(ui, icons::SELECTION, tr!("Use region tool", "切换为框选工具")).clicked() {
            self.tool = Tool::Region;
            self.drawer = None;
        }
        match changed {
            Some(Ok(page)) => {
                self.source_checked.selection_changed(None);
                self.start(cx, || tr!("Saving page regions", "保存本页识别区域"), None)
                    .edit_layout(self.book.file.clone(), page);
                self.drawer = None;
            }
            Some(Err(e)) => {
                ui.colored_label(ui.visuals().warn_fg_color, e.to_string());
            }
            None => {}
        }
    }

    pub(super) fn proofread(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let Some(b) = self.selected_block() else {
            ui.weak(tr!("Select a passage again.", "请重新选择段落"));
            return;
        };
        kit::section(ui, tr!("Original", "原文"));
        ui.label(&b.text);
        if self.current_record().is_some_and(|t| t.needs_review) {
            ui.colored_label(ui.visuals().warn_fg_color, tr!(
                "Verify the numbers and citations. Only Save revision accepts this text.",
                "请核对数字和引用。点击保存校译版本后才会采用此译文。"
            ));
        }
        kit::section(ui, tr!("Revised translation", "校译稿"));
        let Some(draft) = self.correction.as_mut() else {
            ui.weak(tr!("Select the passage to revise again.", "请重新选择要校译的段落"));
            return;
        };
        ui.add(
            TextEdit::multiline(&mut draft.text)
                .desired_rows(8)
                .desired_width(f32::INFINITY),
        );
        ui.weak(tr!("Revisions are saved separately for this model and glossary. The original translation is preserved.", "校译与当前模型及术语绑定，另存人工版本，不覆盖原译文。"));
        if ui
            .add_enabled_ui(!draft.text.trim().is_empty() && self.busy.is_none(), |ui| {
                kit::primary(ui, icons::FLOPPY_DISK, tr!("Save revision", "保存校译版本"))
            })
            .inner
            .clicked()
        {
            let (Some(draft), Some(route), Some(block)) = (
                self.correction.as_ref(),
                self.route.as_ref(),
                self.selected_block(),
            ) else {
                self.notice = tr!("Passage or model settings unavailable. Select them again.", "段落或模型配置不可用，请重新选择").into();
                return;
            };
            match draft.save(
                block,
                self.book.session.view.page,
                route,
                &self.book.terms,
                &self.book.cache,
            ) {
                Ok(record) => {
                    self.link.write_job(cx).correct(self.book.file.clone(), record);
                    self.drawer = None;
                    self.correction = None;
                }
                Err(e) => self.notice = e.to_string(),
            }
        }
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
    }

    pub(super) fn history(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let registry = cx.engine.as_ref().map(|engine| engine.registry());
        let selected = self.book.session.selection.as_ref().and_then(|a| a.block);
        ui.weak(if selected.is_some() {
            tr!("Showing the selected passage only. Clear the selection to see all versions.", "仅显示所选段的历史版本。取消选区可查看全文历史。")
        } else {
            tr!("Translation history for this project and PDF version.", "显示此课题、此 PDF 版本的历史译文。")
        });
        let mut jump = None;
        let mut any = false;
        for r in self
            .book
            .cache
            .history()
            .iter()
            .rev()
            .filter(|r| r.key.target_language == self.book.cache.language().prompt()
                && selected.is_none_or(|id| id == r.key.block))
        {
            any = true;
            ui.push_id(r.id, |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if kit::action(ui, icons::CROSSHAIR, &trf!("Page {}", "第 {} 页", r.page)).clicked() {
                        jump = Some((r.page, r.key.block));
                    }
                    ui.strong(trf!(
                        "{} · Settings v{}", "{} · 配置 v{}",
                        controls::model_name(&r.key.route, registry.as_deref()), r.key.route.revision
                    ));
                    if r.needs_review {
                        ui.colored_label(ui.visuals().warn_fg_color, tr!("Needs review", "需核对"));
                    }
                    if r.manual_version > 0 {
                        ui.label(trf!("Manual v{}", "人工 v{}", r.manual_version));
                    }
                });
                if r.key.route.kind != rd_core::ProviderKind::ManagedGguf
                    && let Some(model) = &r.reported_model
                    && model != &r.key.route.model_id
                {
                    ui.small(trf!("Reported by service: {model}", "服务报告：{model}"));
                }
                if !r.terms.is_empty() {
                    ui.small(
                        r.terms
                            .iter()
                            .map(|(a, b)| format!("{a}={b}"))
                            .collect::<Vec<_>>()
                            .join(tr!("; ", "；")),
                    );
                }
                ui.weak(&r.original);
                if r.needs_review {
                    if let Some(candidate) = r.review_candidate() {
                        ui.label(candidate);
                    }
                    ui.collapsing(tr!("Model response", "模型原始回复"), |ui| { ui.label(&r.text); });
                } else {
                    ui.label(&r.text);
                    if kit::action(ui, icons::COPY, tr!("Copy this version", "复制此版")).clicked() {
                        ui.ctx().copy_text(r.text.clone());
                    }
                }
            });
        }
        if !any {
            ui.label(tr!("No translations saved yet.", "尚无已记录的译文。"));
        }
        if let Some((page, id)) = jump {
            let boxes = self
                .canvas
                .as_ref()
                .filter(|c| c.layout.page == page)
                .and_then(|c| c.layout.blocks.iter().find(|b| b.id == id))
                .map(Block::boxes)
                .unwrap_or_default();
            self.goto(cx, page, boxes);
            self.drawer = None;
        }
    }
}
