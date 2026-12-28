use super::*;
use egui::{vec2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
use rd_library::{Candidate, Paper};

struct Window {
    panel: Panel,
    desk: crate::desk::Desk,
    ctx: Context,
    screen: Rect,
    zotero_allowed: bool,
    _runtime: tokio::runtime::Runtime,
    _data: tempfile::TempDir,
}

struct View(Vec<(String, Rect)>);

impl View {
    fn find(&self, text: &str) -> Rect {
        self.0
            .iter()
            .find(|(s, _)| s.contains(text))
            .unwrap_or_else(|| panic!("Missing or clipped: {text}; visible: {:?}", self.0))
            .1
    }
}

impl Window {
    fn new(size: Vec2) -> Self {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let data = tempfile::Builder::new()
            .prefix("rd-discover-ui-")
            .tempdir()
            .expect("test data dir");
        let store = rd_store::Store::open(data.path()).expect("test store");
        let desk = crate::desk::Desk::new(store, runtime.handle().clone()).expect("test desk");
        desk.scholars
            .set_local_only(false)
            .expect("enable discovery in test");
        Self {
            panel: Panel::default(),
            desk,
            ctx,
            screen: Rect::from_min_size(Pos2::ZERO, size),
            zotero_allowed: false,
            _runtime: runtime,
            _data: data,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> View {
        let input = RawInput {
            screen_rect: Some(self.screen),
            events,
            ..Default::default()
        };
        let zotero_allowed = self.zotero_allowed;
        let panel = &mut self.panel;
        let desk = &mut self.desk;
        let output = self.ctx.run_ui(input, |ui| {
            panel.import_dialog(ui.ctx(), zotero_allowed, desk)
        });
        self.collect(output)
    }

    fn collect(&self, output: egui::FullOutput) -> View {
        let visible = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let Shape::Text(label) = &shape.shape else {
                    return None;
                };
                let rect = label.galley.rect.translate(label.pos.to_vec2());
                (!label.galley.elided
                    && self
                        .screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(rect))
                .then(|| (label.galley.text().to_owned(), rect))
            })
            .collect();
        output.drop_without_applying_deltas();
        View(visible)
    }

    fn frame_button(&mut self, events: Vec<Event>) -> View {
        let input = RawInput {
            screen_rect: Some(self.screen),
            events,
            ..Default::default()
        };
        let panel = &mut self.panel;
        let desk = &mut self.desk;
        let output = self.ctx.run_ui(input, |ui| {
            panel.discover_button(ui, desk);
        });
        self.collect(output)
    }

    fn click_button(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.frame_button(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
    }

    fn view(&mut self) -> View {
        // Allow the modal and any open popup to measure, then center.
        self.frame(vec![]);
        self.frame(vec![])
    }

    fn click(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
    }
}

#[test]
fn import_review_keeps_the_full_title_and_working_footer_in_view() {
    const TITLE: &str = "Evaluating incremental retrieval in large collections of scientific documents with multilingual annotations and evolving citation graphs";
    let sha = rd_core::Revision::of(b"selected PDF");
    for size in [vec2(388., 400.), vec2(680., 420.), vec2(1180., 840.)] {
        let mut window = Window::new(size);
        window.panel.imports.manual();
        let input = &mut window.panel.imports.rows[0].input;
        input.origin = Origin::Pdf("C:/Private intake/paper.pdf".into());
        input.pages = 12;
        input.item.sha = Some(sha);
        input.item.title = TITLE.into();
        let view = window.view();
        let id = egui::Id::unique(("library-import", window.panel.bound));
        let modal = window.ctx.memory(|m| m.area_rect(id)).unwrap();
        assert!(window.screen.contains_rect(modal));
        assert!(modal.center().distance(window.screen.center()) <= 2.);
        view.find("paper.pdf");
        view.find(tr!("12 pages", "12 页"));
        let digest = sha.to_string();
        assert!(!view.0.iter().any(|(s, _)| s.contains("Private intake")
            || s.contains(&digest)
            || s.contains(tr!("Candidate 1/1", "候选 1/1"))));
        let title = view.find(TITLE);
        let checkbox = view.find(field_name(Field::Title));
        assert!(title.height() > checkbox.height() * 1.5);
        if size.y > 600. {
            for field in Field::ALL {
                assert!(view.find(field_name(field)).height() <= checkbox.height() + 1.);
            }
            let year = view.find(field_name(Field::Year));
            let venue = view.find(field_name(Field::Venue));
            assert!(year.right() < venue.left() && (year.top() - venue.top()).abs() <= 1.);
        }
        let confirm = view.find(tr!("Confirm import", "确认入库"));
        let reject = view.find(tr!("Reject candidate", "拒绝此候选"));
        assert!(confirm.top() > title.bottom() && reject.right() < confirm.left());
        window.click(checkbox.center());
        window.click(confirm.center());
        assert!(
            window.panel.imports.open,
            "unchecked title must prevent import"
        );
        window.click(checkbox.center());
        window.click(confirm.center());
        assert!(!window.panel.imports.open && !window.panel.imports.has_pending());
    }
}

#[test]
fn import_candidate_switch_and_fetch_keep_the_selected_merge_draft() {
    let mut window = Window::new(vec2(1080., 860.));
    let mut paper = Paper::default();
    let id = paper.id;
    paper.meta.title = "Current record".into();
    paper.meta.doi = "10.1234/desk".into();
    window.panel.catalog = Catalog {
        papers: vec![paper],
        ..Default::default()
    }
    .into();
    window.panel.identities = window.panel.catalog.matches();
    let mut first = Input::manual();
    first.item.title = "First record".into();
    let mut second = Input::manual();
    second.item.title = "Incoming title".into();
    second.item.doi = "10.1234/desk".into();
    window.panel.imports.open = true;
    window.panel.imports.add(
        Batch {
            items: vec![first, second],
            errors: vec![],
            generation: 0,
        },
        &window.panel.identities,
        &window.panel.catalog,
    );
    let picker = window.view().find(tr!("Candidate 1/2", "候选 1/2"));
    window.click(picker.center());
    let option = window.view().find("Incoming title");
    window.click(option.center());
    let review = window.view();
    assert_eq!(window.panel.imports.index, 1);
    let row = &window.panel.imports.rows[1];
    assert_eq!(row.choice, Some(ImportChoice::Use(id)));
    assert!(!row.fields.contains(&Field::Title));
    let before = row.input.item.clone();
    review.find(tr!("Current: Current record", "已有值：Current record"));
    window.click(review.find(field_name(Field::Year)).center());
    window.click(review.find(tr!("Fetch metadata…", "拉取元数据…")).center());
    assert!(window.panel.enrichment.is_some() && window.panel.imports.open);
    let fetched = Candidate {
        authors: "Two authors".into(),
        ..Default::default()
    };
    assert!(window
        .panel
        .imports
        .enrich(1, &before, &fetched, &[Field::Authors]));
    window.panel.enrichment = None;
    let updated = window.view();
    updated.find("Two authors");
    assert!(!window.panel.imports.rows[1].fields.contains(&Field::Year));
    assert!(window.panel.catalog.papers[0].meta.authors.is_empty());
    window.click(Pos2::new(4., 4.));
    assert!(!window.panel.imports.open && window.panel.imports.has_pending());
    window.panel.imports.open = true;
    let reopened = window.view();
    reopened.find("Two authors");
    window.click(
        reopened
            .find(tr!("Reject candidate", "拒绝此候选"))
            .center(),
    );
    assert!(window.panel.imports.open);
    assert_eq!(window.panel.imports.index, 0);
    assert_eq!(
        window.panel.imports.rows[0].input.item.title,
        "First record"
    );
}

#[test]
fn import_chooser_shows_pdf_and_doi_first_without_starting_anything() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.open_import();
    let view = window.view();
    let pdf = view.find(tr!("Import PDF", "导入 PDF"));
    let doi = view.find(tr!("Import DOI", "导入 DOI"));
    assert!(
        (pdf.top() - doi.top()).abs() <= 1.,
        "PDF and DOI lead together"
    );
    view.find(tr!("Import BibTeX", "导入 BibTeX"));
    view.find(tr!("Search by title or arXiv ID", "按题名或 arXiv ID 查找"));
    view.find(tr!("Enter manually", "手动录入"));
    assert!(
        !view.0.iter().any(|(text, _)| text.contains("Zotero")),
        "Zotero stays hidden until the extension is enabled"
    );
    window.zotero_allowed = true;
    // Enabling Zotero adds a secondary button, grows the modal and recenters
    // it, so the DOI rect captured above is stale. Recapture after the
    // two settling frames instead of clicking the old position.
    let view = window.view();
    view.find(tr!(
        "Review latest 50 from Zotero",
        "审阅 Zotero 中最新 50 条"
    ));
    let doi = view.find(tr!("Import DOI", "导入 DOI"));
    assert!(!window.panel.imports.busy && !window.panel.imports.has_pending());
    window.click(doi.center());
    assert!(window.panel.imports.show_doi && !window.panel.imports.show_lookup);
    window.view().find(tr!("Import by DOI", "按 DOI 导入"));
    assert!(!window.panel.imports.busy);
}

#[test]
fn import_doi_discloses_only_the_normalized_id_on_explicit_confirm() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.manual();
    window.panel.imports.rows[0].input.item.title = "Local draft".into();
    window.panel.imports.doi();
    let form = window.view();
    let confirm = tr!("Confirm and send query", "确认发送并查询");
    window.click(form.find(confirm).center());
    assert!(!window.panel.imports.busy, "empty DOI must not send");
    window.click(form.find("10.1234/example, doi:10.1234/example").center());
    window.frame(vec![Event::Text("https://doi.org/10.1234/Example".into())]);
    let disclosure = window.view();
    disclosure.find(tr!(
        "api.crossref.org: 10.1234/example",
        "api.crossref.org：10.1234/example"
    ));
    assert!(
        !disclosure.0.iter().any(|(s, _)| s.contains("Local draft")),
        "the pending draft is not part of the disclosure"
    );
    assert_eq!(window.panel.imports.kind, Lookup::Doi);
    assert!(!window.panel.imports.busy, "typing alone sends nothing");
    window.click(disclosure.find(confirm).center());
    assert!(window.panel.imports.busy);
    assert_eq!(window.panel.imports.rows[0].input.item.title, "Local draft");
}

#[test]
fn import_doi_rejects_extra_text_then_a_result_can_be_rejected_without_importing() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.doi();
    let form = window.view();
    window.click(form.find("10.1234/example, doi:10.1234/example").center());
    window.frame(vec![Event::Text("10.1234/example?key=secret".into())]);
    let rejected = window.view();
    rejected.find(tr!(
        "URL parameters are not accepted",
        "不接受附加文本、其他站点或 URL 参数。"
    ));
    let confirm = tr!("Confirm and send query", "确认发送并查询");
    window.click(rejected.find(confirm).center());
    assert!(!window.panel.imports.busy, "invalid DOI must not send");
    window.panel.imports.add(
        Batch {
            items: vec![Input {
                item: Candidate {
                    title: "Remote work".into(),
                    doi: "10.1234/example".into(),
                    ..Default::default()
                },
                origin: Origin::Crossref,
                target: None,
                pages: 0,
            }],
            errors: vec![],
            generation: 0,
        },
        &window.panel.identities,
        &window.panel.catalog,
    );
    assert!(!window.panel.imports.show_doi);
    let review = window.view();
    review.find("Remote work");
    window.click(review.find(tr!("Reject candidate", "拒绝此候选")).center());
    assert!(window.panel.imports.rows.is_empty() && !window.panel.imports.open);
    assert!(
        window.panel.catalog.papers.is_empty(),
        "rejection imports nothing"
    );
}

#[test]
fn import_search_by_title_still_opens_the_arxiv_lookup() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.open_import();
    let search = window
        .view()
        .find(tr!("Search by title or arXiv ID", "按题名或 arXiv ID 查找"))
        .center();
    window.click(search);
    assert!(window.panel.imports.show_lookup && !window.panel.imports.show_doi);
    let form = window.view();
    let tab = form
        .0
        .iter()
        .find(|(text, _)| text == "arXiv ID")
        .map(|(_, rect)| *rect)
        .unwrap();
    window.click(tab.center());
    let form = window.view();
    window.click(
        form.find(tr!("Enter a title or arXiv ID", "填写题名或 arXiv ID"))
            .center(),
    );
    window.frame(vec![Event::Text("1603.09320".into())]);
    let ready = window.view();
    ready.find(tr!(
        "export.arxiv.org: 1603.09320",
        "export.arxiv.org：1603.09320"
    ));
    let confirm = tr!("Confirm and send query", "确认发送并查询");
    window.click(ready.find(confirm).center());
    assert!(window.panel.imports.busy);
    assert_eq!(window.panel.imports.kind, Lookup::Arxiv);
}

fn type_discover_query(window: &mut Window, text: &str) {
    let form = window.view();
    window.click(
        form.find(tr!(
            "Enter a short title, author or keyword query",
            "填写简短的题名、作者或关键词查询"
        ))
        .center(),
    );
    window.frame(vec![Event::Text(text.into())]);
}

fn confirm_discover(window: &mut Window) {
    let view = window.view();
    window.click(
        view.find(tr!("Confirm and send query", "确认发送并查询"))
            .center(),
    );
}

#[test]
fn discover_button_opens_the_form_without_sending_anything() {
    let mut window = Window::new(vec2(680., 620.));
    let button = window
        .frame_button(vec![])
        .find(tr!("Discover papers", "发现文献"));
    window.click_button(button.center());
    assert!(window.panel.imports.open && window.panel.imports.show_discover);
    assert!(!window.panel.imports.busy && window.panel.imports.discover_pending.is_none());
    let form = window.view();
    form.find("OpenAlex");
    form.find("Semantic Scholar");
    form.find(tr!("Zotero Web", "Zotero Web"));
}

#[test]
fn discover_form_previews_the_exact_destination_and_sends_only_on_confirm() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.discover();
    type_discover_query(&mut window, "vector index recall");
    let ready = window.view();
    ready.find(tr!(
        "api.openalex.org: vector index recall",
        "api.openalex.org：vector index recall"
    ));
    ready.find(tr!("guest public query", "访客公开查询"));
    assert!(
        !ready.0.iter().any(|(text, _)| text.contains("Local draft")),
        "the query field carries only what the user typed"
    );
    assert!(!window.panel.imports.busy, "typing alone sends nothing");
    confirm_discover(&mut window);
    assert!(window.panel.imports.busy);
    assert_eq!(
        window
            .panel
            .imports
            .discover_pending
            .as_ref()
            .map(|pending| pending.generation),
        Some(1)
    );
    assert!(window.panel.imports.rows.is_empty());
}

#[test]
fn discover_local_only_shows_settings_guidance_and_blocks_confirm() {
    let mut window = Window::new(vec2(680., 620.));
    window
        .desk
        .scholars
        .set_local_only(true)
        .expect("local only");
    window.panel.imports.discover();
    type_discover_query(&mut window, "vector index");
    window
        .view()
        .find(tr!("Settings → Data providers", "设置 → 数据来源"));
    confirm_discover(&mut window);
    assert!(!window.panel.imports.busy);
    assert!(window.panel.imports.discover_pending.is_none());
}

#[test]
fn discover_zotero_web_without_a_connection_blocks_confirm() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.discover();
    let form = window.view();
    window.click(form.find(tr!("Zotero Web", "Zotero Web")).center());
    type_discover_query(&mut window, "vector index");
    let blocked = window.view();
    blocked.find(tr!(
        "Connect Zotero Web in Settings → Data providers first",
        "请先在“设置 → 数据来源”中连接 Zotero Web"
    ));
    confirm_discover(&mut window);
    assert!(!window.panel.imports.busy);
    assert!(window.panel.imports.discover_pending.is_none());
}

#[test]
fn discover_account_change_discards_the_stale_receipt_and_keeps_drafts() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.manual();
    window.panel.imports.rows[0].input.item.title = "Local draft".into();
    window.panel.imports.discover();
    type_discover_query(&mut window, "vector index");
    confirm_discover(&mut window);
    assert!(window.panel.imports.busy);
    assert_eq!(
        window
            .panel
            .imports
            .discover_pending
            .as_ref()
            .unwrap()
            .generation,
        1
    );
    // An account revision change supersedes the in-flight request: it moves
    // to the drain slot and busy stays set until that generation's worker
    // actually returns. Its late receipt must stage nothing.
    window
        .desk
        .scholars
        .set_local_only(true)
        .expect("account change");
    window.panel.imports.guard_discover(&window.desk);
    assert!(
        window.panel.imports.busy,
        "drain keeps busy until the worker returns"
    );
    assert!(window.panel.imports.discover_pending.is_none());
    assert_eq!(window.panel.imports.discover_draining, Some(1));
    window.panel.imports.add(
        Batch {
            items: vec![Input {
                item: Candidate {
                    title: "Stale remote work".into(),
                    ..Default::default()
                },
                origin: Origin::OpenAlex,
                target: None,
                pages: 0,
            }],
            errors: vec!["should notsurface".into()],
            generation: 1,
        },
        &window.panel.identities,
        &window.panel.catalog,
    );
    assert_eq!(window.panel.imports.rows.len(), 1);
    assert_eq!(
        window.panel.imports.rows[0].input.item.title, "Local draft",
        "the existing candidate survives a discarded receipt"
    );
    assert!(window.panel.imports.errors.is_empty());
    assert!(
        !window.panel.imports.busy,
        "the stale receipt restores idle"
    );
    assert_eq!(window.panel.imports.discover_draining, None);
    // A fresh confirm stages through the ordinary review with its origin.
    window
        .desk
        .scholars
        .set_local_only(false)
        .expect("re-enable discovery");
    window.panel.imports.discover();
    confirm_discover(&mut window);
    let generation = window
        .panel
        .imports
        .discover_pending
        .as_ref()
        .unwrap()
        .generation;
    window.panel.imports.add(
        Batch {
            items: vec![Input {
                item: Candidate {
                    title: "Fresh remote work".into(),
                    ..Default::default()
                },
                origin: Origin::OpenAlex,
                target: None,
                pages: 0,
            }],
            errors: vec![],
            generation,
        },
        &window.panel.identities,
        &window.panel.catalog,
    );
    assert!(!window.panel.imports.busy && window.panel.imports.discover_pending.is_none());
    assert!(!window.panel.imports.show_discover);
    assert_eq!(window.panel.imports.rows.len(), 2);
    let staged = &window.panel.imports.rows[1];
    assert_eq!(staged.input.item.title, "Fresh remote work");
    assert_eq!(staged.input.origin.label(), "OpenAlex");
    assert_eq!(window.panel.imports.rows[0].input.item.title, "Local draft");
}

#[test]
fn discover_route_switch_drains_and_never_ejects_the_doi_draft() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.manual();
    window.panel.imports.rows[0].input.item.title = "Local draft".into();
    window.panel.imports.discover();
    type_discover_query(&mut window, "vector index");
    confirm_discover(&mut window);
    assert!(window.panel.imports.busy);
    assert_eq!(
        window
            .panel
            .imports
            .discover_pending
            .as_ref()
            .unwrap()
            .generation,
        1
    );
    // Switching route cancels into the drain slot; the DOI draft the user
    // is typing into is never touched by the late receipt.
    window.panel.imports.doi();
    assert!(window.panel.imports.show_doi && !window.panel.imports.show_discover);
    assert!(
        window.panel.imports.busy,
        "busy lasts until the worker returns"
    );
    assert_eq!(window.panel.imports.discover_draining, Some(1));
    window.panel.imports.doi_input = "10.1234/example".into();
    window.panel.imports.add(
        Batch {
            items: vec![Input {
                item: Candidate {
                    title: "Stale remote work".into(),
                    ..Default::default()
                },
                origin: Origin::OpenAlex,
                target: None,
                pages: 0,
            }],
            errors: vec!["stale".into()],
            generation: 1,
        },
        &window.panel.identities,
        &window.panel.catalog,
    );
    assert!(!window.panel.imports.busy && window.panel.imports.discover_draining.is_none());
    assert!(window.panel.imports.show_doi, "the DOI form is not ejected");
    assert_eq!(window.panel.imports.doi_input, "10.1234/example");
    assert_eq!(
        window.panel.imports.doi_lookup_id().as_deref(),
        Some("10.1234/example")
    );
    assert_eq!(window.panel.imports.rows.len(), 1);
    assert_eq!(window.panel.imports.rows[0].input.item.title, "Local draft");
    assert!(window.panel.imports.errors.is_empty());
}

#[test]
fn discover_pending_disables_tabs_and_second_confirm() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.discover();
    type_discover_query(&mut window, "vector index");
    let form = window.view();
    let tab = form.find("Semantic Scholar").center();
    let confirm = form
        .find(tr!("Confirm and send query", "确认发送并查询"))
        .center();
    window.click(confirm);
    assert_eq!(
        window
            .panel
            .imports
            .discover_pending
            .as_ref()
            .unwrap()
            .generation,
        1
    );
    // While in flight the platform tabs and the footer confirm are inert:
    // no source switch, and no second (overlapping) search.
    window.click(tab);
    assert_eq!(window.panel.imports.platform(), Platform::OpenAlex);
    assert_eq!(
        window
            .panel
            .imports
            .discover_pending
            .as_ref()
            .unwrap()
            .generation,
        1
    );
    window.click(confirm);
    assert_eq!(
        window
            .panel
            .imports
            .discover_pending
            .as_ref()
            .unwrap()
            .generation,
        1,
        "a second confirm during flight must not re-issue generation 2"
    );
    assert_eq!(window.panel.imports.discover_draining, None);
    // Drain via route switch, then idle is restored by the receipt alone.
    window.panel.imports.open_import();
    assert!(window.panel.imports.busy);
    assert_eq!(window.panel.imports.discover_draining, Some(1));
    window.panel.imports.add(
        Batch {
            items: vec![],
            errors: vec![],
            generation: 1,
        },
        &window.panel.identities,
        &window.panel.catalog,
    );
    assert!(!window.panel.imports.busy && window.panel.imports.discover_draining.is_none());
    window.view().find(tr!("Import PDF", "导入 PDF"));
}

#[test]
fn chooser_at_720_balances_secondary_pairs_with_and_without_zotero() {
    for zotero_allowed in [false, true] {
        let mut window = Window::new(vec2(720., 480.));
        window.zotero_allowed = zotero_allowed;
        window.panel.imports.open_import();
        let view = window.view();
        let bib = view.find(tr!("Import BibTeX", "导入 BibTeX"));
        let search = view.find(tr!("Search by title or arXiv ID", "按题名或 arXiv ID 查找"));
        let discover = view.find(tr!("Discover papers", "发现文献"));
        let manual = view.find(tr!("Enter manually", "手动录入"));
        // Two balanced rows of two: no orphaned action, no shrunk label.
        assert!(
            (bib.top() - search.top()).abs() <= 1.,
            "BibTeX and title/arXiv share row one"
        );
        assert!(
            (discover.top() - manual.top()).abs() <= 1.,
            "Discover and manual share row two"
        );
        assert!(discover.top() > bib.bottom(), "row two sits below row one");
        assert!(
            search.width() > 100. && discover.width() > 80.,
            "real labels at full width, got search={} discover={}",
            search.width(),
            discover.width()
        );
        view.find(tr!("Close", "关闭"));
        if zotero_allowed {
            let zotero = view.find(tr!(
                "Review latest 50 from Zotero",
                "审阅 Zotero 中最新 50 条"
            ));
            assert!(zotero.top() > manual.bottom(), "opt-in row below the pairs");
            assert!(
                (zotero.left() - bib.left()).abs() <= 4.,
                "full-width opt-in starts at the row edge"
            );
        } else {
            assert!(
                !view.0.iter().any(|(text, _)| text.contains("Zotero")),
                "no Zotero route without the extension"
            );
        }
        assert!(!window.panel.imports.busy && !window.panel.imports.has_pending());
    }
}

#[test]
fn chooser_lists_discover_after_pdf_and_doi_without_starting_anything() {
    let mut window = Window::new(vec2(680., 620.));
    window.panel.imports.open_import();
    let view = window.view();
    let pdf = view.find(tr!("Import PDF", "导入 PDF"));
    view.find(tr!("Discover papers", "发现文献"));
    assert!(!window.panel.imports.busy && !window.panel.imports.has_pending());
    window
        .desk
        .scholars
        .set_local_only(true)
        .expect("local only");
    window.view().find(tr!(
        "Online discovery is off (Local only)",
        "在线发现已关闭（仅本地）"
    ));
    assert!(pdf.height() > 0.);
}
