use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use tempfile::{Builder, NamedTempFile};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::archive::{open_file, plain_metadata};
use crate::assets::{MANIFEST, RUNTIME, check_pe, stage_runtime, verify_runtime};
use crate::workspace_root;

const PRODUCT: &str = "ResearchDesk-win-x64";
const EXE: &str = "research-desk.exe";
const ICONS: &str = "licenses/Phosphor.txt";
const MODEL_ICONS: &str = "licenses/LobeHub-Icons.txt";

/// Packages the release executable and pinned native dependencies, entirely offline.
/// Returns absolute paths of the new directory and ZIP. Existing builds are not replaced.
pub fn bundle() -> Result<(PathBuf, PathBuf)> {
    let workspace = workspace_root();
    let release = workspace.join("target/release");
    for dir in [workspace.join("target"), release.clone()] {
        ensure!(plain_metadata(&dir)?.is_dir(), "无效的编译输出目录");
    }
    let mut application = open_file(&release.join(EXE)).context("请先编译桌面 release 版本")?;
    check_pe(&mut application, false).context("桌面程序不是 Windows x64 可执行文件")?;

    // Rebuild from the two pinned local archives rather than copying a mutable tree.
    let cache = workspace.join(".runtime");
    let (stage, trusted) = stage_runtime(&cache, true)?;
    verify_runtime(&cache.join(RUNTIME), &trusted)?;
    let files: BTreeMap<String, String> = serde_json::from_slice(&trusted)?;
    fs::write(stage.path().join(ICONS), crate::licenses::PHOSPHOR)?;
    fs::write(
        stage.path().join(MODEL_ICONS),
        include_str!("../../apps/desktop/src/ui/brand/LICENSE.txt"),
    )?;
    let mut executable = File::create_new(stage.path().join(EXE))?;
    ensure!(
        io::copy(&mut application, &mut executable)? == application.metadata()?.len(),
        "程序复制不完整"
    );
    executable.sync_all()?;
    drop(executable);

    let output = new_output(&workspace.join("dist"))?;
    let directory = output.join(PRODUCT);
    let archive = output.join(format!("{PRODUCT}.zip"));
    let mut temp = NamedTempFile::new_in(&output)?;
    let mut zip = ZipWriter::new(temp.as_file_mut());
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(9));
    for name in [EXE, MANIFEST, ICONS, MODEL_ICONS]
        .into_iter()
        .chain(files.keys().map(String::as_str))
    {
        let mut file = open_file(&stage.path().join(name))?;
        zip.start_file(format!("{PRODUCT}/{name}"), options)?;
        io::copy(&mut file, &mut zip)?;
    }
    zip.finish()?.sync_all()?;
    fs::rename(stage.path(), &directory).context("无法发布程序目录，已有版本未改动")?;
    temp.persist_noclobber(&archive)
        .context("无法发布 ZIP，已有版本未改动")?;
    Ok((directory, archive))
}

fn new_output(dist: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dist)?;
    ensure!(plain_metadata(dist)?.is_dir(), "分发目录无效");
    if dist.join(PRODUCT).try_exists()? || dist.join(format!("{PRODUCT}.zip")).try_exists()? {
        return Ok(Builder::new().prefix("build-").tempdir_in(dist)?.keep());
    }
    Ok(dist.to_owned())
}
