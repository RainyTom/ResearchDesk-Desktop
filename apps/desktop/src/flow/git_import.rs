use std::path::{Path, PathBuf};

use crate::desk::Desk;

// Prepare performs no writes or network access; `start` runs only after explicit review.
#[derive(Clone, Debug)]
pub(crate) struct Import {
    pub repo: String,
    pub target: PathBuf,
    pub git: PathBuf,
    git_revision: String,
    parent: PathBuf,
    scope: String,
}

pub(crate) fn prepare(cx: &Desk, repo: &str, parent: &Path) -> rd_core::Result<Import> {
    let repo=repo.trim().trim_end_matches('/').to_string();
    let slug=super::baselines::repository(&repo)?;
    if !usable_slug(slug) { return Err(denied(rd_core::tr!("Choose a usable repository folder name.","仓库名称不能用作本机目录。"))); }
    let parent = checked_parent(cx, parent)?;
    let target = parent.join(&slug);
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(denied(rd_core::tr!("That import folder already exists. Choose another parent folder.", "该导入文件夹已存在，请选择其他上级文件夹。")));
    }
    let (git, git_revision) = resolve_git()?;
    cx.roots.require_outside(&git)?;
    Ok(Import { repo, target, git, git_revision, parent, scope: cx.key() })
}

impl Import {
    pub(crate) fn start(&self, cx: &Desk, ctx: &egui::Context, cancel: tokio_util::sync::CancellationToken) -> rd_core::Result<tokio::sync::oneshot::Receiver<rd_core::Result<String>>> {
        if cx.key() != self.scope || cancel.is_cancelled() || self.target != self.parent.join(super::baselines::repository(&self.repo)?) { return Err(changed()); }
        cx.roots.require_outside(&self.git)?;
        let parent = checked_parent(cx, &self.parent)?;
        if parent != self.parent || self.target.parent() != Some(parent.as_path()) { return Err(changed()); }
        if std::fs::symlink_metadata(&self.target).is_ok() { return Err(changed()); }

        std::fs::create_dir(&self.target).map_err(|error| denied(&rd_core::trf!("Could not create the import folder: {}", "无法创建导入文件夹：{}", error)))?;
        let launch = rd_core::Launch {
            exe: self.git.clone(),
            cwd: self.target.clone(),
            args: [

                "-c", "protocol.allow=never", "-c", "protocol.https.allow=always", "-c", "core.symlinks=false",
                "-c", "credential.helper=", "-c", "core.hooksPath=NUL", "-c", "http.followRedirects=false", "-c", "http.sslBackend=schannel",
                "clone", "--depth", "1", "--no-tags", "--no-recurse-submodules", "--template=", "--", self.repo.as_str(), ".",
            ].into_iter().map(|arg| arg.to_string()).collect(),
            env: [
                ("GIT_LFS_SKIP_SMUDGE", "1"), ("GIT_TERMINAL_PROMPT", "0"), ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_SYSTEM", "NUL"), ("GIT_CONFIG_GLOBAL", "NUL"), ("GIT_ASKPASS", ""), ("GIT_ALLOW_PROTOCOL", "https"), ("GCM_INTERACTIVE", "Never"),
            ].into_iter().map(|(key, value)| (key.to_string(), value.to_string())).collect(),
            timeout_s: 600,
        };
        let expected_args = launch.args.clone();
        // Reached only after explicit review, so approve this exact launch.
        let staged = cx.gate.stage(cx.scope(), rd_core::Effect::Run(launch));
        let permit = cx.gate.decide(staged, rd_core::Decision::Approve)?.ok_or(rd_core::DeskError::Cancelled)?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let ctx = ctx.clone();
        let target = self.target.clone();
        let before_target = target.clone();
        let before_parent = self.parent.clone();
        let before_git = self.git.clone();
        let expected_revision = self.git_revision.clone();
        cx.runtime.spawn(async move {
            let (events, mut event_rx) = tokio::sync::mpsc::channel(64);
            let drain = async move { while event_rx.recv().await.is_some() {} };
            let run = rd_platform::spawn_checked(permit, cancel, events, move |_, launch| {
                if launch.exe != before_git || launch.cwd != before_target || launch.args != expected_args { return Err(changed()); }
                let metadata = std::fs::symlink_metadata(&before_target).map_err(|_| changed())?;
                if metadata.file_type().is_symlink() || !metadata.is_dir() { return Err(changed()); }
                let Some(before_parent_path) = before_target.parent() else { return Err(changed()) };
                if rd_platform::validate_local_dir(before_parent_path)? != before_parent { return Err(changed()); }
                if std::fs::read_dir(&before_target).map_err(|_| changed())?.next().is_some() { return Err(changed()); }
                let file = rd_platform::open_local_file(&launch.exe)?;
                if rd_core::Revision::reader(file)?.to_string() != expected_revision { return Err(changed()); }
                Ok(())
            });
            let (result, _) = tokio::join!(run, drain);
            // Leave any partial clone in place on failure: no cleanup and no reset.
            let message = match result {
                Ok(0) => match rd_lab::git_head(&target) {
                    Some(commit) if !commit.is_empty() => Ok(commit),
                    _ => Err(denied(rd_core::tr!("Git clone finished without a verified HEAD. Nothing was cleaned up.", "Git 克隆完成但未核实到 HEAD，未清理任何数据。"))),
                },
                Ok(code) => Err(denied(&rd_core::trf!("Git stopped ({code}). Check access to the public repository. Incomplete files: {}", "Git 未完成（{code}）。请核对公开仓库的访问情况。未完成目录：{}", target.display()))),
                Err(error) => Err(error),
            };
            if tx.send(message).is_ok() { ctx.request_repaint(); }
        });
        Ok(rx)
    }
}

fn denied(message: &str) -> rd_core::DeskError { rd_core::DeskError::Denied(message.into()) }
fn changed() -> rd_core::DeskError {
    denied(rd_core::tr!("The import changed since review. Review it again.", "导入内容自核对后已变更，请重新核对。"))
}
fn valid_segment(segment: &str) -> bool {
    !segment.is_empty() && segment.len() <= 100 && !segment.starts_with('.') && !segment.ends_with('.')
        && !segment.contains("..") && segment.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
fn usable_slug(slug: &str) -> bool {
    let stem = slug.split('.').next().unwrap_or_default().to_ascii_uppercase();
    valid_segment(slug) && slug.len() <= 64 && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5"
        | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9")
}

fn checked_parent(cx:&Desk,parent:&Path)->rd_core::Result<PathBuf>{super::baselines::check_folder(cx,parent)}

fn resolve_git()->rd_core::Result<(PathBuf,String)>{
    let cwd=std::env::current_dir()?;
    let paths=std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&paths) {
        if !dir.is_absolute() || dir==cwd { continue; }
        let exe=dir.join("git.exe");
        let Ok(file)=rd_platform::open_local_file(&exe) else {continue};
        return Ok((exe,rd_core::Revision::reader(file)?.to_string()));
    }
    Err(denied(rd_core::tr!("Git for Windows was not found on PATH.","在 PATH 中没有找到 Git for Windows。")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn refuses_existing_folders_and_never_touches_them()->rd_core::Result<()> {
        let dir=tempfile::Builder::new().prefix("rd-git-safety-").tempdir()?;
        let app=Desk::new(rd_store::Store::open(&dir.path().join("data"))?,tokio::runtime::Handle::current())?;
        let parent=dir.path().join("sources");
        std::fs::create_dir_all(parent.join("hnswlib"))?;
        let target=parent.join("hnswlib/original");
        std::fs::write(&target,b"keep")?;
        for remote in ["https://github.com/nmslib/hnswlib.git","https://github.com/u/CON","https://github.com/u/../.git","https://u:pw@github.com/u/repo","file:///folder"] {
            assert!(prepare(&app,remote,&parent).is_err());
        }
        assert_eq!(std::fs::read(&target)?,b"keep");
        assert_eq!(std::fs::read_dir(&parent)?.count(),1);
        Ok(())
    }
    #[tokio::test]
    #[ignore="Runs the approved public HNSW Git workflow in a new portable test directory"]
    async fn public_hnsw_clone()->anyhow::Result<()> {
        anyhow::ensure!(std::env::var("RD_LIVE_GIT").as_deref()==Ok("1"));
        let dir=tempfile::Builder::new().prefix("rd-git-public-").tempdir()?;
        let store=rd_store::Store::open(&dir.path().join("app-data"))?;
        let cx=Desk::new(store,tokio::runtime::Handle::current())?;
        let parent=dir.path().join("repositories");
        std::fs::create_dir(&parent)?;
        let import=prepare(&cx,"https://github.com/nmslib/hnswlib",&parent)?;
        anyhow::ensure!(!import.target.exists());
        let sha=import.start(&cx,&egui::Context::default(),Default::default())?.await??;
        anyhow::ensure!(import.target.join("hnswlib/hnswlib.h").is_file());
        anyhow::ensure!(rd_lab::git_head(&import.target).as_deref()==Some(sha.as_str()));
        println!("HNSW open source code · HEAD={sha} · header verified · no project code executed");
        if std::env::var("RD_KEEP_GIT_PROFILE").as_deref()==Ok("1"){println!("retained checkout {}",dir.keep().display());}
        Ok(())
    }
}
