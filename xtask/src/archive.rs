//! Decode only verified archive handles. Never restore ownership, permissions or links.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use zip::ZipArchive;

pub(crate) const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

pub(crate) fn plain_metadata(path: &Path) -> Result<fs::Metadata> {
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("无法读取 {}", path.display()))?;
    ensure!(!meta.is_symlink(), "不接受链接：{}", path.display());
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "拒绝重解析点：{}",
            path.display()
        );
    }
    Ok(meta)
}

pub(crate) fn open_file(path: &Path) -> Result<File> {
    ensure!(
        plain_metadata(path)?.is_file(),
        "不是普通文件：{}",
        path.display()
    );
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // No writer or replacement can race the digest and extraction of this handle.
        options.share_mode(1);
    }
    Ok(options.open(path)?)
}

pub(crate) fn digest(reader: &mut impl Read) -> Result<String> {
    let mut sha = Sha256::new();
    io::copy(reader, &mut sha)?;
    Ok(hex::encode(sha.finalize()))
}

/// Checks SHA-256 before decoding a `.tgz` or `.zip` and returns a fresh private tree
/// owned by the caller. Keeps DLLs, the server and notices only. Unsafe paths, links,
/// duplicate names, truncated content and oversized archives abort the whole extraction.
pub fn extract_verified(path: &Path, expected_sha256: &str, scratch: &Path) -> Result<TempDir> {
    let mut file = open_file(path)?;
    ensure!(
        file.metadata()?.len() <= MAX_ARCHIVE_BYTES,
        "归档超出大小上限"
    );
    ensure!(
        digest(&mut file)? == expected_sha256,
        "归档 SHA-256 不匹配：{}",
        path.display()
    );
    file.rewind()?;
    ensure!(plain_metadata(scratch)?.is_dir(), "暂存目录无效");
    let temp = TempDir::new_in(scratch)?;
    let mut target = Extraction {
        root: temp.path(),
        seen: HashSet::new(),
        binaries: HashSet::new(),
        budget: MAX_EXPANDED_BYTES,
    };
    match path.extension().and_then(|x| x.to_str()) {
        Some("tgz") => target.tgz(file)?,
        Some("zip") => target.zip(file)?,
        _ => bail!("不支持的运行时归档格式"),
    }
    Ok(temp)
}

struct Extraction<'a> {
    root: &'a Path,
    seen: HashSet<String>,
    binaries: HashSet<String>,
    budget: u64,
}

impl Extraction<'_> {
    fn tgz(&mut self, file: File) -> Result<()> {
        let mut tar = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
        for entry in tar.entries()? {
            let mut entry = entry?;
            let kind = entry.header().entry_type();
            ensure!(kind.is_file() || kind.is_dir(), "TAR 含有链接或特殊文件");
            let size = entry.size();
            let destination = self.destination(&entry.path_bytes(), kind.is_dir(), size)?;
            if let Some(file) = destination {
                copy_entry(&mut entry, size, file)?;
            }
        }
        // Read through the gzip footer so a failed CRC cannot be hidden by tar end markers.
        let mut rest = tar.into_inner().take(self.budget + 1);
        ensure!(
            io::copy(&mut rest, &mut io::sink())? <= self.budget,
            "归档尾部过大"
        );
        Ok(())
    }

    fn zip(&mut self, file: File) -> Result<()> {
        let mut footer = file.try_clone()?;
        let mut zip = ZipArchive::new(BufReader::new(file))?;
        // zip 4 stores entries in a name-keyed index. An identical second name
        // disappears there, so also compare the count in the ordinary ZIP footer.
        let mut end = [0u8; 22];
        footer.seek(SeekFrom::End(-22 - zip.comment().len() as i64))?;
        footer.read_exact(&mut end)?;
        let count = usize::from(u16::from_le_bytes([end[10], end[11]]));
        ensure!(
            &end[..4] == b"PK\x05\x06" && count <= MAX_ENTRIES && count == zip.len(),
            "ZIP 目录无效、过大或存在重名条目"
        );
        ensure!(!zip.has_overlapping_files()?, "ZIP 条目数据相互重叠");
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index)?;
            let dir = entry.is_dir();
            let mode = entry.unix_mode().unwrap_or_default() & 0o170000;
            ensure!(
                !entry.is_symlink() && (mode == 0 || mode == if dir { 0o040000 } else { 0o100000 }),
                "ZIP 含有链接或特殊文件"
            );
            let size = entry.size();
            if let Some(file) = self.destination(entry.name_raw(), dir, size)? {
                copy_entry(&mut entry, size, file)?;
            }
        }
        Ok(())
    }

    fn destination(&mut self, bytes: &[u8], dir: bool, size: u64) -> Result<Option<File>> {
        let name = std::str::from_utf8(bytes)?;
        let name = if dir {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        let name = name.strip_prefix("./").unwrap_or(name);
        ensure!(self.seen.len() < MAX_ENTRIES, "归档条目过多");
        ensure!(
            (name == "." && dir) || name.split('/').all(safe_part),
            "归档含有不安全路径：{name}"
        );
        // The loader directory is flat; binaries in different subdirectories
        // with the same leaf would otherwise overwrite one another at assembly.
        let leaf = name.rsplit('/').next().unwrap();
        let binary = !dir
            && (leaf.eq_ignore_ascii_case("llama-server.exe")
                || leaf
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("dll")));
        ensure!(
            self.seen.insert(name.to_ascii_lowercase())
                && (!binary || self.binaries.insert(leaf.to_ascii_lowercase())),
            "归档条目重名：{name}"
        );
        self.budget = self
            .budget
            .checked_sub(size)
            .context("解包内容超出大小上限")?;
        if dir {
            ensure!(size == 0, "归档目录含有数据");
            return Ok(None);
        }
        if !binary && !is_notice(name) {
            return Ok(None);
        }
        let destination = self.root.join(name);
        fs::create_dir_all(destination.parent().unwrap())?;
        Ok(Some(File::create_new(destination)?))
    }
}

fn copy_entry(body: &mut impl Read, size: u64, mut file: File) -> Result<()> {
    ensure!(
        io::copy(&mut body.take(size + 1), &mut file)? == size,
        "归档条目长度不符"
    );
    Ok(())
}

// The two pinned binary distributions use ASCII member names. Restrict this format
// rather than relying on host-specific Unicode folding or Windows path normalization.
fn safe_part(part: &str) -> bool {
    if part.is_empty()
        || !part.is_ascii()
        || part.ends_with([' ', '.'])
        || part
            .bytes()
            .any(|c| c.is_ascii_control() || b"\\:*?\"<>|".contains(&c))
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !matches!(
        stem.as_bytes(),
        [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
    )
}

pub(crate) fn is_notice(name: &str) -> bool {
    name.split('/').any(|part| {
        [
            "license",
            "licence",
            "copying",
            "notice",
            "third-party",
            "third_party",
            "copyright",
        ]
        .iter()
        .any(|prefix| {
            part.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
    })
}
