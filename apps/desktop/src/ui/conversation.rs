//! Shared native composition, untrusted message layout and inline paper mentions.
mod attachments;
use crate::flow::library::references::Domain;
pub(crate) use attachments::{mentions, Composer};
pub(crate) mod focus;
pub(crate) mod methods;
pub(crate) mod motif;
pub(crate) mod output;
pub(crate) mod pulse;
pub(crate) mod rich;
pub(crate) mod selector;
pub(crate) mod starter;
pub(crate) mod steward;
pub(crate) mod studio;
pub(crate) mod team;
pub(crate) mod trail;
use crate::desk::PaperInfo;
use crate::flow::library::lookup::candidates;
use crate::ui::kit::{self, icons};

/// IME commits and native menus own Enter before the composer can prepare a review.
pub(crate) fn review_key(ui: &egui::Ui, editor: egui::Id, composing: &mut bool) -> bool {
    let focused = ui.memory(|m| m.has_focus(editor) && m.is_above_modal_layer(ui.layer_id()));
    if !focused {
        *composing = false;
        return false;
    }
    let ime = ui.ctx().input(|i| {
        let mut used = false;
        for event in &i.events {
            if let egui::Event::Ime(ime) = event {
                used = true;
                match ime {
                    egui::ImeEvent::Preedit { text, .. } => *composing = !text.is_empty(),
                    egui::ImeEvent::Commit(_) => *composing = false,
                    _ => {}
                }
            }
        }
        used
    });
    !ime && !*composing
        && !ui.ctx().any_popup_open()
        && ui.input_mut(|input| {
            // The multiline editor owns Shift+Enter, including a queued key-up in this frame.
            let before = input.events.len();
            input.events.retain(|event| {
                !matches!(event, egui::Event::Key {
                key:egui::Key::Enter, pressed:true, modifiers, ..
            } if *modifiers == egui::Modifiers::NONE)
            });
            before != input.events.len()
        })
}

/// An explicit opt-out survives adding and removing other papers.
pub(crate) fn next_pdf_mode(
    previous: usize,
    enabled: bool,
    ids: &[rd_core::PaperId],
    papers: &[PaperInfo],
    first_uses_pdf: bool,
) -> bool {
    !ids.is_empty()
        && (if previous == 0 {
            first_uses_pdf
        } else {
            enabled
        })
        && ids
            .iter()
            .all(|id| papers.iter().any(|p| p.id == *id && p.sha.is_some()))
}

fn qualified(token: &str) -> Option<(Domain, &str)> {
    let (prefix, text) = token.split_once([':', '：'])?;
    let scope = if prefix.eq_ignore_ascii_case("project") {
        Domain::Project
    } else if prefix.eq_ignore_ascii_case("library") {
        Domain::Library
    } else {
        return None;
    };
    Some((scope, text))
}

fn trailing_mention(text: &str) -> Option<(usize, &str)> {
    let at = text.rfind('@')?;
    if text[..at]
        .chars()
        .next_back()
        .is_some_and(|ch| !ch.is_whitespace() && !"，。！？；：（【([:,".contains(ch))
    {
        return None;
    }
    let token = &text[at + 1..];
    if token
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '@' | '/' | '\\'))
        || (qualified(token).is_none() && token.contains(char::is_whitespace))
    {
        return None;
    }
    Some((at, token))
}

fn apply_choice(
    query: &mut String,
    papers: &[PaperInfo],
    project: Option<&rd_core::ProjectId>,
    attached: &mut Vec<rd_core::PaperId>,
    id: &rd_core::PaperId,
) -> bool {
    let Some(paper) = papers.iter().find(|item| &item.id == id) else {
        return false;
    };
    if project.is_some_and(|project| !paper.projects.contains(project)) {
        return false;
    }
    let Some((at, _)) = trailing_mention(query) else {
        return false;
    };
    query.replace_range(at.., "");
    if !attached.contains(id) {
        attached.push(id.clone());
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::library::lookup::Lookup;
    fn paper(
        title: &str,
        key: &str,
        pdf: Option<&str>,
        projects: Vec<rd_core::ProjectId>,
    ) -> PaperInfo {
        PaperInfo {
            id: rd_core::PaperId::new(),
            title: title.into(),
            key: key.into(),
            bibtex: String::new(),
            report: None,
            pdf: pdf.map(|p| std::path::PathBuf::from(p)),
            sha: None,
            projects,
        }
    }
    #[test]
    #[ignore = "stress: run explicitly with --ignored --nocapture"]
    fn stress_mentions() {
        // Synthetic replicas only; expected ids below are fixed by construction.
        let id = |i: u128| rd_core::PaperId(uuid::Uuid::from_u128(1_000_000 + i));
        let (pa, pb) = (
            rd_core::ProjectId(uuid::Uuid::from_u128(41)),
            rd_core::ProjectId(uuid::Uuid::from_u128(42)),
        );
        let mut papers = Vec::with_capacity(10_000);
        for i in 0..10_000u128 {
            let projects = match i % 4 {
                0 => vec![pa, pb],
                1 => vec![pa],
                2 => vec![pb],
                _ => Vec::new(),
            };
            let mut p = paper(
                &format!("Synthetic long-title replica {i} about citation networks and retrieval systems with an extended descriptive subtitle, 中文合成标题用于压力测试的长文本内容。{}", "中文补充标题。".repeat(8)),
                &format!("arXiv:2401.{i:05}"),
                Some(&format!(r"C:\synthetic\paper-{i}.pdf")),
                projects,
            );
            p.id = id(i);
            papers.push(p);
        }
        let special = |i: u128,
                       title: &str,
                       key: &str,
                       pdf: Option<&str>,
                       projects: Vec<rd_core::ProjectId>| {
            let mut p = paper(title, key, pdf, projects);
            p.id = rd_core::PaperId(uuid::Uuid::from_u128(1_000_000 + i));
            p
        };
        papers[9000] = special(
            9000,
            "Synthetic filler title",
            "synth09000",
            Some(r"C:\synthetic\graph-file.pdf"),
            Vec::new(),
        );
        papers[9001] = special(
            9001,
            "Study of graph retrieval in synthetic systems",
            "synth09001",
            Some(r"C:\synthetic\paper-9001.pdf"),
            Vec::new(),
        );
        papers[9002] = special(
            9002,
            "Graph retrieval in synthetic systems",
            "synth09002",
            Some(r"C:\synthetic\paper-9002.pdf"),
            Vec::new(),
        );
        papers[9003] = special(
            9003,
            "Synthetic filler title",
            "mygraph2024",
            Some(r"C:\synthetic\paper-9003.pdf"),
            Vec::new(),
        );
        papers[9004] = special(
            9004,
            "Synthetic filler title",
            "graph",
            Some(r"C:\synthetic\paper-9004.pdf"),
            Vec::new(),
        );
        papers[8000] = special(
            8000,
            "Synthetic filler title",
            "arXiv:2401.08000",
            Some(r"C:\synthetic\paper-8000.pdf"),
            Vec::new(),
        );
        papers[7000] = special(
            7000,
            "Synthetic filler title",
            "synth07000",
            Some(r"C:\synthetic\hnsw-29.pdf"),
            Vec::new(),
        );
        let cases: Vec<(
            &str,
            Option<rd_core::ProjectId>,
            &str,
            Vec<rd_core::PaperId>,
            Vec<rd_core::PaperId>,
        )> = vec![
            (
                "empty",
                None,
                "",
                Vec::new(),
                vec![id(0), id(1), id(2), id(3), id(4), id(5)],
            ),
            (
                "graph",
                None,
                "graph",
                Vec::new(),
                vec![id(9004), id(9003), id(9002), id(9001), id(9000)],
            ),
            (
                "exact-key",
                None,
                "arXiv:2401.08000",
                Vec::new(),
                vec![id(8000)],
            ),
            ("miss", None, "missingneedlezz", Vec::new(), Vec::new()),
            (
                "hnsw-29.pdf",
                None,
                "hnsw-29.pdf",
                Vec::new(),
                vec![id(7000)],
            ),
            (
                "project-pa",
                Some(pa),
                "",
                Vec::new(),
                vec![id(0), id(1), id(4), id(5), id(8), id(9)],
            ),
            (
                "two-exclusions",
                None,
                "",
                vec![id(0), id(1)],
                vec![id(2), id(3), id(4), id(5), id(6), id(7)],
            ),
            (
                "project-pa+two-exclusions",
                Some(pa),
                "",
                vec![id(0), id(1)],
                vec![id(4), id(5), id(8), id(9), id(12), id(13)],
            ),
        ];
        let started = std::time::Instant::now();
        let lookup = Lookup::build(&papers, &[]);
        println!(
            "stress_mentions n=10000 indexing_us={}",
            started.elapsed().as_micros()
        );
        for (name, project, query, attached, expected) in &cases {
            let mut us = Vec::with_capacity(16);
            let mut got: Vec<rd_core::PaperId> = Vec::new();
            for _ in 0..16 {
                let start = std::time::Instant::now();
                let hits = candidates(
                    &lookup,
                    &papers,
                    project.as_ref(),
                    query,
                    attached,
                    |_, _| true,
                );
                std::hint::black_box(&hits);
                us.push(start.elapsed().as_micros());
                got = hits.iter().map(|item| item.id).collect();
            }
            assert_eq!(&got, expected, "{name}");
            us.sort_unstable();
            println!(
                "stress_mentions data=synthetic n=10000 case={name} queries=16 p50={}us p95={}us",
                us[us.len() / 2],
                us[(us.len() * 95 / 100).min(us.len() - 1)]
            );
        }
    }
    #[test]
    fn large_composer_keeps_shift_enter_for_text_and_enter_for_review() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        use crate::ui::theme::typography::{self, Face, Reading};
        typography::apply(&ctx, Face::Windows, Reading::ExtraLarge);
        let id = egui::Id::unique("compose-keystrokes");
        let mut text = String::from("中文 HNSW");
        let mut focus = true;
        let mut composing = false;
        let mut draw = |key: Option<egui::Modifiers>| {
            let mut submitted = false;
            let events = key
                .into_iter()
                .flat_map(|modifiers| {
                    [true, false].map(|pressed| egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    })
                })
                .collect();
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    submitted |= review_key(ui, id, &mut composing);
                    studio::editor(ui, id, &mut text, &mut focus, "Question", 620.);
                },
            )
            .drop_without_applying_deltas();
            (submitted, text.clone())
        };
        draw(None);
        let (submitted, after) = draw(Some(egui::Modifiers::SHIFT));
        assert!(!submitted && after.contains('\n'));
        assert_eq!(draw(Some(egui::Modifiers::NONE)), (true, after));
    }

    #[test]
    fn trigger_requires_word_boundary() {
        assert_eq!(trailing_mention("@café"), Some((0, "café")));
        assert_eq!(trailing_mention("你好 @café").map(|(_, q)| q), Some("café"));
        assert!(trailing_mention("mail a@b.test").is_none());
        assert!(trailing_mention(r"C:\docs\@foo").is_none());
        assert!(trailing_mention("hi @foo bar").is_none());
    }
    #[test]
    fn adding_or_removing_a_pdf_preserves_the_explicit_text_choice() {
        let mut items = [paper("A", "a", None, vec![]), paper("B", "b", None, vec![])];
        for item in &mut items {
            item.sha = Some(rd_core::Revision::of(item.title.as_bytes()));
        }
        let ids = [items[0].id, items[1].id];
        assert!(next_pdf_mode(2, true, &ids[..1], &items, false));
        assert!(!next_pdf_mode(1, false, &ids, &items, true));
        assert!(!next_pdf_mode(1, true, &[], &items, true));
        items[1].sha = None;
        assert!(!next_pdf_mode(1, true, &ids, &items, true));
    }

    #[test]
    fn scoped_mentions_keep_utf8_text_and_never_turn_paths_or_addresses_into_references() {
        for (raw, domain, expected) in [
            ("对比 @project:搜索宽度", Domain::Project, "搜索宽度"),
            (
                "Check @LiBrArY:Efficient and robust",
                Domain::Library,
                "Efficient and robust",
            ),
            ("看一下：@project：图 索引", Domain::Project, "图 索引"),
            ("@library:", Domain::Library, ""),
        ] {
            let (offset, token) = trailing_mention(raw).unwrap();
            assert!(raw[offset..].starts_with('@'));
            assert_eq!(qualified(token), Some((domain, expected)));
        }
        for raw in [
            "me@library:paper",
            "@project:foo\nbar",
            "x @@library:abc",
            r"C:\@project:notes",
            "@library:../private",
        ] {
            assert!(trailing_mention(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn filename_mentions_follow_the_active_edition_and_do_not_reveal_object_paths() {
        let first = rd_core::Revision::of(b"first");
        let second = rd_core::Revision::of(b"second");
        let mut info = paper("A paper", "alpha", None, vec![]);
        let mut entry = rd_library::Paper {
            id: info.id,
            ..Default::default()
        };
        entry.attach(first, "", None);
        entry.versions[0].original_name = Some("Earlier.pdf".into());
        entry.attach(second, "", None);
        entry.versions[1].original_name = Some("Current.pdf".into());
        info.sha = Some(second);
        let mut items = [info];
        let mut catalog = [entry];
        let index = Lookup::build(&items, &catalog);
        assert_eq!(index.display_name(&items[0]), Some("Current.pdf"));
        assert!(candidates(&index, &items, None, "earlier", &[], |_, _| true).is_empty());
        catalog[0].versions[1].original_name = Some("private/folder/not-a-name.pdf".into());
        let invalid = Lookup::build(&items, &catalog);
        assert!(invalid.display_name(&items[0]).is_none());
        assert!(candidates(&invalid, &items, None, "private", &[], |_, _| true).is_empty());
        items[0].sha = Some(first);
        catalog[0].meta.sha = Some(first);
        let rolled_back = Lookup::build(&items, &catalog);
        assert_eq!(rolled_back.display_name(&items[0]), Some("Earlier.pdf"));
        let old: rd_library::Version = serde_json::from_value(serde_json::json!({
            "sha": first, "arxiv": "1603.09320", "legacy": null
        }))
        .unwrap();
        assert!(old.original_name.is_none());
    }

    #[test]
    fn mention_filter_is_applied_before_the_six_item_cutoff() {
        let papers = (0..20)
            .map(|i| paper("Graph", &i.to_string(), None, vec![]))
            .collect::<Vec<_>>();
        let lookup = Lookup::build(&papers, &[]);
        let selected = papers[18].id;
        let hits = candidates(&lookup, &papers, None, "Graph", &[], |_, id| id == selected);
        assert_eq!(hits.iter().map(|p| p.id).collect::<Vec<_>>(), [selected]);
    }

    #[test]
    fn candidates_are_case_insensitive_and_scoped() {
        let outside = paper("Café Theory", "cafe-out", Some("other.pdf"), vec![]);
        let inside = paper(
            "Café Theory",
            "cafe-in",
            Some("mémoire.pdf"),
            vec![Default::default()],
        );
        let project = inside.projects[0].clone();
        let papers = vec![outside, inside];
        let hits = candidates(
            &Lookup::build(&papers, &[]),
            &papers,
            Some(&project),
            "CAFÉ",
            &[],
            |_, _| true,
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].key, "cafe-in");
        let by_file = candidates(
            &Lookup::build(&papers[1..], &[]),
            &papers[1..],
            None,
            "mémoire",
            &[],
            |_, _| true,
        );
        assert_eq!(by_file.len(), 1);
    }
    #[test]
    fn stale_or_out_of_scope_choice_attaches_nothing() {
        let outsider = paper("Other", "other", None, vec![]);
        let paper = paper("Real Title", "real", None, vec![Default::default()]);
        let project = paper.projects[0].clone();
        let mut attached = Vec::new();
        let mut query = "draft @real".to_string();
        assert!(!apply_choice(
            &mut query,
            &[],
            None,
            &mut attached,
            &paper.id
        ));
        assert_eq!(query, "draft @real");
        let mut other_query = "draft @other".to_string();
        assert!(!apply_choice(
            &mut other_query,
            std::slice::from_ref(&outsider),
            Some(&project),
            &mut attached,
            &outsider.id
        ));
        assert!(attached.is_empty());
        assert!(apply_choice(
            &mut query,
            std::slice::from_ref(&paper),
            Some(&project),
            &mut attached,
            &paper.id
        ));
        assert_eq!(query, "draft ");
        assert_eq!(attached.len(), 1);
    }
}
