//! A context menu always acts on its own hit, never on the previous inspector selection.
use super::Panel;
use crate::{
    desk::{Desk, Intent},
    flow::tools::{ExplorerTarget, ToolTarget},
    ui::kit::{self, icons},
};
use egui::{Button, Ui, vec2};
use rd_core::{DocumentId, FileRef, Revision, tr};
use rd_library::{CitationStyle, format_reference};
use std::sync::Arc;

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Shape};

    #[test]
    fn reveal_is_distinct_from_opening_the_pdf_or_report() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let sha = Revision::of(b"pdf");
        let report = DocumentId::new();
        let frame = |events| {
            let mut action = None;
            let output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                action = menu(ui, Some(sha), Some(report));
            });
            let location = |name: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == name => Some(t.pos + t.galley.size() * 0.5),
                _ => None,
            }).expect("visible action");
            let open = location(tr!("Open PDF", "打开 PDF"));
            let reveal = location(tr!("Show in Explorer", "在资源管理器中显示"));
            assert!(open.y < reveal.y);
            output.drop_without_applying_deltas();
            (reveal, action)
        };
        let (pos, _) = frame(vec![]);
        let click = |pressed| vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }];
        assert!(frame(click(true)).1.is_none());
        assert!(matches!(frame(click(false)).1, Some(Action::Explorer)));
    }
}

pub(super) enum Action {
    OpenHit,
    Evolution,
    Explorer,
    ExternalPdf(Revision),
    Report(DocumentId),
    Attach,
    Cite(CitationStyle),
    Metadata,
    Fetch,
    Ask,
}

fn item(ui: &mut Ui, glyph: &'static str, label: &str, enabled: bool) -> egui::Response {
    let button = Button::new((kit::icon(glyph).size(16.), kit::row_text(label), egui::Atom::grow()))
        .min_size(vec2(ui.available_width(), 28.)).gap(8.).frame_when_inactive(false);
    ui.add_enabled(enabled, button).accessible_name(label)
}

pub(super) fn menu(
    ui: &mut Ui,
    pdf: Option<Revision>,
    report: Option<DocumentId>,
) -> Option<Action> {
    ui.set_width(232.);
    if item(ui, icons::FILE_PDF, tr!("Open PDF", "打开 PDF"), true).clicked() {
        return Some(Action::OpenHit);
    }
    if let Some(sha) = pdf
        && item(ui, icons::ARROW_SQUARE_OUT, tr!("Open PDF externally", "外部打开 PDF"), true).clicked()
    {
        return Some(Action::ExternalPdf(sha));
    }
    if let Some(id) = report
        && item(ui, icons::NOTEBOOK, tr!("Open report", "打开精读报告"), true).clicked()
    {
        return Some(Action::Report(id));
    }
    if item(ui, icons::GRAPH, super::evolution_title(), true).clicked() {
        return Some(Action::Evolution);
    }
    if item(ui, icons::FOLDER_OPEN, tr!("Show in Explorer", "在资源管理器中显示"), true).clicked() {
        return Some(Action::Explorer);
    }
    if pdf.is_none() && item(ui, icons::PAPERCLIP, tr!("Attach PDF…", "关联原文…"), true).clicked() {
        return Some(Action::Attach);
    }
    ui.separator();
    for (icon, label, style) in [
        (icons::QUOTES, tr!("Copy citation", "复制引用"), CitationStyle::Plain),
        (icons::COPY, tr!("Copy BibTeX", "复制 BibTeX"), CitationStyle::BibTex),
        (icons::COPY, tr!("Copy citation key", "复制引用键"), CitationStyle::Key),
    ] {
        if item(ui, icon, label, true).clicked() {
            return Some(Action::Cite(style));
        }
    }
    ui.separator();
    if item(ui, icons::GLOBE, tr!("Fetch metadata…", "拉取元数据…"), true).clicked() {
        return Some(Action::Fetch);
    }
    if item(ui, icons::NOTE_PENCIL, tr!("Edit metadata…", "编辑元数据…"), true).clicked() {
        return Some(Action::Metadata);
    }
    ui.separator();
    if item(ui, icons::CHAT_CIRCLE_TEXT, tr!("Ask about this paper", "就此文提问"), true)
        .on_hover_text(tr!("Open Library chat with this paper. Nothing is sent automatically.", "在文献库对话中选用本篇，不会自动发送。"))
        .clicked()
    {
        return Some(Action::Ask);
    }
    None
}

impl Panel {
    pub(super) fn row_action(&mut self, index: usize, action: Action, ctx: &egui::Context, cx: &mut Desk) {
        let hit = &self.hits[index];
        let id = hit.paper;
        match action {
            Action::OpenHit => self.open_hit(index, cx),
            Action::Explorer => cx.emit(Intent::Explorer(ExplorerTarget::Paper(id))),
            Action::ExternalPdf(sha) => {
                cx.handoff(ToolTarget::Pdf { path: self.versions[&sha].clone(), sha }, cx.scope());
            }
            Action::Report(note) => {
                if let Some(note) = self.catalog.note(note).filter(|n| n.online) {
                    cx.emit(Intent::OpenFile(FileRef { root: cx.vault_id, path: note.path.clone() }));
                }
            }
            Action::Attach => self.pick(Some(id)),
            Action::Cite(style) => match format_reference(&self.catalog.papers[self.rows[&id]], style) {
                Ok(text) => {
                    ctx.copy_text(text);
                    cx.status(tr!("Citation copied", "已复制引用"));
                }
                Err(error) => cx.status(error.to_string()),
            },
            Action::Fetch => self.fetch_papers([id]),
            Action::Metadata => {
                let catalog = Arc::clone(&self.catalog);
                self.open_metadata(&catalog.papers[self.rows[&id]]);
            }
            Action::Evolution => self.open_evolution(id, cx),
            Action::Ask => self.ask_library(id),
        }
    }
}
