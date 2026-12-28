use crate::{
    BuildInput, Manuscript, Mode, Revisions,
    projection::{BuildIdentity, check_sources, check_target, hash},
};
use rd_core::{DeskError, Effect, FileManifest, FileRef, Launch, RelPath, Result, Revision};
use rd_platform::{Permit, ProcessEvent, Roots, open_local_file, spawn_checked};
use serde::{Deserialize, Serialize};
use std::{
    env,
    io::Read,
    path::{Path, PathBuf},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// A fresh, successful PDF in the private build directory. Opening it still verifies the digest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledPdf {
    pub path: PathBuf,
    pub sha: Revision,
    sources: Vec<(FileRef, Revision)>,
    identity: BuildIdentity,
}

impl CompiledPdf {
    /// Original source versions including figures, bibliography and explicit TeX dependencies.
    pub fn sources(&self) -> &[(FileRef, Revision)] {
        &self.sources
    }

    /// A recovered preview is current only for the same ordering, citations, originals and PDF.
    pub fn revalidate(&self, ms: &Manuscript, rev: Revisions<'_>) -> Result<()> {
        if ms != &self.identity.manuscript {
            return Err(DeskError::Conflict(
                rd_core::tr!("The chapter order, main file or dependencies changed. Compile again.", "章节顺序、主稿或依赖已改变，请重新编译").into(),
            ));
        }
        if rev.expected.iter().any(|pair| !self.sources.contains(pair)) {
            return Err(DeskError::Conflict(
                rd_core::tr!("The editor version differs from the compiled manuscript. Assemble it again.", "编辑器版本与已编译稿件不一致，请重新合稿").into(),
            ));
        }
        self.identity.check(rev.papers)?;
        check_sources(rev.roots, &self.sources)?;
        let exports = rev.roots.validate_data_dir(rev.data_root)?.join("exports");
        if !self.path.starts_with(exports) || hash(&self.path)? != self.sha {
            return Err(DeskError::Conflict(rd_core::tr!("The compiled PDF is no longer valid. Generate it again.", "编译 PDF 已失效，请重新生成").into()));
        }
        Ok(())
    }

    /// Build a current-PDF export proposal; the caller must also pin `sources()` in its gate scope.
    pub fn export_manifest(
        &self,
        ms: &Manuscript,
        rev: Revisions<'_>,
        target: PathBuf,
    ) -> Result<FileManifest> {
        self.revalidate(ms, rev)?;
        check_target(&target)?;
        Ok(FileManifest {
            target,
            files: vec![(RelPath::new("main.pdf")?, self.path.clone(), self.sha)],
        })
    }
}

fn program(name: &str) -> Result<PathBuf> {
    let search = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| open_local_file(path).is_ok())
        .ok_or_else(|| {
            DeskError::Unavailable(rd_core::trf!(
                "Typesetting: {name} not found. Install it, add it to PATH and restart ResearchDesk. Your draft was kept.",
                "准备排版：未找到 {name}，请安装并加入 PATH 后重开工作台；草稿已保留"
            ))
        })
}

// MiKTeX can be relocated while its filename database still refers to the old installation.
// Reuse only the unmodified, redistributable BibTeX 0.99b standard style shipped beside
// the selected installation; never search a manuscript tree or the working directory.
pub(crate) fn installed_plain() -> Option<Vec<u8>> {
    const STANDARD: &str = "19f2cf88686b86aaa8e65d5f0313a92499815761e04b42e84ea2c3dc3685ada9";
    let exe = program("bibtex.exe").ok()?;
    let install = exe.ancestors().nth(4)?;
    let suffix = exe.strip_prefix(install).ok()?;
    if !suffix
        .as_os_str()
        .eq_ignore_ascii_case(Path::new("miktex\\bin\\x64\\bibtex.exe").as_os_str())
    {
        return None;
    }
    let path = install.join("bibtex/bst/bibtex/plain.bst");
    let mut bytes = Vec::new();
    open_local_file(&path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    (Revision::of(&bytes) == STANDARD.parse::<Revision>().ok()?).then_some(bytes)
}

fn launch(directory: &Path, tool: &str, args: &[&str]) -> Result<Launch> {
    Ok(Launch {
        exe: program(tool)?,
        args: args.iter().map(|s| (*s).to_owned()).collect(),
        cwd: directory.to_owned(),
        env: Default::default(),
        timeout_s: 180,
    })
}

async fn tail(mut rx: mpsc::Receiver<ProcessEvent>) -> (usize, String) {
    let mut last = 0;
    let mut buf = Vec::new();
    while let Some(event) = rx.recv().await {
        if last != event.step {
            buf.clear();
            last = event.step;
        }
        buf.extend_from_slice(&event.bytes);
        if buf.len() > 32768 {
            buf.drain(..buf.len() - 16384);
        }
    }
    (last, String::from_utf8_lossy(&buf).into_owned())
}

fn diagnostic(log: &str) -> String {
    // BibTeX emits the cause on the line *before* its `---line N of file ...` locator.
    let mut summary = Vec::new();
    let mut previous = "";
    for line in log.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let locator = line.starts_with("---line ") || line.starts_with("l.");
        if locator && !previous.is_empty() && summary.last().copied() != Some(previous) {
            summary.push(previous);
        }
        if locator
            || line.starts_with('!')
            || line.contains("Error")
            || line.contains("error:")
            || line.contains("couldn't open")
            || line.contains("not found")
            || line.contains("on input line ")
        {
            summary.push(line);
        }
        previous = line;
        if summary.len() >= 6 {
            break;
        }
    }
    if summary.is_empty() && !previous.is_empty() {
        summary.push(previous);
    }
    if summary.is_empty() {
        return rd_core::tr!("Check the log for this step in the build folder.", "请查看构建目录中对应阶段的日志").into();
    }
    let reason: String = summary.join(" · ").chars().take(640).collect();
    if reason.contains("couldn't open style file") {
        rd_core::trf!(
            "{reason}. Check the .bst style in MiKTeX or add a trusted style as a typesetting dependency. ResearchDesk does not install packages automatically.",
            "{reason}。请在 MiKTeX 中核对对应的 .bst 样式，或将可信样式作为排版依赖加入；工作台不会自动安装宏包"
        )
    } else {
        reason
    }
}

fn read_log(path: &Path) -> Result<String> {
    let mut data = Vec::new();
    open_local_file(path)?
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    if data.len() > 8 * 1024 * 1024 {
        return Err(DeskError::Invalid(
            rd_core::tr!("The typesetting log is too long to verify all citations.", "排版日志过长，无法确认引用是否完整").into(),
        ));
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

impl BuildInput {
    /// Resolve the exact absolute executables and argv for the user-facing batch preview.
    pub fn launches(&self) -> Result<Vec<Launch>> {
        self.ready()?;
        let dir = &self.directory;
        let mut steps = Vec::new();
        if self.mode == Mode::Markdown {
            steps.push(launch(
                dir,
                "pandoc.exe",
                &[
                    "--from=markdown-raw_tex-raw_html",
                    "--to=latex",
                    "--standalone",
                    "--citeproc",
                    "--bibliography=references.bib",
                    "--variable=CJKmainfont:Microsoft YaHei",
                    "-o",
                    "main.tex",
                    "main.md",
                ],
            )?);
        }
        let tex = launch(
            dir,
            "xelatex.exe",
            &[
                "--disable-installer",
                "--disable-write18",
                "--dont-parse-first-line",
                "--interaction=nonstopmode",
                "--halt-on-error",
                "main.tex",
            ],
        )?;
        steps.push(tex.clone());
        if self.mode == Mode::Latex && self.has_citations {
            steps.push(launch(dir, "bibtex.exe", &["--disable-installer", "main"])?);
            steps.push(tex.clone());
        }
        steps.push(tex);
        Ok(steps)
    }

    /// Consume one reviewed batch. No failure or stale PDF is converted into a preview.
    pub async fn compile(
        &self,
        roots: &Roots,
        permit: Permit,
        cancel: CancellationToken,
    ) -> Result<CompiledPdf> {
        let steps = self.launches()?;
        if permit.scope().project_id != self.project
            || permit.scope().revisions != self.sources
            || !matches!(permit.effect(), Effect::Build(approved) if *approved == steps)
        {
            return Err(DeskError::Denied(
                rd_core::tr!("The current manuscript or typesetting sequence differs from the approval. Review it again.", "批准内容与当前稿件或排版序列不符，请重新核对").into(),
            ));
        }
        self.revalidate(roots)?;
        let pdf = self.directory.join("main.pdf");
        for name in ["main.pdf", "main.log", "main.aux", "main.bbl", "main.blg"] {
            if self.directory.join(name).try_exists()? {
                return Err(DeskError::Conflict(
                    rd_core::tr!("This build folder is already in use. Assemble the manuscript again.", "这个构建目录已经使用，请重新合稿").into(),
                ));
            }
        }
        if self.mode == Mode::Markdown && self.directory.join("main.tex").try_exists()? {
            return Err(DeskError::Conflict(
                rd_core::tr!("The build folder already contains TeX output. Assemble the manuscript again.", "构建目录已有 TeX 输出，请重新合稿").into(),
            ));
        }
        let (tx, rx) = mpsc::channel(64);
        let running = spawn_checked(permit, cancel.clone(), tx, |_, _| self.validate_copy());
        let (exit, (step, output)) = tokio::join!(running, tail(rx));
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        let tool = steps
            .get(step)
            .and_then(|s| s.exe.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or(rd_core::tr!("Compiler", "编译器"));
        match exit {
            Ok(0) => {}
            Ok(code) => {
                return Err(DeskError::Unavailable(rd_core::trf!(
                    "Step {}: {tool} exited with code {code}: {}",
                    "第 {} 步 {tool} 退出码 {code}：{}",
                    step + 1,
                    diagnostic(&output)
                )));
            }
            Err(DeskError::Cancelled) => return Err(DeskError::Cancelled),
            Err(err) => {
                return Err(DeskError::Unavailable(rd_core::trf!(
                    "Step {}: {tool}: {err}",
                    "第 {} 步 {tool}：{err}",
                    step + 1
                )));
            }
        }
        let log = read_log(&self.directory.join("main.log"))?;
        let missing = log.lines().find(|line| {
            line.contains("undefined references")
                || line.contains("undefined citations")
                || (line.contains("Warning:") && line.contains("undefined"))
                || line.starts_with("Missing character:")
        });
        if let Some(line) = missing {
            return Err(DeskError::Invalid(rd_core::trf!(
                "The final XeLaTeX pass has unresolved references or missing glyphs: {line}",
                "XeLaTeX 末次排版有未解引用或缺字：{line}"
            )));
        }
        if self.mode == Mode::Latex && self.has_citations {
            let blg = read_log(&self.directory.join("main.blg"))?;
            if let Some(line) = blg.lines().find(|l| {
                l.contains("didn't find a database entry") || l.contains("Repeated entry")
            }) {
                return Err(DeskError::Invalid(rd_core::trf!("Unresolved BibTeX citation: {line}", "BibTeX 引用未解析：{line}")));
            }
        }
        self.revalidate(roots)?;
        let mut file = open_local_file(&pdf)?;
        let mut magic = [0; 5];
        file.read_exact(&mut magic)?;
        if &magic != b"%PDF-" {
            return Err(DeskError::Invalid(
                rd_core::tr!("XeLaTeX did not produce a valid PDF. The previous preview was kept.", "XeLaTeX 未生成有效 PDF，已保留上一次预览").into(),
            ));
        }
        let sha = Revision::reader(magic.as_slice().chain(file))?;
        Ok(CompiledPdf {
            path: pdf,
            sha,
            sources: self.sources.clone(),
            identity: self.identity.clone(),
        })
    }
}
