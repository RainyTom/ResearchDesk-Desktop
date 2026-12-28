//! Tab snapshots are a closed set of navigation targets, not serialized actions.
use crate::{
    desk::Intent,
    ui::shell::{Section, Shell},
};
use rd_core::{FileRef, Rect10000, Revision, RootId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Target {
    File(FileRef),
    Pdf {
        path: PathBuf,
        sha: Option<Revision>,
        page: Option<u32>,
        boxes: Vec<Rect10000>,
    },
}
impl Target {
    pub fn from_intent(action: &Intent) -> Option<Self> {
        match action {
            Intent::OpenFile(file) | Intent::JumpText { file, .. } => {
                Some(Self::File(file.clone()))
            }
            Intent::OpenPdf {
                path,
                sha,
                page,
                boxes,
            } => Some(Self::Pdf {
                path: path.clone(),
                sha: *sha,
                page: *page,
                boxes: boxes.clone(),
            }),
            _ => None,
        }
    }
    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(a), Self::File(b)) => a == b,
            (
                Self::Pdf {
                    path: a, sha: x, ..
                },
                Self::Pdf {
                    path: b, sha: y, ..
                },
            ) => a == b && (x.is_none() || y.is_none() || x == y),
            _ => false,
        }
    }
    pub fn open(&self) -> Intent {
        match self {
            Self::File(file) => Intent::OpenFile(file.clone()),
            Self::Pdf {
                path,
                sha,
                page,
                boxes,
            } => Intent::OpenPdf {
                path: path.clone(),
                sha: *sha,
                page: *page,
                boxes: boxes.clone(),
            },
        }
    }
    pub fn title(&self, desk: &crate::desk::Desk) -> String {
        let path = match self {
            Self::File(f) => f.path.as_path(),
            Self::Pdf { path, sha, .. } => {
                let title = crate::flow::reader::title(desk, path, *sha);
                if sha.is_some_and(|digest| title == digest.to_string()) {
                    return rd_core::tr!("Paper · PDF", "论文 · PDF").to_owned();
                }
                return title;
            }
        };
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Tabs {
    pub items: Vec<Target>,
    pub selected: Option<usize>,
    pub shell: Shell,
}
/// Publication reports are part of the library, even when they carry a topic tag.
pub(crate) fn paper_report(file: &FileRef, vault: RootId) -> bool {
    file.root == vault
        && file.path.as_path().starts_with("论文精读")
        && rd_library::is_note(&file.path)
}

/// A view of the retained tabs, shared by the title bar, shortcuts and command palette.
#[derive(Default)]
pub(crate) struct VisibleTabs {
    pub labels: Vec<String>,
    indices: Vec<usize>,
}

impl VisibleTabs {
    pub fn refresh(&mut self, tabs: &Tabs, cx: &crate::desk::Desk) {
        let library = cx.section == Section::Library;
        self.indices.clear();
        self.labels.clear();
        for (index, target) in tabs.items.iter().enumerate() {
            let visible = match target {
                Target::File(file) => paper_report(file, cx.vault_id) == library,
                Target::Pdf { path, sha, .. } => library || tabs.selected == Some(index)
                    || cx.papers.iter().any(|p| p.projects.contains(&cx.project_id)
                        && sha.map_or_else(|| p.pdf.as_ref() == Some(path), |s| p.sha == Some(s))),
            };
            if visible {
                self.indices.push(index);
                self.labels.push(target.title(cx));
            }
        }
    }

    pub fn index(&self, position: usize) -> Option<usize> {
        self.indices.get(position).copied()
    }

    pub fn selected(&self, index: Option<usize>) -> Option<usize> {
        self.indices.binary_search(&index?).ok()
    }
}

impl Tabs {
    pub(crate) fn retain_library(&mut self, vault: RootId) {
        let (mut index, mut kept, mut selected) = (0, 0, None);
        self.items.retain(|target| {
            let keep = match target {
                Target::Pdf { .. } => true,
                Target::File(file) => paper_report(file, vault),
            };
            if keep {
                if self.selected == Some(index) {
                    selected = Some(kept);
                }
                kept += 1;
            }
            index += 1;
            keep
        });
        self.selected = selected;
        if !matches!(self.shell.section, Section::Library | Section::Projects) {
            self.shell.section = Section::Library;
        }
    }

    pub fn active(&self) -> Option<&Target> {
        self.selected.and_then(|i| self.items.get(i))
    }
    pub fn remember(&mut self, target: Target) {
        let index = if let Some(i) = self.items.iter().position(|v| v.matches(&target)) {
            self.items[i] = target;
            i
        } else {
            self.items.push(target);
            self.items.len() - 1
        };
        self.selected = Some(index);
    }
    pub fn remove(&mut self, index: usize, visible: &VisibleTabs) -> Option<Intent> {
        if index >= self.items.len() {
            return None;
        }
        self.items.remove(index);
        let selected = self.selected?;
        if index != selected {
            self.selected = Some(if selected > index {
                selected - 1
            } else {
                selected
            });
            return None;
        }
        self.selected = None;
        let neighbor = visible.selected(Some(index)).and_then(|slot| {
            visible.index(slot + 1).map(|i| i - 1)
                .or_else(|| slot.checked_sub(1).and_then(|i| visible.index(i)))
        });
        Some(neighbor.and_then(|i| self.items.get(i)).map_or(Intent::Navigate(self.shell.section), Target::open))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_a_library_report_never_opens_the_hidden_project_tab_between_two_reports() -> rd_core::Result<()> {
        let tmp = tempfile::Builder::new().prefix("rd-tab-scope-").tempdir()?;
        let mut cx = crate::desk::Desk::new(rd_store::Store::open(&tmp.path().join("store"))?, tokio::runtime::Handle::current())?;
        let project = cx.add_project("Graph".into());
        cx.change_project(project);
        let mut tabs = Tabs::default();
        for name in ["论文精读/甲.md", "研究想法/课题草稿.md", "论文精读/乙.md"] {
            tabs.remember(Target::File(FileRef { root: cx.vault_id, path: rd_core::RelPath::new(name)? }));
        }
        let mut bar = VisibleTabs::default();
        cx.section = Section::Library;
        tabs.shell.section = cx.section;
        tabs.selected = Some(0);
        bar.refresh(&tabs, &cx);
        assert_eq!(bar.labels, ["甲.md", "乙.md"]);
        assert_eq!(bar.index(1), Some(2));
        assert!(matches!(tabs.remove(0, &bar), Some(Intent::OpenFile(f)) if f.path.as_path().ends_with("乙.md")));
        bar.refresh(&tabs, &cx);
        tabs.selected = Some(1);
        assert!(matches!(tabs.remove(1, &bar), Some(Intent::Navigate(Section::Library))));
        cx.section = Section::Projects;
        bar.refresh(&tabs, &cx);
        assert_eq!(bar.labels, ["课题草稿.md"]);
        Ok(())
    }

    #[test]
    fn library_restore_cannot_reopen_a_private_tab() {
        let vault = RootId::new();
        let file = |root, name| {
            Target::File(FileRef {
                root,
                path: rd_core::RelPath::new(name).unwrap(),
            })
        };
        let report = file(vault, "论文精读/检索.md");
        let note = file(vault, "研究概念/待核对.md");
        let source = file(RootId::new(), "src/main.rs");
        let pdf = Target::Pdf {
            path: PathBuf::from("附录.pdf"),
            sha: None,
            page: Some(2),
            boxes: Vec::new(),
        };
        let mut tabs = Tabs {
            items: vec![note.clone(), report.clone(), source.clone(), pdf.clone()],
            selected: Some(3),
            ..Tabs::default()
        };
        tabs.shell.section = Section::Code;
        tabs.retain_library(vault);
        assert_eq!(tabs.items, [report, pdf.clone()]);
        assert_eq!(tabs.active(), Some(&pdf));
        assert_eq!(tabs.shell.section, Section::Library);
        tabs.remember(source);
        tabs.retain_library(vault);
        assert!(tabs.active().is_none());
    }
}
