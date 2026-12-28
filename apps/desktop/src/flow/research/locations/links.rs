//! A logical link never registers a filesystem root. Only descriptions can enter guidance.
use super::Locations;
use crate::flow::research::folder_defaults::ROLES;
use rd_core::{tr, DeskError, RelPath, Result};
use rd_platform::Roots;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Folder {
    Role(usize),
    Custom(usize),
    New,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Details {
    pub label: String,
    pub purpose: String,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Link {
    pub relative: String,
    pub label: String,
    pub purpose: String,
}

pub(crate) fn role(index: usize) -> &'static str {
    tr!(ROLES[index].0, ROLES[index].1)
}

pub(crate) fn suggested_purpose(index: usize) -> &'static str {
    match index {
        0 => tr!(
            "Source code, dependencies and evaluation scripts",
            "源代码、依赖与评测脚本"
        ),
        1 => tr!("Manuscript chapters and bibliography", "论文章节与参考文献"),
        2 => tr!(
            "Reference implementations and reproduction protocols",
            "对照实现与复现实验方案"
        ),
        3 => tr!(
            "Input data, preparation and splits",
            "输入数据、预处理与划分"
        ),
        4 => tr!(
            "Original measurements and run logs",
            "实验原始测量值与运行日志"
        ),
        _ => tr!("Processed series used in figures", "绘图用的整理后数据"),
    }
}

pub(crate) fn child(relative: &str) -> Result<RelPath> {
    if relative.split(['/', '\\']).any(|part| part.trim() != part) {
        return Err(DeskError::Invalid(
            tr!(
                "Remove spaces at the edges of folder names.",
                "目录名首尾不能有空格。"
            )
            .into(),
        ));
    }
    RelPath::new(relative)
}

fn safe_text(label: &str, purpose: &str) -> Result<()> {
    if label.trim().is_empty()
        || label.chars().count() > 64
        || purpose.chars().count() > 320
        || [label, purpose].iter().any(|text| {
            text.trim() != *text
                || text.contains(['/', '\\'])
                || text.chars().any(|c| {
                    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
        })
    {
        return Err(DeskError::Invalid(tr!(
            "Use a name (1–64 characters) and a short purpose (up to 320). Omit paths, line breaks and outer spaces.",
            "请填写名称（1–64 字）和简短用途（最多 320 字），不要包含路径、换行或首尾空格。"
        ).into()));
    }
    rd_research::protect_secrets(label)?;
    rd_research::protect_secrets(purpose)
}

impl Locations {
    pub(crate) fn path(&self, index: usize) -> &Path {
        [
            &self.code,
            &self.writing,
            &self.baselines,
            &self.datasets,
            &self.results,
            &self.plots,
        ][index]
    }

    pub(crate) fn set_path(&mut self, index: usize, path: PathBuf) {
        let paths = [
            &mut self.code,
            &mut self.writing,
            &mut self.baselines,
            &mut self.datasets,
            &mut self.results,
            &mut self.plots,
        ];
        *paths[index] = path;
    }

    pub(crate) fn label(&self, index: usize) -> &str {
        let label = &self.details[index].label;
        if label.is_empty() {
            role(index)
        } else {
            label
        }
    }

    pub(crate) fn purpose(&self, index: usize) -> &str {
        let purpose = &self.details[index].purpose;
        if purpose.is_empty() {
            suggested_purpose(index)
        } else {
            purpose
        }
    }

    /// Folder guidance for the AI harness: `(name, display_name, description)`.
    /// `name` is the project-relative folder path (never an absolute local
    /// path), so the assistant knows where each kind of material belongs.
    pub(crate) fn guidance(&self) -> Vec<(String, String, String)> {
        let relative = |path: &Path| -> String {
            path.strip_prefix(&self.root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/")
        };
        (0..6)
            .filter(|&i| !self.path(i).as_os_str().is_empty())
            .map(|i| {
                (
                    relative(self.path(i)),
                    self.label(i).to_owned(),
                    self.purpose(i).to_owned(),
                )
            })
            .chain(self.custom.iter().map(|link| {
                (
                    link.relative.replace('\\', "/"),
                    link.label.clone(),
                    link.purpose.clone(),
                )
            }))
            .filter(|(_, label, purpose)| safe_text(label, purpose).is_ok())
            .collect()
    }

    pub(crate) fn custom_path(&self, link: &Link) -> Option<PathBuf> {
        if !self.root.is_absolute() {
            return None;
        }
        Some(self.root.join(child(&link.relative).ok()?))
    }

    /// Navigation targets only. Consumers must revalidate on each handoff.
    pub(crate) fn custom_paths(&self) -> Vec<PathBuf> {
        self.custom
            .iter()
            .filter_map(|link| self.custom_path(link))
            .collect()
    }

    pub(crate) fn validate_links(&self) -> Result<()> {
        let mut paths = HashSet::new();
        let mut labels = HashSet::new();
        let mut check = |path: &Path, label: &str, purpose: &str| -> Result<()> {
            safe_text(label, purpose)?;
            if !paths.insert(path.to_string_lossy().to_lowercase())
                || !labels.insert(label.to_lowercase())
            {
                return Err(DeskError::Conflict(
                    tr!(
                        "Each link needs a distinct name and folder.",
                        "关联名称与对应目录不能重复。"
                    )
                    .into(),
                ));
            }
            Ok(())
        };
        for i in 0..6 {
            if !self.path(i).as_os_str().is_empty() {
                check(self.path(i), self.label(i), &self.details[i].purpose)?;
            }
        }
        for link in &self.custom {
            check(
                &self.root.join(child(&link.relative)?),
                &link.label,
                &link.purpose,
            )?;
        }
        Ok(())
    }

    pub(crate) fn set_root(&mut self, roots: &Roots, path: &Path) -> Result<()> {
        let next = roots.validate_project_location(path)?;
        if next != self.root && !self.custom.is_empty() {
            return Err(DeskError::Conflict(tr!(
                "Unlink relative custom folders before changing the root. Other links and permissions stay where they are.",
                "请先解除自定义子目录关联，再更换根目录。其他关联与授权仍指向原位置。"
            ).into()));
        }
        self.root = next;
        Ok(())
    }

    pub(crate) fn link(&self, folder: Folder) -> Link {
        match folder {
            Folder::Role(i) => {
                let path = self.path(i);
                Link {
                    relative: path
                        .strip_prefix(&self.root)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .into_owned(),
                    label: self.details[i].label.clone(),
                    purpose: self.details[i].purpose.clone(),
                }
            }
            Folder::Custom(i) => self.custom[i].clone(),
            Folder::New => Link::default(),
        }
    }

    /// Validate a replacement in isolation so a failed edit cannot corrupt the live board.
    pub(crate) fn update(&mut self, roots: &Roots, folder: Folder, link: Link) -> Result<()> {
        let mut next = self.clone();
        let path = match folder {
            // Legacy roles can point outside the root. Preserve an unchanged association,
            // but never turn text entered for a new link into an absolute-path selection.
            Folder::Role(i)
                if self.path(i).is_absolute() && Path::new(&link.relative) == self.path(i) =>
            {
                self.path(i).to_owned()
            }
            _ => roots
                .validate_project_location(&self.root)?
                .join(child(&link.relative)?),
        };
        let checked = roots.validate_project_location(&path)?;
        match folder {
            Folder::Role(i) => {
                next.set_path(i, checked);
                next.details[i] = Details {
                    label: link.label,
                    purpose: link.purpose,
                };
            }
            Folder::Custom(i) => next.custom[i] = link,
            Folder::New => next.custom.push(link),
        }
        next.validate_links()?;
        *self = next;
        Ok(())
    }

    pub(crate) fn unlink(&mut self, folder: Folder) {
        match folder {
            Folder::Role(i) => {
                self.set_path(i, PathBuf::new());
                self.details[i] = Details::default();
            }
            Folder::Custom(i) => {
                self.custom.remove(i);
            }
            Folder::New => {}
        }
    }
}
