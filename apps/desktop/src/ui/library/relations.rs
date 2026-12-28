//! Render at most one snapshot of the selected paper's closest neighbours.
use super::*;
#[cfg(test)]
use crate::flow::library::relations::{Index, Neighbor};

impl Panel {
    pub(super) fn related(&mut self, ui: &mut Ui) {
        let Some(id) = self.view.current else {
            // Symmetric inset with real wrapping, so the placeholder fits a
            // compact inspector pane instead of running into its edge.
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(10, 2))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(tr!(
                            "Select a paper to see related work.",
                            "选择一篇论文以查看相关工作。"
                        ))
                        .wrap(),
                    );
                });
            return;
        };
        let lang = rd_core::Language::current();
        if !self
            .related_cache
            .as_ref()
            .is_some_and(|(selected, locale, _)| *selected == id && *locale == lang)
        {
            self.related_cache = Some((id, lang, self.relations.neighbors(id)));
        }
        let Some((_, _, neighbors)) = &self.related_cache else {
            return;
        };
        if neighbors.is_empty() {
            return;
        }
        ui.add_space(8.);
        ui.strong(tr!("Related work", "相关工作"))
            .on_hover_text(tr!(
                "Shared metadata, not citations",
                "基于共同元数据，不代表引用关系"
            ));
        let mut compare = None;
        for neighbor in neighbors {
            let title = self.display_titles.get(&neighbor.id).map_or_else(
                || {
                    self.rows
                        .get(&neighbor.id)
                        .and_then(|&row| self.catalog.papers.get(row))
                        .map_or("", |p| p.meta.title.as_str())
                },
                String::as_str,
            );
            let row = ui
                .add(
                    egui::Button::new((kit::icon(icons::CHAT_CIRCLE_TEXT), kit::row_text(title)))
                        .frame_when_inactive(false)
                        .truncate(),
                )
                .accessible_name(title)
                .on_hover_text(title);
            if row.clicked() {
                compare = Some(neighbor.id);
            }
            kit::muted(ui, &neighbor.reasons.join(" · "));
            ui.add_space(5.);
        }
        if let Some(other) = compare {
            self.selection = [id, other].into_iter().collect();
            self.source_generation = self.source_generation.wrapping_add(1);
            self.page = Page::Papers;
            self.ask_selection();
        }
    }
}

#[cfg(test)]
mod stress;
#[cfg(test)]
mod tests {
    use super::{Index, Panel, PaperId, ProjectId};
    fn paper(
        id: &str,
        authors: &str,
        year: &str,
        tags: &[&str],
        folders: &[&str],
        projects: Vec<ProjectId>,
    ) -> rd_library::Paper {
        let mut paper = rd_library::Paper::default();
        paper.id = PaperId(uuid::Uuid::from_u128(
            id.trim_start_matches('p').parse().unwrap_or(10),
        ));
        paper.meta.authors = authors.to_string();
        paper.meta.year = year.to_string();
        paper.tags = tags.iter().map(|tag| tag.to_string()).collect();
        paper.folders = folders.iter().map(|folder| folder.to_string()).collect();
        paper.projects = projects;
        paper
    }
    #[test]
    fn shared_tags_exact_authors_and_false_positives() {
        let catalog = rd_library::Catalog {
            papers: vec![
                paper(
                    "p1",
                    "Alice Smith, Bob Jones, et al.",
                    "2021",
                    &["Rust", "rust", "Graph"],
                    &["Methods"],
                    vec![ProjectId(uuid::Uuid::from_u128(11))],
                ),
                paper(
                    "p2",
                    "Jones, Bob; Lee, Carol",
                    "2019",
                    &["RUST", "Data"],
                    &["Methods"],
                    vec![],
                ),
                paper(
                    "p3",
                    "Alice Smyth, Bob Jones Jr., et al.",
                    "2020",
                    &["Graph"],
                    &["Survey"],
                    vec![ProjectId(uuid::Uuid::from_u128(11))],
                ),
            ],
            ..Default::default()
        };
        let index = Index::build(&catalog);
        let neighbors = index.neighbors(catalog.papers[0].id);
        let ids: Vec<PaperId> = neighbors.iter().map(|neighbor| neighbor.id).collect();
        assert_eq!(ids, vec![catalog.papers[1].id, catalog.papers[2].id]);
        assert!(neighbors
            .iter()
            .all(|neighbor| neighbor.id != catalog.papers[0].id));
        let mut unique_ids = ids.clone();
        unique_ids.sort();
        unique_ids.dedup();
        assert_eq!(unique_ids.len(), ids.len());
        assert_eq!(neighbors[0].reasons.len(), 3);
        assert_eq!(
            neighbors[0]
                .reasons
                .iter()
                .filter(|reason| reason.contains("Rust"))
                .count(),
            1
        );
        assert!(neighbors[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("Methods")));
        assert!(neighbors[0]
            .reasons
            .iter()
            .any(|reason| reason.contains("Bob Jones")));
        assert_eq!(neighbors[1].reasons.len(), 2);
        assert!(neighbors[1]
            .reasons
            .iter()
            .all(|reason| !reason.contains("Bob") && !reason.contains("et al")));
        assert!(neighbors
            .iter()
            .flat_map(|neighbor| &neighbor.reasons)
            .all(|reason| !reason.contains("project-1")));
        assert_eq!(
            index
                .topics()
                .iter()
                .map(|topic| (topic.name.as_str(), topic.tag, topic.count))
                .collect::<Vec<_>>(),
            vec![
                ("Graph", true, 2),
                ("Methods", false, 2),
                ("Rust", true, 2),
                ("Data", true, 1),
                ("Survey", false, 1)
            ]
        );
        assert_eq!(
            index.year_counts().to_vec(),
            vec![
                ("2019".to_string(), 1),
                ("2020".to_string(), 1),
                ("2021".to_string(), 1)
            ]
        );
    }
    #[test]
    fn no_selection_placeholder_stays_inset_and_wraps_in_compact_panes() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        for width in [128., 232., 288., 720.] {
            let mut panel = Panel::default();
            assert!(panel.view.current.is_none());
            let scene = crate::ui::kit::geometry::draw(&ctx, width, vec![], |ui| panel.related(ui));
            let text = scene.full_text("Select a paper to see related work.");
            assert!(
                text.left() >= 8.,
                "width {width}: placeholder touches the left edge: {text:?}"
            );
            assert!(
                text.right() <= width - 8.,
                "width {width}: placeholder escapes past the right inset: {text:?}"
            );
            // full_text above already requires the complete, non-elided
            // string inside the screen. Only at 128px can the English
            // sentence not fit on one line, so only there must it wrap.
            if width == 128. {
                assert!(
                    text.height() > 24.,
                    "width {width}: placeholder must wrap onto multiple lines: {text:?}"
                );
            }
        }
    }
    #[test]
    fn empty_and_outlier_graphs_are_empty() {
        let index = Index::default();
        assert!(index.neighbors(PaperId::new()).is_empty());
        assert!(index.topics().is_empty() && index.year_counts().is_empty());
        let catalog = rd_library::Catalog {
            papers: vec![paper("solo", "Alice Smith", "2024", &[], &[], vec![])],
            ..Default::default()
        };
        let solo = Index::build(&catalog);
        assert!(solo.neighbors(catalog.papers[0].id).is_empty());
        assert_eq!(solo.year_counts().to_vec(), vec![("2024".to_string(), 1)]);
    }
}
