//! Read-only local snapshots. Never discover parent checkouts, invoke a pager, fetch objects,
//! inspect remote URLs, or send repository output to another tool.
use rd_core::{DeskError, Effect, Launch, Result, Revision, Stream, tr, trf};
use std::{fs::File, io::{Read, Seek, SeekFrom}};
use rd_platform::{Permit, Roots, study_tools::Checkout};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct Snapshot {
    pub branch: String,
    pub head: Option<String>,
    pub commits: Vec<Commit>,
    pub changes: Vec<Change>,
    pub total: usize,
}

pub(crate) struct Commit {
    pub id: String,
    pub date: String,
    pub subject: String,
}

pub(crate) struct Change {
    pub status: String,
    pub path: Option<String>,
}

fn invalid() -> DeskError {
    DeskError::Protocol(tr!("The checkout changed or Git returned incomplete data. Refresh to inspect again.", "仓库已变更或 Git 返回的数据不完整，请刷新后重新检查。").into())
}

// PATH supplies installation hints only. Never probe a candidate by executing it, and
// never use the wrapper on PATH: the reviewed binary is the distribution's x64 Git.
pub(super) fn resolve(roots: &Roots, folders: &[PathBuf]) -> Result<(PathBuf, Revision)> {
    let machine = std::env::var_os("ProgramFiles").map(|base| PathBuf::from(base).join(r"Git\cmd"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    detect(roots, folders, machine.into_iter().chain(std::env::split_paths(&path)))
}

fn git_image(path: &Path, wrapper: bool) -> Result<File> {
    let mut file = rd_platform::open_local_file(path)?;
    let mut header = [0_u8; 64];
    file.read_exact(&mut header)?;
    if &header[..2] != b"MZ" { return Err(invalid()); }
    let offset = u32::from_le_bytes(header[60..64].try_into().unwrap());
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut pe = [0_u8; 6];
    file.read_exact(&mut pe)?;
    if pe != *b"PE\0\0\x64\x86" && !(wrapper && pe == *b"PE\0\0\x4c\x01") { return Err(invalid()); }
    file.rewind()?;
    Ok(file)
}

pub(super) fn detect(roots: &Roots, folders: &[PathBuf], dirs: impl IntoIterator<Item = PathBuf>) -> Result<(PathBuf, Revision)> {
    let current = std::env::current_dir()?;
    for dir in dirs.into_iter().take(256) {
        if !dir.is_absolute() || dir == current { continue; }
        let Some(name) = dir.file_name() else { continue };
        let Some(mut base) = dir.parent() else { continue };
        if name.eq_ignore_ascii_case("bin") {
            if base.file_name().is_some_and(|n| n.eq_ignore_ascii_case("mingw64")) {
                let Some(parent) = base.parent() else { continue };
                base = parent;
            }
        } else if !name.eq_ignore_ascii_case("cmd") { continue; }
        let Some(text) = base.to_str() else { continue };
        if text.starts_with(r"\\") || text.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')) { continue; }
        let exe = base.join(r"mingw64\bin\git.exe");
        let wrapper = base.join(r"cmd\git.exe");
        if base == current || roots.require_outside(base).is_err() || super::outside(base, folders).is_err()
            || super::outside(&exe, folders).is_err() || super::outside(&wrapper, folders).is_err() { continue; }
        let Ok(_wrapper) = git_image(&wrapper, true) else { continue };
        let Ok(file) = git_image(&exe, false) else { continue };
        return Ok((exe, Revision::reader(file)?));
    }
    Err(DeskError::Unavailable(tr!(
        "No complete x64 Git for Windows installation found. Add its cmd folder to PATH and restart ResearchDesk.",
        "未找到完整的 x64 Git for Windows 安装。请将安装目录下的 cmd 加入 PATH，再重启研舟。"
    ).into()))
}

pub(super) fn pin(exe: &Path, digest: Revision) -> Result<File> {
    let file = rd_platform::open_local_file(exe)?;
    if Revision::reader(&file)? != digest {
        return Err(DeskError::Conflict(tr!("Git changed after review. Check the installation again.", "Git 在核对后已变更，请重新检查安装位置。").into()));
    }
    Ok(file)
}

pub(super) fn inspection(folder: &Path, exe: &Path) -> Result<Effect> {
    let cwd = exe.parent().ok_or_else(invalid)?.to_owned();
    let exe = exe.to_owned();
    let worktree = folder.to_str().filter(|_| folder.is_absolute()).ok_or_else(invalid)?;
    let mut args = vec!["--no-pager".to_owned(), "--no-optional-locks".into(), "--no-replace-objects".into(),
        format!("--git-dir={}", folder.join(".git").display()), format!("--work-tree={worktree}")];
    for entry in ["core.hooksPath=NUL", "core.fsmonitor=false", "core.untrackedCache=false", "core.excludesFile=NUL",
        "core.attributesFile=NUL", "gc.auto=0", "maintenance.auto=false", "log.showSignature=false", "credential.helper=",
        "protocol.allow=never", "submodule.recurse=false", "color.ui=false", "status.relativePaths=false"] {
        args.extend(["-c".into(), entry.into()]);
    }
    let mut status = Launch {
        exe, cwd, args, timeout_s: 10,
        env: [("GIT_TERMINAL_PROMPT", "0"), ("GCM_INTERACTIVE", "Never"), ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "NUL"), ("GIT_CONFIG_SYSTEM", "NUL"), ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_OPTIONAL_LOCKS", "0"), ("GIT_ALLOW_PROTOCOL", ""), ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_LFS_SKIP_SMUDGE", "1"), ("GIT_ASKPASS", ""), ("GIT_PAGER", "")]
            .into_iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect(),
    };
    let mut log = status.clone();
    status.args.extend(["status", "--porcelain=v2", "--branch", "--no-ahead-behind", "-z", "--no-renames",
        "--ignore-submodules=all", "--untracked-files=normal", "--"].map(str::to_owned));
    log.args.extend(["log", "-24", "--no-decorate", "--no-show-signature", "--no-patch", "--no-ext-diff",
        "--no-textconv", "-z", "--format=%H%x00%cs%x00%s", "HEAD", "--"].map(str::to_owned));
    Ok(Effect::Build(vec![status, log]))
}

pub(super) async fn read(roots: Roots, folder: PathBuf, digest: Revision, permit: Permit, cancel: CancellationToken) -> Result<Snapshot> {
    let Effect::Build(steps) = permit.effect() else { return Err(invalid()) };
    let exe = steps.first().ok_or_else(invalid)?.exe.clone();
    if permit.effect() != &inspection(&folder, &exe)? { return Err(invalid()); }
    let _guards = tokio::task::spawn_blocking(move || {
        roots.require_outside(&exe)?;
        super::outside(&exe, std::slice::from_ref(&folder))?;
        let binary = pin(&exe, digest)?;
        Ok::<_, DeskError>((binary, Checkout::pin(&roots, &folder)?))
    }).await.map_err(|_| invalid())??;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<rd_platform::ProcessEvent>(8);
    let stop = cancel.clone();
    let drain = async move {
        let mut bytes = [Vec::new(), Vec::new()];
        let mut overflow = false;
        while let Some(event) = rx.recv().await {
            // Never render stderr: diagnostics can include URLs or values from repository config.
            if !matches!(event.stream, Stream::Stdout) || overflow { continue; }
            let buf = &mut bytes[event.step];
            if buf.len() + event.bytes.len() > 1024 * 1024 {
                overflow = true;
                stop.cancel();
            } else {
                buf.extend_from_slice(&event.bytes);
            }
        }
        (bytes, overflow)
    };
    let (result, ([status, log], overflow)) = tokio::join!(rd_platform::spawn_approved(permit, cancel, tx), drain);
    if overflow {
        return Err(DeskError::Invalid(tr!("Git output exceeded 1 MiB. Choose a smaller checkout.", "Git 输出超过 1 MiB，请选择较小的仓库。").into()));
    }
    parse(&status, &log, result?)
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn private(value: &str) -> bool {
    value.contains("://") || value.contains('@') || rd_research::protect_secrets(value).is_err()
}

fn summary(value: &str) -> String {
    if private(value) {
        return tr!("[private text hidden]", "[已隐藏隐私文本]").into();
    }
    value.chars().take(512).map(|c| if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '�' } else { c }).collect()
}

fn parse(status: &[u8], log: &[u8], code: i32) -> Result<Snapshot> {
    let initial = status.starts_with(b"# branch.oid (initial)\0");
    if code != 0 && !(code == 128 && initial && log.is_empty()) {
        return Err(DeskError::Unavailable(trf!("Git exited with code {code}. Check repository ownership, HEAD and index access.", "Git 以代码 {code} 退出，请检查仓库所有权、HEAD 和索引访问权限。")));
    }
    let status = std::str::from_utf8(status).map_err(|_| invalid())?.strip_suffix('\0').ok_or_else(invalid)?;
    let mut report = Snapshot::default();
    for record in status.split('\0') {
        if let Some(value) = record.strip_prefix("# branch.oid ") {
            if oid(value) { report.head = Some(value.to_owned()); }
            else if value != "(initial)" { return Err(invalid()); }
        } else if let Some(value) = record.strip_prefix("# branch.head ") {
            report.branch = if value == "(detached)" { tr!("Detached HEAD", "分离的 HEAD").into() } else { summary(value) };
        } else if !record.starts_with("# ") {
            let (xy, path) = if let Some(path) = record.strip_prefix("? ") { ("??", path) } else {
                let n = match record.as_bytes().first() { Some(b'1') => 9, Some(b'u') => 11, _ => return Err(invalid()) };
                let mut fields = record.splitn(n, ' ');
                let xy = fields.nth(1).ok_or_else(invalid)?;
                let path = fields.nth(n - 3).ok_or_else(invalid)?;
                (xy, path)
            };
            if xy.len() != 2 || !xy.bytes().all(|b| b".MTADU?".contains(&b))
                || path.is_empty() || path.starts_with('/') || path.contains([':', '\\'])
                || path.split('/').any(|part| matches!(part, "." | "..")) { return Err(invalid()); }
            report.total += 1;
            if report.total <= 500 {
                let hidden = private(path) || path.chars().any(|c| c.is_control() || matches!(
                    c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                ));
                report.changes.push(Change { status: xy.to_owned(), path: (!hidden).then(|| path.to_owned()) });
            }
        }
    }
    if report.branch.is_empty() || (!initial && report.head.is_none()) { return Err(invalid()); }
    if !log.is_empty() {
        let raw = std::str::from_utf8(log).map_err(|_| invalid())?.strip_suffix('\0').ok_or_else(invalid)?;
        let mut fields = raw.split('\0');
        while let Some(id) = fields.next() {
            let date = fields.next().ok_or_else(invalid)?;
            let subject = fields.next().ok_or_else(invalid)?;
            if !oid(id) || date.len() != 10 || !date.bytes().all(|b| b.is_ascii_digit() || b == b'-') || report.commits.len() >= 24 {
                return Err(invalid());
            }
            report.commits.push(Commit { id: id.to_owned(), date: date.to_owned(), subject: summary(subject) });
        }
    }
    if report.head.as_deref() != report.commits.first().map(|c| c.id.as_str()) { return Err(invalid()); }
    Ok(report)
}
