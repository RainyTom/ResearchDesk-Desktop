use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{blocking::Client, redirect::Policy};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};
use walkdir::WalkDir;

pub use crate::archive::extract_verified;
use crate::archive::{MAX_ARCHIVE_BYTES, digest, is_notice, open_file, plain_metadata};
use crate::{licenses, workspace_root};

pub(crate) const MANIFEST: &str = "runtime-manifest.json";
pub(crate) const RUNTIME: &str = "win-x64-vulkan";
const PDF_DLL: &str = "pdfium.dll";
const SERVER: &str = "runtime/llama/llama-server.exe";

struct Distribution {
    name: &'static str,
    url: &'static str,
    sha256: &'static str,
    file: &'static str,
}

const PDFIUM: Distribution = Distribution {
    name: "pdfium",
    url: "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium/8179/pdfium-win-x64.tgz",
    sha256: "836a77c9053f624839c66010cddea7b675628a36b8831d2330178bb169d241b6",
    file: "pdfium-win-x64.tgz",
};
const LLAMA: Distribution = Distribution {
    name: "llama",
    url: "https://github.com/ggml-org/llama.cpp/releases/download/b13368/llama-b13368-bin-win-vulkan-x64.zip",
    sha256: "77549767d85ad0fa04d8c5823394baad7b24ee032e2f444b065c65d51e125a07",
    file: "llama-b13368-bin-win-vulkan-x64.zip",
};

/// Materializes the pinned Windows runtime in the workspace cache. Existing files
/// must match the verified archives. In offline mode a missing archive is an error.
pub fn prepare(offline: bool) -> Result<PathBuf> {
    let cache = workspace_root().join(".runtime");
    fs::create_dir_all(&cache)?;
    let root = cache.join(RUNTIME);
    let (stage, manifest) = stage_runtime(&cache, offline)?;
    if root.try_exists()? {
        // A layout change (for example pruning unused backends) makes the
        // prepared cache stale; it is regenerable from the pinned archives,
        // so replace it with the freshly staged tree instead of failing.
        if verify_runtime(&root, &manifest).is_err() {
            fs::remove_dir_all(&root)?;
            fs::rename(stage.path(), &root).context("无法发布新运行时目录")?;
        }
    } else {
        fs::rename(stage.path(), &root).context("无法发布新运行时目录")?;
    }
    Ok(root)
}

/// Llama files the managed CPU-only server never loads: the Vulkan backend
/// (inference always runs with `-ngl 0`), the other executables' impl DLLs,
/// and per-microarchitecture CPU variants other than the generic `x64`
/// fallback (ggml selects x64 when its preferred variant file is absent;
/// verified with a real model load on the pruned runtime).
fn pruned_llama(leaf: &str) -> bool {
    let lower = leaf.to_ascii_lowercase();
    const UNUSED: &[&str] = &[
        "ggml-vulkan.dll",
        "llama-cli-impl.dll",
        "llama-bench-impl.dll",
        "llama-batched-bench-impl.dll",
        "llama-completion-impl.dll",
        "llama-fit-params-impl.dll",
        "llama-perplexity-impl.dll",
        "llama-quantize-impl.dll",
    ];
    UNUSED.contains(&lower.as_str())
        || (lower.starts_with("ggml-cpu-") && lower != "ggml-cpu-x64.dll")
}

fn download(dist: &Distribution, cache: &Path) -> Result<()> {
    let client = Client::builder()
        .user_agent("ResearchDesk-xtask/0.1")
        .https_only(true)
        .referer(false)
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .redirect(Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() <= 5
                && url.scheme() == "https"
                && url.port_or_known_default() == Some(443)
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.error("归档下载重定向目标不受信任")
            }
        }))
        .build()?;
    eprintln!("获取 {}", dist.file);
    let mut response = client
        .get(dist.url)
        .send()
        .map_err(reqwest::Error::without_url)?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "下载 {} 失败：HTTP {}",
        dist.file,
        response.status()
    );
    let mut temp = NamedTempFile::new_in(cache)?;
    let mut sha = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut received = 0u64;
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        received += n as u64;
        ensure!(received <= MAX_ARCHIVE_BYTES, "下载超出归档大小上限");
        sha.update(&buf[..n]);
        temp.write_all(&buf[..n])?;
    }
    ensure!(
        hex::encode(sha.finalize()) == dist.sha256,
        "下载的 {} SHA-256 不匹配，未写入缓存",
        dist.file
    );
    temp.as_file().sync_all()?;
    temp.persist_noclobber(cache.join(dist.file))?;
    Ok(())
}

// Regenerate the trust anchor from pinned archives, not from an editable sidecar.
pub(crate) fn stage_runtime(cache: &Path, offline: bool) -> Result<(TempDir, Vec<u8>)> {
    ensure!(plain_metadata(cache)?.is_dir(), "运行时缓存目录无效");
    let stage = TempDir::new_in(cache)?;
    let mut seen = HashSet::new();
    for dist in [&PDFIUM, &LLAMA] {
        let path = cache.join(dist.file);
        if !path.try_exists()? {
            ensure!(!offline, "缺少离线归档：{}", path.display());
            download(dist, cache)?;
        }
        let extracted = extract_verified(&path, dist.sha256, cache)?;
        for entry in WalkDir::new(extracted.path()).min_depth(1) {
            let entry = entry?;
            let meta = plain_metadata(entry.path())?;
            if meta.is_dir() {
                continue;
            }
            ensure!(meta.is_file(), "归档中存在特殊文件");
            let name = relative_name(extracted.path(), entry.path())?;
            let leaf = name.rsplit('/').next().unwrap();
            let output = if dist.name == "pdfium" && leaf.eq_ignore_ascii_case(PDF_DLL) {
                PDF_DLL.to_owned()
            } else if dist.name == "llama" && leaf.eq_ignore_ascii_case("llama-server.exe") {
                SERVER.to_owned()
            } else if dist.name == "llama" && leaf.to_ascii_lowercase().ends_with(".dll") {
                if pruned_llama(leaf) {
                    continue;
                }
                format!("runtime/llama/{leaf}")
            } else if is_notice(&name) {
                let local = name.strip_prefix("licenses/").unwrap_or(&name);
                format!("licenses/{}/{local}", dist.name)
            } else {
                continue;
            };
            ensure!(
                seen.insert(output.to_ascii_lowercase()),
                "运行时文件名冲突：{output}"
            );
            let destination = stage.path().join(&output);
            fs::create_dir_all(destination.parent().unwrap())?;
            fs::rename(entry.path(), destination)?;
        }
    }
    for backend in ["ggml-cpu-x64.dll"] {
        ensure!(
            seen.contains(&format!("runtime/llama/{backend}")),
            "缺少推理后端：{backend}"
        );
    }
    licenses::install(stage.path(), PDFIUM.url, LLAMA.url)?;
    let manifest = inventory(stage.path())?;
    File::create_new(stage.path().join(MANIFEST))?.write_all(&manifest)?;
    Ok((stage, manifest))
}

/// Verifies a prepared or packaged runtime against independently trusted manifest
/// bytes, rejecting changed metadata, unlisted files, links and invalid x64 binaries.
/// This does not authenticate a manifest obtained solely from the directory being checked.
pub fn verify_runtime(root: &Path, trusted_manifest: &[u8]) -> Result<()> {
    ensure!(plain_metadata(root)?.is_dir(), "运行时目录无效");
    let mut manifest = open_file(&root.join(MANIFEST))?;
    ensure!(
        manifest.metadata()?.len() == trusted_manifest.len() as u64,
        "运行时清单长度不符"
    );
    let mut bytes = Vec::with_capacity(trusted_manifest.len());
    manifest.read_to_end(&mut bytes)?;
    ensure!(
        bytes == trusted_manifest,
        "运行时清单不可信，请使用验证过的归档重新准备"
    );
    ensure!(
        inventory(root)? == trusted_manifest,
        "运行时文件增减或摘要不符，拒绝使用"
    );
    Ok(())
}

fn inventory(root: &Path) -> Result<Vec<u8>> {
    let mut entries = BTreeMap::new();
    for entry in WalkDir::new(root).min_depth(1) {
        let entry = entry?;
        if plain_metadata(entry.path())?.is_dir() {
            continue;
        }
        let name = relative_name(root, entry.path())?;
        if name == MANIFEST || name == "research-desk.exe" {
            continue;
        }
        let mut file = open_file(entry.path())?;
        if name == PDF_DLL || name == SERVER || name.starts_with("runtime/llama/") {
            let dll = name.to_ascii_lowercase().ends_with(".dll");
            ensure!(dll || name == SERVER, "运行时含有非预期程序：{name}");
            check_pe(&mut file, dll)
                .with_context(|| format!("无效的 Windows x64 PE 文件：{name}"))?;
        } else {
            ensure!(name.starts_with("licenses/"), "非预期分发文件：{name}");
        }
        entries.insert(name, digest(&mut file)?);
    }
    for required in [
        PDF_DLL,
        SERVER,
        "licenses/pdfium/pdfium.txt",
        "licenses/llama/MIT.txt",
    ] {
        ensure!(entries.contains_key(required), "运行时缺少 {required}");
    }
    ensure!(
        entries
            .keys()
            .any(|k| k.starts_with("runtime/llama/") && k != SERVER),
        "缺少 llama-server 配套 DLL"
    );
    Ok(serde_json::to_vec_pretty(&entries)?)
}

fn relative_name(root: &Path, file: &Path) -> Result<String> {
    Ok(file
        .strip_prefix(root)?
        .to_str()
        .context("分发路径不是 UTF-8")?
        .replace('\\', "/"))
}

// PE/COFF signature, machine, section count, image flags and PE32+ magic. Rewind the
// same open handle so the following digest or copy covers the entire original file.
pub(crate) fn check_pe(file: &mut File, dll: bool) -> Result<()> {
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos)?;
    ensure!(&dos[..2] == b"MZ", "缺少 MZ 签名");
    let offset = u32::from_le_bytes(dos[60..64].try_into().unwrap());
    ensure!(offset >= 64, "无效的 PE 头位置");
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut pe = [0u8; 26];
    file.read_exact(&mut pe)?;
    let word = |index: usize| u16::from_le_bytes([pe[index], pe[index + 1]]);
    let sections = word(6);
    let optional = word(20);
    let flags = word(22);
    ensure!(
        &pe[..4] == b"PE\0\0" && word(4) == 0x8664 && word(24) == 0x20b,
        "不是 x64 PE32+ 文件"
    );
    ensure!(
        flags & 2 != 0 && (flags & 0x2000 != 0) == dll,
        "PE 文件类型不符"
    );
    let headers = u64::from(offset) + 24 + u64::from(optional) + 40 * u64::from(sections);
    ensure!(
        sections > 0 && optional >= 112 && file.metadata()?.len() > headers,
        "PE 节表不完整"
    );
    file.rewind()?;
    Ok(())
}
