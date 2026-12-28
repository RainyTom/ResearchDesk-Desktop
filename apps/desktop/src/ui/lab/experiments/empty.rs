//! Experiment inputs before the first run is linked.
use crate::ui::kit::{self, icons};
use egui::{Label, RichText, ScrollArea, Ui};
use rd_core::{tr, Source};

pub(super) enum Action {
    New,
    LinkRun,
    Papers,
    Git,
    Code,
    Reproduce(rd_core::PaperId),
}

pub(super) fn dashboard(
    ui: &mut Ui,
    cx: &mut crate::desk::Desk,
    baselines: &[crate::flow::baselines::Baseline],
) -> Option<Action> {
    let mut action = None;
    let mut jump = None;
    ScrollArea::vertical()
        .id_salt("experiment-start")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.label(kit::emphasis(tr!("Experiments", "实验"), 20.));
            ui.add_space(4.);
            ui.horizontal_wrapped(|ui| {
                if kit::primary(
                    ui,
                    icons::CHAT_CIRCLE_TEXT,
                    tr!("Discuss an experiment", "在对话中设计实验"),
                )
                .clicked()
                {
                    cx.emit(crate::desk::Intent::DiscussProject(
                        rd_research::Goal::Improve,
                    ));
                }
                if kit::action(
                    ui,
                    icons::SLIDERS_HORIZONTAL,
                    tr!("Manual setup", "手动配置"),
                )
                .clicked()
                {
                    action = Some(Action::New);
                }
                if kit::action(ui, icons::LINK, tr!("Link existing run…", "关联已有运行…"))
                    .clicked()
                {
                    action = Some(Action::LinkRun);
                }
            });
            ui.add_space(6.);
            ui.separator();
            ui.add_space(6.);
            let mut inputs = |ui: &mut Ui, papers: bool| {
                if papers {
                    ui.label(kit::emphasis(tr!("Paper baselines", "基线论文"), 16.));
                    if baselines.is_empty() {
                        kit::muted(
                            ui,
                            tr!(
                                "Choose a project paper with a repository to reproduce its method.",
                                "从课题论文中选择已关联仓库的论文开始复现。"
                            ),
                        );
                    }
                    for base in baselines.iter().take(3) {
                        let Some(paper) = cx.papers.iter().find(|p| p.id == base.paper) else {
                            continue;
                        };
                        ui.add_space(5.);
                        ui.add(Label::new(kit::emphasis(&paper.title, 14.)).wrap());
                        let code = &base.implementation;
                        if !code.repo.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(code.repo.trim_start_matches("https://")).weak(),
                                )
                                .wrap(),
                            )
                            .on_hover_text(&code.repo);
                        }
                        if let Some(path) = &code.checkout {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            let short = code.revision.get(..8).unwrap_or(&code.revision);
                            let text = if short.is_empty() {
                                name.to_string()
                            } else {
                                format!("{name} · {short}")
                            };
                            ui.add(Label::new(RichText::new(text).monospace()).wrap())
                                .on_hover_text(path.display().to_string());
                            if kit::action(
                                ui,
                                icons::SLIDERS_HORIZONTAL,
                                tr!("Set up reproduction", "配置复现"),
                            )
                            .clicked()
                            {
                                action = Some(Action::Reproduce(base.paper));
                            }
                        } else {
                            kit::muted(
                                ui,
                                tr!(
                                    "Remote only · Link a checkout in Papers first.",
                                    "仅有关联地址 · 请先在课题论文中挂接或下载代码。"
                                ),
                            );
                        }
                    }
                    if kit::action(ui, icons::BOOKS, tr!("Open project papers", "打开课题论文"))
                        .clicked()
                    {
                        action = Some(Action::Papers);
                    }
                } else {
                    ui.label(kit::emphasis(tr!("Research code", "课题代码"), 16.));
                    if cx.project_roots.is_empty() {
                        kit::muted(
                            ui,
                            tr!(
                                "Link a local checkout or import a public repository.",
                                "选择本地工程，或从公开仓库导入。"
                            ),
                        );
                    }
                    for (_, path) in cx.project_roots.iter().take(4) {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        ui.horizontal(|ui| {
                            ui.label(kit::icon(icons::FOLDER).weak());
                            ui.add(Label::new(name.as_ref()).wrap())
                                .on_hover_text(path.display().to_string());
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        if kit::action(ui, icons::FOLDER_OPEN, tr!("Open code", "打开工程"))
                            .clicked()
                        {
                            action = Some(Action::Code);
                        }
                        if kit::action(
                            ui,
                            icons::GIT_BRANCH,
                            tr!("Clone from Git…", "从 Git 导入…"),
                        )
                        .clicked()
                        {
                            action = Some(Action::Git);
                        }
                    });
                }
            };
            if ui.available_width() >= 700. {
                ui.columns(2, |columns| {
                    inputs(&mut columns[0], true);
                    inputs(&mut columns[1], false);
                });
            } else {
                inputs(ui, true);
                ui.add_space(4.);
                ui.separator();
                ui.add_space(4.);
                inputs(ui, false);
            }
            let mut recent = cx
                .evidence
                .iter()
                .rev()
                .filter(|e| matches!(e.source, Source::Pdf { .. }))
                .take(3)
                .peekable();
            if recent.peek().is_some() {
                ui.separator();
                ui.label(kit::emphasis(
                    tr!("Evidence for this project", "课题证据"),
                    16.,
                ));
                for item in recent {
                    if let Source::Pdf { page, .. } = &item.source {
                        let page = rd_core::trf!("p. {page}", "第 {page} 页");
                        if kit::nav_row(ui, false, icons::QUOTES, &item.excerpt, Some(&page))
                            .on_hover_text(&item.excerpt)
                            .clicked()
                        {
                            jump = Some(item.source.clone());
                        }
                    }
                }
            }
        });
    if let Some(source) = jump {
        cx.open_source(source);
    }
    action
}
