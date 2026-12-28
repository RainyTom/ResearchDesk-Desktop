use super::*;
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
use rd_library::Paper;
use std::collections::HashMap;

fn report() -> Note {
    let text = "---\ntitle: Graphs\nyear: 2023\n---\n";
    Note {
        id: rd_core::DocumentId::new(),
        path: rd_library::new_note_path("论文精读", "Graphs").unwrap(),
        revision: rd_core::Revision::of(text.as_bytes()),
        online: true,
        report: true,
        title: "Graphs".into(),
        project: None,
        metadata: rd_library::metadata(text).unwrap(),
        paired: None,
        links: vec![],
        preview: text.into(),
        diagnostic: None,
    }
}

#[test]
fn metadata_only_papers_are_candidates_for_records_but_not_original_text() {
    let mut paper = Paper::default();
    paper.attach(rd_core::Revision::of(b"body"), "", None);
    let catalog = Arc::new(Catalog {
        papers: vec![paper, Paper::default()],
        ..Default::default()
    });
    for (pdf_only, expected) in [(false, 2), (true, 1)] {
        let subset = Subset {
            pdf_only,
            ..Default::default()
        };
        let scope = Scope {
            catalog: &catalog,
            project: None,
            subset: &subset,
            papers: true,
            notes: false,
        };
        assert_eq!(scope.count(&Filter::default()).papers, Some(expected));
    }
}

#[test]
fn closed_picker_updates_selection_and_scope_without_rebuilding_the_row_set() {
    let ctx = Context::default();
    crate::ui::theme::install(&ctx);
    let project = ProjectId::new();
    let mut member = Paper::default();
    member.projects.push(project);
    let id = member.id;
    let outside = Paper::default();
    let other = outside.id;
    let mut private = report();
    private.report = false;
    private.path = rd_library::new_note_path("研究想法", "Private").unwrap();
    let mut offline = report();
    offline.online = false;
    let catalog = Arc::new(Catalog {
        papers: vec![member, outside],
        notes: vec![report(), private, offline],
        ..Default::default()
    });
    let builds = std::cell::Cell::new(0);
    let render = |catalog: &Arc<Catalog>, project, ids: &[rd_core::PaperId], width, title: &str| {
        let mut filter = Filter::default();
        filter.title = title.into();
        filter.set_limit(3);
        let output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 380.))),
                ..Default::default()
            },
            |ui| {
                ui.horizontal(|ui| {
                    super::super::studio::quiet(ui);
                    picker(
                        ui,
                        &mut filter,
                        catalog,
                        project,
                        true,
                        true,
                        None,
                        egui::Id::unique(ids),
                        || {
                            builds.set(builds.get() + 1);
                            Subset {
                                ids: Some(ids.iter().copied().collect()),
                                ..Default::default()
                            }
                        },
                    );
                    assert!(ui.available_width() >= 30., "method chooser must still fit");
                });
            },
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>();
        output.drop_without_applying_deltas();
        labels
    };
    let wide = render(&catalog, None, &[id, other], 660., "");
    assert!(
        wide.contains(
            &tr!(
                "Filter · 2 papers · 1 note · 3 excerpts",
                "筛选 · 2 篇文献 · 1 篇笔记 · 3 条片段"
            )
            .to_owned()
        ),
        "{wide:?}"
    );
    let narrow = render(&catalog, None, &[id, other], 150., "");
    assert!(
        narrow.contains(&tr!("3 items", "3 项").to_owned()),
        "narrow tier keeps the mixed unit, never a bare count: {narrow:?}"
    );
    assert!(
        !narrow.contains(&tr!("Filter · 3", "筛选 · 3").to_owned()),
        "narrow tier must not drop the unit: {narrow:?}"
    );
    let zero = render(&catalog, None, &[id, other], 660., "missing");
    assert!(
        zero.contains(
            &tr!(
                "Filter · 0 papers · 0 notes · 3 excerpts",
                "筛选 · 0 篇文献 · 0 篇笔记 · 3 条片段"
            )
            .to_owned()
        ),
        "{zero:?}"
    );
    assert_eq!(
        builds.get(),
        1,
        "resizing and filtering must reuse explicit rows"
    );
    let scoped = render(&catalog, Some(project), &[id, other], 660., "");
    assert!(
        scoped.contains(
            &tr!(
                "Filter · 1 paper · 2 notes · 3 excerpts",
                "筛选 · 1 篇文献 · 2 篇笔记 · 3 条片段"
            )
            .to_owned()
        ),
        "{scoped:?}"
    );
    let single = render(&catalog, None, &[id], 660., "");
    assert!(
        single.contains(
            &tr!(
                "Filter · 1 paper · 1 note · 3 excerpts",
                "筛选 · 1 篇文献 · 1 篇笔记 · 3 条片段"
            )
            .to_owned()
        ),
        "{single:?}"
    );
    let selected = render(&catalog, Some(project), &[other], 660., "");
    assert!(
        selected.contains(
            &tr!(
                "Filter · 2 notes · 3 excerpts",
                "筛选 · 2 篇笔记 · 3 条片段"
            )
            .to_owned()
        ),
        "{selected:?}"
    );
    assert_eq!(render(&catalog, Some(project), &[id], 660., ""), scoped);
    assert_eq!(render(&catalog, Some(project), &[], 660., ""), selected);
    let fresh = Arc::new(Catalog::default());
    let updated = render(&fresh, Some(project), &[other], 660., "");
    assert_eq!(updated, zero);
}

#[test]
fn filter_trigger_labels_name_papers_notes_mixed_and_excerpts() {
    let one_paper = Counts {
        papers: Some(1),
        notes: None,
    };
    assert_eq!(one_paper.breakdown(), tr!("1 paper", "1 篇文献").to_owned());
    assert_eq!(one_paper.compact(), one_paper.breakdown());
    let papers = Counts {
        papers: Some(32),
        notes: None,
    };
    assert_eq!(papers.breakdown(), tr!("32 papers", "32 篇文献").to_owned());
    let one_note = Counts {
        papers: None,
        notes: Some(1),
    };
    assert_eq!(one_note.breakdown(), tr!("1 note", "1 篇笔记").to_owned());
    assert_eq!(one_note.compact(), one_note.breakdown());
    let mixed = Counts {
        papers: Some(2),
        notes: Some(1),
    };
    assert_eq!(
        mixed.breakdown(),
        tr!("2 papers · 1 note", "2 篇文献 · 1 篇笔记").to_owned()
    );
    assert_eq!(mixed.compact(), tr!("3 items", "3 项").to_owned());
    let notes_only = Counts {
        papers: Some(0),
        notes: Some(2),
    };
    assert_eq!(
        notes_only.breakdown(),
        tr!("2 notes", "2 篇笔记").to_owned()
    );
    let zero = Counts {
        papers: Some(0),
        notes: Some(0),
    };
    assert_eq!(
        zero.breakdown(),
        tr!("0 papers · 0 notes", "0 篇文献 · 0 篇笔记").to_owned()
    );
    assert_eq!(zero.compact(), tr!("0 items", "0 项").to_owned());
    assert_eq!(excerpts_label(1), tr!("1 excerpt", "1 条片段").to_owned());
    assert_eq!(excerpts_label(6), tr!("6 excerpts", "6 条片段").to_owned());
}

struct Picker {
    ctx: Context,
    screen: Rect,
    filter: Filter,
    project: ProjectId,
    catalog: Arc<Catalog>,
}

type Labels = HashMap<String, Rect>;

impl Picker {
    fn new(width: f32, height: f32) -> Self {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        ctx.enable_accesskit();
        let project = ProjectId::new();
        let mut paper = Paper::default();
        paper.meta.year = "2023".into();
        let mut member = paper.clone();
        member.projects.push(project);
        member.tags = vec!["graphs".to_owned()];
        let catalog = Arc::new(Catalog {
            papers: vec![member, paper],
            notes: vec![report()],
            ..Default::default()
        });
        Self {
            ctx,
            screen: Rect::from_min_size(Pos2::ZERO, vec2(width, height)),
            filter: Filter::default(),
            project,
            catalog,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (bool, Labels) {
        let inherited = LibraryQuery {
            year: "2024".into(),
            ..Default::default()
        };
        let mut applied = false;
        let output = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(self.screen),
                time: Some(self.ctx.input(|i| i.time) + 0.1),
                events,
                ..Default::default()
            },
            |ui| {
                ui.add_space(self.screen.height() * 0.45);
                ui.horizontal(|ui| {
                    super::super::studio::quiet(ui);
                    applied |= picker(
                        ui,
                        &mut self.filter,
                        &self.catalog,
                        Some(self.project),
                        true,
                        true,
                        Some(&inherited),
                        Id::unique("all"),
                        Subset::default,
                    );
                });
            },
        );
        let mut labels = HashMap::new();
        for shape in &output.shapes {
            if let Shape::Text(t) = &shape.shape {
                let rect = t.galley.rect.translate(t.pos.to_vec2());
                if !t.galley.elided
                    && t.galley.rows.len() == 1
                    && self
                        .screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(rect)
                {
                    labels.insert(t.galley.text().to_owned(), rect);
                }
            }
        }
        for (_, node) in output
            .platform_output
            .accesskit_update
            .iter()
            .flat_map(|tree| &tree.nodes)
        {
            if node.role() == egui::Role::Button
                && let (Some(name), Some(rect)) = (node.label(), node.bounds())
            {
                labels.entry(name.to_owned()).or_insert_with(|| {
                    Rect::from_min_max(
                        egui::pos2(rect.x0 as f32, rect.y0 as f32),
                        egui::pos2(rect.x1 as f32, rect.y1 as f32),
                    )
                });
            }
        }
        output.drop_without_applying_deltas();
        (applied, labels)
    }

    fn click(&mut self, label: &str) -> (bool, Labels) {
        let (_, visible) = self.frame(vec![]);
        let pos = visible
            .get(label)
            .unwrap_or_else(|| panic!("Missing {label}: {visible:?}"))
            .center();
        let pointer = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        assert!(!self.frame(pointer(true)).0);
        self.frame(pointer(false))
    }

    fn escape(&mut self) {
        assert!(
            !self
                .frame(vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }])
                .0
        );
    }
}

#[test]
fn short_picker_keeps_zero_results_and_actions_fixed_and_stages_until_apply() {
    let mut picker = Picker::new(360., 320.);
    picker.click(icons::FUNNEL);
    let (applied, labels) = picker.click("3");
    assert!(!applied && !picker.filter.constrained());
    let apply = tr!("Apply", "应用");
    let use_library = tr!("Use library filters", "沿用文献库筛选");
    let clear = tr!("Clear", "清空");
    assert!(
        labels.contains_key(tr!("Papers: 1", "1 篇文献")),
        "{labels:?}"
    );
    let (_, staged) = picker.click(use_library);
    assert!(!picker.filter.constrained());
    assert!(staged.contains_key(tr!("Papers: 0", "0 篇文献")));
    assert!(staged.contains_key(tr!("No matches", "无匹配")));
    assert_eq!(labels[apply], staged[apply]);
    let (_, reset) = picker.click(clear);
    assert!(!picker.filter.constrained());
    assert!(
        reset.contains_key(tr!("Papers: 1", "1 篇文献")),
        "{reset:?}"
    );
    picker.click(use_library);
    assert!(picker.click(apply).0);
    let live = picker.filter.clone();
    assert_eq!(live.limit(), 3);
    assert!(!live.paper(&picker.catalog.papers[0]));
    assert!(!live.note(&picker.catalog.notes[0]));
    picker.click(icons::FUNNEL);
    picker.click("12");
    picker.click(clear);
    assert!(!picker.click(tr!("Cancel", "取消")).0);
    assert_eq!(picker.filter, live);
    picker.click(icons::FUNNEL);
    assert!(!picker.click(apply).0);
    picker.click(icons::FUNNEL);
    assert!(!picker.click(tr!("Reset", "重置")).0);
    picker.escape();
    assert_eq!(picker.filter, live);
    assert!(!picker.frame(vec![]).1.contains_key(apply));
}

#[test]
fn suggestion_dismissal_cannot_commit_and_invalid_years_block_apply() {
    let mut picker = Picker::new(990., 840.);
    picker.click(icons::FUNNEL);
    let browse = tr!("Browse tags", "选择标签");
    let apply = tr!("Apply", "应用");
    let (_, labels) = picker.click("12");
    picker.click(browse);
    assert!(!picker.click(apply).0);
    assert_eq!(picker.filter, Filter::default());
    picker.click(browse);
    assert!(!picker.click("graphs").0);
    let (_, pending) = picker.frame(vec![]);
    assert!(pending.contains_key(tr!("Notes: 0", "0 篇笔记")));
    picker.click(tr!("From", "起始年"));
    let (_, invalid) = picker.frame(vec![Event::Text("202".into())]);
    assert_eq!(invalid[apply], labels[apply]);
    assert!(!picker.click(apply).0);
    assert_eq!(picker.filter, Filter::default());
    picker.click(icons::X);
    assert!(!picker.frame(vec![]).1.contains_key(apply));
}

#[test]
fn wide_picker_keeps_both_languages_aligned_and_nested_choices_local() {
    // The language is process-wide, so do not change it under other tests.
    const CHILD: &str = "RD_TEST_SOURCE_PICKER_ZH";
    if std::env::var_os(CHILD).is_some() {
        rd_core::Language::SimplifiedChinese.activate();
    } else {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ui::conversation::focus::tests::wide_picker_keeps_both_languages_aligned_and_nested_choices_local"])
            .env(CHILD, "1").status().unwrap();
        assert!(status.success());
    }
    let mut picker = Picker::new(1440., 900.);
    picker.click(icons::FUNNEL);
    let (_, labels) = picker.frame(vec![]);
    let title = labels[tr!("Filter sources", "筛选资料")];
    let close = labels[icons::X];
    assert!(close.left() - title.left() > 390., "{labels:?}");
    let start = labels[tr!("From", "起始年")];
    let end = labels[tr!("Through", "截至年")];
    assert!((start.top() - end.top()).abs() < 1. && start.right() < end.left());
    let apply = tr!("Apply", "应用");
    assert!(labels[tr!("With PDF", "已关联 PDF")].bottom() < labels["3"].top());
    assert!(labels["3"].bottom() < labels[apply].top());
    picker.click(tr!("All sections", "全部分区"));
    picker.escape();
    assert_eq!(picker.frame(vec![]).1[apply], labels[apply]);
    picker.click(tr!("All sections", "全部分区"));
    assert!(!picker.click(tr!("Reading reports", "精读报告")).0);
    assert_eq!(picker.filter, Filter::default());
    let (_, pending) = picker.frame(vec![]);
    assert_eq!(pending[apply], labels[apply]);
    assert!(pending.contains_key(tr!("Papers: 0", "0 篇文献")));
    assert!(pending.contains_key(tr!("Notes: 1", "1 篇笔记")));
    assert!(picker.click(apply).0);
    assert_eq!(picker.filter.section, Some("论文精读"));
}
