use crate::desk::{Intent,Desk};
use crate::ui::{kit::{self,icons},baseline};
use rd_core::{PaperId,Source,tr,trf};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Papers,
    Baselines,
}

#[derive(Default)]
pub(super) struct ProjectPapers {
    query:String,
    composing:bool,
    popup_query:String,
    view:View,
    selected:Option<PaperId>,
    pending:Option<PaperId>,
    missing_until:Option<std::time::Instant>,
}
impl ProjectPapers {
    pub(super) fn filter_project(&mut self, term: String) {
        self.query = term;
        self.view = View::Papers;
    }

    fn matches(p:&crate::desk::PaperInfo,needle:&str)->bool {
        needle.is_empty() || p.key.to_lowercase().contains(needle) || p.title.to_lowercase().contains(needle)
    }
    pub(super) fn show(&mut self,ui:&mut egui::Ui,cx:&mut Desk){
        let pins=baseline::pins(ui,cx);
        let base=|id|pins.iter().any(|p|p.paper==id);
        let belongs=|p:&crate::desk::PaperInfo|p.projects.contains(&cx.project_id);
        let linked=cx.papers.iter().filter(|p|belongs(p)).count();
        let mut add = None;
        let name = tr!("Add paper", "添加论文");
        let heading = kit::emphasis(tr!("Project papers", "课题论文"), 20.);
        let primary_width = kit::text_width(ui, kit::icon(icons::PLUS))
            + kit::text_width(ui, name.into()) + 6. + ui.spacing().button_padding.x * 2.;
        let inline = kit::text_width(ui, heading.clone()) + ui.spacing().item_spacing.x
            + primary_width + 2. <= ui.available_width();
        let trigger = if inline {
            ui.horizontal(|ui| {
                ui.label(heading);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    kit::primary(ui, icons::PLUS, name)
                }).inner
            }).inner
        } else {
            ui.label(heading);
            kit::primary(ui, icons::PLUS, name)
        };
        egui::Popup::menu(&trigger)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width((ui.ctx().content_rect().width() - 40.).clamp(140., 480.));
                let field = ui.add(egui::TextEdit::singleline(&mut self.popup_query)
                    .hint_text(tr!("Title or citation key", "题名或引用键"))
                    .desired_width(f32::INFINITY));
                if trigger.clicked() {
                    field.request_focus();
                }
                let needle = self.popup_query.trim().to_lowercase();
                let candidates: Vec<_> = cx.papers.iter()
                    .filter(|p| !belongs(p) && Self::matches(p, &needle)).collect();
                if candidates.is_empty() {
                    kit::muted(ui, tr!("No matching papers to add.", "没有可添加的匹配论文。"));
                }
                let list = egui::ScrollArea::vertical().max_height(272.);
                kit::source_list(ui, list, candidates.len(), |ui, i, render| {
                    let p = candidates[i];
                    let row = ui.push_id(p.id, |ui| render(ui, false, icons::PLUS, &p.title, None)).inner;
                    if row.clicked() {
                        add = Some(p.id);
                        ui.close();
                    }
                });
            });
        ui.add_space(8.);
        let field_id = ui.make_persistent_id("project-paper-filter");
        let enter = crate::ui::conversation::review_key(ui, field_id, &mut self.composing);
        let mut filter = |ui: &mut egui::Ui| {
            ui.add(egui::TextEdit::singleline(&mut self.query).id(field_id)
                .hint_text(tr!("Filter project papers", "筛选课题论文"))
                .desired_width(f32::INFINITY))
                .on_hover_text(tr!("Title or citation key · Enter to open PDF", "题名或引用键 · Enter 打开 PDF"));
        };
        let stacked = ui.horizontal_wrapped(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            if kit::choice(ui, self.view == View::Papers, icons::BOOKS,
                &trf!("All ({linked})", "全部（{linked}）")).clicked() { self.view = View::Papers; }
            if kit::choice(ui, self.view == View::Baselines, icons::FLASK,
                &trf!("Baselines ({})", "基线论文（{}）", pins.len())).clicked() { self.view = View::Baselines; }
            if ui.available_size_before_wrap().x >= 174. {
                filter(ui);
                false
            } else {
                true
            }
        }).inner;
        if stacked { filter(ui); }
        ui.separator();
        let needle=self.query.trim().to_lowercase();
        let filtered:Vec<_>=cx.papers.iter().filter(|p|belongs(p) && (self.view==View::Papers||base(p.id)) && Self::matches(p,&needle)).collect();
        if let Some(p)=self.pending && filtered.iter().any(|item|item.id==p){self.selected=self.pending.take();}
        if !filtered.iter().any(|p|Some(p.id)==self.selected){self.selected=filtered.first().map(|p|p.id);}
        let mut open = if enter {
            filtered.iter().find(|p| Some(p.id) == self.selected).map(|p| p.sha)
        } else { None };
        let mut reveal=None;
        if filtered.is_empty(){
            ui.add_space(22.);
            kit::muted(ui, if !needle.is_empty(){tr!("No matching papers.","没有匹配的论文。")}
                else if self.view==View::Baselines{tr!("Link a paper's implementation, then choose Use as baseline.","先关联论文代码，再将它设为基线论文。")}
                else {tr!("Add papers to this project without moving the originals.", "添加课题论文，不移动原件。")});
        }
        let list = egui::ScrollArea::vertical().id_salt(("project-papers", self.view == View::Baselines))
            .auto_shrink([false, false]);
        kit::source_list(ui, list, filtered.len(), |ui, i, render| {
                let p=filtered[i];
                let pinned=base(p.id);
                let glyph=if pinned {icons::FLASK}else if p.sha.is_some(){icons::FILE_PDF}else{icons::BOOKS};
                let row = ui.push_id(p.id, |ui| {
                    render(ui, self.selected == Some(p.id), glyph, &p.title,
                        pinned.then_some(tr!("Baseline", "基线")))
                }).inner;
                if row.clicked() || row.secondary_clicked(){self.selected=Some(p.id);}
                if row.double_clicked() || (row.clicked() && row.interact_pointer_pos().is_none()) {
                    open = Some(p.sha);
                }
                row.context_menu(|ui|{
                    if kit::action(ui,icons::FILE_PDF,tr!("Open PDF","打开 PDF")).clicked(){open=Some(p.sha);ui.close();}
                    if kit::action(ui,icons::FOLDER_OPEN,tr!("Show in Explorer","在资源管理器中显示")).clicked(){reveal=Some(p.id);ui.close();}
                });
        });
        if let Some(id)=add{cx.emit(Intent::LinkPapers(vec![id]));self.pending=Some(id);self.query.clear();self.popup_query.clear();self.view=View::Papers;}
        if let Some(sha)=open{
            if let Some(sha)=sha {cx.open_source(Source::Pdf{sha,page:1,boxes:vec![]});} else {self.missing_until=Some(std::time::Instant::now()+std::time::Duration::from_secs(2));}
        }
        if let Some(remaining)=self.missing_until.and_then(|t|t.checked_duration_since(std::time::Instant::now())){
            ui.ctx().request_repaint_after(remaining);
            egui::Area::new(egui::Id::unique("project-missing-pdf")).anchor(egui::Align2::CENTER_BOTTOM,egui::vec2(0.,-35.)).show(ui.ctx(),|ui|{egui::Frame::popup(ui.style()).show(ui,|ui|{ui.label(tr!("No PDF attached", "这篇论文尚未关联 PDF"));});});
        }
        if let Some(id)=reveal{cx.emit(Intent::Explorer(crate::flow::tools::ExplorerTarget::Paper(id)));}
    }
    pub(super) fn inspector(&mut self,ui:&mut egui::Ui,cx:&mut Desk,lab:&mut crate::ui::lab::Panel){
        let Some(p)=cx.papers.iter().find(|p|Some(p.id)==self.selected && p.projects.contains(&cx.project_id)) else {kit::muted(ui,tr!("Select a project paper to see its code and runs.","选择一篇课题论文以查看代码与运行记录。"));return};
        ui.add_space(8.);
        ui.add(egui::Label::new(kit::emphasis(&p.title, 16.)).wrap());
        let (id, sha) = (p.id, p.sha);
        ui.horizontal_wrapped(|ui| {
            if let Some(sha) = sha
                && kit::action(ui, icons::FILE_PDF, tr!("Open PDF", "打开 PDF")).clicked()
            {
                cx.open_source(Source::Pdf { sha, page: 1, boxes: vec![] });
            }
            if kit::action(ui, icons::FOLDER_OPEN, tr!("Show in Explorer", "在资源管理器中显示")).clicked() {
                cx.emit(Intent::Explorer(crate::flow::tools::ExplorerTarget::Paper(id)));
            }
        });
        ui.separator();
        baseline::paper(ui,cx,id,true);
        lab.paper_runs(ui,cx,id);
    }
}
