//! User-initiated clipboard transfer of the visible paper set to other apps.
//!
//! The menu offers the current selection or the current matched results,
//! always deduplicated in visible-result order. A click rechecks scope and
//! result freshness, freezes the set, formats it locally, and copies it.
//! Nothing is written to a file and no network request is made.

use super::Panel;
use crate::{
    desk::Desk,
    ui::kit::{self, icons},
};
use egui::{Button, Ui};
use rd_core::{PaperId, tr, trf};
use rd_library::{Catalog, Paper, bibtex_export, csl_json_export, markdown_export, ris_export};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Selected,
    Current,
}

impl Scope {
    fn code(self) -> u8 {
        match self {
            Self::Selected => 0,
            Self::Current => 1,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Selected),
            1 => Some(Self::Current),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    BibTeX,
    CslJson,
    Ris,
    Markdown,
}

impl Format {
    const ALL: [Self; 4] = [Self::BibTeX, Self::CslJson, Self::Ris, Self::Markdown];

    fn label(self) -> &'static str {
        match self {
            Self::BibTeX => tr!("Copy BibTeX", "复制 BibTeX"),
            Self::CslJson => tr!("Copy CSL-JSON", "复制 CSL-JSON"),
            Self::Ris => tr!("Copy RIS", "复制 RIS"),
            Self::Markdown => tr!("Copy Markdown list", "复制 Markdown 列表"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::BibTeX => "BibTeX",
            Self::CslJson => "CSL-JSON",
            Self::Ris => "RIS",
            Self::Markdown => "Markdown",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::BibTeX => icons::FILE_TEXT,
            Self::CslJson => icons::COPY,
            Self::Ris => icons::ROWS,
            Self::Markdown => icons::NOTEBOOK,
        }
    }

    fn detail(self, count: usize) -> String {
        match self {
            Self::BibTeX => trf!(
                "For Zotero, JabRef or LaTeX · {} papers",
                "供 Zotero、JabRef 或 LaTeX · {} 篇",
                count
            ),
            Self::CslJson => trf!(
                "For Zotero, Word or Pandoc · {} papers",
                "供 Zotero、Word 或 Pandoc · {} 篇",
                count
            ),
            Self::Ris => trf!(
                "For EndNote, JabRef or Zotero · {} papers",
                "供 EndNote、JabRef 或 Zotero · {} 篇",
                count
            ),
            Self::Markdown => trf!(
                "For Obsidian, Overleaf or notes · {} papers",
                "供 Obsidian、Overleaf 或笔记 · {} 篇",
                count
            ),
        }
    }

    fn export(self, papers: &[Paper], catalog: &Catalog) -> rd_core::Result<String> {
        match self {
            Self::BibTeX => bibtex_export(papers),
            Self::CslJson => csl_json_export(papers),
            Self::Ris => ris_export(papers),
            Self::Markdown => Ok(markdown_export(papers, catalog)),
        }
    }
}

impl Panel {
    /// Deduplicated paper IDs in visible-result order for one frozen scope.
    fn transfer_ids(&self, scope: Scope) -> Vec<PaperId> {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for hit in &self.hits {
            if scope == Scope::Selected && !self.selection.contains(&hit.paper) {
                continue;
            }
            let current = self
                .rows
                .get(&hit.paper)
                .and_then(|&index| self.catalog.papers.get(index))
                .is_some_and(|paper| paper.id == hit.paper);
            if current && seen.insert(hit.paper) {
                ids.push(hit.paper);
            }
        }
        ids
    }

    fn transfer_papers(&self, scope: Scope) -> Vec<Paper> {
        self.transfer_ids(scope)
            .iter()
            .filter_map(|id| {
                self.rows
                    .get(id)
                    .and_then(|&index| self.catalog.papers.get(index))
                    .filter(|paper| paper.id == *id)
                    .cloned()
            })
            .collect()
    }

    fn copy_transfer(&mut self, ui: &Ui, cx: &mut Desk, scope: Scope, format: Format) {
        if self.waiting_for_results() {
            cx.status(tr!(
                "Results are still updating. Wait for them to finish, then export again.",
                "结果仍在更新，请等待完成后再导出"
            ));
            return;
        }
        if self.bound != Some((cx.vault_id, cx.project_id)) {
            cx.status(tr!(
                "The library scope changed. Open the papers again before exporting.",
                "文献库范围已变化，请重新打开文献页后再导出"
            ));
            return;
        }
        let papers = self.transfer_papers(scope);
        if papers.is_empty() {
            cx.status(match scope {
                Scope::Selected => tr!(
                    "No selected papers in the current results.",
                    "当前结果中没有已选文献"
                ),
                Scope::Current => tr!("No papers in the current results.", "当前结果中没有文献"),
            });
            return;
        }
        match format.export(&papers, &self.catalog) {
            Ok(text) => {
                ui.ctx().copy_text(text);
                cx.status(trf!(
                    "Copied {} references as {}",
                    "已复制 {} 条文献（{}）",
                    papers.len(),
                    format.name()
                ));
            }
            Err(error) => cx.status(error.to_string()),
        }
    }

    pub(super) fn transfer_menu(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let ready = !self.catalog.papers.is_empty() && !self.waiting_for_results();
        let tip = tr!(
            "Copy references to Zotero, Obsidian or another app",
            "将文献复制到 Zotero、Obsidian 等其他应用"
        );
        let button = ui
            .add_enabled_ui(ready, |ui| {
                ui.add(
                    Button::new((
                        kit::icon(icons::EXPORT),
                        tr!("Export", "导出"),
                        kit::icon(icons::CARET_DOWN).size(12.),
                    ))
                    .gap(4.)
                    .frame_when_inactive(false),
                )
                .accessible_name(tr!("Export references", "导出文献"))
            })
            .inner
            .on_hover_text(tip)
            .on_disabled_hover_text(tr!(
                "Export is available after the results load.",
                "结果加载完成后可导出"
            ));
        egui::Popup::menu(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
            ui.set_width(308_f32.min(ui.ctx().content_rect().width() - 42.));
            let scope_id = ui.make_persistent_id("library-transfer-scope");
            let stored = ui.data_mut(|data| data.get_temp::<u8>(scope_id));
            let mut scope = stored
                .and_then(Scope::from_code)
                .unwrap_or(if self.selection.is_empty() {
                    Scope::Current
                } else {
                    Scope::Selected
                });
            let selected = self.transfer_ids(Scope::Selected);
            let current = self.transfer_ids(Scope::Current);
            kit::section(ui, tr!("References to copy", "要复制的文献"));
            let picked = (Scope::Selected, &selected, icons::CHECK_CIRCLE);
            let found = (Scope::Current, &current, icons::MAGNIFYING_GLASS);
            for (value, ids, glyph) in [picked, found] {
                let (label, detail) = match value {
                    Scope::Selected => (
                        tr!("Selected papers", "已选文献"),
                        trf!("{} in the current results", "当前结果中 {} 篇", ids.len()),
                    ),
                    Scope::Current => (
                        tr!("Current results", "当前结果"),
                        trf!("{} papers", "{} 篇文献", ids.len()),
                    ),
                };
                if kit::menu_option(ui, scope == value, glyph, label, &detail).clicked() {
                    scope = value;
                    ui.data_mut(|data| data.insert_temp(scope_id, scope.code()));
                }
            }
            ui.separator();
            kit::section(ui, tr!("Copy as", "复制格式"));
            let count = match scope {
                Scope::Selected => selected.len(),
                Scope::Current => current.len(),
            };
            for format in Format::ALL {
                let clicked = ui
                    .add_enabled_ui(count > 0, |ui| {
                        kit::menu_option(ui, false, format.icon(), format.label(), &format.detail(count))
                    })
                    .inner
                    .clicked();
                if clicked {
                    self.copy_transfer(ui, cx, scope, format);
                    ui.close();
                }
            }
            if count == 0 {
                kit::muted(
                    ui,
                    match scope {
                        Scope::Selected => tr!(
                            "Select a paper in the results first.",
                            "请先在结果中选择文献"
                        ),
                        Scope::Current => tr!("No papers in the current results.", "当前结果中没有文献"),
                    },
                );
            }
            ui.separator();
            kit::muted(
                ui,
                tr!(
                    "Copies to the clipboard only; no file is written.",
                    "仅复制到剪贴板，不写入文件"
                ),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use rd_library::{Hit, HitField, LibraryQuery};
    use std::sync::Arc;

    fn test_paper(key: &str, title: &str) -> Paper {
        let mut p = Paper::default();
        p.key = key.into();
        p.meta.title = title.into();
        p
    }

    fn panel() -> Panel {
        let first = test_paper("A2020", "First paper");
        let second = test_paper("B2021", "Second paper");
        let mut panel = Panel::default();
        panel.rows = std::collections::HashMap::from([(first.id, 0), (second.id, 1)]);
        panel.catalog = Arc::new(Catalog {
            papers: vec![first.clone(), second.clone()],
            ..Default::default()
        });
        let hit = |paper| Hit {
            paper,
            note: None,
            page: None,
            field: HitField::Unfiltered,
            snippet: String::new(),
        };
        panel.hits = vec![hit(first.id), hit(first.id), hit(second.id)];
        panel.selection.insert(second.id);
        panel.query_sent = Some(LibraryQuery::default());
        panel
    }

    /// One real egui frame: rendered text bounds plus any clipboard text the
    /// frame actually produced.
    struct Frame {
        labels: Vec<(String, Rect)>,
        clipboard: Option<String>,
    }

    impl Frame {
        fn center(&self, label: &str) -> Option<Pos2> {
            self.labels
                .iter()
                .find(|(text, _)| text == label)
                .map(|(_, rect)| rect.center())
        }
    }

    fn draw(ctx: &Context, panel: &mut Panel, desk: &mut Desk, width: f32, events: Vec<Event>) -> Frame {
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 520.));
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| panel.transfer_menu(ui, desk),
        );
        let clipboard = output
            .platform_output
            .commands
            .iter()
            .rev()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            });
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                (!text.galley.elided
                    && screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(bounds))
                .then(|| (text.galley.text().to_owned(), bounds))
            })
            .collect();
        output.drop_without_applying_deltas();
        Frame { labels, clipboard }
    }

    fn pointer(pos: Pos2, pressed: bool) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    /// A real pointer click: press and release in separate frames, returning
    /// the release frame (where `clicked` fires).
    fn click(ctx: &Context, panel: &mut Panel, desk: &mut Desk, width: f32, pos: Pos2) -> Frame {
        draw(ctx, panel, desk, width, pointer(pos, true));
        draw(ctx, panel, desk, width, pointer(pos, false))
    }

    /// Poll drawn frames until `label` renders at a rect stable across two
    /// consecutive frames. The popup's first frame is an invisible egui
    /// sizing pass, so a single sighting is not a clickable real rect.
    fn wait_for_text(ctx: &Context, panel: &mut Panel, desk: &mut Desk, width: f32, label: &str) -> Pos2 {
        let mut previous = None;
        for _ in 0..10 {
            let center = draw(ctx, panel, desk, width, vec![]).center(label);
            if center.is_some() && center == previous {
                return center.expect("stable center");
            }
            previous = center;
        }
        panic!("{label:?} never appeared as a stable rendered rect");
    }

    #[test]
    fn frozen_ids_deduplicate_in_visible_order_and_follow_the_scope() {
        let mut panel = panel();
        let first = panel.catalog.papers[0].id;
        let second = panel.catalog.papers[1].id;
        assert_eq!(panel.transfer_ids(Scope::Current), [first, second]);
        assert_eq!(panel.transfer_ids(Scope::Selected), [second]);
        panel.selection.insert(PaperId::new());
        assert_eq!(
            panel.transfer_ids(Scope::Selected),
            [second],
            "a selection outside the visible results must not leak in"
        );
        panel.rows.remove(&second);
        assert_eq!(panel.transfer_ids(Scope::Current), [first], "stale rows must not freeze");
    }

    #[tokio::test]
    async fn export_button_is_accessible_at_narrow_and_desktop_widths() -> anyhow::Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-transfer-").tempdir()?;
        let mut desk = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = panel();
        panel.bound = Some((desk.vault_id, desk.project_id));
        for width in [320., 720., 1440.] {
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| {
                panel.transfer_menu(ui, &mut desk);
            });
            let button = scene.button(tr!("Export references", "导出文献"));
            assert!(button.right() <= width && button.left() >= 0., "{button:?} at {width}");
            assert!(button.expand(1.).contains_rect(scene.full_text(icons::EXPORT)));
        }
        Ok(())
    }

    #[tokio::test]
    async fn menu_copies_the_frozen_selected_then_current_set() -> anyhow::Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-transfer-menu-").tempdir()?;
        let mut desk = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = panel();
        panel.bound = Some((desk.vault_id, desk.project_id));
        let papers = panel.catalog.papers.clone();
        let selected_bibtex = rd_library::bibtex_export(&papers[1..2]).unwrap();
        let current_bibtex = rd_library::bibtex_export(&papers).unwrap();

        let export = wait_for_text(&ctx, &mut panel, &mut desk, 720., tr!("Export", "导出"));
        click(&ctx, &mut panel, &mut desk, 720., export);
        let bibtex = wait_for_text(&ctx, &mut panel, &mut desk, 720., tr!("Copy BibTeX", "复制 BibTeX"));
        let frame = click(&ctx, &mut panel, &mut desk, 720., bibtex);
        assert_eq!(
            frame.clipboard.as_deref(),
            Some(selected_bibtex.as_str()),
            "clipboard must hold exactly the selected paper's BibTeX"
        );
        assert!(
            desk.status_line.contains("Copied 1") && desk.status_line.contains("BibTeX"),
            "status: {}",
            desk.status_line
        );

        let export = wait_for_text(&ctx, &mut panel, &mut desk, 720., tr!("Export", "导出"));
        click(&ctx, &mut panel, &mut desk, 720., export);
        let current = wait_for_text(&ctx, &mut panel, &mut desk, 720., tr!("Current results", "当前结果"));
        click(&ctx, &mut panel, &mut desk, 720., current);
        let bibtex = wait_for_text(&ctx, &mut panel, &mut desk, 720., tr!("Copy BibTeX", "复制 BibTeX"));
        let frame = click(&ctx, &mut panel, &mut desk, 720., bibtex);
        assert_eq!(
            frame.clipboard.as_deref(),
            Some(current_bibtex.as_str()),
            "clipboard must hold both papers in visible order"
        );
        assert!(desk.status_line.contains("Copied 2"), "status: {}", desk.status_line);
        Ok(())
    }

    #[tokio::test]
    async fn copying_is_blocked_while_results_update_or_after_scope_changes() -> anyhow::Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-transfer-guard-").tempdir()?;
        let mut desk = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = panel();
        panel.bound = Some((desk.vault_id, desk.project_id));
        panel.loading = true;
        kit::geometry::draw(&ctx, 720., vec![], |ui| {
            panel.copy_transfer(ui, &mut desk, Scope::Current, Format::BibTeX);
        });
        assert!(desk.status_line.contains("still updating"), "status: {}", desk.status_line);
        panel.loading = false;
        panel.bound = None;
        kit::geometry::draw(&ctx, 720., vec![], |ui| {
            panel.copy_transfer(ui, &mut desk, Scope::Current, Format::BibTeX);
        });
        assert!(desk.status_line.contains("scope changed"), "status: {}", desk.status_line);
        Ok(())
    }
}
