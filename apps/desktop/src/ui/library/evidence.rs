//! Evidence Search controls on the existing Papers surface.
//!
//! The bar is visible for explicit Evidence Search (in any mode, defaulting
//! to Hybrid on entry; Reranked is opt-in) and for ranked queries. Ordinary
//! Exact (literal) browsing keeps the original table untouched: no extra
//! row is rendered and the saved default query stays literal. Provider discovery, review drafting
//! and export are delegated to their owners; this module only places the
//! controls and routes clicks, and never performs network or file work.
use super::{
    Panel,
    toolbar::{area_name, retrieval_label},
};
use crate::{
    desk::Desk,
    ui::{
        kit::{self, icons},
        shell::commands::EvidenceRefusal,
    },
};
use egui::{Label, RichText, Ui};
use rd_core::{PaperId, tr, trf};
use rd_library::{LibraryQuery, RetrievalMode};
use std::time::Instant;

fn scope_summary(query: &LibraryQuery) -> String {
    let mut parts = vec![area_name(query.area).to_owned()];
    if let Some(status) = query.status {
        parts.push(status.label().to_owned());
    }
    if query.project.is_some() {
        parts.push(tr!("Linked papers only", "仅已关联文献").to_owned());
    }
    if let Some(set) = &query.constellation {
        parts.push(trf!(
            "Paper universe · {} papers",
            "论文宇宙 · {} 篇",
            set.len()
        ));
    }
    if !query.tag.is_empty() {
        parts.push(trf!("Tag: {}", "标签：{}", query.tag));
    }
    if !query.folder.is_empty() {
        parts.push(trf!("Folder: {}", "文件夹：{}", query.folder));
    }
    if !query.year.is_empty() {
        parts.push(trf!("Year: {}", "年份：{}", query.year));
    }
    if !query.venue.is_empty() {
        parts.push(trf!("Venue: {}", "会议 / 期刊：{}", query.venue));
    }
    if query.has_pdf {
        parts.push(tr!("Has PDF", "有原文 PDF").to_owned());
    }
    parts.join(" · ")
}

impl Panel {
    /// Whether the Papers surface shows the evidence controls: either the
    /// user entered Evidence Search explicitly (kept even in Exact mode, so
    /// the same draft and scope can flip back), or the active query itself
    /// is ranked. Ordinary Exact browsing never shows the bar.
    pub(super) fn evidence_mode(&self) -> bool {
        self.evidence_view || self.view.query.retrieval != RetrievalMode::Literal
    }

    /// Mode switch, scope/count line and the discover/review/export actions.
    /// Every row wraps, so a 720px window reflows instead of clipping.
    pub(super) fn evidence_bar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.evidence_mode() {
            return;
        }
        // One inset control area: modes, the single scope/count line and
        // the actions share tight spacing instead of stacked dead rows, so
        // paper rows stay visible at compact heights.
        egui::Frame::NONE
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(8.)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 3.;
        // The inset bar spans the full content width instead of shrinking
        // to a floating card; the receipt sits beside the mode choices
        // when they fit on one wrapped row and reflows below them when
        // narrow, losing no controls either way.
        ui.set_min_width(ui.available_width());
        let scope = scope_summary(&self.view.query);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            for (mode, glyph) in [
                (RetrievalMode::Literal, icons::MAGNIFYING_GLASS),
                (RetrievalMode::Hybrid, icons::STACK),
                (RetrievalMode::Reranked, icons::FUNNEL),
            ] {
                if kit::choice(
                    ui,
                    self.view.query.retrieval == mode,
                    glyph,
                    retrieval_label(mode),
                )
                .clicked()
                {
                    self.view.query.retrieval = mode;
                    if mode != RetrievalMode::Literal {
                        self.evidence_view = true;
                    }
                    let _ = cx.record_preference(
                        "retrieval",
                        crate::flow::memory::retrieval_token(mode),
                    );
                }
            }
            ui.separator();
            if kit::choice(
                ui,
                self.view.query.has_pdf,
                icons::FILE_PDF,
                tr!("Has PDF", "有原文 PDF"),
            )
            .clicked()
            {
                self.view.query.has_pdf = !self.view.query.has_pdf;
            }
            ui.separator();
            let waiting = self.waiting_for_results();
            // O(1): computed once when the results were accepted, and kept
            // while the next search is pending instead of re-collecting hits.
            // A pending count is labelled previous, never presented as the
            // current completed count, and zero is not shown while pending.
            let matched = self.matched_count;
            if waiting {
                ui.spinner();
                if matched == 0 {
                    kit::muted(ui, tr!("Searching…", "正在检索…"));
                }
            }
            let count_text = if waiting && matched == 0 {
                None
            } else if matched == 1 {
                Some(if waiting {
                    tr!("Previous: 1 paper matched", "上次匹配 1 篇").to_owned()
                } else {
                    tr!("1 paper matches", "1 篇匹配").to_owned()
                })
            } else if waiting {
                Some(trf!(
                    "Previous: {matched} papers matched",
                    "上次匹配 {matched} 篇"
                ))
            } else {
                Some(trf!("{matched} papers match", "{matched} 篇匹配"))
            };
            // Single wrapped receipt line: count and indexed total first
            // (the toolbar caption badge is suppressed in this mode), with
            // the scope appended once instead of occupying its own row.
            let mut line_parts: Vec<String> = Vec::new();
            if let Some(mut text) = count_text {
                if self.index_stats.indexed > 0 {
                    text.push_str(&trf!(
                        " · {} indexed",
                        " · 已索引 {} 篇",
                        self.index_stats.indexed
                    ));
                }
                line_parts.push(text);
            }
            line_parts.push(trf!("Scope: {scope}", "范围：{scope}"));
            let line = line_parts.join(" · ");
            ui.add(Label::new(RichText::new(line).small().weak()).wrap());
        });
        if self.weak_evidence {
            ui.add(
                Label::new(
                    RichText::new(tr!(
                        "Some matches are approximate or metadata-only leads — verify the source before citing.",
                        "部分匹配为近似或仅元数据线索，引用前请核对原文。"
                    ))
                    .small()
                    .color(ui.visuals().warn_fg_color),
                )
                .wrap(),
            );
        }
        if !self.waiting_for_results() && self.hits.is_empty() && self.matched_count == 0 {
            ui.horizontal_wrapped(|ui| {
                kit::muted(
                    ui,
                    tr!(
                        "No papers match the current scope.",
                        "当前范围没有匹配的文献。"
                    ),
                );
                if kit::action(
                    ui,
                    icons::ERASER,
                    tr!("Clear search and scope", "清除搜索与范围"),
                )
                .clicked()
                {
                    self.view.query = LibraryQuery {
                        order: self.view.query.order,
                        reverse: self.view.query.reverse,
                        area: self.view.query.area,
                        ..Default::default()
                    };
                    self.evidence_view = false;
                }
            });
        }
        if self.results_capped {
            ui.add(
                Label::new(
                    RichText::new(tr!(
                        "Results capped — refine the search to see more.",
                        "结果已截断，请缩小检索范围。"
                    ))
                    .small()
                    .color(ui.visuals().warn_fg_color),
                )
                .wrap(),
            );
        }
        ui.horizontal_wrapped(|ui| {
            self.discover_button(ui, cx);
            let waiting = self.waiting_for_results();
            if waiting {
                // Indeterminate pending action: a spinner beside the
                // still-visible but disabled review button. The draft
                // guard stays strict — nothing is built from a result
                // set that is still changing.
                ui.spinner();
            }
            let can_review = !waiting && !self.hits.is_empty();
            let review = ui
                .add_enabled_ui(can_review, |ui| {
                    kit::action(ui, icons::LIST_CHECKS, tr!("Build review", "生成综述"))
                })
                .inner;
            let review = if waiting {
                review.on_hover_text(tr!(
                    "Waiting for matching results…",
                    "正在等待匹配结果…"
                ))
            } else {
                review
            };
            if review.clicked() {
                self.build_review_from_hits(cx);
            }
            self.transfer_menu(ui, cx);
        });
        });
        ui.add_space(4.);
    }

    /// The first surface blocking an evidence switch, in guard order:
    /// standalone report editor, open reader, then a pending decision.
    pub(crate) fn evidence_refusal(&self, cx: &Desk) -> Option<EvidenceRefusal> {
        if self.report_mode {
            Some(EvidenceRefusal::Report)
        } else if cx.reading {
            Some(EvidenceRefusal::Reading)
        } else if self.awaiting_decision() {
            Some(EvidenceRefusal::Review)
        } else {
            None
        }
    }

    /// Switch the Papers surface into explicit Evidence Search and queue a
    /// fresh search through the existing worker. Default entry is Hybrid;
    /// an already-chosen Reranked mode persists (opt-in), and ordinary
    /// Papers stays Literal until this entry. `text` and `constellation`
    /// replace the current query only when `Some`; every other facet and
    /// scope is kept, and the scope is never silently broadened. Returns
    /// `true` only when the switch happened — callers then emit
    /// `Intent::LibraryCenter`. Pending decisions, busy chat work, the
    /// standalone report editor and an open reader refuse the switch with
    /// no mutation and a concise status reason (never the query), and chat
    /// drafts are never touched.
    pub(crate) fn begin_evidence_search(
        &mut self,
        cx: &mut crate::desk::Desk,
        text: Option<String>,
        constellation: Option<std::collections::BTreeSet<rd_core::PaperId>>,
    ) -> bool {
        if let Some(reason) = self.evidence_refusal(cx) {
            cx.status(reason.message());
            return false;
        }
        if let Some(text) = text {
            self.view.query.text = text;
        }
        if let Some(constellation) = constellation {
            self.view.query.constellation = Some(constellation);
        }
        if self.view.query.retrieval == RetrievalMode::Literal {
            self.view.query.retrieval = RetrievalMode::Hybrid;
        }
        self.evidence_view = true;
        self.page = super::Page::Papers;
        // Stale hits of the previous scope must not pose as constellation
        // results; selection/current survive for accept_results to prune
        // against the fresh visible set.
        self.hits.clear();
        self.active_row = None;
        self.match_reasons.clear();
        self.results_capped = false;
        self.weak_evidence = false;
        self.matched_count = 0;
        self.query_override = true;
        self.search_at = Some(Instant::now());
        true
    }

    /// The short, genuine reason the selected paper matched, when the ranked
    /// service supplied one. Metadata-only leads stay leads: no reason is
    /// invented here and an empty reason renders nothing.
    pub(super) fn why_matched(&self, ui: &mut Ui, id: PaperId) {
        let Some(reason) = self.match_reasons.get(&id).filter(|r| !r.trim().is_empty()) else {
            return;
        };
        kit::section(ui, tr!("Why this matched", "匹配理由"));
        ui.add(
            Label::new(RichText::new(reason).size(13.5))
                .wrap()
                .selectable(true),
        );
        ui.separator();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit;
    use egui::{Event, Modifiers, PointerButton, RawInput, Rect, Shape, vec2};
    use rd_library::{Hit, HitField, IndexStats};

    fn desk() -> anyhow::Result<(tempfile::TempDir, Desk)> {
        let dir = tempfile::Builder::new()
            .prefix("rd-evidence-bar-")
            .tempdir()?;
        let cx = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        Ok((dir, cx))
    }

    fn panel() -> Panel {
        let mut panel = Panel::default();
        let paper = rd_library::Paper {
            id: PaperId::new(),
            ..Default::default()
        };
        let id = paper.id;
        panel.rows.insert(id, 0);
        panel.catalog = std::sync::Arc::new(rd_library::Catalog {
            papers: vec![paper],
            ..Default::default()
        });
        panel.accept_results(vec![Hit {
            paper: id,
            note: None,
            page: None,
            field: HitField::Title,
            snippet: String::new(),
        }]);
        panel
            .match_reasons
            .insert(id, "Title contains the search phrase".into());
        panel.results_capped = true;
        panel.index_stats = IndexStats {
            indexed: 42,
            ..Default::default()
        };
        panel.view.query.retrieval = RetrievalMode::Reranked;
        panel.query_sent = Some(panel.view.query.clone());
        panel
    }

    fn click(ctx: &egui::Context, width: f32, pos: egui::Pos2, render: &mut impl FnMut(&mut Ui)) {
        for pressed in [true, false] {
            let events = vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ];
            kit::geometry::draw(ctx, width, events, &mut *render);
        }
    }

    #[tokio::test]
    async fn evidence_bar_keeps_every_control_inside_narrow_and_wide_windows() -> anyhow::Result<()>
    {
        let (_dir, mut desk) = desk()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        for width in [290., 450., 720., 900.] {
            let mut panel = panel();
            let scene =
                kit::geometry::draw(&ctx, width, vec![], |ui| panel.evidence_bar(ui, &mut desk));
            let labels = [
                tr!("Exact", "精确"),
                tr!("Hybrid", "混合"),
                tr!("Reranked", "重排"),
                tr!("Has PDF", "有原文 PDF"),
                tr!("Build review", "生成综述"),
            ];
            let mut rects = Vec::new();
            for label in labels {
                let rect = scene.button(label);
                assert!(
                    rect.left() >= 0. && rect.right() <= width + 1.,
                    "{label} escapes width {width}: {rect:?}"
                );
                rects.push(rect);
            }
            for pair in rects.windows(2) {
                assert!(
                    !pair[0].intersect(pair[1]).is_positive(),
                    "controls overlap at width {width}: {:?} {:?}",
                    pair[0],
                    pair[1]
                );
            }
            scene.full_text(tr!(
                "Results capped — refine the search to see more.",
                "结果已截断，请缩小检索范围。"
            ));
            let scope = trf!("Scope: {}", "范围：{}", scope_summary(&panel.view.query));
            let line = format!(
                "{} · {scope}",
                tr!("1 paper matches · 42 indexed", "1 篇匹配 · 已索引 42 篇")
            );
            scene.full_text(&line);
        }
        Ok(())
    }

    #[tokio::test]
    async fn evidence_bar_mode_and_pdf_controls_change_the_query() -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = panel();
        let scene = kit::geometry::draw(&ctx, 720., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        let exact = scene.button(tr!("Exact", "精确")).center();
        let hybrid = scene.button(tr!("Hybrid", "混合")).center();
        let has_pdf = scene.button(tr!("Has PDF", "有原文 PDF")).center();
        click(&ctx, 720., has_pdf, &mut |ui| {
            panel.evidence_bar(ui, &mut desk)
        });
        assert!(panel.view.query.has_pdf);
        click(&ctx, 720., hybrid, &mut |ui| {
            panel.evidence_bar(ui, &mut desk)
        });
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Hybrid);
        click(&ctx, 720., exact, &mut |ui| {
            panel.evidence_bar(ui, &mut desk)
        });
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Literal);
        // Choosing Hybrid made this explicit Evidence Search, and explicit
        // evidence stays present while the mode is Exact so the same draft
        // and scope can flip straight back.
        assert!(panel.evidence_view);
        assert!(
            panel.evidence_mode(),
            "explicit Evidence Search stays in Exact"
        );
        let scene = kit::geometry::draw(&ctx, 720., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        scene.button(tr!("Build review", "生成综述"));
        // Guard the default non-explicit table: no evidence view and a
        // literal query draw no evidence controls at all.
        let mut plain = Panel::default();
        assert!(!plain.evidence_view && !plain.evidence_mode());
        let scene = kit::geometry::draw(&ctx, 720., vec![], |ui| plain.evidence_bar(ui, &mut desk));
        assert!(scene.buttons(tr!("Build review", "生成综述")).is_empty());
        assert!(scene.buttons(tr!("Exact", "精确")).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn evidence_search_rail_entry_opens_papers_in_hybrid_mode() -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = Panel::default();
        let scene =
            kit::geometry::draw(&ctx, 300., vec![], |ui| panel.knowledge_nav(ui, &mut desk));
        let entry = scene.button(tr!("Evidence Search", "证据检索")).center();
        click(&ctx, 300., entry, &mut |ui| {
            panel.knowledge_nav(ui, &mut desk)
        });
        assert_eq!(panel.page, super::super::Page::Papers);
        assert_eq!(
            panel.view.query.retrieval,
            RetrievalMode::Hybrid,
            "default Evidence Search entry is Hybrid; Reranked stays opt-in"
        );
        assert!(
            panel.evidence_view,
            "rail entry is the explicit Evidence Search route"
        );
        assert!(panel.evidence_mode());
        // The plain Papers route stays Exact: a default query is literal.
        assert_eq!(
            LibraryQuery::default().retrieval,
            RetrievalMode::Literal,
            "existing Papers access must keep the Exact default"
        );
        Ok(())
    }

    #[test]
    fn accepting_results_prunes_reasons_and_counts_deduped_papers_once() {
        let (a, b) = (PaperId::new(), PaperId::new());
        let mut panel = Panel::default();
        panel.match_reasons.insert(a, "matches a".into());
        panel.match_reasons.insert(b, "matches b".into());
        let hit = |paper| Hit {
            paper,
            note: None,
            page: None,
            field: HitField::Title,
            snippet: String::new(),
        };
        // Two hits for one paper (e.g. two pages) are one matched paper.
        panel.accept_results(vec![hit(a), hit(a)]);
        assert_eq!(panel.match_reasons.len(), 1);
        assert!(panel.match_reasons.contains_key(&a));
        assert_eq!(panel.matched_count, 1);
    }

    #[tokio::test]
    async fn explicit_evidence_view_keeps_controls_after_exact_and_shows_pending_count()
    -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = panel();
        panel.evidence_view = true;
        panel.view.query.text = "hnsw".into();
        let scene = kit::geometry::draw(&ctx, 450., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        let exact = scene.button(tr!("Exact", "精确")).center();
        click(&ctx, 450., exact, &mut |ui| {
            panel.evidence_bar(ui, &mut desk)
        });
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Literal);
        assert!(
            panel.evidence_mode(),
            "explicit Evidence Search keeps its row in Exact"
        );
        assert_eq!(
            panel.view.query.text, "hnsw",
            "draft survives the mode switch"
        );
        // Back to Hybrid from the same bar, same draft and scope.
        let scene = kit::geometry::draw(&ctx, 450., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        let hybrid = scene.button(tr!("Hybrid", "混合")).center();
        click(&ctx, 450., hybrid, &mut |ui| {
            panel.evidence_bar(ui, &mut desk)
        });
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Hybrid);
        assert_eq!(panel.view.query.text, "hnsw");
        // While the next search is pending the last accepted count stays
        // (O(1)) but is labelled previous, never as the current count.
        panel.query_sent = None;
        assert!(panel.waiting_for_results());
        let scene = kit::geometry::draw(&ctx, 450., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        let scope_line = trf!("Scope: {}", "范围：{}", scope_summary(&panel.view.query));
        scene.full_text(&format!(
            "{} · {scope_line}",
            trf!(
                "Previous: {} paper matched · {} indexed",
                "上次匹配 {} 篇 · 已索引 {} 篇",
                panel.matched_count,
                panel.index_stats.indexed
            )
        ));
        Ok(())
    }

    #[test]
    fn scope_summary_names_the_constellation_count_including_empty() {
        let (a, b) = (PaperId::new(), PaperId::new());
        let mut query = LibraryQuery::default();
        query.constellation = Some([a, b].into_iter().collect());
        assert!(scope_summary(&query).contains("Paper universe · 2 papers"));
        query.constellation = Some(Default::default());
        assert!(
            scope_summary(&query).contains("Paper universe · 0 papers"),
            "an empty constellation is a visible no-results scope, never broadened away"
        );
    }

    #[tokio::test]
    async fn begin_evidence_search_refuses_pending_decisions_without_mutating() -> anyhow::Result<()>
    {
        let (_dir, mut desk) = desk()?;
        let mut panel = Panel::default();
        panel.imports.open = true;
        assert!(!panel.begin_evidence_search(&mut desk, Some("x".into()), None));
        assert_eq!(panel.page, super::super::Page::Home);
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Literal);
        assert_eq!(panel.view.query.text, "");
        assert!(!panel.evidence_view);
        assert!(panel.search_at.is_none());
        let mut panel = Panel::default();
        panel.set_report_mode(true);
        assert!(!panel.begin_evidence_search(&mut desk, None, None));
        assert!(!panel.evidence_view);
        Ok(())
    }

    #[tokio::test]
    async fn begin_evidence_search_keeps_facets_and_clears_only_stale_hits() -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        let mut panel = panel();
        let id = panel.catalog.papers[0].id;
        let outside = PaperId::new();
        panel.view.query.text = "old draft".into();
        panel.view.query.tag = "ANN".into();
        panel.view.query.has_pdf = true;
        panel.view.query.constellation = Some([outside].into_iter().collect());
        panel.selection.insert(id);
        panel.view.current = Some(id);
        panel.view.query.retrieval = RetrievalMode::Literal;
        assert!(panel.begin_evidence_search(&mut desk, None, None));
        assert_eq!(panel.page, super::super::Page::Papers);
        assert!(panel.evidence_view);
        assert_eq!(
            panel.view.query.retrieval,
            RetrievalMode::Hybrid,
            "default entry from ordinary Papers is Hybrid, not Reranked"
        );
        assert_eq!(
            panel.view.query.text, "old draft",
            "None keeps the draft text"
        );
        assert_eq!(panel.view.query.tag, "ANN", "prior facets survive");
        assert!(panel.view.query.has_pdf);
        assert_eq!(
            panel.view.query.constellation.as_ref().unwrap().len(),
            1,
            "None keeps the prior constellation scope"
        );
        assert!(
            panel.hits.is_empty(),
            "stale hits never pose as new-scope results"
        );
        assert!(panel.match_reasons.is_empty());
        assert!(!panel.results_capped);
        assert_eq!(panel.matched_count, 0);
        assert!(
            panel.selection.contains(&id),
            "inspector selection is preserved"
        );
        assert_eq!(panel.view.current, Some(id));
        assert!(
            panel.search_at.is_some(),
            "search is queued via the worker path"
        );
        assert!(panel.query_override);
        // An explicit Reranked choice persists across re-entry.
        panel.view.query.retrieval = RetrievalMode::Reranked;
        // Some replaces only its own field; an empty constellation stays an
        // explicit no-results scope instead of broadening back to all papers.
        assert!(panel.begin_evidence_search(
            &mut desk,
            Some("new".into()),
            Some(std::collections::BTreeSet::new()),
        ));
        assert_eq!(panel.view.query.text, "new");
        assert!(
            panel
                .view
                .query
                .constellation
                .as_ref()
                .is_some_and(|set| set.is_empty())
        );
        assert_eq!(panel.view.query.tag, "ANN");
        assert_eq!(
            panel.view.query.retrieval,
            RetrievalMode::Reranked,
            "explicit Reranked persists where possible"
        );
        Ok(())
    }

    #[test]
    fn weak_evidence_comes_from_worker_signal_not_reason_strings() {
        // The worker supplies Results.weak (false for Literal); the tick
        // acceptance path copies it verbatim. Accepting hits afterwards must
        // never re-derive it by parsing reason display text.
        let a = PaperId::new();
        let hit = |field| Hit {
            paper: a,
            note: None,
            page: None,
            field,
            snippet: String::new(),
        };
        let mut panel = Panel::default();
        panel.weak_evidence = true;
        panel.match_reasons.insert(a, "Exact DOI match".into());
        panel.accept_results(vec![hit(HitField::Title)]);
        assert!(
            panel.weak_evidence,
            "worker signal survives acceptance untouched"
        );
        panel.weak_evidence = false;
        panel
            .match_reasons
            .insert(a, "Approximate metadata-only match".into());
        panel.accept_results(vec![hit(HitField::Metadata)]);
        assert!(
            !panel.weak_evidence,
            "approximate wording in a reason string must not set the flag"
        );
    }

    #[tokio::test]
    async fn empty_stable_evidence_offers_clear_search_and_scope() -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut panel = panel();
        panel.evidence_view = true;
        panel.accept_results(vec![]);
        panel.view.query.text = "hnsw".into();
        panel.view.query.constellation = Some([PaperId::new()].into_iter().collect());
        panel.query_sent = Some(panel.view.query.clone());
        assert!(!panel.waiting_for_results(), "settled empty results");
        let scene = kit::geometry::draw(&ctx, 450., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        let clear = scene
            .button(tr!("Clear search and scope", "清除搜索与范围"))
            .center();
        click(&ctx, 450., clear, &mut |ui| {
            panel.evidence_bar(ui, &mut desk)
        });
        assert_eq!(panel.view.query.text, "");
        assert!(panel.view.query.constellation.is_none());
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Literal);
        assert!(!panel.evidence_view);
        Ok(())
    }

    #[tokio::test]
    async fn why_matched_shows_the_service_reason_and_nothing_without_one() -> anyhow::Result<()> {
        let _dir = tempfile::Builder::new()
            .prefix("rd-evidence-reason-")
            .tempdir()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let texts = |panel: &Panel, id: PaperId| {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(288., 300.));
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| panel.why_matched(ui, id),
            );
            let visible: Vec<String> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(label)
                        if !label.galley.elided
                            && screen.intersect(shape.clip_rect).expand(1.).contains_rect(
                                label.galley.rect.translate(label.pos.to_vec2()),
                            ) =>
                    {
                        Some(label.galley.text().to_owned())
                    }
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            visible
        };
        let mut panel = panel();
        let id = panel.catalog.papers[0].id;
        let shown = texts(&panel, id);
        assert!(
            shown
                .iter()
                .any(|t| t == "Title contains the search phrase"),
            "{shown:?}"
        );
        panel.match_reasons.clear();
        let hidden = texts(&panel, id);
        assert!(
            !hidden
                .iter()
                .any(|t| t == tr!("Why this matched", "匹配理由")),
            "no reason, no section: {hidden:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn evidence_refusals_report_a_localized_reason_without_the_query() -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        // Report editor: guard order wins over every other cause.
        let mut panel = Panel::default();
        panel.set_report_mode(true);
        panel.imports.open = true;
        desk.reading = true;
        desk.status_line.clear();
        assert_eq!(panel.evidence_refusal(&desk), Some(EvidenceRefusal::Report));
        assert!(!panel.begin_evidence_search(&mut desk, Some("secret phrase".into()), None));
        assert_eq!(desk.status_line, EvidenceRefusal::Report.message());
        assert!(!desk.status_line.contains("secret"));
        assert_eq!(panel.view.query.text, "");
        assert!(!panel.evidence_view);
        // Open reader: nothing queued or cleared behind the refusal.
        let mut panel = self::panel();
        panel.view.query.text = "old draft".into();
        let queued_at = panel.search_at;
        desk.reading = true;
        desk.status_line.clear();
        assert_eq!(
            panel.evidence_refusal(&desk),
            Some(EvidenceRefusal::Reading)
        );
        assert!(!panel.begin_evidence_search(&mut desk, Some("secret phrase".into()), None));
        assert_eq!(desk.status_line, EvidenceRefusal::Reading.message());
        assert!(!desk.status_line.contains("secret"));
        assert_eq!(panel.view.query.text, "old draft");
        assert_eq!(panel.view.query.retrieval, RetrievalMode::Reranked);
        assert!(!panel.hits.is_empty(), "stale hits survive a refusal");
        assert!(!panel.match_reasons.is_empty());
        assert!(panel.results_capped);
        assert_eq!(
            panel.search_at, queued_at,
            "no search queued behind a refusal"
        );
        desk.reading = false;
        // Pending decision.
        let mut panel = Panel::default();
        panel.imports.open = true;
        desk.status_line.clear();
        assert_eq!(panel.evidence_refusal(&desk), Some(EvidenceRefusal::Review));
        assert!(!panel.begin_evidence_search(&mut desk, Some("secret phrase".into()), None));
        assert_eq!(desk.status_line, EvidenceRefusal::Review.message());
        assert!(!desk.status_line.contains("secret"));
        assert_eq!(panel.page, super::super::Page::Home);
        assert!(panel.search_at.is_none());
        // Each cause reads differently, and success writes no refusal status.
        assert_ne!(
            EvidenceRefusal::Report.message(),
            EvidenceRefusal::Reading.message()
        );
        assert_ne!(
            EvidenceRefusal::Reading.message(),
            EvidenceRefusal::Review.message()
        );
        let mut panel = Panel::default();
        assert_eq!(panel.evidence_refusal(&desk), None);
        desk.status("unchanged");
        assert!(panel.begin_evidence_search(&mut desk, None, None));
        assert_eq!(desk.status_line, "unchanged");
        Ok(())
    }

    #[tokio::test]
    async fn evidence_bar_at_720_keeps_controls_compact_and_pending_review_visible()
    -> anyhow::Result<()> {
        let (_dir, mut desk) = desk()?;
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        // Settled at 720px wide: every action is painted inside a compact
        // vertical budget, leaving room for paper rows below the bar.
        let mut panel = panel();
        let scene = kit::geometry::draw(&ctx, 720., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        let review = scene.button(tr!("Build review", "生成综述"));
        assert!(
            review.bottom() <= 150.,
            "Build review escapes the compact bar at 720px: {review:?}"
        );
        scene.button(tr!("Exact", "精确"));
        scene.button(tr!("Has PDF", "有原文 PDF"));
        // Pending: the review action stays visible (indeterminate) while
        // the strict draft guard refuses to build from changing hits; the
        // single receipt line labels the count as previous.
        panel.query_sent = None;
        assert!(panel.waiting_for_results());
        let scene = kit::geometry::draw(&ctx, 720., vec![], |ui| panel.evidence_bar(ui, &mut desk));
        scene.button(tr!("Build review", "生成综述"));
        let scope_line = trf!("Scope: {}", "范围：{}", scope_summary(&panel.view.query));
        scene.full_text(&format!(
            "{} · {scope_line}",
            trf!(
                "Previous: 1 paper matched · 42 indexed",
                "上次匹配 1 篇 · 已索引 42 篇"
            )
        ));
        Ok(())
    }
}
