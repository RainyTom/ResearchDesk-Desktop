use crate::desk::{Desk, PaperInfo};
use rd_core::{tr, DeskError};
use rd_core::{PaperId, ProjectId, Result, Revision};
#[cfg(test)]
mod tests;
use rd_store::Table;
use std::path::{Path, PathBuf};

#[derive(Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Debug)]
pub(crate) struct Implementation {
    pub repo: String,
    pub revision: String,
    pub checkout: Option<PathBuf>,
}

impl Implementation {
    pub(crate) fn validated(&self) -> Result<Self> {
        let repo = self.repo.trim().trim_end_matches('/').to_owned();
        let revision = self.revision.trim();
        if repo.is_empty() && self.checkout.is_none() {
            return Err(DeskError::Invalid(
                tr!(
                    "Link a repository or a local code folder.",
                    "请关联仓库或本地代码目录。"
                )
                .into(),
            ));
        }
        if !repo.is_empty() {
            repository(&repo)?;
        }
        if !valid_revision(revision) {
            return Err(DeskError::Invalid(
                tr!(
                    "Enter a Git tag or commit, without arguments.",
                    "请填写 Git 标签或提交号，不要附加参数。"
                )
                .into(),
            ));
        }
        Ok(Self {
            repo,
            revision: revision.into(),
            checkout: self.checkout.clone(),
        })
    }
}

/// Return the project slug, not a URL supplied by the remote host.
pub(crate) fn repository(raw: &str) -> Result<&str> {
    let invalid = || {
        DeskError::Invalid(tr!("Use a public HTTPS project URL from GitHub, GitLab, Gitee, Codeberg or Bitbucket, without credentials.","请使用 GitHub、GitLab、Gitee、Codeberg 或 Bitbucket 的公开 HTTPS 仓库地址，不要提供凭据。").into())
    };
    let (host, path) = raw
        .strip_prefix("https://")
        .and_then(|r| r.split_once('/'))
        .ok_or_else(invalid)?;
    if !matches!(
        host,
        "github.com" | "gitlab.com" | "gitee.com" | "codeberg.org" | "bitbucket.org"
    ) || raw.len() > 1024
    {
        return Err(invalid());
    }
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, slug) = path.rsplit_once('/').ok_or_else(invalid)?;
    if (host != "gitlab.com" && owner.contains('/'))
        || path.split('/').any(|c| {
            c.is_empty()
                || c.starts_with(['.', '-'])
                || c.ends_with('.')
                || !c
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
    {
        return Err(invalid());
    }
    rd_research::protect_secrets(raw)?;
    Ok(slug)
}

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Debug)]
pub(crate) struct Baseline {
    pub project: ProjectId,
    pub paper: PaperId,
    pub pdf: Option<Revision>,
    pub implementation: Implementation,
}

fn paper(cx: &Desk, id: PaperId) -> Result<&PaperInfo> {
    cx.papers.iter().find(|p| p.id == id).ok_or_else(|| {
        DeskError::Missing(tr!("Paper is no longer available.", "此论文已不在文献库中。").into())
    })
}
fn active_paper(cx: &Desk, id: PaperId) -> Result<&PaperInfo> {
    let item = paper(cx, id)?;
    if !cx.has_project() || !item.projects.contains(&cx.project_id) {
        return Err(DeskError::Denied(
            tr!(
                "Add this paper to the current project first.",
                "请先把论文加入当前课题。"
            )
            .into(),
        ));
    }
    Ok(item)
}
fn library(cx: &Desk) -> String {
    format!("{}/library/implementations", cx.workspace_key())
}
fn scope(cx: &Desk) -> String {
    format!("{}/paper-baselines", cx.key())
}

pub(crate) fn code(cx: &Desk, id: PaperId) -> Result<Option<Implementation>> {
    paper(cx, id)?;
    cx.store
        .get::<Implementation>(Table::Session, &library(cx), &id.to_string())?
        .map(|i| i.validated())
        .transpose()
}
pub(crate) fn check_folder(cx: &Desk, path: &Path) -> Result<PathBuf> {
    let local = rd_platform::validate_local_dir(path)?;
    if overlaps(&local, cx.store.root()) || cx.vault.as_ref().is_some_and(|v| overlaps(&local, v)) {
        return Err(DeskError::Denied(
            tr!(
                "Keep source code outside the notes vault and app data.",
                "代码应保存在笔记库和应用数据目录之外。"
            )
            .into(),
        ));
    }
    Ok(local)
}
pub(crate) fn set_code(cx: &Desk, id: PaperId, value: &Implementation) -> Result<Implementation> {
    paper(cx, id)?;
    let mut saved = value.validated()?;
    if let Some(path) = &saved.checkout {
        let path = check_folder(cx, path)?;
        if saved.revision.is_empty() {
            saved.revision = rd_lab::git_head(&path).unwrap_or_default();
        }
        saved.checkout = Some(path);
    }
    cx.store
        .put(Table::Session, &library(cx), &id.to_string(), &saved)?;
    Ok(saved)
}
pub(crate) fn baselines(cx: &Desk) -> Result<Vec<Baseline>> {
    if !cx.has_project() {
        return Ok(vec![]);
    }
    let mut list = cx.store.list::<Baseline>(Table::Session, &scope(cx))?;
    list.retain(|b| b.project == cx.project_id && active_paper(cx, b.paper).is_ok());
    Ok(list)
}
pub(crate) fn pin(cx: &Desk, id: PaperId) -> Result<Baseline> {
    let item = active_paper(cx, id)?;
    let implementation = code(cx, id)?.ok_or_else(|| {
        DeskError::Missing(tr!("Link the paper's code first.", "请先关联论文代码。").into())
    })?;
    let base = Baseline {
        project: cx.project_id,
        paper: id,
        pdf: item.sha,
        implementation,
    };
    cx.store
        .put(Table::Session, &scope(cx), &id.to_string(), &base)?;
    Ok(base)
}
pub(crate) fn unpin(cx: &Desk, id: PaperId) -> Result<()> {
    active_paper(cx, id)?;
    cx.store.remove(Table::Session, &scope(cx), &id.to_string())
}
fn valid_revision(revision: &str) -> bool {
    if revision.is_empty() {
        return true;
    }
    if revision.len() > 128
        || matches!(revision.as_bytes().first(), Some(b'-' | b'.' | b'/'))
        || matches!(revision.as_bytes().last(), Some(b'.' | b'/'))
    {
        return false;
    }
    if revision.contains("..")
        || revision.contains("//")
        || revision.contains("@{")
        || revision == "@"
    {
        return false;
    }
    revision
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/' | b'+' | b'@'))
        && revision.split('/').all(|s| {
            !s.is_empty() && s != "." && s != ".." && !s.starts_with('.') && !s.ends_with(".lock")
        })
}
fn parts(path: &Path) -> Vec<String> {
    let text = path.to_string_lossy().replace('\\', "/");
    text.split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "?" && *p != "??")
        .map(|p| p.to_ascii_lowercase())
        .collect()
}
fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (parts(a), parts(b));
    !a.is_empty()
        && !b.is_empty()
        && ((a.len() >= b.len() && a[..b.len()] == b[..])
            || (b.len() >= a.len() && b[..a.len()] == a[..]))
}
