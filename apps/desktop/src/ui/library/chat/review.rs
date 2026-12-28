use super::*;

impl Chat {
    pub(super) fn review(&mut self, ui: &mut Ui, panel: &mut Panel, cx: &mut Desk) {
        let active = self.round.as_ref().is_some_and(|round| round.worker.is_some());
        if kit::action(ui, icons::ARROW_LEFT, if active { tr!("Cancel", "取消") } else { tr!("Back", "返回") }).clicked() { self.drop_round(); return; }
        let worker = self.round.as_ref().and_then(|round| round.worker.as_ref().map(|worker| (worker.status, round.checking, round.done.load(Ordering::Relaxed), round.papers.len())));
        if let Some((status, checking, done, total)) = worker {
            ui.add_space(12.);
            ui.horizontal_wrapped(|ui| {ui.spinner();ui.label(kit::emphasis(status,15.));});
            if checking {
                kit::muted(ui, &trf!("Checked {} of {}", "已核对 {} / {}", done, total));
            }
            return;
        }
        if let Some(round) = self.round.as_ref() && !round.batches.is_empty() {
            let decision = {
                let batch = round.batches.front().unwrap();
                let current = round.total.saturating_sub(round.batches.len()) + 1;
                ui.add_space(8.);
                kit::heading(ui,icons::SHIELD_CHECK,tr!("Review sources", "核对发送材料"));
                ui.add_space(6.);
                ui.label(kit::emphasis(batch.label.as_str(),14.));
                if let Some(filter) = round.filter.as_ref().filter(|f| f.constrained()) {
                    kit::muted(ui, &filter.summary());
                }
                if !round.coverage.is_empty() {
                    ui.add(egui::Label::new(&round.coverage).wrap());
                }
                if !round.evidence.is_empty() {
                    ui.collapsing(tr!("Pages and excerpts", "页码与摘录"), |ui| {
                        egui::ScrollArea::vertical().max_height(192.).show(ui, |ui| {
                            for (index, item) in round.evidence.iter().enumerate() {
                                if let Source::Pdf { page, .. } = item.source
                                    && let Some(doc) = round.papers.iter().find(|p| Some(p.id) == item.paper)
                                {
                                    ui.strong(trf!("E{} · p. {page} · {}", "E{} · 第 {page} 页 · {}", index + 1, doc.title));
                                    ui.add(egui::Label::new(&item.text).wrap());
                                } else if matches!(item.source, Source::Text { .. }) {
                                    ui.strong(citations::excerpt_label(index, item));
                                    ui.add(egui::Label::new(&item.text).wrap());
                                }
                            }
                        });
                    });
                }
                if round.total > 1 {
                    kit::muted(ui, &trf!("Batch {} of {}", "第 {} 批，共 {} 批", current, round.total));
                }
                let papers = round.papers.len();
                let passages = round.evidence.len();
                if round.total == 1 {
                    kit::muted(ui, &trf!("Papers: {papers} · Excerpts: {passages}", "论文：{papers} · 来源片段：{passages}"));
                }
                ui.push_id(("library-send", current), |ui| {
                    approval::chat_review(ui, &batch.effect, batch.prompt(), batch.methods())
                }).inner
            };
            if let Some(decision) = decision {
                if matches!(decision, Decision::Approve) {
                    if let Err(error) = self.approve(panel, cx, ui.ctx()) {
                        self.drop_round();
                        self.error = error.to_string();
                    }
                } else {
                    self.drop_round();
                }
            }
            return;
        }
        if let Some(round) = self.round.as_ref() && round.checking {
            if round.checked.is_empty() {
                fn show(value: &str) -> &str { if value.is_empty() { "—" } else { value } }
                kit::muted(ui, tr!("Exact titles, DOIs and arXiv IDs will be sent to Crossref, DBLP and arXiv.", "准确标题、DOI 和 arXiv 编号将发送至 Crossref、DBLP 和 arXiv 查询。"));
                for paper in &round.papers {
                    ui.strong(show(&paper.before.title));
                    kit::muted(ui, &trf!("DOI: {}", "DOI：{}", show(paper.before.doi.as_str())));
                    kit::muted(ui, &trf!("arXiv: {}", "arXiv：{}", show(paper.before.arxiv.as_str())));
                }
                let start = kit::primary(ui, icons::CHECK, tr!("Check publication records", "核实出版记录")).clicked();
                if start && let Err(error) = self.start_check(panel, cx, ui.ctx()) {
                    self.drop_round();
                    self.error = error.to_string();
                }
                return;
            }
            let mut trade = None;
            for (index, (paper, result)) in round.papers.iter().zip(&round.checked).enumerate() {
                ui.strong(paper.title.as_str());
                match result {
                    Ok(pub_) if pub_.status == rd_library::PublicationStatus::Published => {
                        ui.label(tr!("Published", "已发表"));
                        if pub_.url.is_empty() {
                            if !pub_.source.is_empty() { ui.label(pub_.source.as_str()); }
                        } else {
                            ui.hyperlink_to(if pub_.source.is_empty() { pub_.url.as_str() } else { pub_.source.as_str() }, pub_.url.as_str());
                        }
                        if !pub_.reason.is_empty() { kit::muted(ui, pub_.reason.as_str()); }
                        if pub_.candidate.is_some() && kit::action(ui, icons::CHECK, tr!("Review publication", "核对出版信息")).clicked() { trade = Some(index); }
                    }
                    Ok(pub_) if pub_.status == rd_library::PublicationStatus::Ambiguous => {
                        ui.label(tr!("Needs review", "需复核"));
                        if pub_.url.is_empty() {
                            if !pub_.source.is_empty() { ui.label(pub_.source.as_str()); }
                        } else {
                            ui.hyperlink_to(if pub_.source.is_empty() { pub_.url.as_str() } else { pub_.source.as_str() }, pub_.url.as_str());
                        }
                        if !pub_.reason.is_empty() { kit::muted(ui, pub_.reason.as_str()); }
                    }
                    Ok(pub_) => {
                        ui.label(tr!("Unverified", "未核实"));
                        if pub_.url.is_empty() {
                            if !pub_.source.is_empty() { ui.label(pub_.source.as_str()); }
                        } else {
                            ui.hyperlink_to(if pub_.source.is_empty() { pub_.url.as_str() } else { pub_.source.as_str() }, pub_.url.as_str());
                        }
                        if !pub_.reason.is_empty() { kit::muted(ui, pub_.reason.as_str()); }
                    }
                    Err(error) => { ui.label(trf!("Verification failed: {}", "核实失败：{}", error)); }
                }
                ui.separator();
            }
            if let Some(index) = trade {
                let mut applied = false;
                if let Some(round) = &self.round
                    && let Some(paper) = round.papers.get(index)
                    && let Some(Ok(pub_)) = round.checked.get(index)
                    && pub_.status == rd_library::PublicationStatus::Published
                    && round.validate(panel, cx).is_ok()
                    && let Some(candidate) = &pub_.candidate
                {
                    panel.enrichment = Some(enrich::Dialog::verified(paper.id, &paper.before, paper.report, candidate.clone()));
                    applied = true;
                }
                if applied {
                    self.open = false;
                    self.drop_round();
                } else {
                    self.drop_round();
                    self.error = stale().to_string();
                }
            }
            return;
        }
        let mut apply = false;
        {
            let Some(round) = &mut self.round else { return; };
            if round.selected.is_empty() {
                kit::muted(ui, tr!("Nothing to review.", "暂无待核对内容。"));
                return;
            }
            if round.papers.iter().any(|paper| paper.report) {
                kit::muted(ui, tr!("Tags on papers with reports are protected.", "有报告文献的标签不会被更改。"));
            }
            for (on, patch) in &mut round.selected {
                let title = panel.display_titles.get(&patch.id).map(|title| title.as_str()).unwrap_or_else(|| patch.before.title.as_str());
                ui.checkbox(on, title);
                let show = |values: &[String]| if values.is_empty() { "—".to_owned() } else { values.join(", ") };
                kit::muted(ui, &trf!("Categories: existing {} + new {}", "分类：已有 {} + 新增 {}", show(&patch.previous_categories), show(&patch.categories)));
                kit::muted(ui, &trf!("Tags: existing {} + new {}", "标签：已有 {} + 新增 {}", show(&patch.previous_tags), show(&patch.tags)));
                ui.separator();
            }
            if round.selected.iter().any(|(selected, _)| *selected) && kit::primary(ui, icons::CHECK, tr!("Apply selected", "应用已选")).clicked() { apply = true; }
        }
        if apply {
            if let Some(round) = &self.round && let Err(error) = round.validate(panel, cx) {
                self.drop_round();
                self.error = error.to_string();
                return;
            }
            let patches = self.round.as_mut().map(|round| std::mem::take(&mut round.selected).into_iter().filter_map(|(selected, patch)| selected.then_some(patch)).collect::<Vec<_>>()).unwrap_or_default();
            if !patches.is_empty() {
                panel.flow.send(Command::ApplyGroups(patches));
                self.drop_round();
            }
        }
    }
}
