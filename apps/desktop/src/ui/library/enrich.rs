//! User-reviewed enrichment. Only the exact queries on the disclosure screen enter the worker.
use super::{Panel, details::field_name};
use crate::{desk::Desk, flow::library::{Command, MetadataPatch}, ui::{approval, kit::{self, icons}}};
use egui::{Align, Context, Label, Layout, RichText, ScrollArea, TextEdit, Ui};
use rd_core::{PaperId, tr, trf};
use rd_library::{Candidate, Field, Lookup, ScrapeResult, arxiv_id, normalize_doi};
use tokio::sync::mpsc::{self, UnboundedReceiver};

#[derive(Clone, Copy)]
enum Destination {
    Paper(PaperId),
    Import(usize),
}

struct Row {
    to: Destination,
    before: Candidate,
    protected: bool,
    kind: Lookup,
    query: String,
    result: ScrapeResult,
    selected: Option<usize>,
    fields: Vec<Field>,
}

fn suggest(item: &Candidate, title: &str) -> (Lookup, String) {
    if let Some(doi) = normalize_doi(&item.doi) && arxiv_id(&doi).is_none() {
        (Lookup::Doi, doi)
    } else if let Some(id) = item.version_id() {
        (Lookup::Arxiv, id)
    } else {
        (Lookup::Title, title.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

impl Row {
    fn new(to: Destination, item: &Candidate, title: &str, protected: bool) -> Self {
        let (kind, query) = suggest(item, title);
        Self { to, before: item.clone(), protected, kind, query, result: ScrapeResult::default(), selected: None, fields: vec![] }
    }

    fn pick(&mut self, index: usize) {
        let incoming = &self.result.hits[index].candidate;
        self.selected = Some(index);
        self.fields = Field::ALL.into_iter().filter(|&f| {
            f.get(&self.before).is_empty() && !f.get(incoming).trim().is_empty()
        }).collect();
    }

    fn receive(&mut self, response: rd_core::Result<ScrapeResult>) {
        self.fields.clear();
        self.selected = None;
        self.result = response.unwrap_or_else(|e| ScrapeResult { hits: vec![], warnings: vec![e.to_string()] });
        let mut exact = self.result.hits.iter().enumerate().filter(|(_, h)| h.exact);
        if let Some((i, _)) = exact.next() && exact.next().is_none() { self.pick(i); }
    }

    fn confirm_query(&mut self, ui: &mut Ui) {
        if !self.before.title.is_empty() {
            ui.add(Label::new(kit::emphasis(&self.before.title, 15.)).wrap().selectable(true));
        }
        ui.horizontal_wrapped(|ui| {
            for (kind, name) in [(Lookup::Doi, "DOI"), (Lookup::Arxiv, "arXiv ID"), (Lookup::Title, tr!("Title", "题名"))] {
                if ui.selectable_value(&mut self.kind, kind, name).changed() {
                    self.query = match kind {
                        Lookup::Doi => self.before.doi.clone(),
                        Lookup::Arxiv => self.before.arxiv.clone(),
                        Lookup::Title => self.before.title.clone(),
                    };
                }
            }
        });
        ui.add(TextEdit::singleline(&mut self.query).desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(8, 5)))
            .accessible_name(tr!("Metadata query", "元数据查询内容"));
        let sites = match self.kind {
            Lookup::Doi => "Crossref",
            Lookup::Arxiv => "arXiv",
            Lookup::Title => "Crossref · DBLP · arXiv",
        };
        ui.add(Label::new(trf!("Send to {sites}: {}", "发送给 {sites}：{}", self.query.trim()))
            .wrap().selectable(true));
    }

    fn compare(&mut self, ui: &mut Ui) {
        if !self.before.title.is_empty() {
            ui.add(Label::new(kit::emphasis(&self.before.title, 15.)).wrap().selectable(true));
        }
        for warning in &self.result.warnings {
            ui.add(Label::new(RichText::new(warning).color(ui.visuals().warn_fg_color)).wrap());
        }
        if self.result.hits.is_empty() {
            kit::muted(ui, tr!("No matches. Check the title or try an identifier.", "未找到匹配文献。可核对题名或改用标识符。"));
            return;
        }
        let caption = self.selected.map(|i| {
            let h = &self.result.hits[i];
            format!("{} · {} · {}", h.source, h.candidate.year, h.candidate.title)
        }).unwrap_or_else(|| tr!("Select a candidate to review…", "选择候选文献核对…").into());
        let mut pick = None;
        let width = ui.available_width();
        kit::combo("source").width(width).truncate().selected_text(caption)
            .show_ui(ui, |ui| {
                ui.set_max_width(width);
                for (i, hit) in self.result.hits.iter().enumerate() {
                    let c = &hit.candidate;
                    let label = format!("{}  ·  {}  ·  {}\n{}\n{}", hit.source, c.year, c.venue, c.title, c.authors);
                    if ui.add(egui::Button::selectable(self.selected == Some(i), label).wrap()).clicked() { pick = Some(i); }
                }
            }).response.accessible_name(tr!("Metadata candidate", "元数据候选"));
        if let Some(i) = pick { self.pick(i); }
        let Some(i) = self.selected else { return };
        let hit = &self.result.hits[i];
        let candidate = &hit.candidate;
        if !hit.exact {
            ui.colored_label(ui.visuals().warn_fg_color, tr!("Approximate match. Check the authors and publication before applying.", "近似匹配，请核对作者和出版信息。"));
        }
        if self.protected {
            kit::muted(ui, tr!("Existing report fields are protected.", "已有报告字段受保护。"));
        }
        for field in Field::ALL {
            let value = field.get(candidate).trim();
            let old = field.get(&self.before);
            if value.is_empty() { continue; }
            ui.separator();
            let mut use_it = self.fields.contains(&field);
            let same = old.trim() == value;
            let editable = !same && (old.is_empty() || (!self.protected && !matches!(field, Field::Doi | Field::Arxiv)));
            let mut checkbox = |ui: &mut Ui| {
                if ui.add_enabled(editable, egui::Checkbox::new(&mut use_it, field_name(field))).changed() {
                    if use_it { self.fields.push(field); } else { self.fields.retain(|&f| f != field); }
                }
            };
            let values = |ui: &mut Ui| {
                ui.add(Label::new(value).wrap().selectable(true));
                if !old.is_empty() && !same {
                    let previous = trf!("Current: {old}", "已有：{old}");
                    ui.add(Label::new(RichText::new(previous).size(13.).weak()).wrap().selectable(true));
                }
            };
            if ui.available_width() < 390. {
                checkbox(ui);
                values(ui);
            } else {
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(112., 24.), Layout::left_to_right(Align::Center), checkbox);
                    ui.vertical(values);
                });
            }
        }
        if self.fields.is_empty() { kit::muted(ui, tr!("No changes selected.", "尚未选中可更新的字段。")); }
    }
}

enum Phase {
    Disclosure,
    Running(UnboundedReceiver<rd_core::Result<ScrapeResult>>, usize),
    Review,
}

pub(super) struct Dialog {
    rows: Vec<Row>,
    phase: Phase,
}

impl Dialog {
    pub(super) fn import(index: usize, item: &Candidate) -> Self {
        Self { rows: vec![Row::new(Destination::Import(index), item, &item.title, false)], phase: Phase::Disclosure }
    }
    pub(super) fn verified(id: PaperId, before: &Candidate, protected: bool, incoming: Candidate) -> Self {
        let mut row = Row::new(Destination::Paper(id), before, &before.title, protected);
        row.receive(Ok(ScrapeResult {
            hits: vec![rd_library::ScrapeHit { source: tr!("Verification", "核验"), candidate: incoming, exact: true }],
            warnings: vec![],
        }));
        Self { rows: vec![row], phase: Phase::Review }
    }

    fn start(&mut self, cx: &Desk, ctx: &Context) {
        // Freeze the disclosed strings. Never pass a path, a paper object, or a source excerpt.
        let queries = self.rows.iter().map(|r| (r.kind, r.query.trim().to_owned())).collect::<Vec<_>>();
        let (send, recv) = mpsc::unbounded_channel();
        let ctx = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            for (kind, query) in queries {
                if send.is_closed() || send.send(rd_library::scrape(kind, &query)).is_err() { break; }
                ctx.request_repaint();
            }
        });
        self.phase = Phase::Running(recv, 0);
    }

    fn poll(&mut self) {
        let Phase::Running(rx, next) = &mut self.phase else { return };
        while *next < self.rows.len() {
            match rx.try_recv() {
                Ok(result) => self.rows[*next].receive(result),
                Err(mpsc::error::TryRecvError::Empty) => return,
                Err(mpsc::error::TryRecvError::Disconnected) => self.rows[*next].receive(Err(rd_core::DeskError::Cancelled)),
            }
            *next += 1;
        }
        self.phase = Phase::Review;
    }
}

impl Panel {
    pub(super) fn fetch_papers(&mut self, ids: impl IntoIterator<Item = PaperId>) {
        let rows: Vec<_> = ids.into_iter().filter_map(|id| {
            let p = self.catalog.paper(id)?;
            let title = self.display_titles.get(&id).unwrap_or(&p.meta.title);
            Some(Row::new(Destination::Paper(id), &p.meta, title, !p.reports.is_empty()))
        }).collect();
        if !rows.is_empty() { self.enrichment = Some(Dialog { rows, phase: Phase::Disclosure }); }
    }

    pub(super) fn fetch_selection(&mut self) {
        self.fetch_papers(self.selection.clone());
    }

    fn apply_enrichment(&mut self, dialog: Dialog) {
        let mut patches = Vec::new();
        for row in dialog.rows {
            let Some(index) = row.selected.filter(|_| !row.fields.is_empty()) else { continue };
            let mut hits = row.result.hits;
            let item = hits.swap_remove(index).candidate;
            match row.to {
                Destination::Paper(id) => patches.push(MetadataPatch { id, before: row.before, item, fields: row.fields }),
                Destination::Import(index) => {
                    if !self.imports.enrich(index, &row.before, &item, &row.fields) {
                        self.message = tr!("Import candidate changed. Fetch again.", "导入条目已变化，请重新拉取。").into();
                    }
                }
            }
        }
        if !patches.is_empty() { self.flow.send(Command::Enrich(patches)); }
    }

    pub(super) fn show_enrichment(&mut self, ctx: &Context, cx: &Desk) {
        let Some(dialog) = self.enrichment.as_mut() else { return };
        dialog.poll();
        let mut apply = false;
        let mut close = false;
        let count = dialog.rows.len();
        let response = approval::modal(ctx, egui::Id::unique(("library-fetch", self.bound)), false).show(ctx, |ui| {
            ui.set_width(approval::content_width(ctx, false));
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.spacing_mut().item_spacing.y = 7.;
            ui.horizontal(|ui| {
                ui.label(kit::emphasis(trf!("Fetch metadata · {count}", "拉取元数据 · {count} 篇"), 18.));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = kit::tool(ui, icons::X, tr!("Close", "关闭")).clicked();
                });
            });
            let review = matches!(dialog.phase, Phase::Review);
            kit::muted(ui, if review {
                tr!("Only missing fields are preselected. Review each source before applying.", "仅预选缺失字段。请核对来源与候选值后再应用。")
            } else {
                tr!("Only the queries below are sent. PDFs, paths and notes stay on this computer.", "仅发送下方查询内容，不发送 PDF、文件路径或笔记。")
            });
            ui.separator();
            if let Phase::Running(_, done) = dialog.phase {
                ui.add(egui::ProgressBar::new(done as f32 / count as f32).text(format!("{done} / {count}")));
                ui.spinner();
            } else {
                ScrollArea::vertical().id_salt(("paper-matches", review))
                    .max_height((ctx.content_rect().height() - 249.).max(80.)).auto_shrink([false, true]).show(ui, |ui| {
                    for (index, row) in dialog.rows.iter_mut().enumerate() {
                        if index > 0 { ui.add_space(8.); ui.separator(); }
                        ui.push_id(index, |ui| {
                            if review { row.compare(ui); } else { row.confirm_query(ui); }
                        });
                    }
                });
            }
            ui.separator();
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 34.),
                Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
                ui.spacing_mut().interact_size.y = 34.;
                match dialog.phase {
                    Phase::Disclosure => {
                        let ready = dialog.rows.iter().all(|r| !r.query.trim().is_empty());
                        if ui.add_enabled_ui(ready, |ui| kit::primary(ui, icons::GLOBE, tr!("Confirm and search", "确认查询"))).inner.clicked() {
                            dialog.start(cx, ctx);
                        }
                    }
                    Phase::Running(..) => (),
                    Phase::Review => {
                        let n = dialog.rows.iter().filter(|r| !r.fields.is_empty()).count();
                        let label = if n == 1 { tr!("Apply to 1 paper", "应用到 1 篇").to_owned() }
                            else { trf!("Apply to {n} papers", "应用到 {n} 篇") };
                        apply = ui.add_enabled_ui(n > 0, |ui| kit::primary(ui, icons::CHECK, &label)).inner.clicked();
                        if kit::action(ui, icons::ARROW_U_UP_LEFT, tr!("Change query", "修改查询")).clicked() {
                            dialog.phase = Phase::Disclosure;
                        }
                    }
                }
                close |= kit::action(ui, icons::X, tr!("Cancel", "取消")).clicked();
            });
        });
        if apply {
            let approved = self.enrichment.take().unwrap();
            self.apply_enrichment(approved);
        } else if close || response.should_close() {
            self.enrichment = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_library::ScrapeHit;

    fn publication(source: &'static str, exact: bool) -> ScrapeHit {
        ScrapeHit { source, exact, candidate: Candidate {
            title: "A different title".into(), authors: "One and Two".into(),
            year: "2021".into(), doi: "10.1234/article".into(), ..Default::default()
        }}
    }

    #[test]
    fn fetch_metadata_only_an_unambiguous_match_preselects_missing_fields() {
        let base = Candidate { title: "Local title".into(), year: "2018".into(), ..Default::default() };
        let mut row = Row::new(Destination::Import(0), &base, &base.title, false);
        row.receive(Ok(ScrapeResult { hits: vec![publication("DBLP", false)], warnings: vec![] }));
        assert!(row.selected.is_none() && row.fields.is_empty());
        row.receive(Ok(ScrapeResult { hits: vec![publication("Crossref", true), publication("arXiv", true)], warnings: vec![] }));
        assert!(row.selected.is_none() && row.fields.is_empty());
        row.receive(Ok(ScrapeResult { hits: vec![publication("Crossref", true)], warnings: vec![] }));
        assert_eq!(row.fields, [Field::Authors, Field::Doi]);
        row.receive(Err(rd_core::DeskError::Cancelled));
        assert!(row.fields.is_empty() && row.selected.is_none());
    }

    #[test]
    fn fetch_metadata_does_not_leak_titles_when_an_identifier_is_available() {
        let mut base = Candidate { arxiv: "1603.09320v4".into(), doi: "10.1109/TPAMI.2018.2889473".into(), ..Default::default() };
        assert_eq!(suggest(&base, "do not send"), (Lookup::Doi, "10.1109/tpami.2018.2889473".into()));
        base.doi = "10.48550/arXiv.1603.09320".into();
        assert_eq!(suggest(&base, "do not send"), (Lookup::Arxiv, "1603.09320v4".into()));
        assert_eq!(suggest(&Candidate::default(), "one\ntwo"), (Lookup::Title, "one two".into()));
    }
}
