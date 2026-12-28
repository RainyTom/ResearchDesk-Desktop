//! The library and notes share one inventory, one FTS request stream and file-scoped editors.
mod chat;
pub(crate) use chat::{
    attributed, excerpt_label, excerpt_link, paired_position, project_links, saved_prefix,
    saved_turn,
};
mod columns;
mod details;
mod enrich;
mod evidence;
mod grid;
#[cfg(test)]
mod grid_tests;
mod home;
mod imports;
mod links;
mod notes;
mod recovery;
mod relations;
mod row_menu;
mod sky;
pub(crate) use sky::evolution_title;
mod table;
mod toolbar;
mod transfer;

use crate::{
    desk::{Desk, Intent},
    flow::library::{Command, Event, Flow, Intake, Organize, Preferences, Progress, Snapshot},
    ui::{
        kit::{self, icons},
        shell::Section,
    },
};
use egui::{Context, Ui};
use rd_core::{Change, DocumentId, FileRef, PaperId, ProjectId, RelPath, Revision, RootId, tr};
use rd_library::{Catalog, EvidenceIndex, Hit, IndexStats, LibraryQuery, PaperMatch};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

// The index stores a bounded prefix. Don't mistake a truncated YAML header for report prose.
fn report_excerpt(preview: &str) -> &str {
    let text = preview.trim_start_matches('\u{feff}');
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else { return "" };
    if first.trim_end() != "---" {
        return text.trim();
    }
    let mut start = first.len();
    for line in lines {
        start += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return text[start..].trim();
        }
    }
    ""
}

fn reading_icon(state: rd_library::ReadState) -> &'static str {
    use rd_library::ReadState;
    match state {
        ReadState::Unread => icons::CIRCLE,
        ReadState::Paused => icons::PAUSE_CIRCLE,
        ReadState::Read => icons::CHECK_CIRCLE,
    }
}

fn status_color(ui: &Ui, state: rd_library::ReadState) -> egui::Color32 {
    use rd_library::ReadState;
    let [r, g, b] = match (ui.visuals().dark_mode, state) {
        (false, ReadState::Unread) => [18, 77, 166],
        (false, ReadState::Paused) => [139, 75, 4],
        (false, ReadState::Read) => [3, 101, 67],
        (true, ReadState::Unread) => [149, 202, 255],
        (true, ReadState::Paused) => [255, 201, 121],
        (true, ReadState::Read) => [114, 224, 174],
    };
    egui::Color32::from_rgb(r, g, b)
}

fn reading_badge(ui: &mut Ui, state: rd_library::ReadState, compact: bool) {
    let label = state.label();
    let color = status_color(ui, state);
    let fill = color.linear_multiply(if ui.visuals().dark_mode { 0.14 } else { 0.09 });
    egui::Frame::NONE
        .corner_radius(7)
        .inner_margin(egui::Margin::symmetric(5, 2))
        .fill(fill)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.add(
                egui::Label::new(kit::icon(reading_icon(state)).size(15.).color(color))
                    .selectable(false),
            )
            .accessible_name(label)
            .on_hover_text(label);
            if !compact {
                ui.add(
                    egui::Label::new(egui::RichText::new(label).size(12.5).color(color))
                        .selectable(false)
                        .truncate(),
                );
            }
        });
}

fn selection_tint(ui: &Ui) -> egui::Color32 {
    let color = ui.visuals().hyperlink_color;
    let alpha = if ui.visuals().dark_mode { 36 } else { 21 };
    egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Papers,
    Map,
}

/// Workspace library UI. All database and file operations are delegated to a scoped worker.
#[derive(Default)]
pub struct Panel {
    flow: Flow,
    chat: chat::Chat,
    recent_chats: Vec<chat::Chat>,
    parked_chats: HashMap<ProjectId, Vec<chat::Chat>>,
    page: Page,
    request_dock: bool,
    sky: sky::Sky,
    relations: Arc<crate::flow::library::relations::Index>,
    related_cache: Option<(
        PaperId,
        rd_core::Language,
        Vec<crate::flow::library::relations::Neighbor>,
    )>,
    reader_chats: HashMap<Revision, chat::Chat>,
    view: Preferences,
    previous: Preferences,
    query_sent: Option<LibraryQuery>,
    search_at: Option<Instant>,
    query_override: bool,
    loading: bool,
    searching: bool,
    catalog_ready: bool,
    report_mode: bool,
    bound: Option<(RootId, ProjectId)>,
    reopen_created: Option<FileRef>,
    has_unassigned: bool,
    catalog: Arc<Catalog>,
    display_titles: Arc<HashMap<PaperId, String>>,
    versions: HashMap<Revision, PathBuf>,
    progress: HashMap<Revision, Progress>,
    identities: Vec<PaperMatch>,
    project_names: HashSet<String>,
    rows: HashMap<PaperId, usize>,
    hits: Vec<Hit>,
    evidence_index: Arc<RwLock<EvidenceIndex>>,
    index_stats: IndexStats,
    match_reasons: HashMap<PaperId, String>,
    results_capped: bool,
    // Copied verbatim from `Results.weak` on acceptance (false for Literal);
    // cleared when a new search is pending or a snapshot lands.
    weak_evidence: bool,
    // Deduped paper count of the last accepted results, computed once in
    // accept_results so the evidence bar never re-collects hits per frame.
    matched_count: usize,
    // True only when Evidence Search was entered explicitly from the rail;
    // ordinary Papers browsing stays on the plain Exact table.
    evidence_view: bool,
    notes_found: HashMap<DocumentId, String>,
    selection: BTreeSet<PaperId>,
    // Rotate only on a row-set or selection edit, never hash the full table on repaint.
    source_generation: u64,
    active_row: Option<usize>,
    range_origin: Option<usize>,
    scroll_to: Option<usize>,
    preview: bool,
    filters: table::Facets,
    grid: grid::Grid,
    thumbnails: table::Thumbnails,
    details: details::Details,
    enrichment: Option<enrich::Dialog>,
    missing_pdf_until: Option<Instant>,
    imports: imports::Imports,
    recovery: recovery::Recovery,
    missing: Vec<(PaperId, Revision)>,
    notes: notes::Notes,
    issues: Vec<String>,
    message: String,
}

impl Panel {
    /// Display the standalone paper-report editor, without private note navigation.
    pub fn set_report_mode(&mut self, report_mode: bool) {
        self.report_mode = report_mode;
    }

    pub(crate) fn landing(&self) -> bool {
        !self.report_mode
            && self.page == Page::Papers
            && self.catalog.papers.is_empty()
            && self.catalog.notes.is_empty()
    }

    pub(crate) fn awaiting_decision(&self) -> bool {
        self.recovery.active()
            || self.enrichment.is_some()
            || self.imports.open
            || ((self.chat.open || self.central_chat()) && !self.chat.idle())
    }

    pub(crate) fn central_chat(&self) -> bool {
        !self.report_mode && self.page == Page::Home
    }

    pub(crate) fn show_library_details(&self) -> bool {
        self.report_mode || self.page != Page::Map || self.chat.open || self.sky.inspecting()
    }

    pub(crate) fn global_home(&mut self) {
        self.page = Page::Home;
        self.request_dock = false;
        self.chat.home();
    }

    pub(crate) fn take_dock_request(&mut self) -> bool {
        std::mem::take(&mut self.request_dock)
    }
    /// Whether the new binding has finished its first catalog attempt, successfully or not.
    pub fn catalog_ready(&self) -> bool {
        self.catalog_ready
    }

    /// Test the catalogued path against the current vault and selected project, regardless of view mode.
    pub fn allows_note(&self, cx: &Desk, path: &RelPath) -> bool {
        self.bound == Some((cx.vault_id, cx.project_id))
            && self
                .catalog
                .notes
                .iter()
                .any(|n| &n.path == path && (n.report || cx.has_project()))
    }

    /// Check a library save, including a not-yet-indexed project note with a valid project header.
    pub(crate) fn allows_save(&self, cx: &Desk, change: &Change) -> bool {
        change.file.root == cx.vault_id
            && if change.before.is_some() {
                self.allows_note(cx, &change.file.path)
            } else {
                self.bound == Some((cx.vault_id, cx.project_id))
                    && cx.has_project()
                    && rd_library::is_note(&change.file.path)
                    && !change
                        .file
                        .path
                        .as_path()
                        .starts_with(rd_library::NOTE_DIRS[0])
                    && rd_research::project_links(&change.after)
                        .is_ok_and(|names| names.contains(&cx.project_name))
            }
    }

    fn open_file(
        &mut self,
        cx: &mut Desk,
        file: FileRef,
        jump: Option<(Revision, rd_core::LineSpan)>,
    ) {
        let wait_for_index = !self.catalog_ready()
            && rd_library::is_note(&file.path)
            && (cx.has_project() || file.path.as_path().starts_with(rd_library::NOTE_DIRS[0]));
        if file.root == cx.vault_id && (wait_for_index || self.allows_note(cx, &file.path)) {
            self.notes.open(&mut self.flow, file, jump);
        } else {
            cx.status(tr!(
                "This note is outside the current project or not yet indexed.",
                "此笔记未归入当前课题，或尚无可用的索引记录"
            ));
        }
    }

    /// Apply only messages owned by the library. No open action authorizes a write.
    pub fn receive(&mut self, msg: Intent, cx: &mut Desk) {
        match msg {
            Intent::Changed => {
                let mut flow = std::mem::take(&mut self.flow);
                flow.reset(cx);
                self.rotate_chats(cx);
                *self = Self {
                    flow,
                    chat: std::mem::take(&mut self.chat),
                    recent_chats: std::mem::take(&mut self.recent_chats),
                    parked_chats: std::mem::take(&mut self.parked_chats),
                    loading: true,
                    report_mode: self.report_mode,
                    bound: Some((cx.vault_id, cx.project_id)),
                    project_names: cx.projects.iter().map(|p| p.name.clone()).collect(),
                    ..Default::default()
                };
                cx.papers.clear();
                cx.note_catalog = None;
                cx.paper_lookup = Default::default();
                if let Some(mode) = cx.memory().retrieval_mode() {
                    self.view.query.retrieval = mode;
                }
            }
            Intent::Refresh => self.refresh(),
            Intent::Import => {
                self.page = Page::Papers;
                self.imports.open_import();
            }
            Intent::DropFiles(files) => {
                self.page = Page::Papers;
                self.intake(Intake::Drop(files));
            }
            Intent::Search(query) => {
                self.page = Page::Papers;
                self.evidence_view = false;
                self.view.query = LibraryQuery {
                    text: query,
                    ..Default::default()
                };
                self.query_override = true;
                self.search_at = Some(Instant::now());
            }
            Intent::IndexPage {
                sha,
                page,
                original,
                translation,
            } => self.flow.send(Command::IndexPage {
                sha,
                page,
                original,
                translation,
            }),
            Intent::LinkPapers(ids) if cx.has_project() => {
                self.flow.send(Command::Organize(ids, Organize::Link));
            }
            Intent::LinkPapers(_) => cx.status(tr!(
                "Select a project before adding papers.",
                "请先选择要关联文献的课题"
            )),
            Intent::OpenFile(file) => self.open_file(cx, file, None),
            Intent::JumpText { file, sha, lines } => self.open_file(cx, file, Some((sha, lines))),
            Intent::Save => {
                if self.visible_editor(cx).is_none() {
                    return;
                }
                if let Some(change) = self.notes.prepare_save(cx) {
                    if self.allows_save(cx, &change) {
                        self.notes.submitted(&change);
                        cx.emit(Intent::Propose(change));
                    } else {
                        cx.status(tr!(
                            "This note is outside the current project or lacks its project field.",
                            "此笔记不在当前课题，或新笔记缺少当前课题属性"
                        ));
                    }
                }
            }
            Intent::Saved(doc)
                if doc.file.root == cx.vault_id && rd_library::is_note(&doc.file.path) =>
            {
                if let Some(file) = self.notes.saved(doc, &mut self.flow) {
                    self.reopen_created = Some(file);
                }
                self.refresh();
            }
            _ => (),
        }
    }

    fn refresh(&mut self) {
        self.loading = true;
        self.flow.send(Command::Refresh);
    }

    fn intake(&mut self, action: Intake) {
        self.imports.open = true;
        self.imports.busy = true;
        self.flow.intake(action);
    }

    fn pick(&mut self, target: Option<PaperId>) {
        self.intake(Intake::Pick(target));
    }

    pub(crate) fn indexed_revision(&self, file: &FileRef) -> Option<Revision> {
        if self.bound.is_none_or(|(root, _)| root != file.root) {
            return None;
        }
        self.catalog
            .notes
            .iter()
            .find(|note| note.online && note.path == file.path)
            .map(|note| note.revision)
    }

    fn snapshot(&mut self, snapshot: Snapshot, cx: &mut Desk, ctx: &Context) {
        self.loading = false;
        self.catalog_ready = true;
        self.bound = Some((cx.vault_id, cx.project_id));
        self.issues = snapshot.issues;
        self.has_unassigned = snapshot.has_unassigned;
        let catalog_changed = !Arc::ptr_eq(&self.catalog, &snapshot.catalog);
        self.catalog = snapshot.catalog;
        cx.note_catalog = Some(Arc::clone(&self.catalog));
        if catalog_changed {
            crate::ui::baseline::refresh_membership(ctx, cx);
            self.relations = snapshot.relations;
            self.related_cache = None;
            self.sky.invalidate();
        }
        self.evidence_index = snapshot.evidence_index;
        self.index_stats = snapshot.index_stats;
        self.match_reasons.clear();
        self.results_capped = false;
        self.weak_evidence = false;
        self.display_titles = snapshot.display_titles;
        self.grid.index_reports(&self.catalog);
        self.rows = self
            .catalog
            .papers
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();
        self.identities = self.catalog.matches();
        self.filters.update(
            &self.catalog,
            &snapshot.groups.categories,
            &snapshot.groups.tags,
        );
        self.progress = snapshot.progress;
        self.versions = snapshot.versions;
        self.missing.clear();
        for paper in &self.catalog.papers {
            self.missing.extend(
                paper
                    .versions
                    .iter()
                    .filter(|v| !self.versions.contains_key(&v.sha))
                    .map(|v| (paper.id, v.sha)),
            );
        }
        self.notes.recover_new(snapshot.new_drafts);
        self.notes.monitor(&self.catalog, &mut self.flow);
        if let Some(file) = self.reopen_created.take()
            && self.allows_note(cx, &file.path)
        {
            cx.emit(Intent::OpenFile(file));
        }
        if cx.vault.is_some() {
            cx.emit(Intent::VaultIndexed);
        }
        for (from, to, sha) in snapshot.renamed {
            cx.emit(Intent::Renamed { from, to, sha });
        }
        cx.papers = snapshot.papers;
        cx.paper_lookup = snapshot.lookup;
        if let Some(mut saved) = snapshot.preferences {
            if self.query_override {
                saved.query = self.view.query.clone();
            }
            self.previous = saved.clone();
            self.view = saved;
        }
        let mut projects = Vec::new();
        for name in snapshot.discovered_projects {
            if !self.project_names.contains(&name) {
                let id = cx.add_project(name.clone());
                if cx.projects.iter().any(|p| p.id == id && p.name == name) {
                    self.project_names.insert(name.clone());
                    projects.push((name, id));
                }
            }
        }
        if !projects.is_empty() {
            self.flow.send(Command::Projects(projects));
        }
        for (sha, path) in snapshot.index {
            cx.emit(Intent::IndexPdf { sha, path });
        }
        self.query_sent = None;
        self.search_at = Some(Instant::now());
    }

    fn accept_results(&mut self, hits: Vec<Hit>) {
        // A paper can match many pages. Incremental indexing must not switch the selected page.
        let passage = self
            .active_row
            .and_then(|i| self.hits.get(i))
            .map(|hit| (hit.paper, hit.page, hit.note, hit.field));
        self.hits = hits;
        self.source_generation = self.source_generation.wrapping_add(1);
        self.grid.invalidate_rows();
        self.range_origin = None;
        let visible: HashSet<_> = self.hits.iter().map(|h| h.paper).collect();
        self.matched_count = visible.len();
        self.match_reasons.retain(|id, _| visible.contains(id));
        self.selection.retain(|id| visible.contains(id));
        let previous = self.view.current.filter(|id| visible.contains(id));
        if self.selection.is_empty()
            && let Some(id) = previous.or_else(|| self.hits.first().map(|h| h.paper))
        {
            self.selection.insert(id);
        }
        self.active_row = previous
            .filter(|id| self.selection.contains(id))
            .and_then(|id| {
                let mut first = None;
                for (i, hit) in self.hits.iter().enumerate() {
                    if hit.paper == id {
                        first.get_or_insert(i);
                        if passage.is_none() || passage == Some((id, hit.page, hit.note, hit.field))
                        {
                            return Some(i);
                        }
                    }
                }
                first
            })
            .or_else(|| {
                self.hits
                    .iter()
                    .position(|h| self.selection.contains(&h.paper))
            });
        self.view.current = self.active_row.map(|i| self.hits[i].paper);
        if self.scroll_to.is_some() {
            self.scroll_to = self.active_row;
        }
    }

    /// Drain completions even with another section selected. A missing clock never requires busy polling.
    pub fn tick(&mut self, ctx: &Context, cx: &mut Desk) {
        self.tick_recovery(ctx, cx);
        use crate::flow::discussions::Origin;
        self.chat.poll(ctx, cx, Origin::Library);
        for chat in &mut self.recent_chats {
            if chat.peer_work() {
                chat.poll_peers(ctx, cx);
            }
        }
        for (&sha, chat) in &mut self.reader_chats {
            if !chat.idle() || chat.peer_work() {
                chat.poll(ctx, cx, Origin::Reader(sha));
            }
        }
        if self.previous != self.view {
            if self.previous.query != self.view.query {
                self.match_reasons.clear();
                self.results_capped = false;
                self.weak_evidence = false;
                self.grid.reset_scroll = true;
                self.query_override = true;
                self.search_at = Some(Instant::now() + Duration::from_millis(120));
            }
            self.previous = self.view.clone();
            self.flow.send(Command::Preferences(self.view.clone()));
        }
        if let Some(at) = self.search_at {
            if at <= Instant::now() {
                self.search_at = None;
                self.searching = true;
                self.query_sent = Some(self.view.query.clone());
                self.flow.send(Command::Search(self.view.query.clone()));
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
            }
        }
        for report in self.flow.poll(ctx, cx) {
            let report = match report {
                Ok(Event::RefreshFailed(error)) => {
                    self.catalog_ready = true;
                    Err(error)
                }
                report => report,
            };
            match report {
                Err(e) => {
                    self.loading = false;
                    self.searching = false;
                    if self.imports.busy {
                        self.imports.errors.push(e.to_string());
                        self.imports.busy = false;
                    }
                    self.message = e.to_string();
                    cx.status(self.message.clone());
                }
                Ok(Event::Snapshot(snapshot)) => self.snapshot(snapshot, cx, ctx),
                Ok(Event::Results(results)) => {
                    if results.query == self.view.query
                        && self.query_sent.as_ref() == Some(&results.query)
                    {
                        self.searching = false;
                        self.notes_found = results.notes;
                        self.match_reasons = results.reasons;
                        self.results_capped = results.capped;
                        // Source signal from the worker (false for Literal);
                        // reason strings are display text, never parsed here.
                        self.weak_evidence = results.weak;
                        self.accept_results(results.hits);
                        if results.stale_notes && !self.loading {
                            self.refresh();
                        }
                    }
                }
                Ok(Event::Opened(open))
                    if open.doc.file.root == cx.vault_id
                        && self.allows_note(cx, &open.doc.file.path) =>
                {
                    self.notes.opened(open, cx);
                }
                Ok(Event::Batch(batch)) => self.imports.add(batch, &self.identities, &self.catalog),
                Ok(Event::Proposal(change)) => {
                    if self.notes.is_dirty(&change.file) {
                        cx.status(tr!(
                            "Save or discard the draft in the editor first.",
                            "此笔记有未保存的修改，请先处理编辑器草稿"
                        ));
                    } else if self.allows_save(cx, &change) {
                        cx.emit(Intent::Propose(change));
                    }
                }
                Ok(Event::Indexed(sha, p)) => {
                    let previous = self.progress.insert(sha, p);
                    // Translation-only index events leave the native page count unchanged.
                    if p.indexed != previous.map_or(0, |old| old.indexed) {
                        self.sky.page_indexed(ctx);
                    }
                    if !self.view.query.text.is_empty() {
                        self.search_at
                            .get_or_insert_with(|| Instant::now() + Duration::from_millis(300));
                    }
                }
                Ok(Event::Ask(query, sources)) if cx.has_project() => {
                    cx.emit(Intent::Ask { query, sources });
                }
                Ok(Event::Remember(evidence)) if cx.has_project() => cx.remember(evidence),
                Ok(Event::Thumbnail(sha, image)) => self.thumbnails.accept(ctx, sha, image),
                Ok(_) => (),
            }
        }
        if let Some(at) = self.search_at {
            ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
        }
        if self.flow.needs_poll() || self.view != self.previous {
            ctx.request_repaint();
        }
    }

    /// Freeze exact on-disk bytes for one requested file, or the active dirty editor first.
    pub fn pending_edit(&self, file: Option<&rd_core::FileRef>) -> Option<rd_core::Change> {
        self.notes.pending_edit(file)
    }

    /// Discard only the named draft; dropping a new buffer never creates its target.
    pub fn discard_file(&mut self, file: &rd_core::FileRef, cx: &mut Desk) {
        self.notes.discard_file(file, &mut self.flow, cx);
    }

    /// Center content: publication table, note list or current editable Markdown.
    pub fn show(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.message.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, &self.message);
                if kit::tool(ui, icons::X, tr!("Dismiss", "关闭提示")).clicked() {
                    self.message.clear();
                }
            });
        }
        if self.report_mode || cx.section == Section::Notes {
            self.show_notes(ui, cx);
        } else {
            self.library_bar(ui, cx);
            match self.page {
                Page::Home => self.home_chat(ui, cx),
                Page::Map => self.map(ui, cx),
                Page::Papers => self.show_table(ui, cx),
            }
        }
        if self.recovery.active() {
            self.recovery_dialog(ui.ctx(), cx);
        } else if self.enrichment.is_some() {
            self.show_enrichment(ui.ctx(), cx);
        } else if self.imports.open {
            let zotero_allowed = crate::ui::extensions::zotero_enabled(ui, cx);
            self.import_dialog(ui.ctx(), zotero_allowed, cx);
            if self.enrichment.is_some() {
                ui.ctx().request_repaint();
            }
        } else {
            self.metadata_dialog(ui.ctx(), cx);
        }
        self.pdf_toast(ui.ctx());
        if self.view != self.previous || self.flow.needs_poll() {
            ui.ctx().request_repaint();
        }
    }

    /// The Library rail stays mounted across chat, papers, the map, reports and PDFs.
    pub fn sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        ui.set_max_width(ui.available_width().min(350.));
        ui.spacing_mut().item_spacing = egui::vec2(6., 2.);
        ui.spacing_mut().button_padding = egui::vec2(8., 3.);
        ui.spacing_mut().interact_size.y = 26.;
        let tint = selection_tint(ui);
        ui.visuals_mut().selection.bg_fill = tint;
        if cx.section == Section::Notes {
            self.notes_sidebar(ui, cx);
            return;
        }
        self.knowledge_nav(ui, cx);
        // Recent threads sit with Chat, above the filters, so continuing a
        // conversation never means scrolling past every facet first.
        self.conversation_history(ui, cx);
        if self.facets(ui, cx) {
            self.page = Page::Papers;
            cx.emit(Intent::LibraryCenter);
        }
    }

    /// Selection-dependent bibliographic details or forward/backward Markdown links.
    pub fn inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.report_mode
            && cx.section == Section::Library
            && self.chat.open
            && self.page != Page::Home
        {
            self.chat_panel(ui, cx);
            return;
        }
        let width = ui.available_width();
        egui::ScrollArea::vertical()
            .id_salt(("library-inspector", cx.section, self.view.current))
            .max_width(width)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(width));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.spacing_mut().item_spacing = egui::vec2(6., 6.);
                if self.report_mode || cx.section == Section::Notes {
                    self.notes_inspector(ui, cx);
                } else if self.page == Page::Home {
                    self.context_overview(ui, cx);
                } else if self.page == Page::Map {
                    self.graph_inspector(ui, cx);
                } else {
                    if self.selection.len() == 1
                        && let Some(id) = self.view.current
                    {
                        self.why_matched(ui, id);
                    }
                    ui.push_id(("paper-details", self.bound, self.view.current), |ui| {
                        self.paper_inspector(ui, cx);
                    });
                    self.related(ui);
                }
            });
    }

    fn open_hit(&mut self, index: usize, cx: &mut Desk) {
        let Some(hit) = self.hits.get(index) else {
            return;
        };
        // A hit in an older edition must not silently open page N of a different PDF.
        let version = hit.page.map(|(sha, _)| sha).or_else(|| {
            self.rows
                .get(&hit.paper)
                .and_then(|&i| self.catalog.papers[i].meta.sha)
        });
        if let Some(sha) = version
            && let Some(path) = self.versions.get(&sha).filter(|path| path.is_file())
        {
            self.missing_pdf_until = None;
            cx.emit(Intent::OpenPdf {
                path: path.clone(),
                sha: Some(sha),
                page: hit.page.map(|(_, n)| n),
                boxes: vec![],
            });
        } else {
            self.missing_pdf_until = Some(Instant::now() + Duration::from_millis(2600));
        }
    }

    fn pdf_toast(&mut self, ctx: &Context) {
        let Some(end) = self.missing_pdf_until else {
            return;
        };
        let Some(remaining) = end.checked_duration_since(Instant::now()) else {
            self.missing_pdf_until = None;
            return;
        };
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("missing-pdf"),
        ));
        let viewport = ctx.content_rect();
        let text = tr!(
            "PDF unavailable. Attach a PDF from the paper’s context menu.",
            "未找到 PDF。可右键选择“关联原文”。"
        );
        let galley = painter.layout(
            text.into(),
            egui::FontId::proportional(14.),
            egui::Color32::WHITE,
            (viewport.width() - 72.).clamp(96., 440.),
        );
        let size = galley.size() + egui::vec2(32., 20.);
        let center = viewport.center_bottom() - egui::vec2(0., 44. + size.y * 0.5);
        let rect = egui::Rect::from_center_size(center, size);
        painter.rect_filled(rect, 11., egui::Color32::from_gray(46));
        painter.galley(
            rect.min + egui::vec2(16., 10.),
            galley,
            egui::Color32::WHITE,
        );
        ctx.request_repaint_after(remaining);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pinned_baseline_appears_after_catalog_load_and_relink_without_repinning()
    -> anyhow::Result<()> {
        use crate::flow::baselines::{self, Implementation};
        let temp = tempfile::Builder::new()
            .prefix("rd-baseline-membership-")
            .tempdir()?;
        let store = rd_store::Store::open(&temp.path().join("app-data"))?;
        let mut cx = Desk::new(store, tokio::runtime::Handle::current())?;
        let project = cx.add_project("Graph search".into());
        cx.change_project(project);
        let ctx = Context::default();
        let id = PaperId::new();
        let mut panel = Panel::default();
        let mut load = |cx: &mut Desk, linked: bool| {
            let projects = if linked { vec![project] } else { Vec::new() };
            let papers = vec![crate::desk::PaperInfo {
                id,
                projects: projects.clone(),
                key: "1603.09320".into(),
                title: "HNSW".into(),
                bibtex: String::new(),
                report: None,
                pdf: None,
                sha: None,
            }];
            let catalog = Arc::new(Catalog {
                papers: vec![rd_library::Paper {
                    id,
                    projects,
                    ..Default::default()
                }],
                ..Default::default()
            });
            panel.snapshot(
                Snapshot {
                    lookup: crate::flow::library::lookup::Lookup::build(&papers, &catalog.papers),
                    papers,
                    catalog,
                    relations: Default::default(),
                    groups: Default::default(),
                    display_titles: Default::default(),
                    issues: vec![],
                    progress: Default::default(),
                    versions: Default::default(),
                    index: vec![],
                    preferences: None,
                    renamed: vec![],
                    new_drafts: vec![],
                    discovered_projects: vec![],
                    has_unassigned: false,
                    evidence_index: Default::default(),
                    index_stats: Default::default(),
                },
                cx,
                &ctx,
            );
        };
        let visible = |cx: &Desk| {
            let mut found = false;
            ctx.run_ui(Default::default(), |ui| {
                found = crate::ui::baseline::pins(ui, cx)
                    .iter()
                    .any(|b| b.paper == id);
            })
            .drop_without_applying_deltas();
            found
        };
        load(&mut cx, true);
        baselines::set_code(
            &cx,
            id,
            &Implementation {
                repo: "https://github.com/nmslib/hnswlib".into(),
                ..Default::default()
            },
        )?;
        baselines::pin(&cx, id)?;
        assert!(visible(&cx));
        load(&mut cx, false);
        assert!(!visible(&cx));
        load(&mut cx, true);
        assert!(visible(&cx));
        Ok(())
    }

    #[test]
    fn filtering_a_multiselection_keeps_details_and_bulk_actions_on_the_same_paper() {
        let (a, b, c) = (PaperId::new(), PaperId::new(), PaperId::new());
        let mut panel = Panel::default();
        panel.selection.extend([a, b]);
        panel.view.current = Some(b);
        let hits = [c, a]
            .into_iter()
            .map(|paper| Hit {
                paper,
                note: None,
                page: None,
                field: rd_library::HitField::Title,
                snippet: String::new(),
            })
            .collect();
        panel.accept_results(hits);
        assert_eq!(panel.view.current, Some(a));
        assert_eq!(panel.hits[panel.active_row.unwrap()].paper, a);
        assert_eq!(panel.selection.into_iter().collect::<Vec<_>>(), [a]);
    }

    #[tokio::test]
    async fn missing_pdf_only_toasts_even_for_a_report_and_never_falls_back_to_another_edition()
    -> anyhow::Result<()> {
        let dir = tempfile::Builder::new()
            .prefix("rd-library-open-")
            .tempdir()?;
        let mut desk = Desk::new(
            rd_store::Store::open(dir.path())?,
            tokio::runtime::Handle::current(),
        )?;
        desk.queue.clear();
        let mut panel = Panel::default();
        let mut paper = rd_library::Paper::default();
        let id = paper.id;
        let sha = Revision::of(b"current");
        paper.attach(sha, "", None);
        let note = DocumentId::new();
        paper.reports.push(note);
        panel.rows.insert(id, 0);
        Arc::make_mut(&mut panel.catalog).papers.push(paper);
        panel.hits.push(Hit {
            paper: id,
            note: Some(note),
            page: None,
            field: rd_library::HitField::Report,
            snippet: String::new(),
        });
        let file = dir.path().join("available.pdf");
        panel.versions.insert(sha, file.clone());
        panel.open_hit(0, &mut desk);
        assert!(desk.queue.is_empty() && panel.missing_pdf_until.is_some());
        panel.missing_pdf_until = Some(Instant::now() - Duration::from_millis(1));
        panel.pdf_toast(&Context::default());
        assert!(panel.missing_pdf_until.is_none());
        std::fs::write(&file, b"current")?;
        panel.hits[0].page = Some((Revision::of(b"earlier"), 4));
        panel.open_hit(0, &mut desk);
        assert!(desk.queue.is_empty() && panel.missing_pdf_until.is_some());
        panel.hits[0].page = None;
        panel.open_hit(0, &mut desk);
        assert!(
            matches!(desk.queue.pop_front(), Some(Intent::OpenPdf { sha: Some(s), path, .. }) if s == sha && path == file)
        );
        assert!(panel.missing_pdf_until.is_none());
        Ok(())
    }

    #[test]
    fn report_preview_skips_front_matter_but_keeps_body_dividers() {
        let preview = "\u{feff}---\r\ntitle: 论文\r\n...\r\n\r\n正文\r\n---\r\n细节";
        assert_eq!(report_excerpt(preview), "正文\r\n---\r\n细节");
        assert_eq!(report_excerpt("开头\n---\n正文"), "开头\n---\n正文");
        assert_eq!(report_excerpt("---\nlong: truncated"), "");
    }

    #[test]
    fn refreshing_page_matches_keeps_the_active_passage_not_just_its_paper() {
        let paper = PaperId::new();
        let sha = Revision::of(b"edition");
        let page = |n| Hit {
            paper,
            note: None,
            page: Some((sha, n)),
            field: rd_library::HitField::Original,
            snippet: String::new(),
        };
        let mut panel = Panel::default();
        panel.accept_results(vec![page(7)]);
        panel.accept_results(vec![page(1), page(5), page(7)]);
        assert_eq!(panel.hits[panel.active_row.unwrap()].page, Some((sha, 7)));
        assert_eq!(panel.selection.len(), 1);
        panel.accept_results(vec![page(5)]);
        assert_eq!(panel.hits[panel.active_row.unwrap()].page, Some((sha, 5)));
    }
}
