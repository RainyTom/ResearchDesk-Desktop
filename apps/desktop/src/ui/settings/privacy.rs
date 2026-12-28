//! Settings > Privacy & data: local diagnostic logging, translation cache
//! usage and per-paper translation clearing. Nothing leaves the machine.
use super::preference_row;
use crate::{
    desk::{Desk, DiagnosticsPrefs},
    ui::kit::{self, icons},
};
use egui::{Id, Ui};
use rd_core::{tr, trf};
use rd_store::Table;
use std::{collections::HashSet, path::Path};

#[derive(Clone)]
struct PaperStat {
    id: rd_core::PaperId,
    title: String,
    sha: rd_core::Revision,
    pages: u32,
    translated_pages: u32,
    annotations: usize,
}

#[derive(Clone, Default)]
struct State {
    cache_bytes: u64,
    papers: Vec<PaperStat>,
    selected: Option<rd_core::PaperId>,
    error: Option<String>,
    backend_kind: String,
    endpoint: String,
    collection: String,
    api_key: String,
    memory_note: Option<String>,
}

fn scopes(cx: &Desk, paper: &crate::desk::PaperInfo, sha: rd_core::Revision) -> Vec<String> {
    paper
        .projects
        .iter()
        .map(|p| format!("{}/{}/reader/{}", cx.workspace_id, p, sha))
        .collect()
}

fn clear_paper(cx: &Desk, sha: rd_core::Revision, projects: &[rd_core::ProjectId]) -> usize {
    let mut removed = 0;
    for project in projects {
        let scope = format!("{}/{}/reader/{}", cx.workspace_id, project, sha);
        if let Ok(records) = cx
            .store
            .list::<rd_reader::Translation>(Table::Translation, &scope)
        {
            for record in records {
                if cx
                    .store
                    .remove(Table::Translation, &scope, &record.id.to_string())
                    .is_ok()
                {
                    removed += 1;
                }
            }
        }
    }
    removed
}

impl State {
    fn load(cx: &Desk) -> Self {
        let mut cache_bytes = 0u64;
        let mut papers = Vec::new();
        for paper in &cx.papers {
            let Some(sha) = paper.sha else { continue };
            let mut pages_seen = HashSet::new();
            let mut bytes = 0u64;
            for scope in scopes(cx, paper, sha) {
                if let Ok(records) = cx
                    .store
                    .list::<rd_reader::Translation>(Table::Translation, &scope)
                {
                    for record in records {
                        pages_seen.insert(record.page);
                        bytes += (record.original.len() + record.text.len()) as u64;
                    }
                }
            }
            cache_bytes += bytes;
            let annotations = cx
                .store
                .list::<rd_reader::Annotation>(
                    Table::Annotation,
                    &format!("{}/reader/{}", cx.workspace_id, sha),
                )
                .map(|rows| rows.len())
                .unwrap_or(0);
            let pages = paper.pdf.as_ref().and_then(|path| {
                let worker = rd_reader::PdfWorker::new().ok()?;
                worker.open(path, Some(sha), None).ok().map(|doc| doc.pages)
            });
            papers.push(PaperStat {
                id: paper.id,
                title: if paper.title.trim().is_empty() {
                    tr!("Untitled paper", "未命名论文").to_owned()
                } else {
                    paper.title.clone()
                },
                sha,
                pages: pages.unwrap_or(0),
                translated_pages: pages_seen.len() as u32,
                annotations,
            });
        }
        let selected = papers.first().map(|p| p.id);
        let backend = cx.memory_backend();
        Self {
            cache_bytes,
            papers,
            selected,
            error: None,
            backend_kind: match backend.kind {
                crate::flow::memory::MemoryKind::Off => "off".into(),
                crate::flow::memory::MemoryKind::Builtin => "builtin".into(),
                crate::flow::memory::MemoryKind::External => "external".into(),
            },
            endpoint: backend.endpoint.clone(),
            collection: backend.collection.clone(),
            api_key: String::new(),
            memory_note: None,
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        trf!("{bytes} B", "{bytes} B")
    } else if bytes < 1024 * 1024 {
        let v = bytes as f64 / 1024.;
        trf!("{v:.1} KB", "{v:.1} KB")
    } else {
        let v = bytes as f64 / (1024. * 1024.);
        trf!("{v:.1} MB", "{v:.1} MB")
    }
}

fn open_folder(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Desk) {
    let id = Id::unique(("settings-privacy", cx.store.root()));
    let mut state = ui
        .data_mut(|data| data.remove_temp::<State>(id))
        .unwrap_or_else(|| State::load(cx));
    kit::section(ui, tr!("Privacy & data", "隐私与数据"));
    ui.add_space(4.);
    preference_row(
        ui,
        tr!(
            "Share anonymous usage & diagnostics",
            "共享匿名使用和诊断数据"
        ),
        |ui| {
            let mut share = cx.diagnostics.share;
            if ui.checkbox(&mut share, "").changed() {
                if let Err(e) = cx.set_diagnostics(DiagnosticsPrefs {
                    share,
                    errors: cx.diagnostics.errors,
                }) {
                    state.error = Some(e.to_string());
                }
            }
        },
    );
    kit::muted(
        ui,
        tr!(
            "Starts a diagnostic log in the local data folder only. Nothing is sent to any server in this version.",
            "仅在本机数据目录开始记录诊断日志。本版本不会发送到任何服务器。"
        ),
    );
    preference_row(
        ui,
        tr!("Record error details", "出错时记录报错信息"),
        |ui| {
            let mut errors = cx.diagnostics.errors;
            let toggle = ui.add_enabled(cx.diagnostics.share, egui::Checkbox::new(&mut errors, ""));
            if toggle.changed() {
                if let Err(e) = cx.set_diagnostics(DiagnosticsPrefs {
                    share: cx.diagnostics.share,
                    errors,
                }) {
                    state.error = Some(e.to_string());
                }
            }
        },
    );
    kit::muted(
        ui,
        tr!(
            "Includes error messages, version and system. No paper content, file names, paths or accounts.",
            "包括错误信息、版本和系统。不包含论文内容、文件名、路径和账号。"
        ),
    );
    preference_row(ui, tr!("Cache usage", "缓存占用"), |ui| {
        ui.label(format_bytes(state.cache_bytes));
        kit::muted(ui, tr!("(translations)", "（译文缓存）"));
        ui.add_space(8.);
        if kit::action(
            ui,
            icons::FOLDER_OPEN,
            tr!("Open data folder", "打开数据目录"),
        )
        .clicked()
        {
            open_folder(&cx.data_folder().to_path_buf());
        }
        if kit::action(ui, icons::TRASH, tr!("Clear cache", "一键清理")).clicked() {
            let mut removed = 0;
            for paper in &cx.papers {
                if let Some(sha) = paper.sha {
                    removed += clear_paper(cx, sha, &paper.projects);
                }
            }
            state = State::load(cx);
            cx.status(trf!(
                "Cleared {removed} cached translations.",
                "已清除 {removed} 条译文缓存。"
            ));
        }
    });
    if let Some(error) = &state.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    cx.ensure_memory_recalled();
    ui.add_space(14.);
    kit::section(ui, tr!("Local memory", "本地记忆"));
    ui.add_space(4.);
    kit::muted(
        ui,
        tr!(
            "Learns your template, excerpt limit, retrieval mode and reader mode from explicit choices only.",
            "仅从你的明确选择中学习模板、条目上限、检索方式与阅读模式偏好。"
        ),
    );
    preference_row(ui, tr!("Memory backend", "记忆后端"), |ui| {
        for (kind, label) in [
            ("off", tr!("Off", "关闭")),
            ("builtin", tr!("Built-in (this device)", "内置（本机）")),
            ("external", tr!("External (Qdrant)", "外部（Qdrant）")),
        ] {
            if kit::choice(ui, state.backend_kind == kind, "", label).clicked()
                && state.backend_kind != kind
            {
                let parsed = match kind {
                    "off" => crate::flow::memory::MemoryKind::Off,
                    "external" => crate::flow::memory::MemoryKind::External,
                    _ => crate::flow::memory::MemoryKind::Builtin,
                };
                let backend = crate::flow::memory::MemoryBackend {
                    kind: parsed,
                    endpoint: state.endpoint.clone(),
                    collection: state.collection.clone(),
                };
                match cx.set_memory_backend(backend) {
                    Ok(()) => state.backend_kind = kind.to_owned(),
                    Err(e) => state.error = Some(e.to_string()),
                }
            }
        }
    });
    if state.backend_kind == "external" {
        preference_row(ui, tr!("Qdrant endpoint", "Qdrant 地址"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.endpoint)
                    .desired_width(320.)
                    .hint_text("http://127.0.0.1:6333"),
            )
            .accessible_name(tr!("Qdrant endpoint", "Qdrant 地址"));
        });
        preference_row(ui, tr!("Collection", "集合"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.collection)
                    .desired_width(240.)
                    .hint_text("researchdesk-memory"),
            )
            .accessible_name(tr!("Collection", "集合"));
        });
        preference_row(
            ui,
            tr!("API key (this session only)", "API 密钥（仅本次会话）"),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.api_key)
                        .password(true)
                        .desired_width(240.),
                )
                .accessible_name(tr!("API key", "API 密钥"));
            },
        );
        ui.horizontal_wrapped(|ui| {
            if kit::action(ui, icons::CHECK, tr!("Save connection", "保存连接")).clicked() {
                cx.set_qdrant_key(state.api_key.clone());
                let backend = crate::flow::memory::MemoryBackend {
                    kind: crate::flow::memory::MemoryKind::External,
                    endpoint: state.endpoint.clone(),
                    collection: state.collection.clone(),
                };
                match cx.set_memory_backend(backend) {
                    Ok(()) => {
                        state.memory_note = Some(
                            tr!(
                                "Saved. The API key stays in session memory only.",
                                "已保存。API 密钥仅保留在本次会话内存中。"
                            )
                            .to_string(),
                        )
                    }
                    Err(e) => state.error = Some(e.to_string()),
                }
            }
            if kit::action(ui, icons::PLUGS, tr!("Test connection", "测试连接")).clicked() {
                cx.set_qdrant_key(state.api_key.clone());
                match cx.test_memory_backend() {
                    Ok(msg) => state.memory_note = Some(msg),
                    Err(e) => state.error = Some(e.to_string()),
                }
            }
        });
    }
    {
        let memory = cx.memory().clone();
        let mut parts: Vec<String> = Vec::new();
        if let Some(template) = &memory.last_template {
            parts.push(trf!("Template: {template}", "模板：{template}"));
        }
        if let Some(limit) = memory.excerpt_limit {
            parts.push(trf!("Excerpts: {limit}", "条目上限：{limit}"));
        }
        if let Some(retrieval) = &memory.retrieval {
            parts.push(trf!("Retrieval: {retrieval}", "检索：{retrieval}"));
        }
        if let Some(reader) = &memory.reader_mode {
            parts.push(trf!("Reader: {reader}", "阅读：{reader}"));
        }
        preference_row(ui, tr!("Learned preferences", "已学习偏好"), |ui| {
            if parts.is_empty() {
                kit::muted(ui, tr!("Nothing learned yet.", "尚未学习到偏好。"));
            } else {
                ui.label(parts.join(" · "));
            }
        });
    }
    if let Some(note) = &state.memory_note {
        kit::muted(ui, note);
    }
    if kit::action(ui, icons::TRASH, tr!("Clear memory", "清除记忆")).clicked() {
        match cx.clear_memory() {
            Ok(()) => {
                state.memory_note =
                    Some(tr!("Local memory cleared.", "本地记忆已清除。").to_string())
            }
            Err(e) => state.error = Some(e.to_string()),
        }
    }
    ui.add_space(14.);
    kit::section(ui, tr!("Papers", "论文"));
    ui.add_space(4.);
    kit::muted(
        ui,
        tr!(
            "Clear a paper's cached translations; annotations stay. It retranslates when reopened.",
            "清除论文的译文缓存，保留标注。再次打开时将重新翻译。"
        ),
    );
    ui.add_space(8.);
    if state.papers.is_empty() {
        kit::muted(
            ui,
            tr!(
                "No paper with an attached PDF yet.",
                "尚无已关联原文的论文。"
            ),
        );
    } else {
        let selected = state
            .selected
            .and_then(|id| state.papers.iter().find(|p| p.id == id).cloned());
        let selected_title = selected
            .as_ref()
            .map(|p| p.title.clone())
            .unwrap_or_else(|| tr!("Select a paper", "选择论文").to_owned());
        let mut picked: Option<rd_core::PaperId> = None;
        kit::combo("privacy-paper")
            .width(ui.available_width())
            .selected_text(selected_title)
            .show_ui(ui, |ui| {
                for paper in &state.papers {
                    if ui
                        .selectable_value(&mut picked, Some(paper.id), &paper.title)
                        .clicked()
                    {
                        // picked updated by selectable_value
                    }
                }
            });
        if let Some(id) = picked {
            state.selected = Some(id);
        }
        if let Some(paper) = selected {
            ui.add_space(6.);
            ui.label(kit::emphasis(&paper.title, 14.))
                .on_hover_text(&paper.title);
            ui.horizontal_wrapped(|ui| {
                let stats = if paper.pages > 0 {
                    trf!(
                        "{} pages · {}/{} translated · {} annotations",
                        "{} 页 · 已译 {}/{} 页 · {} 条标注",
                        paper.pages,
                        paper.translated_pages,
                        paper.pages,
                        paper.annotations,
                    )
                } else {
                    trf!(
                        "{} translated pages · {} annotations",
                        "已译 {} 页 · {} 条标注",
                        paper.translated_pages,
                        paper.annotations,
                    )
                };
                kit::muted(ui, &stats);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clear = ui.add_enabled(
                        paper.translated_pages > 0,
                        egui::Button::new(tr!("Clear translations", "清除译文")),
                    );
                    if clear.clicked() {
                        let info = cx.papers.iter().find(|p| p.id == paper.id).cloned();
                        if let Some(info) = info {
                            let removed = clear_paper(cx, paper.sha, &info.projects);
                            cx.status(trf!(
                                "Cleared {removed} cached translations for this paper.",
                                "已清除本文 {removed} 条译文缓存。"
                            ));
                        }
                        state = State::load(cx);
                    }
                });
            });
        }
    }
    ui.data_mut(|data| data.insert_temp(id, state));
}
