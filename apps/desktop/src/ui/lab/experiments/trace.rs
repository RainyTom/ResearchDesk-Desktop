use super::kit;
use rd_core::{tr, trf, Source};

#[derive(Debug, PartialEq, Eq)]
enum GitCheck {
    Exact,
    Divergent,
    Uncheckable,
}

fn classify_git(revision: &str, head: Option<&str>) -> GitCheck {
    let full = |s: &str| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit());
    match head {
        Some(head) if full(revision) && full(head) => {
            if revision.eq_ignore_ascii_case(head) {
                GitCheck::Exact
            } else {
                GitCheck::Divergent
            }
        }
        _ => GitCheck::Uncheckable,
    }
}

fn field(value: &str) -> &str {
    if value.trim().is_empty() {
        tr!("Not recorded", "未记录")
    } else {
        value
    }
}

pub(super) fn trace(ui: &mut egui::Ui, cx: &mut crate::desk::Desk, run: &rd_lab::Run) {
    // Only the owning project sees this trace; other projects reveal nothing.
    let Some(origin) = &run.paper_origin else {
        return;
    };
    if !cx.has_project() || run.experiment.project_id != cx.project_id {
        return;
    }
    let spec = &run.experiment.protocol;
    let manifest = &run.experiment.source_manifest;
    ui.separator();
    kit::section(ui, tr!("Paper & run conditions", "论文与运行条件"));
    let mut open = None;
    if let Some(sha) = origin.pdf {
        let caption = trf!("Pinned PDF · {:.10}", "固定原文 · {:.10}", sha.to_string());
        if ui.link(&caption).on_hover_text(sha.to_string()).clicked() {
            open = Some(Source::Pdf {
                sha,
                page: 1,
                boxes: Vec::new(),
            });
        }
        match cx.papers.iter().find(|p| p.id == origin.paper) {
            Some(p) if p.sha == Some(sha) => {}
            Some(_) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr!(
                        "The library now uses a different version. Links stay on the original.",
                        "文献库当前版本已变化，以下链接仍指向原版本。"
                    ),
                );
            }
            None => kit::muted(
                ui,
                tr!(
                    "The paper is no longer listed in the library.",
                    "文献库已无此条目。"
                ),
            ),
        }
        let mut hits = cx
            .evidence
            .iter()
            .rev()
            .filter_map(|e| match &e.source {
                Source::Pdf {
                    sha: saved, page, ..
                } if *saved == sha && !e.excerpt.trim().is_empty() => Some((e, *page)),
                _ => None,
            })
            .take(2)
            .peekable();
        if hits.peek().is_none() {
            kit::muted(
                ui,
                tr!(
                    "No excerpts saved for this PDF in this project.",
                    "本课题还没有该版本的原文摘录。"
                ),
            );
        }
        for (entry, page) in hits {
            let title = trf!("p. {page} · Excerpt", "第 {page} 页 · 摘录");
            ui.push_id(entry.id, |ui| {
                if ui.link(&title).on_hover_text(&entry.excerpt).clicked() {
                    open = Some(entry.source.clone());
                }
                ui.add(egui::Label::new(egui::RichText::new(&entry.excerpt).weak()).truncate())
                    .on_hover_text(&entry.excerpt);
            });
        }
    } else {
        kit::muted(
            ui,
            tr!("This run has no pinned PDF.", "该运行未固定原文版本。"),
        );
    }
    if let Some(source) = open {
        cx.open_source(source);
    }
    ui.add_space(6.);
    ui.label(trf!("Data: {}", "数据：{}", field(&spec.data_scope)));
    ui.label(trf!(
        "Constraints: {}",
        "约束：{}",
        field(&spec.constraints)
    ));
    match &spec.evaluator {
        Some(path) => {
            ui.label(trf!("Evaluator: {path}", "评测脚本：{path}"));
        }
        None => {
            kit::muted(ui, tr!("Evaluator: Not recorded", "评测脚本：未记录"));
        }
    }
    let input_files: usize = manifest.inputs.iter().map(|input| input.files.len()).sum();
    ui.label(trf!(
        "Input files: {input_files}",
        "输入文件：{input_files}"
    ));
    match classify_git(&origin.revision, manifest.git_head.as_deref()) {
        GitCheck::Exact => {
            ui.label(tr!("Git HEAD matches the pin", "Git HEAD 与基线提交一致"));
        }
        GitCheck::Divergent => {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Run HEAD differs from the pinned commit",
                    "运行提交与基线提交不同"
                ),
            );
        }
        GitCheck::Uncheckable => kit::muted(
            ui,
            tr!(
                "Missing full commit IDs · Not verified",
                "缺少完整提交号 · 未核对"
            ),
        ),
    }
    if !run.drift.is_empty() {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            trf!(
                "Changes detected during execution: {}",
                "运行期间检测到变更：{} 项",
                run.drift.len()
            ),
        );
    }
    kit::muted(
        ui,
        tr!(
            "Check the dataset and evaluation protocol against the paper before comparing results.",
            "比较结果前，请对照原文核实数据集和评测口径。"
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::{classify_git, GitCheck};
    const PINNED: &str = "0123456789abcdef0123456789abcdef01234567";
    #[test]
    fn exact_commit_matches() {
        assert_eq!(classify_git(PINNED, Some(PINNED)), GitCheck::Exact);
    }
    #[test]
    fn tag_or_unknown_is_uncheckable() {
        assert_eq!(classify_git("v1.2.3", Some(PINNED)), GitCheck::Uncheckable);
        assert_eq!(classify_git(PINNED, None), GitCheck::Uncheckable);
    }
    #[test]
    fn short_labels_never_confirm_a_commit() {
        assert_eq!(
            classify_git(&PINNED[..8], Some(PINNED)),
            GitCheck::Uncheckable
        );
        assert_eq!(
            classify_git(PINNED, Some(&PINNED[..7])),
            GitCheck::Uncheckable
        );
        assert_eq!(classify_git("0", Some("0")), GitCheck::Uncheckable);
    }
    #[test]
    fn divergent_commit_differs() {
        assert_eq!(
            classify_git(PINNED, Some("fedcba9876543210fedcba9876543210fedcba98")),
            GitCheck::Divergent
        );
    }
}
