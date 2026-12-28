//! Pinned GGUF downloads. No model credentials, arbitrary URLs or implicit downloads.
mod targets;

pub(crate) use targets::target;
use rd_core::{DeskError, ProviderKind, Result, Revision, RouteSnapshot};
use rd_platform::{Roots, open_local_file};
use reqwest::{
    Client,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime},
};
use tempfile::{Builder, TempPath};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Size in bytes and SHA-256 from the repository's LFS metadata.
pub struct CatalogItem {
    pub repo: &'static str,
    pub revision: &'static str,
    pub file: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub license: &'static str,
}

/// The closed set of translation weights available for explicit download.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TranslationPreset {
    HyMt3,
    Index,
    HyMt2,
    Lmt4,
    Lmt06,
    Gemma4,
}

impl TranslationPreset {
    /// Stable installer slots, in discriminant order.
    pub const ALL: [Self; 6] = [
        Self::HyMt3,
        Self::Index,
        Self::HyMt2,
        Self::Lmt4,
        Self::Lmt06,
        Self::Gemma4,
    ];

    /// Publisher's model name without the quantization suffix.
    pub fn name(self) -> &'static str {
        match self {
            Self::HyMt3 => "Hy-MT3-1.8B",
            Self::Index => "Index-Translate-2B",
            Self::HyMt2 => "Hy-MT2-7B",
            Self::Lmt4 => "LMT-60-4B",
            Self::Lmt06 => "LMT-60-0.6B",
            Self::Gemma4 => "TranslateGemma-4B",
        }
    }

    /// Original model publisher. The GGUF distributor is identified separately by `item().repo`.
    pub fn publisher(self) -> &'static str {
        match self {
            Self::HyMt3 | Self::HyMt2 => rd_core::tr!("Tencent Hunyuan", "腾讯混元"),
            Self::Index => rd_core::tr!("Bilibili Index Team", "哔哩哔哩 Index 团队"),
            Self::Lmt4 | Self::Lmt06 => rd_core::tr!("NiuTrans", "小牛翻译 NiuTrans"),
            Self::Gemma4 => "Google",
        }
    }

    /// GGUF quantization of this specific downloadable file.
    pub fn quantization(self) -> &'static str {
        match self {
            Self::HyMt3 => "Q4_K_M",
            Self::Index | Self::HyMt2 | Self::Lmt4 | Self::Lmt06 | Self::Gemma4 => "Q8_0",
        }
    }

    /// Whether to flag this integration as experimental, not a quality ranking.
    pub fn experimental(self) -> bool {
        self == Self::Gemma4
    }

    /// Whether the publisher's translation template accepts terminology constraints.
    pub fn supports_glossary(self) -> bool {
        matches!(self, Self::HyMt3 | Self::HyMt2 | Self::Index)
    }

    /// Pinned GGUF source, filename, byte count and LFS digest.
    pub fn item(self) -> &'static CatalogItem {
        match self {
            Self::HyMt3 => &CatalogItem {
                repo: "tencent/Hy-MT3-1.8B-GGUF",
                revision: "main",
                file: "Hy-MT3-1.8B-Q4_K_M.gguf",
                bytes: 1_348_432_160,
                sha256: "bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942",
                license: "Apache-2.0",
            },
            Self::Index => &CatalogItem {
                repo: "IndexTeam/Index-Translate-2B-GGUF",
                revision: "main",
                file: "Index-Translate-2B.Q8_0.gguf",
                bytes: 2_076_674_560,
                sha256: "a09d287f41d297206947a2e51acc29dd03c8b22356111fdb1e289c0c97c173f3",
                license: "Apache-2.0",
            },
            Self::HyMt2 => &CatalogItem {
                repo: "tencent/Hy-MT2-7B-GGUF",
                revision: "main",
                file: "HY-MT2-7B-Q8_0.gguf",
                bytes: 7_981_928_896,
                sha256: "58b3ad55dd6f6fa08c695cddc34fb5f8f708a844f78ae10508071914b0ed67c0",
                license: "Apache-2.0",
            },
            Self::Lmt4 => &CatalogItem {
                repo: "mradermacher/LMT-60-4B-GGUF",
                revision: "fd76914adb08e4aa076ef7044e0f3b54d5987a5d",
                file: "LMT-60-4B.Q8_0.gguf",
                bytes: 4_693_671_104,
                sha256: "2c37f470f7e2ad0759290e099629161a1ddf5657d653a827dd28bee154fa6629",
                license: "Apache-2.0",
            },
            Self::Lmt06 => &CatalogItem {
                repo: "mradermacher/LMT-60-0.6B-GGUF",
                revision: "86942b9f925bfccd4196d4982578b46413a1f73f",
                file: "LMT-60-0.6B.Q8_0.gguf",
                bytes: 804_753_504,
                sha256: "687f437379cf9c20f37e8bb973e084ab2bb4604f01b53292392253129df7261e",
                license: "Apache-2.0",
            },
            Self::Gemma4 => &CatalogItem {
                repo: "bullerwins/translategemma-4b-it-GGUF",
                revision: "7c938465a870d8624bcfa98a8e4a3510053c19a8",
                file: "translategemma-4b-it-Q8_0.gguf",
                bytes: 4_130_417_472,
                sha256: "75e70fb909803e68e5e0eaa22ee95881fc5fa4e55d8dfd6712b39e4983379345",
                license: "Gemma Terms of Use",
            },
        }
    }

    fn digest(self) -> Revision {
        static DIGESTS: LazyLock<[Revision; TranslationPreset::ALL.len()]> = LazyLock::new(|| {
            TranslationPreset::ALL.map(|preset| {
                preset.item().sha256.parse().expect("catalog SHA-256")
            })
        });
        DIGESTS[self as usize]
    }

    /// Compare inspected bytes independently of the local filename, without disk I/O.
    pub fn matches(self, weights: &Weights) -> bool {
        weights.bytes == self.item().bytes && weights.sha == self.digest()
    }

    /// Resolve the exact managed weights frozen at approval, never a mutable label or alias.
    pub fn for_route(route: &RouteSnapshot) -> Option<Self> {
        if route.kind != ProviderKind::ManagedGguf {
            return None;
        }
        let sha = route.weights?;
        Self::ALL.into_iter().find(|preset| preset.digest() == sha)
    }

    pub(crate) fn identify(weights: &Weights) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.matches(weights))
    }
}

impl CatalogItem {
    /// HTTPS origin displayed before the user opts in.
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repo, self.revision, self.file
        )
    }
}

/// Byte progress for the transfer or its separate disk verification pass.
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub bytes: u64,
    pub total: u64,
    pub verifying: bool,
}

/// A reference to local weights; importing does not copy or rewrite the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Weights {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha: Revision,
}

fn named(name: &str, needle: &str) -> bool {
    name.as_bytes()
        .windows(needle.len())
        .any(|s| s.eq_ignore_ascii_case(needle.as_bytes()))
}

pub(crate) fn is_index(name: &str) -> bool {
    named(name, "index-translate-2b") || named(name, "index_translate_2b")
}

pub(crate) fn is_translation_name(name: &str) -> bool {
    is_index(name)
        || named(name, "hy-mt")
        || named(name, "hy_mt")
        || named(name, "hymt3")
        || named(name, "lmt-60-")
        || named(name, "lmt_60_")
        || named(name, "translategemma")
        || named(name, "translate-gemma")
}

pub(crate) fn translation_only(weights: &Weights) -> bool {
    TranslationPreset::identify(weights).is_some()
        || weights
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_translation_name)
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(DeskError::Cancelled)
    } else {
        Ok(())
    }
}

fn invalid_weights() -> DeskError {
    DeskError::Invalid(rd_core::tr!("Invalid GGUF header or length. Select a complete weights file.", "GGUF 文件头或长度无效，请重新选择完整的权重文件").into())
}

impl Weights {
    /// Inspect an explicit local file on a blocking worker, retaining its digest and exact byte count.
    pub fn inspect(path: &Path) -> Result<Self> {
        Self::inspect_with(path, &CancellationToken::new(), |_| {})
    }

    /// Hash in bounded memory. The callback never receives bytes of the model itself.
    pub fn inspect_with(
        path: &Path,
        cancel: &CancellationToken,
        report: impl Fn(Progress),
    ) -> Result<Self> {
        check_cancel(cancel)?;
        let mut file = open_local_file(path)?;
        let total = file.metadata()?.len();
        let mut header = [0u8; 24];
        if total < header.len() as u64 {
            return Err(invalid_weights());
        }
        file.read_exact(&mut header)?;
        let version = u32::from_le_bytes(header[4..8].try_into().expect("four bytes"));
        if &header[..4] != b"GGUF" || !matches!(version, 2 | 3) || header[8..16] == [0; 8] {
            return Err(invalid_weights());
        }
        let mut digest = Sha256::new();
        digest.update(header);
        let mut bytes = header.len() as u64;
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            check_cancel(cancel)?;
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
            bytes += n as u64;
            report(Progress {
                bytes,
                total,
                verifying: true,
            });
        }
        if bytes != total {
            return Err(invalid_weights());
        }
        Ok(Self {
            path: path.to_owned(),
            bytes,
            sha: Revision(digest.finalize().into()),
        })
    }

    /// Re-read local bytes and reject replacement or corruption instead of adopting a new digest.
    pub fn verify(&self) -> Result<()> {
        if Self::inspect(&self.path)? != *self {
            return Err(DeskError::Conflict(
                rd_core::tr!("GGUF contents changed. Select the file again and verify its hash.", "GGUF 内容已改变，请重新选择文件并核对摘要").into(),
            ));
        }
        Ok(())
    }
}

/// Only these exact HTTPS origins may deliver a pinned model or its signed CDN redirect.
pub fn allowed_download(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.fragment().is_none()
        && matches!(
            url.host_str(),
            Some(
                "huggingface.co"
                    | "cdn-lfs.huggingface.co"
                    | "cdn-lfs.hf.co"
                    | "cdn-lfs-us-1.hf.co"
                    | "cdn-lfs-eu-1.hf.co"
                    | "cas-bridge.xethub.hf.co"
                    | "transfer.xethub.hf.co"
                    | "us.aws.cdn.hf.co"
                    | "eu.aws.cdn.hf.co"
            )
        )
}

/// Whether a validated HTTP response may extend a prefix or must use a different new file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Fresh,
    Append,
}

/// Validate status, Content-Range and optional Content-Length against the pinned byte count.
pub fn resume_plan(
    status: u16,
    range: Option<&str>,
    length: Option<u64>,
    offset: u64,
    total: u64,
) -> Result<Transfer> {
    if offset < total {
        match status {
            200 if range.is_none() && length.is_none_or(|n| n == total) => {
                return Ok(Transfer::Fresh);
            }
            206 if length.is_none_or(|n| n == total - offset) => {
                let expected = format!("bytes {offset}-{}/{total}", total - 1);
                if range.is_some_and(|s| s.eq_ignore_ascii_case(&expected)) {
                    return Ok(if offset == 0 {
                        Transfer::Fresh
                    } else {
                        Transfer::Append
                    });
                }
            }
            _ => {}
        }
    }
    Err(DeskError::Protocol(rd_core::trf!(
        "HTTP {status}: Download size or resume range differs from the catalog. Temporary file retained.",
        "HTTP {status}：下载长度或续传范围与目录不符，已保留临时文件"
    )))
}

fn latest_partial(dir: &Path, item: &CatalogItem) -> Result<Option<(PathBuf, u64)>> {
    let prefix = format!("{}-", item.file);
    let mut latest: Option<(SystemTime, PathBuf, u64)> = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(&prefix) || !name.ends_with(".part") {
            continue;
        }
        let path = entry.path();
        let metadata = open_local_file(&path)?.metadata()?;
        let modified = metadata.modified()?;
        if metadata.len() <= item.bytes
            && latest.as_ref().is_none_or(|(time, _, _)| modified > *time)
        {
            latest = Some((modified, path, metadata.len()));
        }
    }
    Ok(latest.map(|(_, path, len)| (path, len)))
}

fn transfer_error(error: &reqwest::Error) -> DeskError {
    let message = if error.is_timeout() {
        rd_core::tr!("Download timed out.", "下载超时")
    } else if error.is_redirect() {
        rd_core::tr!("Download redirected outside the allowed HTTPS distribution services.", "下载重定向不属于允许的 HTTPS 分发服务")
    } else {
        rd_core::tr!("Download failed. Check your connection or resume later.", "无法下载，请检查网络或稍后续传")
    };
    DeskError::Unavailable(message.into())
}

async fn transfer(
    item: &CatalogItem,
    roots: &Roots,
    dir: &Path,
    cancel: &CancellationToken,
    report: &(dyn Fn(Progress) + Send + Sync),
) -> Result<PathBuf> {
    let current = latest_partial(dir, item)?;
    let offset = current.as_ref().map_or(0, |(_, n)| *n);
    report(Progress {
        bytes: offset,
        total: item.bytes,
        verifying: false,
    });
    if let Some((path, n)) = &current
        && *n == item.bytes
    {
        return Ok(path.clone());
    }
    let policy = Policy::custom(|attempt| {
        if attempt.previous().len() < 6 && allowed_download(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("invalid model distribution redirect")
        }
    });
    let client = Client::builder()
        .redirect(policy)
        .https_only(true)
        .referer(false)
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|error| transfer_error(&error))?;
    let mut request = client.get(item.url()).header(ACCEPT_ENCODING, "identity");
    if offset != 0 {
        request = request.header(RANGE, format!("bytes={offset}-"));
    }
    let mut response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(DeskError::Cancelled),
        result = request.send() => result.map_err(|e| transfer_error(&e))?,
    };
    let range = response
        .headers()
        .get(CONTENT_RANGE)
        .map(|v| {
            v.to_str()
                .map_err(|_| DeskError::Protocol(rd_core::tr!("Unknown resume range. No data appended.", "无法识别续传范围，未追加数据").into()))
        })
        .transpose()?;
    let mode = resume_plan(
        response.status().as_u16(),
        range,
        response.content_length(),
        offset,
        item.bytes,
    )?;
    if roots.model_directory()? != dir {
        return Err(DeskError::Denied(rd_core::tr!("Model folder changed. Select the workspace again.", "模型目录已变更，请重新选择工作区").into()));
    }
    let (file, path, mut bytes) = match mode {
        Transfer::Fresh => {
            let file = Builder::new()
                .prefix(&format!("{}-", item.file))
                .suffix(".part")
                .tempfile_in(dir)?;
            let (file, path) = file.keep().map_err(|e| DeskError::Io(e.error))?;
            (file, path, 0)
        }
        Transfer::Append => {
            let (path, _) = current.ok_or_else(invalid_weights)?;
            let name = path.file_name().ok_or_else(invalid_weights)?;
            let file = roots.open_model_partial(Path::new(name))?;
            if file.metadata()?.len() != offset {
                return Err(DeskError::Conflict(rd_core::tr!("Partial file changed. Download again.", "续传文件已被修改，请重新下载").into()));
            }
            (file, path, offset)
        }
    };
    let mut file = tokio::fs::File::from_std(file);
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                file.flush().await?;
                return Err(DeskError::Cancelled);
            }
            result = response.chunk() => result.map_err(|e| transfer_error(&e))?,
        };
        let Some(chunk) = chunk else { break };
        if chunk.len() as u64 > item.bytes - bytes {
            return Err(invalid_weights());
        }
        file.write_all(&chunk).await?;
        bytes += chunk.len() as u64;
        report(Progress {
            bytes,
            total: item.bytes,
            verifying: false,
        });
    }
    file.flush().await?;
    // Resumed handles are append-only; Windows FlushFileBuffers requires GENERIC_WRITE.
    if mode == Transfer::Fresh {
        file.sync_all().await?;
    }
    drop(file);
    if bytes != item.bytes {
        return Err(DeskError::Protocol(
            rd_core::tr!("Download incomplete. Temporary file kept for resuming.", "下载未完成，已保留临时文件供续传").into(),
        ));
    }
    Ok(path)
}

fn publish(source: &Path, target: &Path) -> Result<()> {
    let mut temp = TempPath::try_from_path(source)?;
    temp.disable_cleanup(true);
    temp.persist_noclobber(target)
        .map_err(|e| DeskError::Io(e.error))
}

/// Download the pinned translation weights after opt-in. Pause retains partial bytes; no final file is overwritten.
pub async fn download_translation(
    preset: TranslationPreset,
    roots: Roots,
    cancel: CancellationToken,
    report: impl Fn(Progress) + Send + Sync + 'static,
) -> Result<Weights> {
    check_cancel(&cancel)?;
    let item = preset.item();
    let dir = roots.model_directory()?;
    let target = dir.join(item.file);
    let cached = target.try_exists()?;
    let path = if cached {
        target.clone()
    } else {
        transfer(item, &roots, &dir, &cancel, &report).await?
    };
    tokio::task::spawn_blocking(move || {
        let result = Weights::inspect_with(&path, &cancel, report);
        check_cancel(&cancel)?;
        if roots.model_directory()? != dir || path.parent() != Some(dir.as_path()) {
            return Err(DeskError::Denied(rd_core::tr!("Model folder changed. Downloaded file not published.", "模型目录已变更，未发布下载文件").into()));
        }
        let valid = match result {
            Ok(weights) if preset.matches(&weights) => weights,
            Err(error @ DeskError::Io(_)) => return Err(error),
            _ => {
                if !cached {
                    publish(&path, &path.with_extension("rejected"))?;
                }
                return Err(DeskError::Invalid(if cached {
                    rd_core::tr!("Existing file does not match the catalog hash. Nothing was overwritten. Check the download folder.", "已有同名文件与目录摘要不符，未覆盖；请核对下载目录").into()
                } else {
                    rd_core::tr!("Model header or SHA-256 check failed. File quarantined. Download again.", "模型头或 SHA-256 校验失败，已隔离错误文件，请重新下载").into()
                }));
            }
        };
        if !cached {
            publish(&path, &target)?;
        }
        Ok(Weights {
            path: target,
            ..valid
        })
    })
    .await
    .map_err(|_| DeskError::Unavailable(rd_core::tr!("Verification interrupted. Check the downloaded file again.", "校验被中断，请重新核对下载文件").into()))?
}
