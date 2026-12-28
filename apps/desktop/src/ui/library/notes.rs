use super::{
    Panel,
    columns::highlight,
    grid::{Heights, fitted_text},
    report_excerpt, selection_tint,
};
use crate::{
    desk::{Desk, Intent},
    flow::{
        library::{Command, Draft, Flow, Opened},
        tools::ExplorerTarget,
    },
    ui::kit::{self, icons},
};
use egui::{FontFamily, FontId, RichText, ScrollArea, TextEdit, Ui, vec2};
use rd_core::{
    Change, Document, DocumentId, FileRef, LineSpan, PaperId, RelPath, Revision, tr, trf,
};
use rd_library::{Catalog, NOTE_DIRS, Note};
use std::{collections::BTreeMap, ops::Range};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod row_tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Rect, Shape, vec2};

    #[test]
    fn second_title_line_and_preview_share_one_click_target() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let note = Note {
            id: DocumentId::new(),
            path: RelPath::new("研究概念/索引.md").unwrap(),
            revision: Revision::of(b"note"),
            online: true,
            report: false,
            title: "Search in an index with a changing access policy".into(),
            project: None,
            metadata: Default::default(),
            paired: None,
            links: vec![],
            preview: String::new(),
            diagnostic: None,
        };
        let mut clicked = false;
        let mut rows = 0;
        let mut row = Rect::NOTHING;
        for pressed in [None, Some(true), Some(false)] {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(262., 260.))),
                ..Default::default()
            };
            if let Some(pressed) = pressed {
                let pos = row.right_bottom() - vec2(10., 9.);
                input.events = vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ];
            }
            let output = ctx.run_ui(input, |ui| {
                let response = note_row(ui, &note, Some("Matching paragraph"));
                row = response.rect;
                clicked |= response.clicked();
            });
            for s in &output.shapes {
                if let Shape::Text(t) = &s.shape
                    && t.galley.text() == note.title
                    && !t.galley.elided
                    && row
                        .intersect(s.clip_rect)
                        .expand(1.)
                        .contains_rect(t.galley.rect.translate(t.pos.to_vec2()))
                {
                    rows = t.galley.rows.len();
                }
            }
            output.drop_without_applying_deltas();
        }
        assert_eq!(rows, 2);
        assert!(clicked);
    }

    #[test]
    fn long_note_titles_reflow_above_their_excerpt_and_the_next_hit() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let mut note = Note {
            id: DocumentId::new(), path: RelPath::new("研究概念/检索.md").unwrap(),
            revision: Revision::of(b"note"), online: true, report: false,
            title: "A cross-language comparison of retrieval strategies for changing citation graphs and scientific collections with long descriptive manuscript titles".into(),
            project: None, metadata: Default::default(), paired: None, links: vec![],
            preview: String::new(), diagnostic: None,
        };
        let title = note.title.clone();
        let first = note.id;
        let second = DocumentId::new();
        for width in [290., 450., 900.] {
            let scene = kit::geometry::draw(&ctx, width, vec![], |ui| {
                note.id = first;
                note.title.clone_from(&title);
                note_row(ui, &note, Some("First excerpt"));
                note.id = second;
                note.title = "Second note".into();
                note_row(ui, &note, None);
            });
            let heading = scene.full_text(&title);
            let excerpt = scene.full_text("First excerpt");
            assert!(heading.bottom() < excerpt.top());
            assert!(excerpt.bottom() < scene.full_text("Second note").top());
        }
    }
}

fn folder_caption(folder: &str) -> &str {
    match folder {
        "论文精读" => tr!("Reading report", "精读报告"),
        "收件箱" => tr!("Inbox", "收件箱"),
        "研究概念" => tr!("Concepts", "研究概念"),
        "研究想法" => tr!("Ideas", "研究想法"),
        "实验与基准" => tr!("Experiments & benchmarks", "实验与基准"),
        "论文写作" => tr!("Manuscripts", "稿件"),
        _ => folder,
    }
}

// The quote command re-reads the original and validates the revision and byte range.
// Keep only the displayed slice, never an editable copy of a clean document.
struct Excerpt {
    text: String,
    bytes: Range<usize>,
    lines: LineSpan,
    clipped: bool,
}

impl Excerpt {
    fn from_text(text: &str, jump: Option<LineSpan>) -> Option<Self> {
        let (start, source) = if let Some(lines) = jump {
            // The scoped worker verified the revision and inclusive one-based span.
            let mut rows = text.split_inclusive('\n');
            let offset = rows
                .by_ref()
                .take(lines.start as usize - 1)
                .map(str::len)
                .sum::<usize>();
            let len = rows
                .take((lines.end - lines.start + 1) as usize)
                .map(str::len)
                .sum::<usize>();
            (offset, &text[offset..offset + len])
        } else {
            let body = report_excerpt(text);
            (text.trim_end().len() - body.len(), body)
        };
        let source = source.trim_end_matches('\n');
        let mut breaks = 0;
        let limit = source
            .char_indices()
            .enumerate()
            .find_map(|(count, (offset, ch))| {
                if ch == '\n' {
                    breaks += 1;
                }
                (count == 600 || breaks == 8).then_some(offset)
            })
            .unwrap_or(source.len());
        let shown = source[..limit].trim_end_matches('\n');
        if shown.trim().is_empty() {
            return None;
        }
        let first = jump.map_or_else(
            || text[..start].matches('\n').count() as u32 + 1,
            |s| s.start,
        );
        Some(Self {
            text: shown.to_owned(),
            bytes: start..start + shown.len(),
            lines: LineSpan {
                start: first,
                end: first + shown.matches('\n').count() as u32,
            },
            clipped: limit < source.len(),
        })
    }
}

struct Asset {
    file: FileRef,
    revision: Option<Revision>,
    focus: Option<(Revision, LineSpan)>,
    excerpt: Option<Excerpt>,
    draft: Option<Draft>,
    submitted: Option<Revision>,
    offline: bool,
}

impl Asset {
    fn read(
        doc: Document,
        draft: Option<Draft>,
        focus: Option<(Revision, LineSpan)>,
        offline: bool,
    ) -> Self {
        let excerpt = if offline || focus.is_some_and(|(sha, _)| Some(sha) != doc.revision) {
            None
        } else {
            Excerpt::from_text(&doc.text, focus.map(|(_, lines)| lines))
        };
        Self {
            file: doc.file,
            revision: doc.revision,
            focus,
            excerpt,
            draft,
            submitted: None,
            offline,
        }
    }

    fn update(&mut self, doc: Document) {
        let submitted = self.submitted;
        *self = Self::read(doc, self.draft.take(), self.focus, false);
        self.submitted = submitted;
    }

    fn stale(&self) -> bool {
        self.focus
            .is_some_and(|(sha, _)| Some(sha) != self.revision)
    }

    fn clean_revision(&self) -> Option<Revision> {
        self.revision
            .filter(|_| !self.offline && self.draft.is_none() && !self.stale())
    }

    fn quote(&self, ask: bool) -> Option<Command> {
        Some(Command::Quote {
            revision: self.clean_revision()?,
            range: self.excerpt.as_ref()?.bytes.clone(),
            file: self.file.clone(),
            ask,
        })
    }

    fn recoverable(&self) -> bool {
        !self.offline
            && self
                .draft
                .as_ref()
                .is_some_and(|d| d.base.file == self.file && d.base.revision == self.revision)
    }
}

#[derive(Default)]
pub(super) struct Notes {
    assets: BTreeMap<DocumentId, Asset>,
    active: Option<DocumentId>,
    requested: Option<(FileRef, Option<(Revision, LineSpan)>)>,
    section: Option<&'static str>,
    row_geometry: Option<egui::Id>,
    heights: Heights,
    link_origin: Option<DocumentId>,
    paper: Option<PaperId>,
    outbound: Vec<(String, Vec<DocumentId>)>,
    inbound: Vec<DocumentId>,
}

impl Notes {
    pub(super) fn list(&mut self) {
        self.active = None;
        self.requested = None;
        self.assets.retain(|_, asset| asset.draft.is_some());
    }

    pub(super) fn is_dirty(&self, file: &FileRef) -> bool {
        self.pending(Some(file)).is_some()
    }

    fn pending(&self, file: Option<&FileRef>) -> Option<&Draft> {
        let matching = |asset: &Asset| {
            asset
                .draft
                .as_ref()
                .is_some_and(|d| file.is_none_or(|f| f == &d.base.file || f == &asset.file))
        };
        self.active
            .and_then(|id| self.assets.get(&id))
            .filter(|a| matching(a))
            .or_else(|| self.assets.values().find(|a| matching(a)))?
            .draft
            .as_ref()
    }

    pub(super) fn pending_edit(&self, file: Option<&FileRef>) -> Option<Change> {
        let draft = self.pending(file)?;
        Some(draft.base.change(&draft.text))
    }

    pub(super) fn recover_new(&mut self, drafts: Vec<Draft>) {
        for draft in drafts {
            if !self.is_dirty(&draft.base.file) {
                self.assets.insert(
                    draft.id,
                    Asset {
                        file: draft.base.file.clone(),
                        revision: None,
                        focus: None,
                        excerpt: None,
                        draft: Some(draft),
                        submitted: None,
                        offline: false,
                    },
                );
            }
        }
    }

    pub(super) fn open(
        &mut self,
        flow: &mut Flow,
        file: FileRef,
        jump: Option<(Revision, LineSpan)>,
    ) {
        self.list();
        self.requested = Some((file.clone(), jump));
        flow.send(Command::Open {
            file,
            jump,
            compare: false,
        });
    }

    pub(super) fn opened(&mut self, opened: Opened, cx: &mut Desk) {
        let Opened {
            id,
            requested,
            offline,
            doc,
            draft,
            jump,
            compare,
        } = opened;
        if compare {
            if let Some(asset) = self.assets.get_mut(&id) {
                asset.update(doc);
            }
            return;
        }
        let Some((file, focus)) = &self.requested else {
            return;
        };
        if file != &requested
            || focus.map(|(_, lines)| lines) != jump
            || focus.is_some_and(|(sha, _)| Some(sha) != doc.revision)
        {
            return;
        }
        if let Some(asset) = self.assets.get_mut(&id) {
            asset.focus = *focus;
            asset.update(doc);
            asset.offline = offline;
        } else {
            let draft = draft.filter(|d| d.text != doc.text);
            if draft.is_some() {
                cx.status(tr!(
                    "Recovered a local draft. Review it before saving.",
                    "已找回本机草稿，保存前请核对。"
                ));
            }
            self.assets
                .insert(id, Asset::read(doc, draft, *focus, offline));
        }
        self.active = Some(id);
        self.requested = None;
    }

    pub(super) fn saved(&mut self, doc: Document, flow: &mut Flow) -> Option<FileRef> {
        let id = self.pending(Some(&doc.file)).map(|d| d.id).or_else(|| {
            self.assets
                .iter()
                .find(|(_, a)| a.file == doc.file)
                .map(|(&id, _)| id)
        })?;
        let asset = self.assets.get_mut(&id)?;
        if let Some(draft) = &asset.draft
            && draft.base.file == doc.file
            && doc.revision.is_some()
            && (asset.submitted == doc.revision || draft.text == doc.text)
        {
            flow.send(Command::Discard(id));
            if draft.base.revision.is_none() {
                self.assets.remove(&id);
                if self.active == Some(id) {
                    self.active = None;
                    return Some(doc.file);
                }
                return None;
            }
            asset.draft = None;
            asset.submitted = None;
        }
        asset.update(doc);
        None
    }

    pub(super) fn prepare_save(&self, cx: &mut Desk) -> Option<Change> {
        let asset = self.assets.get(&self.active?)?;
        let draft = asset.draft.as_ref()?;
        if !asset.recoverable() {
            cx.status(tr!(
                "The original is unavailable or changed. Copy your draft to merge externally.",
                "原件离线或已变化，请复制草稿后在外部合并。"
            ));
            return None;
        }
        Some(draft.base.change(&draft.text))
    }

    pub(super) fn submitted(&mut self, change: &Change) {
        if let Some(asset) = self.active.and_then(|id| self.assets.get_mut(&id)) {
            asset.submitted = Some(Revision::of(change.after.as_bytes()));
        }
    }

    pub(super) fn discard_file(&mut self, file: &FileRef, flow: &mut Flow, cx: &mut Desk) {
        let Some(id) = self.pending(Some(file)).map(|d| d.id) else {
            return;
        };
        let asset = self.assets.get_mut(&id).unwrap();
        asset.submitted = None;
        if asset.draft.take().unwrap().base.revision.is_none() {
            self.assets.remove(&id);
            if self.active == Some(id) {
                self.active = None;
            }
        }
        if self.requested.as_ref().is_some_and(|(f, _)| f == file) {
            self.requested = None;
        }
        flow.send(Command::Discard(id));
        cx.status(trf!("Draft discarded: {}", "已放弃草稿：{}", file.path));
    }

    pub(super) fn monitor(&mut self, catalog: &Catalog, flow: &mut Flow) {
        self.row_geometry = None;
        self.link_origin = None;
        for (&id, asset) in &mut self.assets {
            if asset
                .draft
                .as_ref()
                .is_some_and(|d| d.base.revision.is_none())
            {
                continue;
            }
            let Some(note) = catalog.note(id).filter(|n| n.online) else {
                asset.offline = true;
                continue;
            };
            if asset.revision != Some(note.revision) || (asset.offline && asset.excerpt.is_none()) {
                asset.offline = true;
                flow.send(Command::Open {
                    file: FileRef {
                        root: asset.file.root,
                        path: note.path.clone(),
                    },
                    jump: None,
                    compare: true,
                });
            } else {
                asset.offline = false;
                if asset.file.path == note.path {
                    continue;
                }
                asset.file.path = note.path.clone();
                asset.submitted = None;
                if let Some(draft) = &mut asset.draft
                    && draft.base.revision == asset.revision
                {
                    draft.base.file = asset.file.clone();
                    flow.send(Command::Draft(Draft {
                        id,
                        base: draft.base.clone(),
                        text: draft.text.clone(),
                        cursor: draft.cursor,
                    }));
                }
            }
        }
    }

    fn links(&mut self, active: &Note, book: &Catalog) {
        if self.link_origin == Some(active.id) {
            return;
        }
        self.link_origin = Some(active.id);
        self.paper = None;
        if active.report && active.online && active.diagnostic.is_none() {
            let mut owners = book
                .papers
                .iter()
                .filter(|p| p.reports.contains(&active.id));
            if let Some(paper) = owners.next()
                && owners.next().is_none()
            {
                self.paper = Some(paper.id);
            }
        }
        self.outbound = active
            .links
            .iter()
            .filter_map(|name| {
                let ids: Vec<_> = book
                    .notes
                    .iter()
                    .filter(|n| (!active.report || n.report) && n.is_target(name))
                    .map(|n| n.id)
                    .collect();
                (!active.report || !ids.is_empty()).then(|| (name.clone(), ids))
            })
            .collect();
        self.inbound = book
            .notes
            .iter()
            .filter(|n| {
                (!active.report || n.report)
                    && n.online
                    && n.links.iter().any(|s| active.is_target(s))
            })
            .map(|n| n.id)
            .collect();
    }
}

fn file_name(path: &RelPath) -> &str {
    path.as_path()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

fn note_row(ui: &mut Ui, note: &Note, snippet: Option<&str>) -> egui::Response {
    let title = if note.title.trim().is_empty() {
        file_name(&note.path)
    } else {
        &note.title
    };
    let width = (ui.available_width() - 42.).max(1.);
    let heading = ui.painter().layout(
        title.to_owned(),
        FontId::new(15., FontFamily::Name("semibold".into())),
        ui.visuals().text_color(),
        width,
    );
    let status = if !note.online {
        tr!("Offline", "离线")
    } else if note.diagnostic.is_some() {
        tr!("Needs review", "需核对")
    } else {
        ""
    };
    let preview = match snippet.filter(|s| !s.trim().is_empty()) {
        Some(text) => text.replace(['\r', '\n'], " "),
        None => format!(
            "{}  ·  {}",
            folder_caption(note.section()),
            file_name(&note.path)
        ),
    };
    let (text, color) = if status.is_empty() {
        (preview, ui.visuals().weak_text_color())
    } else {
        (
            format!("{status}  ·  {preview}"),
            ui.visuals().warn_fg_color,
        )
    };
    let detail = fitted_text(ui, text, FontId::proportional(13.), color, width, 1);
    let height = (heading.size().y + detail.size().y + 21.).ceil();
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let response = ui
        .interact(
            rect,
            ui.make_persistent_id(("note", note.id)),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), false, title)
    });
    highlight(ui, &response, false);
    let painter = ui.painter().with_clip_rect(rect);
    painter.hline(
        rect.x_range(),
        rect.bottom(),
        egui::Stroke::new(1., ui.visuals().window_stroke.color.linear_multiply(0.52)),
    );
    let top = rect.center().y - (heading.size().y + 3. + detail.size().y) * 0.5;
    let pos = egui::pos2(rect.left() + 30., top);
    painter.text(
        pos - vec2(24., 0.),
        egui::Align2::LEFT_TOP,
        icons::FILE_TEXT,
        FontId::new(17., FontFamily::Name("phosphor".into())),
        color,
    );
    let next = pos + vec2(0., heading.size().y + 3.);
    painter.galley(pos, heading, ui.visuals().text_color());
    painter.galley(next, detail, color);
    response.on_hover_ui(|ui| {
        ui.add(egui::Label::new(title).wrap());
        ui.weak(note.path.to_string());
        if let Some(project) = &note.project {
            ui.weak(project);
        }
        if let Some(text) = snippet {
            ui.add(egui::Label::new(text).wrap());
        }
    })
}

fn note_menu(row: &egui::Response, cx: &mut Desk, path: &RelPath) {
    row.context_menu(|ui| {
        if kit::action(
            ui,
            icons::FOLDER_OPEN,
            tr!("Show in Explorer", "在资源管理器中显示"),
        )
        .clicked()
        {
            cx.emit(Intent::Explorer(ExplorerTarget::File(FileRef {
                root: cx.vault_id,
                path: path.clone(),
            })));
            ui.close();
        }
    });
}

fn related<'a>(
    ui: &mut Ui,
    cx: &mut Desk,
    book: &Catalog,
    label: &str,
    ids: impl Iterator<Item = &'a DocumentId>,
) {
    for (index, id) in ids.take(3).enumerate() {
        if index == 0 {
            kit::section(ui, label);
        }
        if let Some(target) = book.note(*id) {
            link(ui, cx, target);
        }
    }
}

fn link(ui: &mut Ui, cx: &mut Desk, n: &Note) {
    let row = ui.link(n.path.to_string());
    if n.online {
        note_menu(&row, cx, &n.path);
    }
    if row.clicked() {
        cx.emit(Intent::OpenFile(FileRef {
            root: cx.vault_id,
            path: n.path.clone(),
        }));
    }
}

impl Panel {
    pub(crate) fn visible_editor(&self, cx: &Desk) -> Option<DocumentId> {
        let id = self.notes.active?;
        let doc = self.notes.assets.get(&id)?;
        let report = doc.file.path.as_path().starts_with(NOTE_DIRS[0]);
        (doc.file.root == cx.vault_id
            && report == self.report_mode
            && if doc.revision.is_none() {
                self.bound == Some((cx.vault_id, cx.project_id)) && cx.has_project()
            } else {
                self.allows_note(cx, &doc.file.path)
            })
        .then_some(id)
    }

    pub(super) fn notes_sidebar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !cx.has_project() {
            ui.weak(tr!("Select a project first.", "请先选择课题"));
            return;
        }
        if cx.vault.is_none() {
            return;
        }
        kit::section(ui, tr!("Folders", "课题知识目录"));
        if kit::nav_row(
            ui,
            self.notes.section.is_none(),
            icons::NOTEBOOK,
            tr!("All project notes", "本课题笔记"),
            None,
        )
        .clicked()
        {
            self.notes.section = None;
            self.notes.list();
        }
        for folder in NOTE_DIRS.into_iter().skip(1) {
            let active = self.notes.section == Some(folder);
            let icon = if active {
                icons::FOLDER_OPEN
            } else {
                icons::FOLDER
            };
            let caption = folder_caption(folder);
            let row = kit::nav_row(ui, active, icon, caption, None)
                .on_hover_text(format!("{caption} · {folder}"));
            row.context_menu(|ui| {
                if ui
                    .button(tr!("Open in Explorer", "在资源管理器中打开"))
                    .clicked()
                {
                    let path = RelPath::new(folder).expect("validated note directory");
                    cx.emit(Intent::Explorer(ExplorerTarget::Folder(
                        cx.vault_id,
                        Some(path),
                    )));
                    ui.close();
                }
            });
            if row.clicked() {
                self.notes.section = Some(folder);
                self.notes.list();
            }
        }
        let mut dirty_header = false;
        for (&id, doc) in &self.notes.assets {
            let file = &doc.file;
            if doc.draft.is_none()
                || file.root != cx.vault_id
                || file.path.as_path().starts_with(NOTE_DIRS[0])
                || (doc.revision.is_some() && !self.allows_note(cx, &file.path))
                || self.bound != Some((cx.vault_id, cx.project_id))
            {
                continue;
            }
            if !dirty_header {
                kit::section(ui, tr!("Unsaved", "未保存"));
                dirty_header = true;
            }
            let row = kit::nav_row(
                ui,
                self.notes.active == Some(id),
                icons::NOTE_PENCIL,
                file_name(&file.path),
                None,
            )
            .on_hover_text(file.path.to_string());
            if !doc.offline && doc.revision.is_some() {
                note_menu(&row, cx, &file.path);
            }
            if row.clicked() {
                if doc.offline || doc.revision.is_none() {
                    self.notes.active = Some(id);
                    self.notes.requested = None;
                } else {
                    cx.emit(Intent::OpenFile(file.clone()));
                }
            }
        }
    }

    fn show_asset(&mut self, ui: &mut Ui, cx: &mut Desk, id: DocumentId) {
        let note = self.catalog.note(id);
        if let Some(note) = note {
            self.notes.links(note, &self.catalog);
        }
        let asset = &self.notes.assets[&id];
        let paper = note
            .filter(|n| n.report && n.online && Some(n.revision) == asset.revision)
            .and_then(|_| self.notes.paper)
            .and_then(|id| self.catalog.paper(id));
        let title = note.map(|n| n.title.as_str()).unwrap_or_else(|| {
            asset
                .file
                .path
                .as_path()
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
        });
        ui.spacing_mut().item_spacing.y = 8.;
        ui.add(
            egui::Label::new(kit::emphasis(title, 20.))
                .wrap()
                .selectable(true),
        );
        if let Some(paper) = paper {
            ui.add(
                egui::Label::new(RichText::new(&paper.key).weak())
                    .wrap()
                    .selectable(true),
            );
        } else if !self.report_mode {
            ui.horizontal_wrapped(|ui| {
                if let Some(n) = note {
                    ui.strong(folder_caption(n.section()));
                }
                ui.add(egui::Label::new(RichText::new(&cx.project_name).weak()).wrap());
            });
        }
        let path = asset.file.path.to_string();
        if !asset.offline && asset.revision.is_some() {
            let row = ui
                .add(
                    egui::Label::new(RichText::new(&path).weak())
                        .wrap()
                        .selectable(false)
                        .sense(egui::Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr!("Show in Explorer", "在资源管理器中显示"));
            if row.clicked() {
                cx.emit(Intent::Explorer(ExplorerTarget::File(asset.file.clone())));
            }
            note_menu(&row, cx, &asset.file.path);
        } else {
            ui.add(
                egui::Label::new(RichText::new(&path).weak())
                    .wrap()
                    .selectable(true),
            );
        }
        if let Some(reason) = note.and_then(|n| n.diagnostic.as_deref()) {
            ui.colored_label(ui.visuals().warn_fg_color, reason);
        }
        if asset.offline {
            ui.weak(tr!(
                "File unavailable. Refresh to check its location.",
                "暂时无法读取原件，请刷新后核对位置。"
            ));
        } else if asset.stale() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "The cited version changed. Its lines were not reused.",
                    "引文版本已变化，未沿用旧行号。"
                ),
            );
            if kit::action(
                ui,
                icons::ARROW_CLOCKWISE,
                tr!("View current version", "查看当前版本"),
            )
            .clicked()
            {
                cx.emit(Intent::OpenFile(asset.file.clone()));
            }
        }
        let mut library_ask = None;
        if let Some(draft) = &asset.draft {
            ui.separator();
            ui.strong(tr!("Recovered local draft", "找回的本机草稿"));
            if !asset.recoverable() {
                ui.weak(tr!(
                    "The original changed or is offline. Copy the draft to merge externally.",
                    "原件已变化或离线。请复制草稿后在外部合并。"
                ));
            }
            ui.horizontal_wrapped(|ui| {
                if kit::action(ui, icons::COPY, tr!("Copy draft", "复制草稿")).clicked() {
                    ui.ctx().copy_text(draft.text.clone());
                    cx.status(tr!("Draft copied", "已复制草稿"));
                }
                if asset.recoverable()
                    && kit::primary(
                        ui,
                        icons::GIT_DIFF,
                        tr!("Review before saving", "核对后保存"),
                    )
                    .clicked()
                {
                    cx.emit(Intent::Save);
                }
            });
        } else if let Some(sha) = asset.clean_revision() {
            let links = cx.note_discussions(ui.ctx(), &asset.file, sha);
            if !links.is_empty() {
                ui.add_space(4.);
                kit::section(ui, tr!("Linked discussions", "关联讨论"));
                for turn in links.iter() {
                    if let Some(anchor) = turn.anchors.iter().find(|a| matches!(&a.source,
                        rd_core::Source::Text { file, sha: version, .. } if *file == asset.file && *version == sha))
                        && let rd_core::Source::Text { lines, .. } = &anchor.source
                    {
                        let location = trf!("L{}–{}", "第 {}–{} 行", lines.start, lines.end);
                        if kit::nav_row(ui, false, icons::CHAT_CIRCLE_TEXT, &turn.query, Some(&location))
                            .on_hover_text(&anchor.excerpt).clicked()
                        {
                            cx.emit(Intent::NoteDiscussion(asset.file.clone(), sha, turn.id));
                        }
                    }
                }
                ui.separator();
            }
            ui.horizontal_wrapped(|ui| {
                if self.report_mode
                    && kit::action(ui, icons::NOTEBOOK, tr!("Discuss report", "对照报告提问"))
                        .clicked()
                {
                    cx.emit(Intent::DiscussNote(id));
                }
                if !self.report_mode && cx.has_project() && asset.excerpt.is_some() {
                    let ask = kit::primary(
                        ui,
                        icons::CHAT_CIRCLE_TEXT,
                        tr!("Ask about excerpt", "问 AI 这段内容"),
                    )
                    .clicked();
                    let keep = kit::action(ui, icons::QUOTES, tr!("Keep as a lead", "保留为线索"))
                        .clicked();
                    if (ask || keep)
                        && let Some(command) = asset.quote(ask)
                    {
                        self.flow.send(command);
                    }
                } else if self.report_mode
                    && let Some(paper) = paper
                    && kit::primary(
                        ui,
                        icons::CHAT_CIRCLE_TEXT,
                        tr!("Ask about paper", "在文献库问 AI"),
                    )
                    .on_hover_text(&paper.meta.title)
                    .clicked()
                {
                    library_ask = Some(paper.id);
                }
                if kit::action(
                    ui,
                    icons::ARROW_SQUARE_OUT,
                    tr!("Open externally", "在外部打开"),
                )
                .on_hover_text(tr!(
                    "Choose an app for the saved Markdown file.",
                    "为已保存的 Markdown 文件选择打开方式。"
                ))
                .clicked()
                {
                    cx.handoff_note(asset.file.clone(), sha);
                }
                if let Some(sha) = paper.and_then(|p| p.meta.sha)
                    && let Some(path) = self.versions.get(&sha)
                    && kit::action(ui, icons::FILE_PDF, tr!("Open PDF", "打开原文 PDF")).clicked()
                {
                    cx.emit(Intent::OpenPdf {
                        path: path.clone(),
                        sha: Some(sha),
                        page: None,
                        boxes: vec![],
                    });
                }
            });
        }
        if !asset.offline && !asset.stale() && asset.revision.is_some() {
            ui.separator();
            if let Some((_, lines)) = asset.focus {
                ui.strong(trf!(
                    "Cited source · Lines {}–{}",
                    "引用出处 · 第 {}–{} 行",
                    lines.start,
                    lines.end
                ));
            }
            if let Some(excerpt) = &asset.excerpt {
                let lines = excerpt.lines;
                ui.horizontal_wrapped(|ui| {
                    ui.weak(trf!(
                        "Saved excerpt · Lines {}–{}",
                        "原件摘录 · 第 {}–{} 行",
                        lines.start,
                        lines.end
                    ));
                    if excerpt.clipped {
                        ui.weak(tr!("Partial excerpt", "已截取"));
                    }
                });
                let fill = if asset.focus.is_some() {
                    selection_tint(ui)
                } else {
                    ui.visuals().faint_bg_color
                };
                egui::Frame::NONE
                    .fill(fill)
                    .corner_radius(8)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.add(egui::Label::new(&excerpt.text).wrap().selectable(true));
                    });
            } else {
                ui.weak(tr!("No body text to quote.", "没有可引用的正文。"));
            }
            if note.is_some() {
                related(
                    ui,
                    cx,
                    &self.catalog,
                    tr!("Linked notes", "关联笔记"),
                    self.notes.outbound.iter().flat_map(|(_, ids)| ids),
                );
                related(
                    ui,
                    cx,
                    &self.catalog,
                    tr!("Backlinks", "反向链接"),
                    self.notes.inbound.iter(),
                );
            }
        }
        if let Some(id) = library_ask {
            self.ask_library(id);
        }
    }

    fn blank_notes(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let gap = (ui.available_height() * 0.20).min(120.);
        ScrollArea::vertical()
            .id_salt("blank-notes")
            .show(ui, |ui| {
                ui.add_space(gap);
                ui.vertical_centered(|ui| {
                    ui.set_width(ui.available_width());
                    ui.label(kit::icon(icons::NOTEBOOK).size(32.).weak());
                    ui.add_space(8.);
                    ui.add(
                        egui::Label::new(kit::emphasis(
                            tr!("Project notes", "课题笔记"),
                            20.,
                        ))
                        .halign(egui::Align::Center)
                        .wrap(),
                    );
                    ui.add_space(6.);
                    ui.add(
                        egui::Label::new(
                            RichText::new(if cx.vault.is_none() {
                                tr!("Start a local draft or link a folder of Markdown notes.", "先写一条本机草稿，或关联已有的 Markdown 笔记目录。")
                            } else {
                                tr!("Start a draft or link an existing Markdown note to this project.", "新建草稿，或把已有 Markdown 笔记关联到当前课题。")
                            }).weak()
                            .size(14.),
                        )
                        .halign(egui::Align::Center)
                        .wrap(),
                    );
                    ui.add_space(20.);
                    ui.vertical_centered(|ui| {
                        if kit::primary(ui, icons::NOTE_PENCIL, tr!("Draft note", "草拟笔记")).clicked() {
                            cx.emit(Intent::ProjectNote);
                        }
                        if cx.vault.is_none() {
                            if kit::action(
                                ui,
                                icons::FOLDER_OPEN,
                                tr!("Link notes folder…", "关联笔记目录…"),
                            )
                            .clicked()
                            {
                                cx.emit(Intent::OpenVault);
                            }
                        } else if kit::action(ui, icons::ARROW_CLOCKWISE, tr!("Refresh", "刷新"))
                            .clicked()
                        {
                            self.refresh();
                        }
                    });
                });
            });
    }

    fn notes_search(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(kit::icon(icons::MAGNIFYING_GLASS).weak());
            let clear = !self.view.query.text.is_empty();
            let reserve = if clear {
                (17. + 2. * ui.spacing().button_padding.x).max(30.) + ui.spacing().item_spacing.x
            } else {
                0.
            };
            let width = (ui.available_width() - reserve).max(1.);
            ui.add_sized(
                [width, 32.],
                TextEdit::singleline(&mut self.view.query.text)
                    .hint_text(tr!("Search project notes", "在本课题笔记中查找…")),
            )
            .accessible_name(tr!("Search project notes", "搜索课题笔记"));
            if clear && kit::tool(ui, icons::X, tr!("Clear search", "清空搜索")).clicked() {
                self.view.query.text.clear();
            }
        });
    }

    pub(super) fn show_notes(&mut self, ui: &mut Ui, cx: &mut Desk) {
        if !self.report_mode
            && (!cx.has_project() || self.bound != Some((cx.vault_id, cx.project_id)))
        {
            ui.weak(tr!(
                "Select a project to view its notes.",
                "请选择课题后查看笔记。"
            ));
            return;
        }
        let listing = !self.report_mode && self.visible_editor(cx).is_none();
        if listing
            && !self.loading
            && !self.has_unassigned
            && self.notes.section.is_none()
            && self.view.query.text.trim().is_empty()
            && self.catalog.notes.iter().all(|n| n.report)
            && !self.notes.assets.values().any(|a| a.draft.is_some())
        {
            self.blank_notes(ui, cx);
            return;
        }
        let mut inline_search = false;
        ui.horizontal_wrapped(|ui| {
            if self.report_mode {
                ui.label(kit::emphasis(tr!("Reading report", "论文精读报告"), 17.));
            } else if listing {
                let title = self
                    .notes
                    .section
                    .map(folder_caption)
                    .unwrap_or(tr!("Project notes", "课题笔记"));
                ui.add(egui::Label::new(kit::emphasis(title, 19.)).wrap());
            } else if kit::action(ui, icons::LIST_BULLETS, tr!("Note list", "笔记列表")).clicked()
            {
                self.notes.list();
            }
            if kit::tool(ui, icons::ARROW_CLOCKWISE, tr!("Refresh", "刷新")).clicked() {
                self.refresh();
            }
            if !self.report_mode {
                if kit::primary(ui, icons::NOTE_PENCIL, tr!("Draft note", "草拟笔记")).clicked()
                {
                    cx.emit(Intent::ProjectNote);
                }
                if cx.vault.is_none()
                    && kit::action(
                        ui,
                        icons::FOLDER_OPEN,
                        tr!("Link notes folder…", "关联笔记目录…"),
                    )
                    .clicked()
                {
                    cx.emit(Intent::OpenVault);
                }
                let free = ui.available_size_before_wrap().x;
                if listing && free >= 300. {
                    inline_search = true;
                    ui.allocate_ui(vec2(free, 32.), |ui| self.notes_search(ui));
                }
            }
        });
        if listing && !inline_search {
            self.notes_search(ui);
        }
        ui.separator();
        if let Some(id) = self.visible_editor(cx) {
            ScrollArea::vertical()
                .id_salt(("note-asset", id, self.notes.assets[&id].focus))
                .show(ui, |ui| self.show_asset(ui, cx, id));
            return;
        }
        if self.report_mode {
            ui.weak(if self.loading {
                tr!("Loading report…", "正在读取论文报告…")
            } else {
                tr!(
                    "Open a report from the paper details.",
                    "从文献详情打开论文报告。"
                )
            });
            return;
        }
        if self.loading {
            ui.weak(tr!("Loading vault…", "读取知识库…"));
        }
        for (&id, asset) in &self.notes.assets {
            if asset.revision.is_none() && asset.file.root == cx.vault_id && asset.draft.is_some() {
                let label = trf!(
                    "Recovered draft · {}",
                    "找回的草稿 · {}",
                    file_name(&asset.file.path)
                );
                if kit::nav_row(ui, false, icons::FILE_TEXT, &label, None)
                    .on_hover_text(asset.file.path.to_string())
                    .clicked()
                {
                    self.notes.active = Some(id);
                    self.notes.requested = None;
                }
            }
        }
        if self.has_unassigned {
            ui.weak(tr!(
                "Notes without a project are hidden. Their files are unchanged.",
                "未归入课题的旧笔记不会出现在列表中，原文件未更改。"
            ));
        }
        let notes: Vec<_> = self
            .catalog
            .notes
            .iter()
            .filter(|n| {
                !n.report
                    && self.notes.section.is_none_or(|s| n.section() == s)
                    && (self.view.query.text.trim().is_empty()
                        || self.notes_found.contains_key(&n.id))
            })
            .collect();
        if notes.is_empty() && !self.loading {
            ui.weak(tr!(
                "No matching Markdown notes here.",
                "当前范围没有匹配的 Markdown 笔记。"
            ));
        }
        let filter = ui.make_persistent_id((
            "notes-list",
            self.notes.section,
            self.view.query.text.trim(),
        ));
        ScrollArea::vertical()
            .id_salt("notes-list")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                ui.spacing_mut().item_spacing.y = 0.;
                let geometry = filter.with((
                    ui.available_width().to_bits(),
                    ui.ctx().pixels_per_point().to_bits(),
                    notes.len(),
                ));
                let heights = &mut self.notes.heights;
                if self.notes.row_geometry != Some(geometry) {
                    self.notes.row_geometry = Some(geometry);
                    heights.reset(notes.len(), 58.);
                }
                let start = heights.first_visible(viewport.top());
                let origin = ui.max_rect().top();
                ui.add_space(heights.top(start));
                for (i, n) in notes.iter().enumerate().skip(start) {
                    if ui.cursor().top() - origin >= viewport.bottom() {
                        break;
                    }
                    let row = note_row(ui, n, self.notes_found.get(&n.id).map(String::as_str));
                    heights.set_bottom(i, row.rect.bottom() - origin);
                    if n.online {
                        note_menu(&row, cx, &n.path);
                    }
                    if row.clicked() {
                        cx.emit(Intent::OpenFile(FileRef {
                            root: cx.vault_id,
                            path: n.path.clone(),
                        }));
                    }
                }
                ui.set_min_height(heights.top(notes.len()));
            });
    }

    pub(super) fn notes_inspector(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let book = self.catalog.clone();
        let Some(id) = self.visible_editor(cx) else {
            ui.weak(tr!(
                "Open a note to see links and backlinks.",
                "打开笔记后查看短链与反向链接。"
            ));
            return;
        };
        let Some(n) = book.note(id).filter(|n| n.online) else {
            ui.weak(tr!("This note is offline.", "此笔记暂时离线。"));
            return;
        };
        ui.add(
            egui::Label::new(kit::emphasis(&n.title, 17.))
                .wrap()
                .selectable(true),
        );
        ui.add(
            egui::Label::new(RichText::new(n.path.to_string()).weak())
                .wrap()
                .selectable(true),
        );
        if !self.report_mode {
            kit::section(ui, tr!("Project", "课题"));
            ui.label(&cx.project_name);
        }
        self.notes.links(n, &book);
        ui.separator();
        kit::section(ui, tr!("Wiki links", "短链"));
        if self.notes.outbound.is_empty() {
            ui.weak(tr!("No wiki links", "没有短链"));
        }
        for (name, ids) in &self.notes.outbound {
            ui.label(format!("[[{name}]]"));
            if ids.is_empty() {
                ui.weak(tr!("Note not found", "未定位到笔记"));
            } else if ids.len() > 1 {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr!(
                        "Several notes share this name. Choose one:",
                        "存在同名笔记，请选择目标："
                    ),
                );
            }
            for id in ids {
                if let Some(target) = book.note(*id) {
                    link(ui, cx, target);
                }
            }
        }
        ui.separator();
        kit::section(ui, tr!("Backlinks", "反向链接"));
        if self.notes.inbound.is_empty() {
            ui.weak(tr!("No notes link here yet.", "暂无其他笔记链接到这里"));
        }
        for id in &self.notes.inbound {
            if let Some(target) = book.note(*id) {
                link(ui, cx, target);
            }
        }
    }
}
