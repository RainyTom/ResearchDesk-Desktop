use crate::desk::Desk;
use crate::flow::research::versions::{Plan, papers::{Role, PaperLink, LIMIT}};
use crate::ui::kit::{self, icons};
use super::super::assistant::excerpt_preview;
use egui::{Button, FontId, Label, text::LayoutJob};
use rd_core::{Revision, Source, tr, trf};

fn title(cx: &Desk, sha: Revision) -> &str {
    cx.papers.iter().find(|p| p.sha == Some(sha))
        .map(|p| p.title.as_str()).filter(|s| !s.trim().is_empty())
        .unwrap_or(tr!("Archived PDF", "历史版本 PDF"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_glyphs_beyond_eighty_characters_still_fit_in_the_picker() {
        let ctx = egui::Context::default();
        let excerpt = format!("{} end", "i".repeat(90));
        let mut visible = false;
        let output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(360.);
            excerpt_preview(ui, &excerpt);
        });
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape
                && !text.galley.elided && text.galley.text() == excerpt
            {
                visible = true;
            }
        }
        output.drop_without_applying_deltas();
        assert!(visible);
    }
}

pub(super) fn pick(ui: &mut egui::Ui, cx: &Desk, plan: &mut Plan) -> bool {
    let available = |e: &&rd_core::Evidence| matches!(e.source, Source::Pdf {page,..} if page>0) && !e.excerpt.trim().is_empty();
    if plan.papers.is_empty() && !cx.evidence.iter().any(|e|available(&e)) { return true; }
    kit::section(ui,tr!("Paper evidence", "论文证据"));
    let mut valid=true;
    plan.papers.retain_mut(|link| {
        let mut keep=true;
        ui.push_id(link.id,|ui|{
            let name = title(cx, link.sha);
            ui.add(Label::new(kit::emphasis(name, 14.)).wrap());
            ui.horizontal_wrapped(|ui|{
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.label(trf!("p. {}","第 {} 页",link.page));
                let width = kit::text_width(ui, link.role.label().into()) + ui.spacing().icon_width
                    + 2. * ui.spacing().button_padding.x + ui.spacing().icon_spacing;
                kit::combo("role").width(width).selected_text(link.role.label()).show_ui(ui,|ui|{
                    for role in Role::ALL { ui.selectable_value(&mut link.role,role,role.label()); }
                }).response.accessible_name(tr!("Evidence role", "证据用途"));
                keep=!kit::tool(ui,icons::X,tr!("Unlink excerpt", "移除选段")).clicked();
            });
            if let Some(e)=link.resolve(&cx.evidence) {
                excerpt_preview(ui, &e.excerpt);
            } else if keep {
                valid=false;
                ui.colored_label(ui.visuals().warn_fg_color,tr!("Source changed. Unlink it to continue.","来源已变化，请移除后重新选择。"));
            }
        });
        keep
    });
    if plan.papers.len()<LIMIT {
        let add=kit::action(ui,icons::BOOKMARK,tr!("Link an excerpt", "关联论文选段"));
        egui::Popup::menu(&add).show(|ui| {
            ui.set_width((ui.ctx().content_rect().width() - 36.).clamp(120., 460.));
            egui::ScrollArea::vertical().max_height(320.).show(ui,|ui|{
                let mut available_items=0;
                for e in cx.evidence.iter().rev().filter(available) {
                    if plan.papers.iter().any(|l|l.id==e.id){continue;}
                    let Source::Pdf {sha,page,..}=&e.source else {continue};
                    let name = title(cx, *sha);
                    available_items += 1;
                    let heading = trf!("p. {page} · {name}", "第 {page} 页 · {name}");
                    let width = ui.available_width();
                    let mut job = LayoutJob::simple(
                        format!("{heading}\n"),
                        FontId::new(14., egui::FontFamily::Name("semibold".into())),
                        ui.visuals().text_color(), (width - 2. * ui.spacing().button_padding.x - 2.).max(1.),
                    );
                    job.append(&e.excerpt, 0., egui::TextFormat {
                        font_id: FontId::proportional(14.),
                        color: ui.visuals().weak_text_color(),
                        ..Default::default()
                    });
                    job.wrap.max_rows = 4;
                    let galley = ui.painter().layout_job(job);
                    let row = ui.add(Button::new((egui::WidgetText::from(galley), egui::Atom::grow()))
                        .gap(0.).min_size(egui::vec2(width, 38.)).frame_when_inactive(false))
                        .accessible_name(&heading).on_hover_ui(|ui| {
                            ui.strong(&heading);
                            ui.add(Label::new(&e.excerpt).wrap());
                        });
                    if row.clicked() && let Some(link)=PaperLink::capture(e,Role::Inspiration) {
                        plan.papers.push(link);
                        ui.close();
                        break;
                    }
                }
                if available_items==0 {kit::muted(ui,tr!("All saved excerpts are linked.","所有已存选段均已关联。"));}
            });
        });
    }
    valid
}

pub(super) fn show(ui:&mut egui::Ui,cx:&mut Desk,plan:&Plan) {
    if plan.papers.is_empty() {return;}
    ui.separator();
    kit::section(ui,tr!("Paper evidence", "论文证据"));
    let mut jump=None;
    for link in &plan.papers {
        ui.push_id(link.id,|ui| {
            ui.label(egui::RichText::new(link.role.label()).strong());
            let page=link.page;
            if let Some(e)=link.resolve(&cx.evidence) {
                let name = title(cx, link.sha);
                let label = trf!("p. {page} · {name}", "第 {page} 页 · {name}");
                if ui.add(Button::new((kit::icon(icons::FILE_PDF), kit::row_text(label.as_str())))
                    .frame_when_inactive(false).wrap()).accessible_name(&label)
                    .on_hover_text(tr!("Open at the cited page", "打开引文所在页")).clicked()
                {
                    jump = Some(e.source.clone());
                }
                ui.add(Label::new(&e.excerpt).selectable(true).wrap());
            } else {
                ui.colored_label(ui.visuals().warn_fg_color,trf!("p. {page} · Original evidence unavailable", "第 {page} 页 · 暂无匹配原始证据"));
            }
        });
    }
    if let Some(source)=jump {cx.open_source(source);}
}
