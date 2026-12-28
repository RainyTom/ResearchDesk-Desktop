use super::{
    Panel,
    details::{field_name, metadata_pairs},
    enrich,
};
use crate::{
    desk::Desk,
    flow::{
        library::{Batch, Command, Input, Intake, Origin, discover_query, run_discovery_intake},
        scholar::Platform,
    },
    ui::{
        approval,
        kit::{self, icons},
    },
};
use egui::{
    Align, Button, Checkbox, Context, Label, Layout, RichText, ScrollArea, TextEdit, Ui, vec2,
};
use rd_core::{tr, trf};
use tokio_util::sync::CancellationToken;
use rd_library::{
    Catalog, Field, ImportChoice, Lookup, MatchDecision, Paper, PaperMatch, arxiv_id, checked_doi,
    identify, pdf_url,
};
use std::{borrow::Cow, collections::HashSet};

#[cfg(test)]
mod dialog_tests;

enum Action {
    Close,
    PickPdf,
    PickBib,
    Doi,
    Online,
    Manual,
    Find,
    FindDoi,
    Review,
    Fetch,
    Download,
    Zotero,
    Discover,
    DiscoverConfirm,
    Confirm,
    Reject,
}

struct Review {
    input: Input,
    choice: Option<ImportChoice>,
    fields_for: Option<ImportChoice>,
    fields: HashSet<Field>,
}

impl Review {
    fn new(input: Input, known: &[PaperMatch], book: &Catalog) -> Self {
        let choice = if let Some(id) = input.target {
            Some(ImportChoice::Use(id))
        } else {
            match identify(&input.item, known) {
                MatchDecision::Reuse(id) => Some(ImportChoice::Use(id)),
                MatchDecision::New => Some(ImportChoice::New),
                MatchDecision::Suggest(_) => None,
            }
        };
        let mut review = Self {
            input,
            choice,
            fields_for: None,
            fields: HashSet::new(),
        };
        review.select_fields(book);
        review
    }

    fn select_fields(&mut self, book: &Catalog) {
        // A title/identifier edit invalidates the decision for a frame, not the user's checkboxes.
        if self.choice.is_some() && self.fields_for == self.choice {
            return;
        }
        self.fields_for = self.choice;
        let old = match self.choice {
            Some(ImportChoice::Use(id)) => book.paper(id),
            _ => None,
        };
        self.fields = Field::ALL
            .into_iter()
            .filter(|f| old.is_none_or(|p| f.get(&p.meta).is_empty()))
            .collect();
    }

    fn source_name(&self) -> Cow<'_, str> {
        match &self.input.origin {
            Origin::Pdf(path) | Origin::Bib(path) => {
                path.file_name().unwrap_or_default().to_string_lossy()
            }
            origin => Cow::Owned(origin.label()),
        }
    }

    fn caption(&self) -> Cow<'_, str> {
        let title = self.input.item.title.trim();
        if title.is_empty() {
            self.source_name()
        } else {
            Cow::Borrowed(title)
        }
    }

    fn source(&self, ui: &mut Ui, busy: bool, action: &mut Option<Action>) {
        let fetch = tr!("Fetch metadata…", "拉取元数据…");
        let compact = ui.available_width() < kit::text_width(ui, RichText::new(fetch)) + 240.;
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 28.),
            Layout::right_to_left(Align::Center),
            |ui| {
                if ui
                    .add_enabled_ui(!busy, |ui| {
                        if compact {
                            kit::tool(ui, icons::GLOBE, fetch)
                        } else {
                            kit::action(ui, icons::GLOBE, fetch)
                        }
                    })
                    .inner
                    .clicked()
                {
                    *action = Some(Action::Fetch);
                }
                // Reserve the page count before truncating a long local filename.
                match self.input.pages {
                    0 => (),
                    1 => kit::muted(ui, tr!("1 page", "1 页")),
                    pages => kit::muted(ui, &trf!("{pages} pages", "{pages} 页")),
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let icon = match self.input.origin {
                        Origin::Manual => icons::NOTE_PENCIL,
                        Origin::Pdf(_) | Origin::Downloaded(_) => icons::FILE_PDF,
                        Origin::Bib(_) => icons::FILE_TEXT,
                        Origin::Arxiv
                        | Origin::Crossref
                        | Origin::OpenAlex
                        | Origin::SemanticScholar
                        | Origin::ZoteroWeb => icons::GLOBE,
                        Origin::Zotero => icons::STACK,
                    };
                    ui.label(kit::icon(icon).weak());
                    ui.add(Label::new(kit::emphasis(self.source_name(), 15.)).truncate())
                        .on_hover_ui(|ui| {
                            ui.label(self.input.origin.label());
                            if let Some(sha) = self.input.item.sha {
                                ui.label(
                                    RichText::new(format!("SHA-256 {sha}")).small().monospace(),
                                );
                            }
                        });
                });
            },
        );
    }

    fn field(&mut self, ui: &mut Ui, field: Field, current: Option<&Paper>) -> bool {
        let name = field_name(field);
        let old = current.map_or("", |paper| field.get(&paper.meta));
        let editable = old.is_empty() || current.is_none_or(|paper| paper.reports.is_empty());
        let locked = field == Field::Arxiv
            && matches!(self.input.origin, Origin::Arxiv | Origin::Downloaded(_));
        ui.push_id(field, |ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            let mut selected = editable && self.fields.contains(&field);
            if ui
                .add_enabled(editable, Checkbox::new(&mut selected, name))
                .changed()
                || !editable
            {
                if selected {
                    self.fields.insert(field);
                } else {
                    self.fields.remove(&field);
                }
            }

            let value = field.edit(&mut self.input.item);
            let edit = if field == Field::Title {
                let title = TextEdit::multiline(value).desired_rows(2);
                if current.is_none() {
                    title.hint_text(tr!("Title required", "请填写题名"))
                } else {
                    title
                }
            } else {
                TextEdit::singleline(value)
            };
            let changed = ui
                .add_enabled(
                    !locked,
                    edit.desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(8, 5)),
                )
                .accessible_name(name)
                .changed();
            if !old.is_empty() {
                let value = trf!("Current: {old}", "已有值：{old}");
                ui.add(
                    Label::new(RichText::new(value).size(13.).weak())
                        .wrap()
                        .selectable(true),
                );
            }
            changed && matches!(field, Field::Title | Field::Doi | Field::Arxiv)
        })
        .inner
    }

    fn fields(&mut self, ui: &mut Ui, current: Option<&Paper>) -> bool {
        let mut changed = self.field(ui, Field::Title, current);
        metadata_pairs(ui, |ui, field| changed |= self.field(ui, field, current));
        changed
    }

    fn form(&mut self, ui: &mut Ui, book: &Catalog, known: &[PaperMatch]) -> bool {
        let decision = identify(&self.input.item, known);
        let before = self.choice;
        match decision {
            MatchDecision::New => {
                if self.input.target.is_none() {
                    self.choice = Some(ImportChoice::New);
                }
            }
            MatchDecision::Reuse(id) => {
                if self.input.target.is_some_and(|target| target != id) {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        tr!("This PDF is already linked to another paper and cannot be reassigned. Cancel and check the record.", "该原文已绑定其他条目，不能重新归属。请取消并核对。"),
                    );
                    self.choice = None;
                } else {
                    self.choice = Some(ImportChoice::Use(id));
                    kit::muted(
                        ui,
                        tr!(
                            "Existing paper matched by PDF or identifier.",
                            "已按原文或唯一标识匹配已有文献。"
                        ),
                    );
                }
            }
            MatchDecision::Suggest(ids) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr!("The title matches or the identifiers conflict. Check whether this is the same paper.", "题名相同或标识存在冲突，请核对是否属于同一文献。"),
                );
                if self.input.target.is_none() {
                    if !self
                        .input
                        .item
                        .sha
                        .is_some_and(|sha| known.iter().any(|m| m.hashes.contains(&sha)))
                    {
                        ui.selectable_value(
                            &mut self.choice,
                            Some(ImportChoice::New),
                            tr!("Keep separate", "单独建档"),
                        );
                    }
                    for id in ids {
                        if let Some(p) = book.paper(id) {
                            ui.selectable_value(
                                &mut self.choice,
                                Some(ImportChoice::Use(id)),
                                trf!("Merge into {} · {}", "合入 {} · {}", p.key, p.meta.title),
                            );
                        }
                    }
                }
            }
        }
        if before != self.choice {
            self.select_fields(book);
        }
        let current = match self.choice {
            Some(ImportChoice::Use(id)) => book.paper(id),
            _ => None,
        };
        if let Some(p) = current {
            ui.label(kit::emphasis(
                trf!("Merge into {} · {}", "合入 {} · {}", p.key, p.meta.title),
                15.,
            ));
            if !p.reports.is_empty() {
                ui.weak(tr!("Edit existing fields in the report. Quick notes and reading status are preserved.", "已有字段请在报告中编辑。速记和阅读进度不会被覆盖。"));
            }
        }
        let identity_changed = self.fields(ui, current);
        if !self.input.item.key.is_empty() {
            ui.weak(trf!(
                "Original citation key: {}. If it is in use, a unique key will be generated.",
                "原引用键：{}。如已占用，将生成新的唯一键。",
                self.input.item.key
            ));
        }
        if identity_changed && self.input.target.is_none() {
            self.choice = None;
            ui.ctx().request_repaint();
        }
        self.choice.is_some()
            && (current.is_some()
                || (self.fields.contains(&Field::Title)
                    && !self.input.item.title.trim().is_empty()))
    }
}

/// One in-flight discover request, frozen at confirm time. Cancelling it
/// (close, route switch, scope or account change) moves its generation to
/// the drain slot: the blocking worker cannot be recalled once sent, so
/// `busy` stays set and competing entries stay disabled until that exact
/// generation's completion batch actually returns and is discarded.
struct DiscoverPending {
    generation: u64,
    platform: Platform,
    revision: u64,
    scope: String,
    cancel: CancellationToken,
}

#[derive(Default)]
pub(super) struct Imports {
    pub open: bool,
    pub busy: bool,
    pub errors: Vec<String>,
    /// Refreshed from the live extension setting on every dialog render.
    pub(super) zotero_allowed: bool,
    show_lookup: bool,
    show_doi: bool,
    show_discover: bool,
    kind: Lookup,
    query: String,
    doi_input: String,
    discover_platform: Option<Platform>,
    discover_query: String,
    discover_generation: u64,
    discover_pending: Option<DiscoverPending>,
    /// Cancelled generation whose blocking worker has not returned yet.
    discover_draining: Option<u64>,
    /// Completion channel owned by this dialog, independent of the library
    /// worker's delivery channel (a scope reset drops that receiver and
    /// would lose the receipt). Polled every dialog frame.
    discover_inbox: Option<std::sync::mpsc::Receiver<Batch>>,
    rows: Vec<Review>,
    index: usize,
}

/// Display label for a discover source. Zotero Web stays visibly distinct
/// from the local Zotero desktop extension, which is a separate import path.
fn platform_label(platform: Platform) -> String {
    match platform {
        Platform::OpenAlex => "OpenAlex".into(),
        Platform::SemanticScholar => "Semantic Scholar".into(),
        Platform::Zotero => tr!("Zotero Web", "Zotero Web").into(),
    }
}

impl Imports {
    pub(super) fn has_pending(&self) -> bool {
        self.busy || !self.rows.is_empty() || !self.errors.is_empty()
    }

    fn platform(&self) -> Platform {
        self.discover_platform.unwrap_or(Platform::OpenAlex)
    }

    /// The exact text that would be sent, when it passes the shared
    /// short-query rules the ingest worker enforces again before any request.
    fn discover_query_text(&self) -> Option<String> {
        discover_query(&self.discover_query)
    }

    /// Cancel into the drain slot, if a request is in flight. Bumping the
    /// generation first guarantees a late batch can never be staged, and
    /// `busy` deliberately stays set: only the cancelled generation's own
    /// completion (handled in `add`) restores idle, so no second search can
    /// overlap the still-running blocking request.
    fn cancel_discover(&mut self) {
        if let Some(pending) = self.discover_pending.take() {
            self.discover_generation += 1;
            self.discover_draining = Some(pending.generation);
            pending.cancel.cancel();
        }
    }

    /// Drop the in-flight request when the workspace scope, the provider
    /// account revision, or the picked source moved since confirm. Checked
    /// every dialog frame.
    fn guard_discover(&mut self, cx: &Desk) {
        let stale = self.discover_pending.as_ref().is_some_and(|pending| {
            pending.scope != cx.key()
                || pending.revision != cx.scholars.revision()
                || pending.platform != self.platform()
        });
        if stale {
            self.cancel_discover();
        }
    }

    /// Consume worker completions queued on the dialog-owned channel. A
    /// disconnected sender means the worker died without sending (its
    /// catch-all should make this unreachable); treat it as terminal so the
    /// drain can never wedge the dialog.
    fn poll_discover(&mut self, known: &[PaperMatch], book: &Catalog) {
        let Some(inbox) = self.discover_inbox.take() else {
            return;
        };
        loop {
            match inbox.try_recv() {
                Ok(batch) => self.add(batch, known, book),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.discover_pending = None;
                    self.discover_draining = None;
                    self.busy = false;
                    break;
                }
            }
        }
        if self.discover_pending.is_some() || self.discover_draining.is_some() {
            self.discover_inbox = Some(inbox);
        }
    }

    pub(super) fn online(&mut self) {
        self.cancel_discover();
        self.open = true;
        self.show_lookup = true;
        self.show_doi = false;
        self.show_discover = false;
        if self.kind == Lookup::Doi {
            self.kind = Lookup::Title;
        }
    }

    /// Open the dedicated DOI path. Typing here only normalizes locally; the
    /// normalized ID leaves the computer on the explicit confirm in the footer.
    pub(super) fn doi(&mut self) {
        self.cancel_discover();
        self.open = true;
        self.show_doi = true;
        self.show_lookup = false;
        self.show_discover = false;
        self.kind = Lookup::Doi;
    }

    /// Open provider discovery. Opening and typing send nothing; the query
    /// leaves the computer only on the explicit footer confirm.
    pub(super) fn discover(&mut self) {
        self.cancel_discover();
        self.open = true;
        self.show_discover = true;
        self.show_lookup = false;
        self.show_doi = false;
    }

    /// Open the picker-less import chooser (or the pending review, if any).
    /// Opening the dialog never starts a file picker or a network lookup.
    pub(super) fn open_import(&mut self) {
        self.cancel_discover();
        self.open = true;
        self.show_lookup = false;
        self.show_doi = false;
        self.show_discover = false;
        if !self.rows.is_empty() {
            self.index = self.index.min(self.rows.len() - 1);
        }
    }

    /// The normalized DOI that would be sent to Crossref, if the entry is one DOI.
    fn doi_lookup_id(&self) -> Option<String> {
        checked_doi(&self.doi_input)
    }

    pub(super) fn enrich(
        &mut self,
        index: usize,
        before: &rd_library::Candidate,
        candidate: &rd_library::Candidate,
        fields: &[Field],
    ) -> bool {
        let Some(row) = self.rows.get_mut(index).filter(|r| r.input.item == *before) else {
            return false;
        };
        for &field in fields {
            if field == Field::Arxiv
                && matches!(row.input.origin, Origin::Arxiv | Origin::Downloaded(_))
            {
                continue;
            }
            let value = field.get(candidate).trim();
            if !value.is_empty() {
                *field.edit(&mut row.input.item) = value.to_owned();
            }
        }
        if row.input.target.is_none() {
            row.choice = None;
        }
        self.open = true;
        self.index = index;
        true
    }

    pub(super) fn manual(&mut self) {
        self.cancel_discover();
        self.open = true;
        self.show_lookup = false;
        self.show_doi = false;
        self.show_discover = false;
        self.index = self.rows.len();
        self.rows.push(Review {
            input: Input::manual(),
            choice: Some(ImportChoice::New),
            fields_for: Some(ImportChoice::New),
            fields: Field::ALL.into_iter().collect(),
        });
    }

    pub(super) fn add(&mut self, batch: Batch, known: &[PaperMatch], book: &Catalog) {
        if batch.generation != 0 {
            // Terminal states for a discover generation:
            // - still pending: stage through the ordinary review below;
            // - draining (cancelled): this receipt is the worker actually
            //   finishing, so restore idle and touching nothing else — the
            //   DOI/manual draft the user switched to keeps its form, text
            //   and candidate rows;
            // - anything else: a duplicate or superseded receipt, ignored
            //   without touching busy, rows or forms.
            if self
                .discover_pending
                .as_ref()
                .is_some_and(|pending| pending.generation == batch.generation)
            {
                self.discover_pending = None;
                self.discover_inbox = None;
            } else if self.discover_draining == Some(batch.generation) {
                self.discover_draining = None;
                self.discover_inbox = None;
                self.busy = false;
                return;
            } else {
                return;
            }
        }
        // Another intake's receipt must not clear busy while a discover
        // drain is still running.
        if self.discover_pending.is_none() && self.discover_draining.is_none() {
            self.busy = false;
        }
        self.errors.extend(batch.errors);
        if !batch.items.is_empty() {
            self.show_lookup = false;
            self.show_doi = false;
            self.show_discover = false;
            self.index = self.rows.len();
            self.rows.extend(
                batch
                    .items
                    .into_iter()
                    .map(|input| Review::new(input, known, book)),
            );
        }
        if self.rows.is_empty() && self.errors.is_empty() {
            self.open = false;
        }
    }
}

impl Imports {
    /// One busy-gated secondary action; returns its click.
    fn gated(&self, ui: &mut Ui, glyph: &'static str, label: &str) -> bool {
        ui.add_enabled_ui(!self.busy, |ui| kit::action(ui, glyph, label))
            .inner
            .clicked()
    }

    fn sources(&self, ui: &mut Ui, action: &mut Option<Action>) {
        if ui
            .add_enabled_ui(!self.busy, |ui| {
                kit::action(ui, icons::FILE_PDF, tr!("Import PDF", "导入 PDF"))
            })
            .inner
            .clicked()
        {
            *action = Some(Action::PickPdf);
        }
        // Every entry is busy-gated: while a discover request (or its drain)
        // is running, no competing route can start, so receipts can never
        // land in a form the user has since opened.
        if ui.add_enabled_ui(!self.busy, |ui| {
            kit::action(ui, icons::LINK, tr!("Import DOI", "导入 DOI"))
        }).inner.clicked() {
            *action = Some(Action::Doi);
        }
        if ui
            .add_enabled_ui(!self.busy, |ui| {
                kit::action(ui, icons::FILE_TEXT, tr!("Import BibTeX", "导入 BibTeX"))
            })
            .inner
            .clicked()
        {
            *action = Some(Action::PickBib);
        }
        if !self.show_lookup
            && ui.add_enabled_ui(!self.busy, |ui| {
                kit::action(
                    ui,
                    icons::GLOBE,
                    tr!("Search by title or arXiv ID", "按题名或 arXiv ID 查找"),
                )
            }).inner.clicked()
        {
            *action = Some(Action::Online);
        }
        if !self.show_discover
            && ui.add_enabled_ui(!self.busy, |ui| {
                kit::action(ui, icons::GLOBE, tr!("Discover papers", "发现文献"))
            }).inner.clicked()
        {
            *action = Some(Action::Discover);
        }
        if ui.add_enabled_ui(!self.busy, |ui| {
            kit::action(ui, icons::NOTE_PENCIL, tr!("Enter manually", "手动录入"))
        }).inner.clicked() {
            *action = Some(Action::Manual);
        }
        if self.zotero_allowed
            && ui.add_enabled_ui(!self.busy, |ui| {
                kit::action(ui, icons::STACK, tr!("Review latest 50 from Zotero", "审阅 Zotero 中最新 50 条"))
                    .on_hover_text(tr!("Read up to 50 records from Zotero on this computer. No PDF or notes. Review before importing.", "读取本机 Zotero 中最多 50 条记录。不含 PDF 或笔记。导入前请审阅。"))
            }).inner.clicked()
        {
            *action = Some(Action::Zotero);
        }
    }

    /// First import view: two equal primary paths, PDF and DOI, then the
    /// secondary BibTeX, title/arXiv search and manual routes. Nothing is
    /// picked or sent until the user chooses and confirms.
    fn chooser(&self, ui: &mut Ui, action: &mut Option<Action>, cx: &Desk) {
        let (pdf, doi) = ui
            .add_enabled_ui(!self.busy, |ui| {
                let mut pair = None;
                ui.horizontal(|ui| {
                    pair = Some((
                        kit::primary(ui, icons::FILE_PDF, tr!("Import PDF", "导入 PDF")),
                        kit::primary(ui, icons::LINK, tr!("Import DOI", "导入 DOI")),
                    ));
                });
                pair.unwrap()
            })
            .inner;
        if pdf.clicked() {
            *action = Some(Action::PickPdf);
        }
        if doi.clicked() {
            *action = Some(Action::Doi);
        }
        kit::muted(
            ui,
            tr!(
                "Choose a PDF on this computer. Its title and fingerprint are read locally; nothing is uploaded.",
                "选择本机 PDF，仅在本机读取题名和指纹，不上传。"
            ),
        );
        kit::muted(
            ui,
            tr!(
                "Or look up one paper by DOI: only the normalized DOI you confirm is sent to Crossref, and no PDF is downloaded automatically.",
                "或按 DOI 查找单篇文献：仅发送经确认的规范化 DOI 给 Crossref，不自动下载 PDF。"
            ),
        );
        ui.separator();
        kit::muted(ui, tr!("More ways to import", "更多导入方式"));
        // Balanced two-by-two secondary routes. Each pair shares a row only
        // when both real labels fit side by side; otherwise the pair stacks
        // by row. Labels are never shrunk into a leftover sliver (the
        // earlier single wrapped row orphaned "Discover papers" and pushed
        // the Zotero route below the scroll viewport).
        let bib = tr!("Import BibTeX", "导入 BibTeX");
        let search = tr!("Search by title or arXiv ID", "按题名或 arXiv ID 查找");
        let discover = tr!("Discover papers", "发现文献");
        let manual = tr!("Enter manually", "手动录入");
        let fits = |ui: &Ui, a: &str, b: &str| {
            kit::text_width(ui, RichText::new(a)) + kit::text_width(ui, RichText::new(b)) + 72.
                <= ui.available_width()
        };
        if fits(ui, bib, search) {
            ui.horizontal(|ui| {
                if self.gated(ui, icons::FILE_TEXT, bib) {
                    *action = Some(Action::PickBib);
                }
                if self.gated(ui, icons::GLOBE, search) {
                    *action = Some(Action::Online);
                }
            });
        } else {
            ui.vertical(|ui| {
                if self.gated(ui, icons::FILE_TEXT, bib) {
                    *action = Some(Action::PickBib);
                }
                if self.gated(ui, icons::GLOBE, search) {
                    *action = Some(Action::Online);
                }
            });
        }
        if fits(ui, discover, manual) {
            ui.horizontal(|ui| {
                if self.gated(ui, icons::GLOBE, discover) {
                    *action = Some(Action::Discover);
                }
                if self.gated(ui, icons::NOTE_PENCIL, manual) {
                    *action = Some(Action::Manual);
                }
            });
        } else {
            ui.vertical(|ui| {
                if self.gated(ui, icons::GLOBE, discover) {
                    *action = Some(Action::Discover);
                }
                if self.gated(ui, icons::NOTE_PENCIL, manual) {
                    *action = Some(Action::Manual);
                }
            });
        }
        if self.zotero_allowed {
            // The local Zotero desktop route stays a separate, full-width
            // opt-in below the balanced pairs.
            let width = ui.available_width();
            let label = tr!("Review latest 50 from Zotero", "审阅 Zotero 中最新 50 条");
            if ui
                .add_enabled_ui(!self.busy, |ui| {
                    ui.add(
                        Button::new((kit::icon(icons::STACK), kit::row_text(label)))
                            .min_size(vec2(width, 30.)),
                    )
                    .accessible_name(label)
                    .on_hover_text(tr!("Read up to 50 records from Zotero on this computer. No PDF or notes. Review before importing.", "读取本机 Zotero 中最多 50 条记录。不含 PDF 或笔记。导入前请审阅。"))
                })
                .inner
                .clicked()
            {
                *action = Some(Action::Zotero);
            }
        }
        if cx.scholars.local_only() {
            kit::muted(
                ui,
                tr!(
                    "Online discovery is off (Local only). Enable a provider in Settings → Data providers.",
                    "在线发现已关闭（仅本地）。请在“设置 → 数据来源”中启用服务商。"
                ),
            );
        }
        kit::muted(
            ui,
            tr!(
                "Tip: drag PDF or BibTeX files into the library window.",
                "提示：可将 PDF 或 BibTeX 文件拖入文献库窗口。"
            ),
        );
    }

    fn header(&self, ui: &mut Ui, action: &mut Option<Action>) {
        ui.horizontal(|ui| {
            ui.label(kit::emphasis(tr!("Import papers", "导入文献"), 19.));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if kit::tool(ui, icons::X, tr!("Close", "关闭")).clicked() {
                    *action = Some(Action::Close);
                }
                if self.show_lookup || self.show_doi || self.show_discover || !self.rows.is_empty() {
                    let label = tr!("Add", "添加");
                    let add = ui
                        .add(
                            Button::new((
                                kit::icon(icons::PLUS),
                                label,
                                kit::icon(icons::CARET_DOWN).size(12.),
                            ))
                            .gap(4.)
                            .frame_when_inactive(false),
                        )
                        .accessible_name(label);
                    egui::Popup::menu(&add).show(|ui| {
                        ui.set_width(214.);
                        self.sources(ui, action);
                        if action.is_some() {
                            ui.close();
                        }
                    });
                }
            });
        });
    }

    fn lookup(&mut self, ui: &mut Ui) {
        ui.label(kit::emphasis(
            tr!("Search by title or arXiv ID", "按题名或 arXiv ID 查找"),
            15.,
        ));
        ui.horizontal_wrapped(|ui| {
            for (kind, name) in [
                (Lookup::Title, tr!("Title", "题名")),
                (Lookup::Arxiv, "arXiv ID"),
            ] {
                ui.selectable_value(&mut self.kind, kind, name);
            }
        });
        ui.add(
            TextEdit::singleline(&mut self.query)
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(8, 6))
                .hint_text(tr!("Enter a title or arXiv ID", "填写题名或 arXiv ID")),
        )
        .accessible_name(tr!("Online search query", "在线查询内容"));
        let shown = if self.kind == Lookup::Arxiv {
            arxiv_id(self.query.trim()).unwrap_or_else(|| self.query.trim().to_owned())
        } else {
            self.query.trim().to_owned()
        };
        ui.add(
            Label::new(trf!(
                "Send only to arXiv · export.arxiv.org: {}",
                "仅发送给 arXiv · export.arxiv.org：{}",
                shown
            ))
            .wrap()
            .selectable(true),
        );
        kit::muted(
            ui,
            tr!(
                "PDFs, file paths and notes stay on this computer. For a DOI, use Import DOI.",
                "不发送 PDF、文件路径或笔记。DOI 请使用“导入 DOI”。"
            ),
        );
    }

    /// Dedicated DOI entry. The raw entry stays in the field; only its
    /// normalized form is previewed here and sent on confirm.
    fn doi_form(&mut self, ui: &mut Ui) -> bool {
        ui.label(kit::emphasis(tr!("Import by DOI", "按 DOI 导入"), 15.));
        ui.add(
            TextEdit::singleline(&mut self.doi_input)
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(8, 6))
                .hint_text(tr!(
                    "10.1234/example, doi:10.1234/example, or https://doi.org/10.1234/example",
                    "10.1234/example、doi:10.1234/example 或 https://doi.org/10.1234/example"
                )),
        )
        .accessible_name(tr!("DOI", "DOI"));
        match self.doi_lookup_id() {
            Some(doi) => {
                ui.add(
                    Label::new(trf!(
                        "Only this DOI is sent to Crossref · api.crossref.org: {}",
                        "仅向 Crossref 发送此 DOI · api.crossref.org：{}",
                        doi
                    ))
                    .wrap()
                    .selectable(true),
                );
                kit::muted(
                    ui,
                    tr!(
                        "No PDF, title, notes or file path is sent, and no PDF is downloaded automatically.",
                        "不发送 PDF、题名、笔记或文件路径，也不自动下载 PDF。"
                    ),
                );
                true
            }
            None => {
                if self.doi_input.trim().is_empty() {
                    kit::muted(
                        ui,
                        tr!(
                            "Paste one DOI. Nothing is sent until you confirm.",
                            "请粘贴一个 DOI，确认前不会发送任何内容。"
                        ),
                    );
                } else {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        tr!(
                            "Enter one valid DOI, such as 10.1234/example. Extra text, other sites and URL parameters are not accepted.",
                            "请输入一个有效 DOI，如 10.1234/example。不接受附加文本、其他站点或 URL 参数。"
                        ),
                    );
                }
                false
            }
        }
    }

    /// Provider discovery. Only the picked source is loaded, only after the
    /// footer confirm, and only the exact query below is sent — no fallback
    /// to another service, no automatic download, no library write.
    fn discover_form(&mut self, ui: &mut Ui, cx: &Desk) -> bool {
        ui.label(kit::emphasis(tr!("Discover papers", "发现文献"), 15.));
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                let before = self.discover_platform;
                for platform in Platform::ALL {
                    let label = platform_label(platform);
                    ui.selectable_value(&mut self.discover_platform, Some(platform), label);
                }
                // Switching source never reuses an in-flight request.
                if self.discover_platform != before {
                    self.cancel_discover();
                }
            });
        });
        ui.add(
            TextEdit::singleline(&mut self.discover_query)
                .desired_width(f32::INFINITY)
                .margin(egui::Margin::symmetric(8, 6))
                .hint_text(tr!(
                    "Enter a short title, author or keyword query",
                    "填写简短的题名、作者或关键词查询"
                )),
        )
        .accessible_name(tr!("Discover query", "发现查询"));
        let platform = self.platform();
        let label = platform_label(platform);
        let status = cx.scholars.status(platform);
        let local_only = cx.scholars.local_only();
        let query = self.discover_query_text();
        if local_only {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Online discovery is off (Local only). Turn it off in Settings → Data providers to search online.",
                    "在线发现已关闭（仅本地）。如需在线查找，请在“设置 → 数据来源”中关闭此选项。"
                ),
            );
            kit::muted(
                ui,
                tr!(
                    "Local only covers online discovery providers. Explicit DOI lookup, models and extensions are separate.",
                    "“仅本地”只约束在线发现服务商；明确触发的 DOI 查询、模型与扩展不受影响。"
                ),
            );
        } else if platform == Platform::Zotero && !status.connected {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Connect Zotero Web in Settings → Data providers first. Your Zotero library is never searched without a connection.",
                    "请先在“设置 → 数据来源”中连接 Zotero Web。未连接时不会查找您的 Zotero 文献库。"
                ),
            );
        } else if status.connected {
            kit::muted(
                ui,
                &trf!(
                    "Connected {label}. Only the query below is sent to {label}.",
                    "已连接 {label}。仅向 {label} 发送下方查询。"
                ),
            );
            if !status.verified {
                kit::muted(
                    ui,
                    tr!(
                        "Saved connection, not tested yet.",
                        "已保存连接，尚未测试。"
                    ),
                );
            }
            if status.session_only {
                kit::muted(
                    ui,
                    tr!(
                        "This connection is kept only for this session.",
                        "此连接仅在本次会话期间保留。"
                    ),
                );
            }
        } else {
            kit::muted(
                ui,
                &trf!(
                    "No {label} key connected. After you confirm, this runs as a guest public query to {label} only — no other service is tried.",
                    "尚未连接 {label}。确认后将仅以访客公开查询方式请求 {label}，不会尝试其他服务。"
                ),
            );
        }
        match &query {
            Some(query) => {
                ui.add(
                    Label::new(trf!(
                        "Only this query is sent to {label} · {host}: {query}",
                        "仅向 {label} · {host} 发送以下查询：{query}",
                        host = platform.host(),
                        query = query,
                    ))
                    .wrap()
                    .selectable(true),
                );
                kit::muted(
                    ui,
                    tr!(
                        "No PDFs, notes, file paths or library contents are sent. Results appear as review candidates; nothing is imported or downloaded automatically.",
                        "不发送 PDF、笔记、文件路径或文献库内容。结果仅作为待审候选显示，不会自动导入或下载。"
                    ),
                );
            }
            None => {
                if self.discover_query.trim().is_empty() {
                    kit::muted(
                        ui,
                        tr!(
                            "Enter a query first. Nothing is sent until you confirm.",
                            "请先填写查询内容，确认前不会发送任何内容。"
                        ),
                    );
                } else {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        tr!(
                            "Keep the query short, on one line.",
                            "查询请保持简短且为一行。"
                        ),
                    );
                }
            }
        }
        query.is_some()
            && !local_only
            && (platform != Platform::Zotero || status.connected)
    }

    fn picker(&mut self, ui: &mut Ui) {
        if self.rows.len() < 2 {
            return;
        }
        let width = ui.available_width();
        kit::combo("import-row")
            .width(width)
            .truncate()
            .selected_text(trf!(
                "Candidate {}/{} · {}",
                "候选 {}/{} · {}",
                self.index + 1,
                self.rows.len(),
                self.rows[self.index].caption()
            ))
            .show_ui(ui, |ui| {
                ui.set_max_width(width);
                for (i, row) in self.rows.iter().enumerate() {
                    let mut label = format!("{}  {}", i + 1, row.caption());
                    if !row.input.item.year.is_empty() {
                        label.push_str(" · ");
                        label.push_str(&row.input.item.year);
                    }
                    if ui
                        .add(Button::selectable(i == self.index, label).wrap())
                        .clicked()
                    {
                        self.index = i;
                        ui.close();
                    }
                }
            })
            .response
            .accessible_name(tr!("Candidate", "候选文献"));
    }

    fn body(
        &mut self,
        ui: &mut Ui,
        book: &Catalog,
        known: &[PaperMatch],
        action: &mut Option<Action>,
        cx: &Desk,
    ) -> bool {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                kit::muted(ui, tr!("Loading candidates…", "正在读取候选…"));
            });
        }
        if !self.errors.is_empty() {
            for reason in &self.errors {
                // Local intake errors start with the file's absolute path.
                let name = reason.split_once(": ").or_else(|| reason.split_once('：'));
                let message = name
                    .filter(|(path, _)| std::path::Path::new(path).is_absolute())
                    .and_then(|(path, _)| path.rfind(['/', '\\']))
                    .map_or(reason.as_str(), |i| &reason[i + 1..]);
                ui.colored_label(ui.visuals().warn_fg_color, message)
                    .on_hover_text(reason);
            }
            if kit::action(ui, icons::X, tr!("Dismiss messages", "清除提示")).clicked() {
                self.errors.clear();
            }
        }
        if self.show_discover {
            return self.discover_form(ui, cx);
        }
        if self.show_doi {
            return self.doi_form(ui);
        }
        if self.show_lookup {
            self.lookup(ui);
            return match self.kind {
                Lookup::Title => !self.query.trim().is_empty(),
                Lookup::Arxiv => arxiv_id(self.query.trim()).is_some(),
                Lookup::Doi => checked_doi(&self.query).is_some(),
            };
        }
        if self.rows.is_empty() {
            if !self.busy {
                self.chooser(ui, action, cx);
            }
            return false;
        }

        self.picker(ui);
        let review_id = ("import-review", self.index, self.rows.len());
        let row = &mut self.rows[self.index];
        row.source(ui, self.busy, action);
        let ready = ui.push_id(review_id, |ui| row.form(ui, book, known)).inner;
        if matches!(row.input.origin, Origin::Arxiv)
            && let Ok(url) = pdf_url(&row.input.item.arxiv)
        {
            ui.label(trf!("Optional download: {url}", "可选下载：{url}"));
            if ui
                .add_enabled_ui(!self.busy, |ui| {
                    kit::action(
                        ui,
                        icons::DOWNLOAD_SIMPLE,
                        tr!("Download this PDF version", "获取该版本 PDF"),
                    )
                })
                .inner
                .clicked()
            {
                *action = Some(Action::Download);
            }
        }
        kit::muted(
            ui,
            tr!(
                "Only checked fields are imported. Original files and Markdown stay unchanged.",
                "仅采用勾选的字段，不改动原文件或 Markdown。"
            ),
        );
        ready
    }

    fn footer(&self, ui: &mut Ui, ready: bool, loading: bool, action: &mut Option<Action>) {
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            vec2(width, 34.),
            Layout::right_to_left(Align::Center).with_main_wrap(true),
            |ui| {
                ui.spacing_mut().interact_size.y = 34.;
                ui.spacing_mut().button_padding = vec2(if width < 360. { 7. } else { 12. }, 5.);
                ui.spacing_mut().item_spacing.x = 8.;
                let (label, secondary) = if self.show_discover {
                    if ui
                        .add_enabled_ui(ready && !self.busy, |ui| {
                            kit::primary(
                                ui,
                                icons::MAGNIFYING_GLASS,
                                tr!("Confirm and send query", "确认发送并查询"),
                            )
                        })
                        .inner
                        .clicked()
                    {
                        *action = Some(Action::DiscoverConfirm);
                    }
                    if self.rows.is_empty() {
                        (tr!("Cancel", "取消"), Action::Close)
                    } else if width < 360. {
                        (tr!("Back", "返回"), Action::Review)
                    } else {
                        (tr!("Review candidates", "继续核对候选"), Action::Review)
                    }
                } else if self.show_doi {
                    if ui
                        .add_enabled_ui(ready && !self.busy, |ui| {
                            kit::primary(
                                ui,
                                icons::MAGNIFYING_GLASS,
                                tr!("Confirm and send query", "确认发送并查询"),
                            )
                        })
                        .inner
                        .clicked()
                    {
                        *action = Some(Action::FindDoi);
                    }
                    if self.rows.is_empty() {
                        (tr!("Cancel", "取消"), Action::Close)
                    } else if width < 360. {
                        (tr!("Back", "返回"), Action::Review)
                    } else {
                        (tr!("Review candidates", "继续核对候选"), Action::Review)
                    }
                } else if self.show_lookup {
                    if ui
                        .add_enabled_ui(ready && !self.busy, |ui| {
                            kit::primary(
                                ui,
                                icons::MAGNIFYING_GLASS,
                                tr!("Confirm and send query", "确认发送并查询"),
                            )
                        })
                        .inner
                        .clicked()
                    {
                        *action = Some(Action::Find);
                    }
                    if self.rows.is_empty() {
                        (tr!("Cancel", "取消"), Action::Close)
                    } else if width < 360. {
                        (tr!("Back", "返回"), Action::Review)
                    } else {
                        (tr!("Review candidates", "继续核对候选"), Action::Review)
                    }
                } else if self.rows.is_empty() {
                    (tr!("Close", "关闭"), Action::Close)
                } else {
                    if ui
                        .add_enabled_ui(ready && !self.busy && !loading, |ui| {
                            kit::primary(ui, icons::CHECK, tr!("Confirm import", "确认入库"))
                        })
                        .inner
                        .clicked()
                    {
                        *action = Some(Action::Confirm);
                    }
                    (tr!("Reject candidate", "拒绝此候选"), Action::Reject)
                };
                let enabled = !self.busy || !matches!(secondary, Action::Reject);
                if ui
                    .add_enabled(enabled, Button::new(label).corner_radius(8))
                    .clicked()
                {
                    *action = Some(secondary);
                }
            },
        );
    }
}

impl Panel {
    /// Evidence Search entry point: opens the same import dialog on the
    /// discover form. Opening it sends nothing.
    pub(super) fn discover_button(&mut self, ui: &mut Ui, cx: &mut crate::desk::Desk) {
        let _ = cx;
        if kit::action(ui, icons::GLOBE, tr!("Discover papers", "发现文献")).clicked() {
            self.imports.discover();
        }
    }

    pub(super) fn import_dialog(
        &mut self,
        ctx: &Context,
        zotero_allowed: bool,
        cx: &mut crate::desk::Desk,
    ) {
        let state = &mut self.imports;
        // A scope or account change supersedes any in-flight discover request
        // even before the modal next paints.
        state.guard_discover(cx);
        // Consume worker completions at frame start, before the open check:
        // a drain started by Close (or a route switch) restores idle on the
        // reopening frame when its generation's receipt is consumed here.
        state.poll_discover(&self.identities, &self.catalog);
        if state.discover_pending.is_some() || state.discover_draining.is_some() {
            ctx.request_repaint();
        }
        if !state.open {
            return;
        }
        // Determined by the caller at render time, so this never reuses a
        // stale preference retained from an earlier action or shortcut.
        state.zotero_allowed = zotero_allowed;
        let id = egui::Id::unique(("library-import", self.bound));
        let mut action = None;
        let response = approval::modal(ctx, id, false).show(ctx, |ui| {
            ui.set_width(approval::content_width(ctx, false));
            ui.spacing_mut().item_spacing = vec2(12., 7.);
            state.header(ui, &mut action);
            ui.separator();
            // Size from the viewport, not the cached height of a previous loading or search pane.
            let height = (ctx.content_rect().height() - 196.).clamp(54., 640.);
            let ready = ScrollArea::vertical()
                .id_salt((
                    "import-body",
                    state.show_lookup,
                    state.show_doi,
                    state.show_discover,
                    state.index,
                    state.rows.len(),
                ))
                .min_scrolled_height(height)
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    state.body(ui, &self.catalog, &self.identities, &mut action, cx)
                })
                .inner;
            ui.separator();
            state.footer(ui, ready, self.loading, &mut action);
        });
        if !response.any_popup_open && response.should_close() {
            action = Some(Action::Close);
        }
        let Some(action) = action else { return };
        match action {
            Action::Close => {
                state.cancel_discover();
                state.open = false;
                state.show_doi = false;
                state.show_discover = false;
                if !state.rows.is_empty() {
                    state.show_lookup = false;
                }
            }
            Action::PickPdf => self.intake(Intake::PickPdf),
            Action::PickBib => self.intake(Intake::PickBib),
            Action::Doi => state.doi(),
            Action::Online => state.online(),
            Action::Discover => state.discover(),
            Action::Manual => state.manual(),
            Action::Review => {
                state.show_lookup = false;
                state.show_doi = false;
                state.show_discover = false;
            }
            Action::DiscoverConfirm => {
                state.errors.clear();
                // Single flight: never a second search while one is pending
                // or its cancelled generation is still draining.
                if state.discover_pending.is_none() && state.discover_draining.is_none() {
                    if let Some(query) = state.discover_query_text() {
                        state.discover_generation += 1;
                        let generation = state.discover_generation;
                        let cancel = CancellationToken::new();
                        let platform = state.platform();
                        state.discover_pending = Some(DiscoverPending {
                            generation,
                            platform,
                            revision: cx.scholars.revision(),
                            scope: cx.key(),
                            cancel: cancel.clone(),
                        });
                        state.busy = true;
                        let request = Intake::Discover {
                            accounts: cx.scholars.clone(),
                            platform,
                            query,
                            generation,
                            cancel,
                        };
                        // The one discover path: a dialog-owned completion
                        // channel, not the library Flow queue (whose
                        // receiver a scope reset drops). The worker sends
                        // on every ingest terminal path; if it dies without
                        // sending, the dropped sender closes the channel
                        // and poll_discover treats that as terminal. No
                        // panic wrapper: a dead worker is a closed channel.
                        let (done, inbox) = std::sync::mpsc::channel::<Batch>();
                        state.discover_inbox = Some(inbox);
                        let repaint = ctx.clone();
                        cx.runtime.spawn_blocking(move || {
                            let batch = match run_discovery_intake(request) {
                                Ok(batch) => batch,
                                Err(error) => Batch {
                                    items: Vec::new(),
                                    errors: vec![error.to_string()],
                                    generation,
                                },
                            };
                            let _ = done.send(batch);
                            repaint.request_repaint();
                        });
                    }
                }
            }
            Action::Find => {
                state.errors.clear();
                let request = Intake::Find(state.kind, state.query.trim().to_owned());
                self.intake(request);
            }
            Action::FindDoi => {
                state.errors.clear();
                if let Some(doi) = state.doi_lookup_id() {
                    self.intake(Intake::Find(Lookup::Doi, doi));
                }
            }
            Action::Fetch => {
                let row = &state.rows[state.index];
                self.enrichment = Some(enrich::Dialog::import(state.index, &row.input.item));
            }
            Action::Zotero => self.intake(Intake::Zotero),
            Action::Download => {
                let row = &state.rows[state.index];
                let request = Intake::Download(row.input.item.clone(), row.input.target);
                self.intake(request);
            }
            Action::Confirm | Action::Reject => {
                let review = state.rows.remove(state.index);
                if matches!(action, Action::Confirm)
                    && let Some(choice) = review.choice
                {
                    self.flow.send(Command::Import {
                        input: review.input,
                        choice,
                        fields: review.fields.into_iter().collect(),
                    });
                }
                state.index = state.index.min(state.rows.len().saturating_sub(1));
                state.open = !state.rows.is_empty();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_metadata_keeps_the_pending_pdf_and_rejects_stale_fields() {
        let mut state = Imports::default();
        state.manual();
        let hash = rd_core::Revision::of(b"original input");
        state.rows[0].input.item.sha = Some(hash);
        let before = state.rows[0].input.item.clone();
        let item = rd_library::Candidate {
            authors: "One and Two".into(),
            title: "Other".into(),
            ..Default::default()
        };
        assert!(state.enrich(0, &before, &item, &[Field::Authors]));
        assert_eq!(state.rows[0].input.item.sha, Some(hash));
        assert_eq!(state.rows[0].input.item.authors, "One and Two");
        assert!(!state.enrich(0, &before, &item, &[Field::Title]));
        assert!(state.rows[0].input.item.title.is_empty());
    }
    #[test]
    fn correcting_a_title_does_not_reselect_an_excluded_field_but_switching_target_rechecks_it() {
        let mut paper = rd_library::Paper::default();
        paper.meta.title = "已有题名".into();
        let id = paper.id;
        let book = Catalog {
            papers: vec![paper],
            ..Default::default()
        };
        let mut review = Review::new(Input::manual(), &[], &book);
        review.fields.remove(&Field::Year);
        review.input.item.title = "更正后的题名".into();
        review.select_fields(&book);
        assert!(!review.fields.contains(&Field::Year));
        review.choice = Some(ImportChoice::Use(id));
        review.select_fields(&book);
        assert!(review.fields.contains(&Field::Year));
        assert!(!review.fields.contains(&Field::Title));
    }

    #[test]
    fn opening_import_starts_no_picker_or_lookup_and_doi_entry_keeps_the_draft() {
        let mut state = Imports::default();
        state.open_import();
        assert!(state.open && !state.busy && !state.has_pending());
        assert!(!state.show_lookup && !state.show_doi);
        state.manual();
        state.rows[0].input.item.title = "Local draft".into();
        state.doi();
        assert!(state.show_doi && !state.show_lookup);
        assert_eq!(state.rows[0].input.item.title, "Local draft");
        for (raw, expected) in [
            ("10.1234/Example", Some("10.1234/example")),
            ("https://doi.org/10.1234/Example", Some("10.1234/example")),
            ("https://doi.org/10.1234/Example?key=secret", None),
            ("10.1234/Example and more", None),
        ] {
            state.doi_input = raw.into();
            assert_eq!(state.doi_lookup_id().as_deref(), expected, "{raw}");
        }
        state.open_import();
        assert!(!state.show_doi && !state.show_lookup);
        assert_eq!(state.rows[0].input.item.title, "Local draft");
    }
}
