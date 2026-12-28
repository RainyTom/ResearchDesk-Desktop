//! Project membership and authorization for external handoffs.
use super::reader::SourceFile;
use crate::desk::Desk;
use rd_core::{DeskError, ProjectId, Result, Revision, RootId, Scope, Source, tr, trf};
use rd_platform::{ExplorerItem, ExplorerPlan, Permit, ToolLaunch};
pub use rd_platform::{OpenAdapter, OpenApp, ToolPlan, ToolTarget};
use rd_store::Table;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};

fn check_scope(cx: &Desk, scope: &Scope) -> Result<()> {
    if (scope.workspace_id, scope.project_id) != (cx.workspace_id, cx.project_id) {
        return Err(DeskError::Denied(
            tr!(
                "The project changed. Select the handoff target again.",
                "课题已切换，请重新选择交接目标"
            )
            .into(),
        ));
    }
    Ok(())
}

fn project_folder(cx: &Desk, root: RootId) -> Option<&Path> {
    cx.project_roots
        .iter()
        .find(|(id, _)| *id == root)
        .map(|(_, p)| p.as_path())
}

fn note_folder<'a>(cx: &'a Desk, file: &rd_core::FileRef) -> Option<&'a Path> {
    cx.vault.as_deref().filter(|_| {
        crate::tabs::paper_report(file, cx.vault_id)
            || (cx.has_project() && file.root == cx.vault_id && rd_library::is_note(&file.path))
    })
}

fn attachment<'a>(cx: &'a Desk, target: &ToolTarget, scope: &Scope) -> Result<&'a Path> {
    check_scope(cx, scope)?;
    let folder = match target {
        ToolTarget::Note(file) => note_folder(cx, file),
        ToolTarget::CodeLocation { file, .. }
        | ToolTarget::ProjectFile(file)
        | ToolTarget::Reveal(file)
            if cx.has_project() && rd_lab::source_allowed(&file.path) =>
        {
            project_folder(cx, file.root)
        }
        ToolTarget::CodeProject(root) if cx.has_project() => project_folder(cx, *root),
        _ => None,
    };
    folder.ok_or_else(|| DeskError::Denied(tr!("The target is outside the current vault’s note folders and this project’s linked code folders", "目标不在当前知识库的笔记目录或本课题已关联的工程中").into()))
}

/// Check the same catalog path and version again before an approved handoff.
pub(crate) fn check_pdf_catalog(cx: &Desk, path: &Path, sha: Revision) -> Result<()> {
    let archived = path == cx.store.object_path(sha);
    let known =
        cx.papers.iter().any(|paper| {
            paper.sha == Some(sha) && (archived || paper.pdf.as_deref() == Some(path))
        }) || (archived
            && cx.evidence.iter().any(
                |item| matches!(&item.source, Source::Pdf { sha: source, .. } if *source == sha),
            ));
    if !known {
        return Err(DeskError::Denied(tr!("This PDF version is not linked. Open and verify the original in ResearchDesk first.", "未绑定此 PDF 版本；请先在研舟打开并核对原文").into()));
    }
    Ok(())
}

/// Freeze an exact displayed revision or an attached project. A PDF needs a catalog path/digest
/// pair or an exact immutable object associated with the current catalog or the project's evidence.
pub fn plan(cx: &Desk, target: ToolTarget, mut scope: Scope) -> Result<ToolPlan> {
    if let ToolTarget::Pdf { path, sha } = &target {
        check_scope(cx, &scope)?;
        check_pdf_catalog(cx, path, *sha)?;
        return target.prepare(&cx.roots, scope);
    }
    let folder = attachment(cx, &target, &scope)?;
    if let ToolTarget::CodeLocation { file, sha, .. } = &target
        && scope.revisions.is_empty()
    {
        scope.revisions.push((file.clone(), *sha));
    }
    let plan = target.prepare(&cx.roots, scope)?;
    check_folder(folder, &plan)?;
    Ok(plan)
}

pub(crate) struct TreeFileRequest {
    pub reply: Receiver<Result<ToolPlan>>,
    /// Distinguishes root activations, even A → B → A with no selected file.
    pub activation: u64,
    /// A context-menu item need not be the active editor. Do not retarget a delayed result.
    pub selection: Option<rd_core::FileRef>,
}

/// Hash the pinned file off the UI thread. A result is not permission to open it.
pub(crate) fn prepare_tree_file(
    cx: &Desk,
    target: ToolTarget,
    scope: Scope,
    ctx: &egui::Context,
) -> Result<Receiver<Result<ToolPlan>>> {
    let folder = attachment(cx, &target, &scope)?.to_owned();
    let roots = cx.roots.clone();
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    cx.runtime.spawn_blocking(move || {
        let result = target.prepare(&roots, scope).and_then(|plan| {
            check_folder(&folder, &plan)?;
            Ok(plan)
        });
        if tx.send(result).is_ok() {
            ctx.request_repaint();
        }
    });
    Ok(rx)
}

/// Recheck live project membership before offering or consuming an approval, without disk I/O.
pub(crate) fn check_attachment(cx: &Desk, plan: &ToolPlan) -> Result<()> {
    plan.check_registry(&cx.roots)?;
    check_folder(attachment(cx, plan.target(), plan.scope())?, plan)
}

fn check_folder(folder: &Path, plan: &ToolPlan) -> Result<()> {
    let matches = match plan.target().file() {
        Some(file) => plan
            .path()
            .strip_prefix(folder)
            .is_ok_and(|p| p == file.path.as_path()),
        None => plan.path() == folder,
    };
    if !matches {
        return Err(DeskError::Conflict(
            tr!(
                "The linked folder changed. Link the original folder again.",
                "关联目录已变化，请重新绑定原目录"
            )
            .into(),
        ));
    }
    Ok(())
}

fn check_reader(cx: &Desk, file: &SourceFile, scope: &Scope) -> Result<()> {
    check_scope(cx, scope)?;
    if !file.authorizes(scope, &file.path, file.doc.sha) {
        return Err(DeskError::Denied(
            tr!(
                "The original is outside the current workspace or project. Reopen it.",
                "阅读原件不在当前工作区或课题，请重新打开"
            )
            .into(),
        ));
    }
    Ok(())
}

/// Use the actual open reader file, including an immutable object or a generated proof.
pub(crate) fn plan_reader_pdf(cx: &Desk, file: &SourceFile, scope: Scope) -> Result<ToolPlan> {
    check_reader(cx, file, &scope)?;
    ToolTarget::Pdf {
        path: file.path.clone(),
        sha: file.doc.sha,
    }
    .prepare(&cx.roots, scope)
}

/// A context-menu request, never a program, a command string or a file activation.
#[derive(Clone, Debug)]
pub enum ExplorerTarget {
    Paper(rd_core::PaperId),
    Implementation(rd_core::PaperId),
    Project(ProjectId),
    ProjectPath(ProjectId, PathBuf),
    File(rd_core::FileRef),
    Folder(RootId, Option<rd_core::RelPath>),
    Pdf(PathBuf, Revision),
}

fn outside_explorer_scope() -> DeskError {
    DeskError::Denied(
        tr!(
            "Select a linked item in this workspace or the current project.",
            "请在当前工作区或课题中选择已关联的文件或目录。"
        )
        .into(),
    )
}

fn project_location(cx: &Desk, id: ProjectId, requested: Option<&Path>) -> Result<ExplorerPlan> {
    if !cx.projects.iter().any(|project| project.id == id) {
        return Err(outside_explorer_scope());
    }
    let key = format!("{}/{id}", cx.workspace_key());
    let prefs = cx
        .store
        .get::<super::research::Project>(Table::Session, &key, "research")?;
    let saved = prefs.as_ref().map(|project| &project.locations);
    let scope = Scope::new(cx.workspace_id, id);
    if let Some(path) = requested {
        let listed = saved.is_some_and(|locations| {
            [
                &locations.root,
                &locations.code,
                &locations.writing,
                &locations.baselines,
                &locations.datasets,
                &locations.results,
                &locations.plots,
            ]
            .iter()
            .any(|value| value.as_os_str() == path.as_os_str())
                || locations
                    .custom_paths()
                    .iter()
                    .any(|value| value.as_os_str() == path.as_os_str())
        });
        if path.as_os_str().is_empty() || !listed {
            return Err(DeskError::Denied(
                tr!(
                    "Save this project location before showing it in File Explorer.",
                    "请先保存该课题目录，再在文件资源管理器中打开。"
                )
                .into(),
            ));
        }
        return ExplorerItem::Project(path).approve(&cx.gate, &cx.roots, scope);
    }
    if let Some(saved) = saved
        && !saved.root.as_os_str().is_empty()
    {
        return ExplorerItem::Project(&saved.root).approve(&cx.gate, &cx.roots, scope);
    }
    // A legacy project may have only a linked code folder. Never borrow another project's tree.
    if id == cx.project_id
        && let Some((root, base)) = cx.project_roots.first()
    {
        return ExplorerItem::Folder(*root, base, None).approve(&cx.gate, &cx.roots, scope);
    }
    let bindings = cx.store.list::<super::lab::Binding>(Table::Root, &key)?;
    let binding = bindings.first().ok_or_else(|| {
        DeskError::Missing(
            tr!(
                "Set a project folder or link a code folder first.",
                "请先设置课题目录或挂接工程目录。"
            )
            .into(),
        )
    })?;
    ExplorerItem::Project(&binding.path).approve(&cx.gate, &cx.roots, scope)
}

fn explorer_plan(cx: &Desk, target: ExplorerTarget) -> Result<ExplorerPlan> {
    let approve = |item: ExplorerItem<'_>| item.approve(&cx.gate, &cx.roots, cx.scope());
    match target {
        ExplorerTarget::Project(id) => project_location(cx, id, None),
        ExplorerTarget::ProjectPath(id, path) => project_location(cx, id, Some(&path)),
        ExplorerTarget::Implementation(id) => {
            let path = super::baselines::code(cx, id)?
                .and_then(|v| v.checkout)
                .ok_or_else(outside_explorer_scope)?;
            let path = super::baselines::check_folder(cx, &path)?;
            approve(ExplorerItem::Project(&path))
        }
        ExplorerTarget::Paper(id) => {
            let paper = cx
                .papers
                .iter()
                .find(|paper| paper.id == id)
                .ok_or_else(outside_explorer_scope)?;
            if let (Some(path), Some(sha)) = (&paper.pdf, paper.sha) {
                match approve(ExplorerItem::Pdf(path, sha)) {
                    Err(DeskError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                    result => return result,
                }
            }
            let report = paper.report.as_ref().ok_or_else(|| {
                DeskError::Missing(
                    tr!(
                        "Link the original PDF or a reading report first.",
                        "请先关联论文原文或精读报告。"
                    )
                    .into(),
                )
            })?;
            if !crate::tabs::paper_report(report, cx.vault_id) {
                return Err(outside_explorer_scope());
            }
            let base = cx.vault.as_deref().ok_or_else(outside_explorer_scope)?;
            approve(ExplorerItem::File(report, base))
        }
        ExplorerTarget::Pdf(path, sha) => {
            check_pdf_catalog(cx, &path, sha)?;
            approve(ExplorerItem::Pdf(&path, sha))
        }
        ExplorerTarget::File(file) => {
            // The controller also checks the live note/manuscript panel's project membership.
            let base = if file.root == cx.vault_id {
                note_folder(cx, &file)
            } else if cx.has_project() && rd_lab::source_allowed(&file.path) {
                project_folder(cx, file.root)
            } else {
                None
            };
            approve(ExplorerItem::File(
                &file,
                base.ok_or_else(outside_explorer_scope)?,
            ))
        }
        ExplorerTarget::Folder(root, part) => {
            if !cx.has_project() {
                return Err(outside_explorer_scope());
            }
            let base = if root == cx.vault_id {
                cx.vault.as_deref().filter(|_| {
                    part.as_ref().is_some_and(|path| {
                        rd_library::NOTE_DIRS[1..]
                            .iter()
                            .any(|dir| path.as_path() == Path::new(dir))
                    })
                })
            } else {
                project_folder(cx, root)
                    .filter(|_| part.as_ref().is_none_or(rd_lab::source_allowed))
            };
            approve(ExplorerItem::Folder(
                root,
                base.ok_or_else(outside_explorer_scope)?,
                part.as_ref(),
            ))
        }
    }
}

fn start_explorer(cx: &Desk, plan: ExplorerPlan, ctx: &egui::Context) -> Receiver<Result<String>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let ctx = ctx.clone();
    cx.runtime.spawn_blocking(move || {
        let message = trf!(
            "File Explorer: {}",
            "文件资源管理器：{}",
            plan.path().display()
        );
        if tx.send(plan.show().map(|()| message)).is_ok() {
            ctx.request_repaint();
        }
    });
    rx
}

/// Only the explicit Explorer menu action grants this exact, one-shot navigation.
pub(crate) fn explorer(
    cx: &Desk,
    target: ExplorerTarget,
    ctx: &egui::Context,
) -> Result<Receiver<Result<String>>> {
    Ok(start_explorer(cx, explorer_plan(cx, target)?, ctx))
}

/// Authorize the exact live reader version, including a generated proof outside the catalog.
pub(crate) fn explorer_reader(
    cx: &Desk,
    file: &SourceFile,
    ctx: &egui::Context,
) -> Result<Receiver<Result<String>>> {
    let scope = cx.scope();
    check_reader(cx, file, &scope)?;
    let plan = ExplorerItem::Pdf(&file.path, file.doc.sha).approve(&cx.gate, &cx.roots, scope)?;
    Ok(start_explorer(cx, plan, ctx))
}

pub(crate) struct Handoff {
    pub plan: ToolPlan,
    pub launch: ToolLaunch,
    pub reader_origin: bool,
}

impl Handoff {
    /// Only explicit approval reaches this worker; a switched session drops its receiver.
    pub fn start(
        self,
        cx: &Desk,
        ctx: &egui::Context,
        permit: Permit,
        live: Option<&SourceFile>,
    ) -> Result<Receiver<Result<String>>> {
        if let ToolTarget::Pdf { path, sha } = self.plan.target() {
            let scope = self.plan.scope();
            check_scope(cx, scope)?;
            if self.reader_origin {
                if !live.is_some_and(|file| file.authorizes(scope, path, *sha)) {
                    return Err(DeskError::Denied(
                        tr!(
                            "The original was closed or changed. Select the handoff target again.",
                            "阅读原件已关闭或变更，请重新选择交接目标"
                        )
                        .into(),
                    ));
                }
            } else {
                check_pdf_catalog(cx, path, *sha)?;
            }
        } else {
            check_attachment(cx, &self.plan)?;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            let label = self.launch.label().to_owned();
            let result = self
                .launch
                .handoff(permit)
                .map(|()| trf!("Sent to {label}", "已交给 {label}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::PaperInfo;
    use rd_core::{Decision, PaperId};
    use rd_store::Store;
    use std::fs;

    #[test]
    fn explorer_only_accepts_saved_locations_for_listed_projects() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-case-").tempdir()?;
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let mut cx = Desk::new(
            Store::open(&temp.path().join("store"))?,
            runtime.handle().clone(),
        )?;
        let id = cx.add_project("Project".into());
        let other = cx.add_project("Other".into());
        let root = temp.path().join("项目");
        let plots = root.join("绘图");
        fs::create_dir_all(&plots)?;
        fs::create_dir(root.join("not linked"))?;
        let mut project = crate::flow::research::Project::default();
        project.locations.root = root.clone();
        project.locations.plots = plots.clone();
        cx.store.put(
            Table::Session,
            &format!("{}/{id}", cx.workspace_key()),
            "research",
            &project,
        )?;
        assert_eq!(
            explorer_plan(&cx, ExplorerTarget::Project(id))?.path(),
            root
        );
        let role = |id, path| explorer_plan(&cx, ExplorerTarget::ProjectPath(id, path));
        assert_eq!(role(id, plots.clone())?.path(), plots);
        assert!(role(id, root.join("not linked")).is_err());
        assert!(role(id, PathBuf::new()).is_err());
        assert!(role(other, plots.clone()).is_err());
        cx.projects.retain(|p| p.id != id);
        assert!(explorer_plan(&cx, ExplorerTarget::ProjectPath(id, plots)).is_err());
        Ok(())
    }

    #[test]
    fn explorer_uses_catalog_pdf_first_then_the_linked_report() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-case-").tempdir()?;
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let mut cx = Desk::new(
            Store::open(&temp.path().join("store"))?,
            runtime.handle().clone(),
        )?;
        let vault = temp.path().join("知识库");
        fs::create_dir_all(vault.join("论文精读"))?;
        cx.bind_vault(&vault)?;
        let report = rd_core::FileRef {
            root: cx.vault_id,
            path: rd_core::RelPath::new("论文精读/报告.md")?,
        };
        let report_path = vault.join(&report.path);
        fs::write(&report_path, "report")?;
        let path = temp.path().join("paper.pdf");
        let bytes = b"%PDF-1.7\nsample";
        fs::write(&path, bytes)?;
        let sha = Revision::of(bytes);
        let id = PaperId::new();
        cx.papers.push(PaperInfo {
            id,
            title: "Paper".into(),
            key: "paper".into(),
            bibtex: String::new(),
            report: Some(report),
            pdf: Some(path.clone()),
            sha: Some(sha),
            projects: vec![],
        });
        assert_eq!(explorer_plan(&cx, ExplorerTarget::Paper(id))?.path(), path);
        assert!(explorer_plan(&cx, ExplorerTarget::Paper(PaperId::new())).is_err());
        assert!(
            explorer_plan(&cx, ExplorerTarget::Pdf(path.clone(), Revision::of(b"old"))).is_err()
        );
        let copy = temp.path().join("other.pdf");
        fs::write(&copy, bytes)?;
        assert!(explorer_plan(&cx, ExplorerTarget::Pdf(copy, sha)).is_err());
        cx.papers[0].pdf = None;
        assert_eq!(
            explorer_plan(&cx, ExplorerTarget::Paper(id))?.path(),
            report_path
        );
        Ok(())
    }

    #[test]
    fn explorer_rejects_other_project_files_and_excluded_subtrees() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-case-").tempdir()?;
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let mut cx = Desk::new(
            Store::open(&temp.path().join("store"))?,
            runtime.handle().clone(),
        )?;
        let id = cx.add_project("Code".into());
        cx.change_project(id);
        let base = temp.path().join("code");
        fs::create_dir_all(base.join("secrets"))?;
        fs::write(base.join("source.rs"), b"fn main() {}")?;
        let root = rd_core::RootId::new();
        cx.roots
            .register(root, &base, rd_platform::RootKind::Project)?;
        let file = rd_core::FileRef {
            root,
            path: rd_core::RelPath::new("source.rs")?,
        };
        assert!(explorer_plan(&cx, ExplorerTarget::File(file.clone())).is_err());
        cx.project_roots.push((root, base.clone()));
        assert_eq!(
            explorer_plan(&cx, ExplorerTarget::Project(id))?.path(),
            base
        );
        assert_eq!(
            explorer_plan(&cx, ExplorerTarget::File(file.clone()))?.path(),
            base.join("source.rs")
        );
        let private = rd_core::RelPath::new("secrets")?;
        assert!(explorer_plan(&cx, ExplorerTarget::Folder(root, Some(private))).is_err());
        cx.leave_project();
        assert!(explorer_plan(&cx, ExplorerTarget::File(file)).is_err());
        Ok(())
    }

    #[test]
    fn pending_reveal_rejects_relinked_folder_even_with_same_root_id() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-reveal-").tempdir()?;
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let mut cx = Desk::new(
            Store::open(&temp.path().join("store"))?,
            runtime.handle().clone(),
        )?;
        let project = cx.add_project("Research".into());
        cx.change_project(project);
        let folder = temp.path().join("code");
        fs::create_dir(&folder)?;
        fs::write(folder.join("sample.bin"), [0xff, 0])?;
        let root = rd_core::RootId::new();
        cx.roots
            .register(root, &folder, rd_platform::RootKind::Project)?;
        cx.project_roots.push((root, folder));
        let file = rd_core::FileRef {
            root,
            path: rd_core::RelPath::new("sample.bin")?,
        };
        let ctx = egui::Context::default();
        let rx = prepare_tree_file(&cx, ToolTarget::Reveal(file), cx.scope(), &ctx)?;
        let plan = rx.recv().expect("reveal preparation worker")?;
        check_attachment(&cx, &plan)?;
        let launch = plan.bind(&OpenApp::System)?;
        let id = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
        let permit = cx.gate.decide(id, Decision::Approve)?.unwrap();
        cx.project_roots[0].1 = temp.path().join("other");
        let request = Handoff {
            plan,
            launch,
            reader_origin: false,
        };
        assert!(matches!(
            request.start(&cx, &ctx, permit, None),
            Err(DeskError::Conflict(_))
        ));
        Ok(())
    }

    #[test]
    fn approved_pdf_must_still_have_its_original_authorization() -> Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("rd-catalog-handoff-")
            .tempdir()?;
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let mut cx = Desk::new(
            Store::open(&temp.path().join("数据"))?,
            runtime.handle().clone(),
        )?;
        let path = temp.path().join("原文.pdf");
        let bytes = b"%PDF-1.7\nsynthetic";
        fs::write(&path, bytes)?;
        let sha = Revision::of(bytes);
        cx.papers.push(PaperInfo {
            id: PaperId::new(),
            title: "fixture".into(),
            key: "fixture".into(),
            bibtex: String::new(),
            report: None,
            pdf: Some(path.clone()),
            sha: Some(sha),
            projects: vec![cx.project_id],
        });
        let exe = temp.path().join("Viewer.exe");
        // Non-executable even if the authorization check regresses.
        fs::write(&exe, b"not an executable")?;
        let app = OpenApp::Program {
            exe,
            adapter: OpenAdapter::File,
        };
        for reader_origin in [true, false] {
            let plan = plan(
                &cx,
                ToolTarget::Pdf {
                    path: path.clone(),
                    sha,
                },
                cx.scope(),
            )?;
            let launch = plan.bind(&app)?;
            let id = cx.gate.stage(plan.scope().clone(), launch.effect().clone());
            let permit = cx.gate.decide(id, Decision::Approve)?.unwrap();
            if !reader_origin {
                cx.papers.clear();
            }
            // A missing reader must not silently fall back to the catalog, even when it matches.
            let handoff = Handoff {
                plan,
                launch,
                reader_origin,
            };
            assert!(matches!(
                handoff.start(&cx, &egui::Context::default(), permit, None),
                Err(DeskError::Denied(_))
            ));
        }
        Ok(())
    }
}
