//! Resolve cross-feature messages in one place. Never replay a mutation from tab state.
use crate::{
    app::{CloseTarget, Confirmation, Pending, Popup, Workbench},
    desk::{Desk, Intent},
    flow::tools,
    tabs::{Tabs, Target, paper_report},
    ui::{
        self, settings,
        shell::{Section, ShellAction},
    },
};
use rd_core::*;
use rd_store::Table;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    Library,
    Reader,
    Models,
    Lab,
    Research,
    Writing,
}
impl From<Section> for Surface {
    fn from(section: Section) -> Self {
        match section {
            Section::Library | Section::Notes => Self::Library,
            Section::Projects => Self::Research,
            Section::Code | Section::Experiments => Self::Lab,
            Section::Models => Self::Models,
            Section::Writing => Self::Writing,
        }
    }
}

/// All views implement the same small boundary but retain their own state and job queues.
pub(crate) trait View {
    fn show(&mut self, ui: &mut egui::Ui, cx: &mut Desk);
    fn sidebar(&mut self, ui: &mut egui::Ui, cx: &mut Desk);
    fn inspector(&mut self, ui: &mut egui::Ui, cx: &mut Desk);
    fn receive(&mut self, msg: Intent, cx: &mut Desk);
}
macro_rules! panels {
    ($($name:ident:$case:ident),+) => {
        $(impl View for ui::$name::Panel {
            fn show(&mut self,ui:&mut egui::Ui,cx:&mut Desk){ self.show(ui,cx) }
            fn sidebar(&mut self,ui:&mut egui::Ui,cx:&mut Desk){ self.sidebar(ui,cx) }
            fn inspector(&mut self,ui:&mut egui::Ui,cx:&mut Desk){ self.inspector(ui,cx) }
            fn receive(&mut self,msg:Intent,cx:&mut Desk){ self.receive(msg,cx) }
        })+
        #[derive(Default)]
        pub(crate) struct Panels { $(pub $name: ui::$name::Panel),+ }
        impl Panels {
            pub fn view(&mut self,which:Surface)->&mut dyn View {
                match which {$(Surface::$case=>&mut self.$name),+}
            }
            pub fn tick(&mut self,ctx:&egui::Context,cx:&mut Desk) {$(self.$name.tick(ctx,cx);)+}
            fn broadcast(&mut self,msg:Intent,cx:&mut Desk) { $(self.$name.receive(msg.clone(),cx);)+ }
        }
    }
}
panels!(models:Models, library:Library, reader:Reader, lab:Lab, writing:Writing, research:Research);

fn project_section(section: Section) -> bool {
    matches!(
        section,
        Section::Notes | Section::Code | Section::Experiments | Section::Writing
    )
}

impl Workbench {
    pub(crate) fn current(&self) -> Surface {
        if matches!(self.tabs.active(), Some(Target::Pdf { .. })) {
            Surface::Reader
        } else {
            self.cx.section.into()
        }
    }
    pub(crate) fn pair_host(&self) -> Option<crate::ui::paired::Host> {
        use crate::ui::paired::Host;
        match self.current() {
            Surface::Reader => self.panels.reader.active_revision().map(Host::Reader),
            Surface::Research if self.panels.research.chat_visible() => {
                Some(Host::Project(self.panels.research.active_thread()))
            }
            Surface::Research => Some(Host::Research),
            Surface::Library
                if self.cx.section == Section::Library
                    && (self.panels.library.central_chat() || self.panels.library.chat_open()) =>
            {
                Some(Host::Library)
            }
            _ => None,
        }
    }

    fn show_project_terminal(&mut self) {
        if self.cx.section == Section::Library {
            self.navigate(Section::Projects);
        }
        self.terminal_open = true;
    }

    pub(crate) fn hide_terminal(&mut self, ctx: &egui::Context) {
        self.terminal_open = false;
        self.terminal.blur(ctx);
    }

    fn reveal_discussion(&mut self, ctx: &egui::Context, id: rd_core::TaskId) {
        use crate::flow::discussions::Origin;
        let Some(turn) = self.cx.discussion_for(ctx, id) else {
            return;
        };
        let found = match turn.origin {
            Origin::Project(thread) => {
                let ok = self
                    .panels
                    .research
                    .locate_discussion(&mut self.cx, thread, id);
                if ok && self.current() != Surface::Research {
                    self.navigate(Section::Projects);
                }
                ok
            }
            Origin::Library => {
                let ok = self.panels.library.locate_discussion(None, id);
                if ok
                    && (self.current() != Surface::Library
                        || self.cx.section != Section::Library
                        || self.tabs.selected.is_some())
                {
                    self.navigate(Section::Library);
                }
                ok
            }
            Origin::Reader(sha) => {
                self.current() == Surface::Reader
                    && self.panels.reader.active_revision() == Some(sha)
                    && self.panels.library.locate_discussion(Some(sha), id)
            }
        };
        if !found && self.pair_host().is_none() {
            self.navigate(Section::Library);
            self.panels.library.global_home();
        }
        if let Some(host) = self.pair_host() {
            let anchor = self
                .cx
                .paired
                .as_ref()
                .and_then(|(_, src, excerpt)| {
                    turn.anchors
                        .iter()
                        .find(|a| &a.source == src && &a.excerpt == excerpt)
                })
                .or_else(|| {
                    self.cx
                        .paired
                        .as_ref()
                        .and_then(|(_, src, _)| turn.anchors.iter().find(|a| &a.source == src))
                })
                .or_else(|| turn.anchors.first());
            if let Some(anchor) = anchor {
                let request = crate::ui::paired::Request::for_turn(&self.cx, &turn, anchor);
                self.paired.open(&mut self.cx, host, request);
                self.paired.archived = (!found).then_some(turn);
            }
        }
        ctx.request_repaint();
    }

    fn destination(&self, file: &FileRef) -> Section {
        let path = file.path.as_path();
        if paper_report(file, self.cx.vault_id) {
            Section::Library
        } else if path.starts_with("论文写作")
            || path.extension().is_some_and(|e| {
                e.eq_ignore_ascii_case("tex")
                    || e.eq_ignore_ascii_case("bib")
                    || e.eq_ignore_ascii_case("sty")
                    || e.eq_ignore_ascii_case("cls")
                    || e.eq_ignore_ascii_case("bst")
            })
        {
            Section::Writing
        } else if file.root == self.cx.vault_id {
            Section::Notes
        } else {
            Section::Code
        }
    }
    pub(crate) fn persist(&mut self) {
        if let Err(e) = self
            .cx
            .store
            .put(Table::Session, &self.session_key, "tabs", &self.tabs)
        {
            self.cx.status(e.to_string());
        }
    }
    fn need_project(&mut self) -> bool {
        if self.cx.has_project() {
            return true;
        }
        self.navigate(Section::Projects);
        self.cx.status(rd_core::tr!(
            "Create or select a project first",
            "请先创建或选择研究课题"
        ));
        false
    }

    fn navigate(&mut self, section: Section) {
        if project_section(section) && !self.need_project() {
            return;
        }
        if self.current() == Surface::Reader {
            self.restore_panes();
        }
        self.waiting_note = None;
        self.panels.library.set_report_mode(false);
        self.tabs.selected = None;
        self.cx.section = section;
        self.tabs.shell.section = section;
        self.assistant = false;
        self.refresh_tab_titles();
        self.persist();
    }
    fn restore_panes(&mut self) {
        self.panels.reader.suspend(&mut self.cx);
        if let Some((left, right)) = self.panes_before_reader.take() {
            self.tabs.shell.left_open = left;
            self.tabs.shell.right_open = right;
        }
    }
    fn open(&mut self, msg: Intent) {
        self.waiting_note = None;
        let Some(target) = Target::from_intent(&msg) else {
            return;
        };
        match &target {
            Target::File(file) => {
                let destination = self.destination(file);
                if project_section(destination) && !self.need_project() {
                    return;
                }
                if file.root == self.cx.vault_id {
                    match destination {
                        Section::Writing if !self.panels.writing.allows_chapter(&self.cx, file) => {
                            self.cx.status(rd_core::tr!("This chapter is outside the approved manuscript scope for this project", "此章节不在当前课题的稿件授权内"));
                            return;
                        }
                        Section::Notes
                            if !self.panels.library.allows_note(&self.cx, &file.path) =>
                        {
                            if !self.panels.library.catalog_ready()
                                && rd_library::is_note(&file.path)
                            {
                                self.waiting_note = Some(msg);
                            } else {
                                self.cx.status(rd_core::tr!(
                                    "This note is not part of the current project",
                                    "此笔记未归入当前课题"
                                ));
                            }
                            return;
                        }
                        _ => {}
                    }
                }
                self.navigate(destination);
                self.panels
                    .library
                    .set_report_mode(destination == Section::Library);
            }
            Target::Pdf { .. } => {
                if self.current() != Surface::Reader {
                    self.panes_before_reader =
                        Some((self.tabs.shell.left_open, self.tabs.shell.right_open));
                    self.tabs.shell.right_open = true;
                }
                self.assistant = false;
            }
        }
        self.tabs.remember(target);
        self.refresh_tab_titles();
        self.panels.view(self.current()).receive(msg, &mut self.cx);
        if self.current() == Surface::Writing {
            self.refresh_chapter();
        }
        self.persist();
    }
    pub(crate) fn refresh_tab_titles(&mut self) {
        self.tab_bar.refresh(&self.tabs, &self.cx);
    }
    fn refresh_chapter(&mut self) {
        let library = &self.panels.library;
        self.panels
            .writing
            .refresh_chapter(&self.cx, |file| library.indexed_revision(file));
    }
    fn switch_context(&mut self) {
        let cancelled_open = self.tree_file_request.is_some()
            || matches!(self.popup, Some(Popup::OpenWith(_)))
            || self
                .pending
                .as_ref()
                .is_some_and(|p| matches!(p.action, Confirmation::Handoff(..)));
        self.steward.cancel(&mut self.cx);
        self.paired.close(&mut self.cx);
        self.terminal_open = false;
        self.vault_pick = None;
        self.native_request = None;
        self.waiting_note = None;
        self.close_settings();
        self.panels.library.set_report_mode(false);
        self.popup = None;
        self.pending = None;
        self.handoff_result = None;
        self.tree_file_request = None;
        self.assistant = false;
        self.narrow_inspector = false;
        self.panes_before_reader = None;
        self.cx.gate.revoke_pending();
        let key = self.cx.key();
        let destination = self.next_section.take();
        let first_context = self.session_key.is_empty();
        if self.session_key != key {
            if !self.session_key.is_empty() {
                self.persist();
            }
            self.session_key = key;
            self.tabs = match self
                .cx
                .store
                .get::<Tabs>(Table::Session, &self.session_key, "tabs")
            {
                Ok(s) => s.unwrap_or_default(),
                Err(e) => {
                    self.cx.status(e.to_string());
                    Tabs::default()
                }
            };
            if !self.cx.has_project() {
                self.tabs.retain_library(self.cx.vault_id);
            }
            if let Some(section) = destination {
                if matches!(self.tabs.active(), Some(Target::Pdf { .. })) {
                    self.tabs.shell.left_open = true;
                    self.tabs.shell.right_open = true;
                }
                self.tabs.selected = None;
                self.tabs.shell.section = section;
            } else if first_context {
                self.tabs.selected = None;
                self.tabs.shell.section = if self.cx.has_project() {
                    Section::Projects
                } else {
                    Section::Library
                };
            }
            if self.tabs.shell.section == Section::Models {
                self.tabs.shell.section = Section::Library;
            }
            self.cx.section = self.tabs.shell.section;
            self.refresh_tab_titles();
            if !first_context && matches!(self.tabs.active(), Some(Target::Pdf { .. })) {
                self.panes_before_reader = Some((true, true));
            }
        }
        self.panels.broadcast(Intent::Changed, &mut self.cx);
        if let Some(active) = self.tabs.active() {
            self.cx.emit(active.open());
        }
        if cancelled_open {
            self.cx.status(tr!(
                "Workspace or project changed. Choose the file or folder again.",
                "工作区或课题已切换，请重新选择要打开的文件或目录。"
            ));
        }
    }
    pub(crate) fn route(&mut self, ctx: &egui::Context, msg: Intent) {
        use Intent::*;
        if self.steward.saving()
            && matches!(
                msg,
                Intent::Navigate(_)
                    | Intent::OpenSettings
                    | Intent::OpenDataSettings
                    | Intent::OpenVault
                    | Intent::StandaloneLibrary
                    | Intent::SwitchProject(_)
                    | Intent::LeaveProject
                    | Intent::NewProject
                    | Intent::ProposeProject { .. }
                    | Intent::Knowledge(_)
            )
        {
            self.cx.status(rd_core::tr!(
                "Wait for the note update to finish before switching or exiting.",
                "请等笔记更新完成再切换或退出"
            ));
            return;
        }
        match msg {
            ToggleOutline => {
                if let Some(sha) = self.panels.reader.active_revision()
                    && self.current() == Surface::Reader
                {
                    let dock = egui::Id::unique(("reader-dock-ai", sha));
                    let outline = ctx.data(|d| d.get_temp::<crate::app::ReaderDock>(dock))
                        == Some(crate::app::ReaderDock::Outline);
                    let visible = if ctx.content_rect().width() < 1200. {
                        self.narrow_inspector
                    } else {
                        self.tabs.shell.right_open
                    };
                    self.assistant = false;
                    self.narrow_inspector = !(outline && visible);
                    self.tabs.shell.right_open = self.narrow_inspector;
                    ctx.data_mut(|d| d.insert_temp(dock, crate::app::ReaderDock::Outline));
                    self.persist();
                    ctx.request_repaint();
                }
            }
            Changed => self.switch_context(),
            Navigate(Section::Models) | OpenModels => {
                self.open_settings(Some(settings::Page::Models))
            }
            ManageHarnesses => {
                self.open_settings(Some(settings::Page::Models));
                self.panels.models.manage_harnesses();
            }
            ProjectTerminal(item) => {
                if !self.settings_open
                    || self.settings.page() != settings::Page::Models
                    || !self.cx.has_project()
                    || self.handoff_busy()
                    || !self.cx.agents.enabled(&item)
                {
                    return;
                }
                match self.terminal.choose_harness(ctx, &self.cx, *item) {
                    Ok(()) => {
                        self.close_settings();
                        self.show_project_terminal();
                    }
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
            PaperEvolution(sha) => {
                if self.current() == Surface::Reader
                    && self.panels.reader.active_revision() == Some(sha)
                {
                    self.panels.library.reader_evolution(sha, &mut self.cx);
                }
            }
            LibraryCenter => {
                self.navigate(Section::Library);
                self.paired.close(&mut self.cx);
                self.chat_drawer_for_library();
            }
            StandaloneLibrary => {
                self.close_settings();
                self.request_close(CloseTarget::Standalone, ctx)
            }
            Navigate(s) => {
                let library = s == Section::Library;
                self.navigate(s);
                if library {
                    self.panels.library.global_home();
                }
            }
            OpenSettings => self.open_settings(None),
            OpenExtensions => self.open_settings(Some(settings::Page::Extensions)),
            ProjectNote => {
                if self.need_project() {
                    self.navigate(Section::Projects);
                    self.panels.research.receive(ProjectNote, &mut self.cx);
                }
            }
            OpenTranslationModels => self.open_settings(Some(settings::Page::Translation)),
            StudyTool(tool) => {
                if self.need_project() {
                    self.close_settings();
                    match tool {
                        crate::ui::shell::StudyTool::Terminal => {
                            if self.terminal_open {
                                self.hide_terminal(ctx);
                            } else {
                                self.show_project_terminal();
                            }
                        }
                        crate::ui::shell::StudyTool::Notes => self.navigate(Section::Notes),
                        crate::ui::shell::StudyTool::Experiments => {
                            self.navigate(Section::Experiments)
                        }
                        _ => {
                            self.navigate(Section::Projects);
                            self.panels.research.receive(StudyTool(tool), &mut self.cx);
                        }
                    }
                }
            }
            OpenStudyAsset(..) => {
                if self.current() == Surface::Research && self.cx.has_project() {
                    self.panels.research.receive(msg, &mut self.cx);
                }
            }
            PairSource(request) => {
                if !request.belongs(&self.cx) {
                    return;
                }
                let Some(host) = self.pair_host() else {
                    return;
                };
                if request.automatic
                    && !request
                        .turn
                        .and_then(|id| self.cx.discussion_for(ctx, id))
                        .is_some_and(|turn| {
                            crate::ui::paired::Host::from(turn.origin) == host
                                && request.linked(&turn)
                        })
                {
                    return;
                }
                self.paired.open(&mut self.cx, host, *request);
                self.paired.archived = None;
                ctx.request_repaint();
            }
            PairDiscussion(id) => self.reveal_discussion(ctx, id),
            ClosePair => self.paired.close(&mut self.cx),
            DiscussNote(id) => {
                if self.panels.library.use_note(&mut self.cx, id) {
                    self.paired.close(&mut self.cx);
                    self.navigate(Section::Library);
                }
            }
            NoteDiscussion(file, sha, id) => {
                if let Some(turn) = self.cx.discussion_for(ctx, id)
                    && let Some(anchor) = turn.anchors.iter().find(|a|
                        matches!(&a.source, rd_core::Source::Text { file: current, sha: version, .. }
                            if current == &file && *version == sha))
                {
                    self.cx.paired = Some((
                        Some(id),
                        anchor.source.clone(),
                        anchor.excerpt.clone(),
                    ));
                    self.reveal_discussion(ctx, id);
                }
            }
            LocateDiscussion(id, index) => {
                if self.current() == Surface::Reader
                    && let Some(sha) = self.panels.reader.active_revision()
                    && let Some(turn) = self.cx.discussion_for(ctx, id)
                    && let Some(anchor) = turn.anchors.get(index)
                    && matches!(anchor.source, rd_core::Source::Pdf { sha: original, .. } if original == sha)
                {
                    self.cx.paired =
                        Some((Some(id), anchor.source.clone(), anchor.excerpt.clone()));
                    self.reveal_discussion(ctx, id);
                }
            }
            DiscussProject(goal) => {
                if self.need_project() {
                    self.close_settings();
                    self.navigate(Section::Projects);
                    self.panels
                        .research
                        .receive(DiscussProject(goal), &mut self.cx);
                }
            }
            OpenAgentChat => {
                self.close_settings();
                if self.need_project() {
                    self.navigate(Section::Projects);
                    self.panels.research.receive(OpenAgentChat, &mut self.cx);
                }
            }
            OpenLibraryChat => {
                self.assistant = false;
                self.narrow_inspector = false;
                self.navigate(Section::Library);
                self.panels.library.global_home();
            }
            OpenHarness { choice } => self.prepare_console(choice, ctx),
            FindIde { root } => self.find_ide(root, ctx),
            OpenIde { root, app } => {
                if !self.need_project() || self.handoff_busy() {
                    return;
                }
                if !self.cx.ides.iter().any(|ide| ide.app == app) {
                    self.cx.status(rd_core::tr!(
                        "Select an installed IDE again.",
                        "请重新选择已安装的 IDE。"
                    ));
                    return;
                }
                match tools::plan(
                    &self.cx,
                    tools::ToolTarget::CodeProject(root),
                    self.cx.scope(),
                ) {
                    Ok(plan) => self.offer_tool(plan, &app, false),
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
            LeaveProject => self.request_close(CloseTarget::LeaveProject, ctx),
            SwitchProject(id) => self.request_close(CloseTarget::Project(id), ctx),
            OpenVault => {
                self.close_settings();
                self.pick_folder(ctx)
            }
            Tab { open, .. } => {
                if Target::from_intent(&open).is_some() {
                    self.open(*open);
                }
            }
            OpenFile(_) | JumpText { .. } | OpenPdf { .. } => self.open(msg),
            VaultIndexed => self.refresh_chapter(),
            Explorer(target) => {
                if self.handoff_busy() {
                    return;
                }
                if let tools::ExplorerTarget::File(file) = &target
                    && file.root == self.cx.vault_id
                    && !self.allows_external_note(file)
                {
                    self.cx.status(tr!(
                        "This file is not linked to this project or library.",
                        "文件未关联到当前课题或文献库。"
                    ));
                    return;
                }
                let live = match &target {
                    tools::ExplorerTarget::Pdf(path, sha) if self.current() == Surface::Reader => {
                        self.panels.reader.open_source_file(path, *sha)
                    }
                    _ => None,
                };
                let result = match live {
                    Some(file) => tools::explorer_reader(&self.cx, file, ctx),
                    None => tools::explorer(&self.cx, target, ctx),
                };
                match result {
                    Ok(rx) => self.handoff_result = Some(rx),
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
            Handoff { target, scope } => {
                if matches!(
                    target,
                    tools::ToolTarget::CodeProject(_)
                        | tools::ToolTarget::CodeLocation { .. }
                        | tools::ToolTarget::ProjectFile(_)
                        | tools::ToolTarget::Reveal(_)
                ) && !self.need_project()
                {
                    return;
                }
                if let tools::ToolTarget::Note(file) = &target
                    && !self.allows_external_note(file)
                {
                    self.cx.status(rd_core::tr!(
                        "This note is not part of the current project",
                        "此笔记未归入当前课题"
                    ));
                    return;
                }
                if self.handoff_busy() {
                    return;
                }
                if let Err(error) = self.check_handoff_drafts(&target) {
                    self.cx.status(error.to_string());
                    return;
                }
                if matches!(
                    target,
                    tools::ToolTarget::ProjectFile(_) | tools::ToolTarget::Reveal(_)
                ) {
                    match tools::prepare_tree_file(&self.cx, target, scope, ctx) {
                        Ok(reply) => {
                            self.tree_file_request = Some(tools::TreeFileRequest {
                                reply,
                                activation: self.panels.lab.tree_activation(),
                                selection: self.panels.lab.current_file().cloned(),
                            })
                        }
                        Err(err) => self.cx.status(err.to_string()),
                    }
                    return;
                }
                let reader_source = match &target {
                    tools::ToolTarget::Pdf { path, sha } if self.current() == Surface::Reader => {
                        self.panels.reader.open_source_file(path, *sha)
                    }
                    _ => None,
                };
                let reader_origin = reader_source.is_some();
                let plan = if let Some(source) = reader_source {
                    tools::plan_reader_pdf(&self.cx, source, scope)
                } else {
                    tools::plan(&self.cx, target, scope)
                };
                match plan {
                    Ok(plan) => self.choose_tool(plan, None, reader_origin),
                    Err(e) => self.cx.status(e.to_string()),
                }
            }
            Save if self.settings_open => {}
            Save => self.panels.view(self.current()).receive(Save, &mut self.cx),
            Renamed { from, to, sha } => {
                if from.root != self.cx.vault_id
                    || to.root != self.cx.vault_id
                    || !self
                        .tabs
                        .items
                        .iter()
                        .any(|tab| matches!(tab,Target::File(f) if *f==from))
                    || !self
                        .cx
                        .vault
                        .as_ref()
                        .is_some_and(|v| matches!(v.join(&from.path).try_exists(), Ok(false)))
                    || !self
                        .cx
                        .roots
                        .read_text(&to)
                        .is_ok_and(|d| d.revision == Some(sha))
                {
                    return;
                }
                for tab in &mut self.tabs.items {
                    if let Target::File(file) = tab
                        && *file == from
                    {
                        *file = to.clone();
                    }
                }
                self.refresh_tab_titles();
                self.persist();
            }
            Saved(doc) => {
                self.cx
                    .status(rd_core::trf!("Saved · {}", "已保存 · {}", doc.file.path));
                self.panels.broadcast(Saved(doc), &mut self.cx);
            }
            ProjectPapers => {
                if self.need_project() {
                    self.navigate(Section::Projects);
                    self.panels.research.receive(ProjectPapers, &mut self.cx);
                }
            }
            Import | DropFiles(_) | Search(_) => {
                self.navigate(Section::Library);
                self.panels.library.receive(msg, &mut self.cx);
            }
            LinkPapers(_) if !self.need_project() => {}
            LinkPapers(_) | Refresh | IndexPage { .. } => {
                self.panels.library.receive(msg, &mut self.cx)
            }
            IndexPdf { .. } => self.panels.reader.receive(msg, &mut self.cx),
            Cite => {
                if self.need_project() {
                    self.open_picker(true);
                }
            }
            InsertEvidence(_) | InsertCitation(_) => {
                match self.panels.writing.clipboard_text(&self.cx, &msg) {
                    Ok(text) => {
                        ctx.copy_text(text);
                        self.cx.status(
                            rd_core::tr!("Copied to clipboard", "已复制到剪贴板").to_string(),
                        );
                    }
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
            Ask { query, sources } => {
                if !self.cx.has_project()
                    && sources.is_empty()
                    && (query.starts_with("/project") || query.starts_with("/create-project"))
                {
                    self.navigate(Section::Library);
                    self.panels.library.seed_project_command();
                    return;
                }
                // A single PDF excerpt is answered in the library when no project is open.
                if self.current() == Surface::Reader
                    && sources.len() == 1
                    && matches!(sources[0].source, rd_core::Source::Pdf { .. })
                {
                    let item = match sources.into_iter().next() {
                        Some(item) => item,
                        None => return,
                    };
                    self.assistant = false;
                    self.tabs.shell.right_open = true;
                    self.narrow_inspector = true;
                    if let Some(sha) = self.panels.reader.active_revision() {
                        let id = egui::Id::unique(("reader-dock-ai", sha));
                        ctx.data_mut(|data| {
                            data.insert_temp(id, crate::app::ReaderDock::Chat);
                        });
                    }
                    self.panels.library.ask_excerpt(&mut self.cx, query, item);
                    return;
                }
                if !self.cx.has_project()
                    && sources.len() == 1
                    && matches!(sources[0].source, rd_core::Source::Pdf { .. })
                {
                    let item = match sources.into_iter().next() {
                        Some(item) => item,
                        None => return,
                    };
                    self.assistant = false;
                    self.narrow_inspector = false;
                    self.navigate(Section::Library);
                    self.panels.library.ask_excerpt(&mut self.cx, query, item);
                    return;
                }
                if !self.need_project() {
                    return;
                }
                self.assistant = self.current() != Surface::Research;
                if self.assistant {
                    self.tabs.shell.right_open = true;
                    self.narrow_inspector = !self
                        .tabs
                        .shell
                        .layout(ctx.content_rect().width())
                        .show_right;
                }
                self.panels
                    .research
                    .receive(Ask { query, sources }, &mut self.cx);
            }
            NewProject => {
                self.navigate(Section::Projects);
                self.panels.research.receive(NewProject, &mut self.cx);
            }
            OpenDataSettings => self.open_settings(Some(settings::Page::ProjectFolders)),
            ProposeProject {
                scope,
                name,
                question,
            } => {
                if (scope.workspace_id, scope.project_id)
                    != (self.cx.workspace_id, self.cx.project_id)
                {
                    self.cx.status(rd_core::tr!(
                        "This proposal belongs to another project.",
                        "此提议属于其他课题"
                    ));
                    return;
                }
                if self.pending.is_some()
                    || self.popup.is_some()
                    || self.settings_open
                    || self.git_import.active()
                    || self.steward.active()
                    || self.chat_save.is_some()
                {
                    self.cx.status(rd_core::tr!(
                        "Finish the current review first.",
                        "请先完成当前审核"
                    ));
                    return;
                }
                self.navigate(Section::Projects);
                self.panels.research.receive(
                    Intent::ProposeProject {
                        scope,
                        name,
                        question,
                    },
                    &mut self.cx,
                );
            }
            Knowledge(request) => {
                if (request.scope.workspace_id, request.scope.project_id)
                    != (self.cx.workspace_id, self.cx.project_id)
                {
                    self.cx.status(rd_core::tr!(
                        "This request belongs to another project.",
                        "此请求属于其他课题"
                    ));
                    return;
                }
                if self.pending.is_some()
                    || self.popup.is_some()
                    || self.settings_open
                    || self.git_import.active()
                    || self.steward.active()
                    || self.chat_save.is_some()
                {
                    self.cx.status(rd_core::tr!(
                        "Finish the current review first.",
                        "请先完成当前审核"
                    ));
                    return;
                }
                self.steward.start(&mut self.cx, request);
                ctx.request_repaint();
            }
            ImportGit(paper) => {
                if paper.is_some() || self.need_project() {
                    self.git_import.open(&mut self.cx, paper);
                }
            }
            AttachCheckout(_) => {
                if self.need_project() {
                    self.navigate(Section::Code);
                    self.panels.lab.receive(msg, &mut self.cx);
                }
            }
            ReproducePaper(_) => {
                if self.need_project() {
                    self.navigate(Section::Experiments);
                    self.panels.lab.receive(msg, &mut self.cx);
                }
            }
            AttachProject => {
                if self.need_project() {
                    self.navigate(Section::Code);
                    self.panels.lab.receive(msg, &mut self.cx);
                }
            }
            ResearchRun {
                workspace,
                project,
                id,
                objective,
            } => {
                if !self.cx.has_project()
                    || (workspace, project) != (self.cx.workspace_id, self.cx.project_id)
                {
                    return;
                }
                let result = match objective {
                    Some(text) => self.panels.lab.improve_run(&mut self.cx, id, &text),
                    None => self.panels.lab.view_research_run(&mut self.cx, id),
                };
                match result {
                    Ok(()) => self.navigate(Section::Experiments),
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
            NewExperiment { .. } => {
                match self
                    .panels
                    .research
                    .offer_experiment(&mut self.cx, &mut self.panels.lab, msg)
                {
                    Ok(()) => self.navigate(Section::Experiments),
                    Err(error) => self.cx.status(error.to_string()),
                }
            }
            JumpRun { .. } => {
                if self.need_project() {
                    self.navigate(Section::Experiments);
                    self.panels.lab.receive(msg, &mut self.cx);
                }
            }
            Propose(change)
                if paper_report(&change.file, self.cx.vault_id) || self.need_project() =>
            {
                self.offer(change, None);
            }
            Propose(_) => {}
            ProposeChat { change, scope } => {
                if !self.cx.has_project()
                    || scope.workspace_id != self.cx.workspace_id
                    || scope.project_id != self.cx.project_id
                    || !scope
                        .revisions
                        .iter()
                        .any(|(file, rev)| file == &change.file && Some(*rev) == change.before)
                {
                    self.cx.status(tr!(
                        "The sources changed. Request a new proposal.",
                        "来源已变更，请重新生成建议。"
                    ));
                    return;
                }
                if self.pending.is_none() && self.chat_save.is_none() {
                    let Some(sources) = self.panels.research.chat_sources(&scope) else {
                        self.cx.status(tr!(
                            "Select the current suggestion.",
                            "请重新选择当前建议。"
                        ));
                        return;
                    };
                    self.offer_scoped(change, None, scope, Some(sources));
                    if self.pending.is_some() {
                        self.panels.research.chat_proposal_accepted();
                    }
                } else {
                    self.cx.status(tr!(
                        "Finish the current review first.",
                        "请先完成当前审核。"
                    ));
                }
            }
        }
    }
    pub(crate) fn allows_external_note(&self, file: &FileRef) -> bool {
        if file.root != self.cx.vault_id {
            return false;
        }
        if file.path.as_path().starts_with("论文写作") {
            return self.panels.writing.allows_chapter(&self.cx, file);
        }
        paper_report(file, self.cx.vault_id)
            || self.panels.library.allows_note(&self.cx, &file.path)
    }

    pub(crate) fn offer_tool(
        &mut self,
        plan: tools::ToolPlan,
        app: &tools::OpenApp,
        reader_origin: bool,
    ) {
        match plan.bind(app) {
            Ok(launch) => self.stage_tool(plan, launch, app.clone(), reader_origin),
            Err(e) => self.cx.status(e.to_string()),
        }
    }
    pub(crate) fn offer(&mut self, change: Change, then_close: Option<CloseTarget>) {
        self.offer_scoped(change, then_close, self.cx.scope(), None);
    }

    fn offer_scoped(
        &mut self,
        change: Change,
        then_close: Option<CloseTarget>,
        mut scope: Scope,
        chat: Option<crate::flow::research::agent::PatchSources>,
    ) {
        let file = &change.file;
        let allowed = if file.root == self.cx.vault_id
            && file.path.as_path().starts_with("论文写作")
        {
            self.panels.writing.allows_chapter(&self.cx, file)
        } else if file.root == self.cx.vault_id {
            self.panels.library.allows_save(&self.cx, &change)
        } else {
            self.cx.has_project() && self.cx.project_roots.iter().any(|(id, _)| *id == file.root)
        };
        if !allowed {
            self.cx.status(rd_core::tr!("Cannot save this file in the current library or project. Your draft is still available.", "无法在当前文献库或课题中保存此文件；草稿仍保留"));
            return;
        }
        if self.pending.is_some() || self.chat_save.is_some() {
            self.cx.status(rd_core::tr!(
                "Finish reviewing the current changes first",
                "请先完成当前改动的审核"
            ));
            return;
        }
        let before = match change.before {
            None => String::new(),
            Some(sha) => match self.cx.roots.read_text(&change.file) {
                Ok(doc) if doc.revision == Some(sha) => {
                    if !scope.revisions.iter().any(|(f, _)| f == &change.file) {
                        scope.revisions.push((change.file.clone(), sha));
                    }
                    doc.change(&doc.text).after
                }
                Ok(_) => {
                    self.cx.status(rd_core::tr!(
                        "The original file changed. Regenerate the diff.",
                        "原文件已有修改，请重新生成差异"
                    ));
                    return;
                }
                Err(e) => {
                    self.cx.status(e.to_string());
                    return;
                }
            },
        };
        let effect = Effect::Save(change);
        let id = self.cx.gate.stage(scope, effect.clone());
        self.pending = Some(Pending {
            id,
            action: Confirmation::Save {
                before,
                effect,
                then_close,
                chat,
            },
        });
    }
    pub(crate) fn action(&mut self, action: ShellAction, ctx: &egui::Context) {
        match action {
            ShellAction::Navigate(section) => self.navigate(section),
            ShellAction::Select(i) => {
                let Some(i) = self.tab_bar.index(i) else {
                    return;
                };
                // Selecting the visible tab must not replay the page or line that first opened it.
                if self.tabs.selected == Some(i) {
                    self.close_settings();
                } else if let Some(t) = self.tabs.items.get(i) {
                    let intent = t.open();
                    self.close_settings();
                    self.cx.emit(intent);
                }
            }
            ShellAction::Reveal(i) => {
                let Some(i) = self.tab_bar.index(i) else {
                    return;
                };
                let target = match self.tabs.items.get(i) {
                    Some(Target::File(file)) => tools::ExplorerTarget::File(file.clone()),
                    Some(Target::Pdf {
                        path,
                        sha: Some(sha),
                        ..
                    }) => tools::ExplorerTarget::Pdf(path.clone(), *sha),
                    Some(Target::Pdf { .. }) => {
                        self.cx.status(tr!(
                            "Reopen the verified PDF from the library.",
                            "请从文献库重新打开已校验的 PDF。"
                        ));
                        return;
                    }
                    None => return,
                };
                self.route(ctx, Intent::Explorer(target));
            }
            ShellAction::Close(i) => {
                if let Some(i) = self.tab_bar.index(i) {
                    self.request_close(CloseTarget::Tab(i), ctx);
                }
            }
            ShellAction::Study(tool) => self.cx.emit(Intent::StudyTool(tool)),
            ShellAction::NewTerminal => {
                if self.need_project() {
                    match self.terminal.new_tab(ctx, &self.cx) {
                        Ok(()) => self.show_project_terminal(),
                        Err(error) => self.cx.status(error.to_string()),
                    }
                }
            }
            ShellAction::Commands => self.popup = Some(Popup::Commands(Default::default())),
            ShellAction::Search => self.open_picker(false),
            ShellAction::Cite => self.cx.emit(Intent::Cite),
            ShellAction::ModelCenter => self.cx.emit(Intent::OpenSettings),
            ShellAction::Import => self.cx.emit(Intent::Import),
            ShellAction::Save => self.cx.emit(Intent::Save),
            ShellAction::ToggleAssistant => {
                if self.current() == Surface::Library && self.cx.section == Section::Library {
                    let open = !self.panels.library.chat_open();
                    self.panels.library.open_chat(open);
                    return;
                }
                if self.current() == Surface::Reader {
                    self.assistant = false;
                    self.tabs.shell.right_open = true;
                    self.narrow_inspector = true;
                    if let Some(sha) = self.panels.reader.active_revision() {
                        let id = egui::Id::unique(("reader-dock-ai", sha));
                        ctx.data_mut(|data| {
                            data.insert_temp(id, crate::app::ReaderDock::Chat);
                        });
                    }
                    return;
                }
                if !self.need_project() {
                    return;
                }
                self.assistant = !self.assistant;
                if self.assistant {
                    self.tabs.shell.right_open = true;
                    let width = ctx.content_rect().width();
                    if width < 1200. {
                        self.narrow_inspector = true;
                    }
                    if width < 960. {
                        self.tabs.shell.compact_open = false;
                    }
                }
            }
            ShellAction::Escape => {
                if self.popup.is_some() {
                    self.popup = None;
                } else if self.settings_open {
                    self.close_settings();
                } else if self.focus_chat {
                    self.focus_chat = false;
                    ctx.request_repaint();
                } else if !self.assistant
                    && self.current() == Surface::Library
                    && self.cx.section == Section::Library
                    && self.cx.paired.is_none()
                    && self.panels.library.graph_escape()
                {
                    self.narrow_inspector = false;
                    ctx.request_repaint();
                } else {
                    self.assistant = false;
                    self.narrow_inspector = false;
                }
            }
        }
    }
    pub(crate) fn close_target(&mut self, target: CloseTarget, ctx: &egui::Context) {
        if !matches!(target, CloseTarget::Tab(_)) && self.steward.saving() {
            self.cx.status(rd_core::tr!(
                "Wait for the note update to finish before switching or exiting.",
                "请等笔记更新完成再切换或退出"
            ));
            return;
        }
        if !matches!(target, CloseTarget::Tab(_)) && self.research_save_blocks_transition() {
            return;
        }
        if self.terminal.running()
            && !matches!(&target, CloseTarget::Tab(_) | CloseTarget::Quit)
            && !matches!(&target, CloseTarget::Project(id) if *id == self.cx.project_id)
        {
            self.popup = Some(Popup::LeaveTerminal(target));
            return;
        }
        match target {
            CloseTarget::Tab(i) => {
                let leaving = self.tabs.selected == Some(i) && self.current() == Surface::Reader;
                if let Some(Target::Pdf { path, sha, .. }) = self.tabs.items.get(i) {
                    self.panels.reader.close_pdf(path, *sha, &mut self.cx);
                }
                if leaving {
                    self.restore_panes();
                }
                if let Some(intent) = self.tabs.remove(i, &self.tab_bar) {
                    self.cx.emit(intent);
                }
                self.refresh_tab_titles();
                self.persist();
            }
            CloseTarget::Vault(path) => self.switch_vault(&path),
            CloseTarget::DataFolder(path) => {
                self.steward.cancel(&mut self.cx);
                self.persist();
                self.panels.lab.revoke_binding();
                if let Err(error) = self.cx.switch_data_folder(&path) {
                    self.cx.status(error.to_string());
                    return;
                }
                self.detach_views();
            }
            CloseTarget::Standalone => {
                self.persist();
                self.panels.lab.revoke_binding();
                self.steward.cancel(&mut self.cx);
                if let Err(error) = self.cx.use_standalone() {
                    self.cx.status(error.to_string());
                } else {
                    self.detach_views();
                }
            }
            CloseTarget::Quit if self.panels.lab.busy() || self.terminal.running() => {
                self.popup = Some(Popup::LiveJobs)
            }
            CloseTarget::Quit => {
                self.steward.cancel(&mut self.cx);
                self.persist();
                self.exiting = true;
                if !ctx.input(|input| input.viewport().close_requested()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            CloseTarget::Project(id) => {
                if id != self.cx.project_id && self.cx.projects.iter().any(|p| p.id == id) {
                    self.panels.lab.revoke_binding();
                }
                let previous = self.cx.project_id;
                self.cx.change_project(id);
                if previous != self.cx.project_id {
                    self.next_section = Some(Section::Projects);
                }
            }
            CloseTarget::LeaveProject => {
                let had_project = self.cx.has_project();
                if had_project {
                    self.panels.lab.revoke_binding();
                }
                self.cx.leave_project();
                if had_project && !self.cx.has_project() {
                    self.next_section = Some(Section::Library);
                }
            }
        }
    }
    fn pick_folder(&mut self, ctx: &egui::Context) {
        let sender = self.picker_tx.clone();
        let scope = self.cx.scope();
        self.vault_pick = Some(scope.clone());
        let ctx = ctx.clone();
        self.cx.runtime.spawn(async move {
            if let Some(folder) = rfd::AsyncFileDialog::new()
                .set_title(rd_core::tr!(
                    "Open a vault or create an empty folder",
                    "打开知识库或新建空文件夹"
                ))
                .set_can_create_directories(true)
                .pick_folder()
                .await
            {
                let _ = sender.send((scope, folder.path().to_owned()));
                ctx.request_repaint();
            }
        });
    }
    pub(crate) fn switch_vault(&mut self, path: &Path) {
        self.persist();
        self.panels.lab.revoke_binding();
        self.steward.cancel(&mut self.cx);
        if let Err(e) = self.cx.bind_vault(path) {
            self.cx.status(e.to_string());
            return;
        }
        self.detach_views();
    }

    fn detach_views(&mut self) {
        self.steward.cancel(&mut self.cx);
        // The execution lanes belong to the application, not the selected project.
        let lab = std::mem::take(&mut self.panels.lab);
        let mut research = std::mem::take(&mut self.panels.research);
        research.detach_workspace(&mut self.cx);
        self.panels.reader.deactivate(&mut self.cx);
        self.panels = Panels {
            lab,
            research,
            ..Panels::default()
        };
    }
    pub(crate) fn open_picker(&mut self, cite: bool) {
        self.popup = Some(Popup::Find {
            cite,
            query: String::new(),
            focus: true,
        });
    }
}
