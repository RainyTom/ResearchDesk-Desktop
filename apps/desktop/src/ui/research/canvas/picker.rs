use super::{icons, kit, model::location, tr, trf, Content, Desk, Ui};
use crate::desk::PaperInfo;
use rd_core::Evidence;

#[derive(Default)]
pub(super) struct Picker {
    query: String,
    evidence_only: bool,
}

enum Item<'a> {
    Paper(&'a PaperInfo),
    Evidence(&'a Evidence),
}

impl Picker {
    pub(super) fn show(&mut self, ui: &mut Ui, cx: &Desk) -> Option<Content> {
        let project = cx.project_id;
        let papers = cx.papers.iter().filter(|p| p.projects.contains(&project));
        let count = papers.clone().count();
        let evidence = cx.evidence.len();
        if count == 0 && evidence == 0 {
            kit::muted(
                ui,
                tr!(
                    "Link a paper or save evidence to this project to add it here.",
                    "在课题中关联论文或保存证据后，即可在这里添加。"
                ),
            );
            return None;
        }
        if count == 0 || evidence == 0 {
            self.evidence_only = count == 0;
        }
        let filter_id = ui.make_persistent_id("material-filter");
        let mut filter = |ui: &mut Ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(filter_id)
                    .hint_text(tr!("Filter materials", "筛选材料"))
                    .desired_width(f32::INFINITY),
            );
        };
        let mut changed = false;
        let stacked = ui
            .horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                if count > 0
                    && kit::choice(
                        ui,
                        !self.evidence_only,
                        icons::BOOKS,
                        &trf!("Papers ({count})", "论文（{count}）"),
                    )
                    .clicked()
                {
                    changed = self.evidence_only;
                    self.evidence_only = false;
                }
                if evidence > 0
                    && kit::choice(
                        ui,
                        self.evidence_only,
                        icons::BOOKMARK,
                        &trf!("Evidence ({evidence})", "证据（{evidence}）"),
                    )
                    .clicked()
                {
                    changed = !self.evidence_only;
                    self.evidence_only = true;
                }
                if ui.available_width() >= 160. {
                    filter(ui);
                    false
                } else {
                    true
                }
            })
            .inner;
        if stacked {
            filter(ui);
        }
        if changed {
            self.query.clear();
        }
        ui.separator();
        let needle = self.query.trim().to_lowercase();
        let matches = |text: &str| needle.is_empty() || text.to_lowercase().contains(&needle);
        let rows: Vec<_> = if self.evidence_only {
            cx.evidence
                .iter()
                .rev()
                .filter(|e| matches(&e.excerpt) || matches(&location(&e.source)))
                .map(Item::Evidence)
                .collect()
        } else {
            papers
                .filter(|p| matches(&p.title) || matches(&p.key))
                .map(Item::Paper)
                .collect()
        };
        if rows.is_empty() {
            kit::muted(ui, tr!("No matching materials.", "没有匹配的材料。"));
        }
        let mut selected = None;
        let list = egui::ScrollArea::vertical()
            .id_salt(("canvas-sources", self.evidence_only, &needle))
            .max_height((ui.available_height() * 0.4).clamp(76., 210.));
        kit::source_list(ui, list, rows.len(), |ui, index, render| {
            match rows[index] {
                Item::Paper(paper) => {
                    let suffix = if paper.sha.is_some() {
                        "PDF"
                    } else {
                        tr!("Metadata", "题录")
                    };
                    let row = ui
                        .push_id(paper.id, |ui| {
                            render(ui, false, icons::PLUS, &paper.title, Some(suffix))
                        })
                        .inner;
                    if row.clicked() {
                        selected = Content::paper(paper, project);
                    }
                }
                Item::Evidence(e) => {
                    let where_ = location(&e.source);
                    let sample = e.excerpt.trim();
                    let label = if sample.is_empty() {
                        where_
                    } else {
                        format!("{where_}  ·  {sample}")
                    };
                    let row = ui
                        .push_id(e.id, |ui| render(ui, false, icons::PLUS, &label, None))
                        .inner;
                    if row.clicked() {
                        selected = Some(Content::Evidence(e.clone()));
                    }
                }
            }
        });
        selected
    }
}
