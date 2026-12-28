#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;

use anyhow::Result;
use flate2::{write::GzEncoder, Compression};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use xtask::{assets, fixtures};
use zip::{write::SimpleFileOptions, ZipWriter};

fn digest(path: &Path) -> Result<String> {
    Ok(hex::encode(Sha256::digest(fs::read(path)?)))
}

fn zip(path: &Path, entries: &[&str], link: bool) -> Result<String> {
    let mut zip = ZipWriter::new(File::create_new(path)?);
    for name in entries {
        zip.start_file(*name, SimpleFileOptions::default())?;
        zip.write_all(b"archive payload")?;
    }
    if link {
        zip.add_symlink("alias.dll", "../outside", SimpleFileOptions::default())?;
    }
    zip.finish()?;
    digest(path)
}

fn tgz(path: &Path, entries: &[(&str, tar::EntryType)]) -> Result<String> {
    let mut tar = tar::Builder::new(GzEncoder::new(File::create_new(path)?, Compression::fast()));
    for &(name, kind) in entries {
        let mut header = tar::Header::new_gnu();
        // Set the raw field so the tar writer cannot normalize adversarial paths.
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(0o644);
        let payload: &[u8] = if kind.is_file() {
            b"archive payload"
        } else {
            header.set_link_name("outside")?;
            b""
        };
        header.set_size(payload.len() as u64);
        header.set_cksum();
        tar.append(&header, payload)?;
    }
    tar.into_inner()?.finish()?;
    digest(path)
}

#[test]
fn stale_archive_digest_prevents_extraction_without_changing_cache() -> Result<()> {
    let dir = tempdir()?;
    let archive = dir.path().join("cached.zip");
    zip(&archive, &["llama-server.exe"], false)?;
    let before = fs::read(&archive)?;
    let error = assets::extract_verified(&archive, &"0".repeat(64), dir.path()).unwrap_err();
    assert!(error.to_string().contains("SHA-256"));
    assert_eq!(fs::read(&archive)?, before);
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn zip_rejects_escaping_names_links_and_windows_aliases() -> Result<()> {
    let dir = tempdir()?;
    let cases: &[(&[&str], bool)] = &[
        (&["../outside.dll"], false),
        (&["/absolute.dll"], false),
        (&[r"C:\outside.dll"], false),
        (&[r"..\outside.dll"], false),
        (&["bin/foo.dll:stream"], false),
        (&["CON.txt"], false),
        (&["bin/foo.dll", "BIN/FOO.DLL"], false),
        (&["one/llama-server.exe", "two/llama-server.exe"], false),
        (&["llama-server.exe"], true),
    ];
    for (index, &(entries, link)) in cases.iter().enumerate() {
        let archive = dir.path().join(format!("case{index}.zip"));
        let sha = zip(&archive, entries, link)?;
        assert!(
            assets::extract_verified(&archive, &sha, dir.path()).is_err(),
            "{entries:?}"
        );
    }
    assert!(!dir.path().join("outside.dll").exists());
    Ok(())
}

#[test]
fn zip_rejects_exact_duplicates_even_when_index_collapses_names() -> Result<()> {
    let dir = tempdir()?;
    let archive = dir.path().join("duplicate.zip");
    zip(&archive, &["a.dll", "b.dll"], false)?;
    let mut bytes = fs::read(&archive)?;
    for i in 0..=bytes.len() - 5 {
        if &bytes[i..i + 5] == b"b.dll" {
            bytes[i] = b'a';
        }
    }
    fs::write(&archive, bytes)?;
    assert!(assets::extract_verified(&archive, &digest(&archive)?, dir.path()).is_err());
    Ok(())
}

#[test]
fn tgz_rejects_traversal_absolute_paths_links_and_duplicates() -> Result<()> {
    use tar::EntryType::{Link, Regular, Symlink};
    let dir = tempdir()?;
    let cases: &[&[(&str, tar::EntryType)]] = &[
        &[("../outside.dll", Regular)],
        &[("/outside.dll", Regular)],
        &[("bin/pdfium.dll", Symlink)],
        &[("bin/pdfium.dll", Link)],
        &[("bin/pdfium.dll", Regular), ("./bin/pdfium.dll", Regular)],
        &[("bin/pdfium.dll", Regular), ("other/pdfium.dll", Regular)],
    ];
    for (index, entries) in cases.iter().enumerate() {
        let archive = dir.path().join(format!("case{index}.tgz"));
        let sha = tgz(&archive, entries)?;
        assert!(assets::extract_verified(&archive, &sha, dir.path()).is_err());
    }
    assert!(!dir.path().join("outside.dll").exists());
    Ok(())
}

#[test]
fn verified_archives_keep_binary_and_license_payloads_in_private_directories() -> Result<()> {
    let dir = tempdir()?;
    let pdfium = dir.path().join("pdfium.tgz");
    let llama = dir.path().join("llama.zip");
    let sha = tgz(
        &pdfium,
        &[
            ("./bin/pdfium.dll", tar::EntryType::Regular),
            ("licenses/icu.txt", tar::EntryType::Regular),
        ],
    )?;
    let pdf = assets::extract_verified(&pdfium, &sha, dir.path())?;
    let sha = zip(&llama, &["llama-server.exe", "ggml.dll", "LICENSE"], false)?;
    let llm = assets::extract_verified(&llama, &sha, dir.path())?;
    assert_ne!(pdf.path(), llm.path());
    for path in [
        pdf.path().join("bin/pdfium.dll"),
        pdf.path().join("licenses/icu.txt"),
        llm.path().join("ggml.dll"),
        llm.path().join("LICENSE"),
    ] {
        assert_eq!(fs::read(path)?, b"archive payload");
    }
    Ok(())
}

type Manifest = std::collections::BTreeMap<&'static str, String>;
const NOTICE: &str = "licenses/pdfium/pdfium.txt";

// A data-only AMD64 PE32+ image with one aligned, read-only section. Never loaded.
fn pe_image(dll: bool) -> [u8; 1024] {
    let mut image = [0u8; 1024];
    image[..2].copy_from_slice(b"MZ");
    image[0x3c..0x40].copy_from_slice(&128u32.to_le_bytes());
    let pe = &mut image[128..];
    pe[..4].copy_from_slice(b"PE\0\0");
    pe[4..6].copy_from_slice(&0x8664u16.to_le_bytes());
    pe[6..8].copy_from_slice(&1u16.to_le_bytes());
    pe[20..22].copy_from_slice(&240u16.to_le_bytes());
    let flags: u16 = if dll { 0x2022 } else { 0x0022 };
    pe[22..24].copy_from_slice(&flags.to_le_bytes());
    let optional = &mut pe[24..264];
    optional[..2].copy_from_slice(&0x20bu16.to_le_bytes());
    optional[8..12].copy_from_slice(&512u32.to_le_bytes());
    optional[24..32].copy_from_slice(&0x140000000u64.to_le_bytes());
    optional[32..36].copy_from_slice(&4096u32.to_le_bytes());
    optional[36..40].copy_from_slice(&512u32.to_le_bytes());
    optional[40..42].copy_from_slice(&6u16.to_le_bytes());
    optional[48..50].copy_from_slice(&6u16.to_le_bytes());
    optional[56..60].copy_from_slice(&8192u32.to_le_bytes());
    optional[60..64].copy_from_slice(&512u32.to_le_bytes());
    optional[68..70].copy_from_slice(&3u16.to_le_bytes());
    optional[108..112].copy_from_slice(&16u32.to_le_bytes());
    let section = &mut pe[264..304];
    section[..6].copy_from_slice(b".rdata");
    section[8..12].copy_from_slice(&1u32.to_le_bytes());
    section[12..16].copy_from_slice(&4096u32.to_le_bytes());
    section[16..20].copy_from_slice(&512u32.to_le_bytes());
    section[20..24].copy_from_slice(&512u32.to_le_bytes());
    section[36..40].copy_from_slice(&0x40000040u32.to_le_bytes());
    image
}

fn write_manifest(root: &Path, manifest: &Manifest) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec_pretty(manifest)?;
    fs::write(root.join("runtime-manifest.json"), &bytes)?;
    Ok(bytes)
}

fn valid_runtime(root: &Path) -> Result<(Manifest, Vec<u8>)> {
    let mut manifest = Manifest::new();
    for name in [
        "pdfium.dll",
        "runtime/llama/llama-server.exe",
        "runtime/llama/ggml.dll",
        NOTICE,
        "licenses/llama/MIT.txt",
    ] {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        if name.starts_with("licenses/") {
            fs::write(&path, b"original")?;
        } else {
            fs::write(&path, pe_image(name.ends_with(".dll")))?;
        }
        manifest.insert(name, digest(&path)?);
    }
    let trusted = write_manifest(root, &manifest)?;
    assets::verify_runtime(root, &trusted)?;
    Ok((manifest, trusted))
}

#[test]
fn a_self_consistent_manifest_does_not_make_invalid_pe_files_executable() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let (mut manifest, _) = valid_runtime(root)?;
    let dll = root.join("pdfium.dll");
    fs::write(&dll, b"MZ truncated")?;
    manifest.insert("pdfium.dll", digest(&dll)?);
    let bytes = write_manifest(root, &manifest)?;
    let error = assets::verify_runtime(root, &bytes).unwrap_err();
    assert!(format!("{error:#}").contains("PE"));
    Ok(())
}

#[test]
fn runtime_rejects_equal_length_sidecar_edit_with_untouched_files() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let (mut manifest, trusted) = valid_runtime(root)?;
    manifest.insert(NOTICE, hex::encode(Sha256::digest(b"modified")));
    let changed = write_manifest(root, &manifest)?;
    assert_eq!(changed.len(), trusted.len());
    assert_ne!(changed, trusted);
    assert!(assets::verify_runtime(root, &trusted).is_err());
    Ok(())
}

#[test]
fn runtime_rejects_changed_notice_even_with_recomputed_sidecar() -> Result<()> {
    let dir = tempdir()?;
    let root = dir.path();
    let (mut manifest, trusted) = valid_runtime(root)?;
    let notice = root.join(NOTICE);
    fs::write(&notice, b"modified")?;
    assert!(assets::verify_runtime(root, &trusted).is_err());

    manifest.insert(NOTICE, digest(&notice)?);
    let changed = write_manifest(root, &manifest)?;
    assert_eq!(changed.len(), trusted.len());
    assert_ne!(changed, trusted);
    // The new pair is internally consistent, but is not the original distribution.
    assets::verify_runtime(root, &changed)?;
    assert!(assets::verify_runtime(root, &trusted).is_err());
    Ok(())
}

#[test]
fn fixture_keeps_inputs_external_and_never_overwrites_a_reused_root() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("研舟 验收");
    let files = fixtures::write_fixture(&root)?;
    assert_eq!(fs::read_to_string(&files.truth)?.trim(), "1 2 3 4");
    assert!(!files.project.join("truth.txt").exists());
    assert!(!root.join("应用数据").exists());
    assert!(files.pdf.is_file());
    assert!(files.other_report.is_file());
    assert!(!files
        .pdf
        .with_file_name(files.other_report.file_name().unwrap())
        .with_extension("pdf")
        .exists());
    fs::write(&files.candidates, b"1 2 3 4")?;
    assert!(fixtures::write_fixture(&root).is_err());
    assert_eq!(fs::read(&files.candidates)?, b"1 2 3 4");
    Ok(())
}

#[test]
fn evaluation_program_scores_top_four_and_fails_without_truth() -> Result<()> {
    let temp = tempdir()?;
    let files = fixtures::write_fixture(&temp.path().join("核验 工程"))?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let status = Command::new(rustc)
        .current_dir(&files.project)
        .args(["--edition=2024", "evaluate.rs", "-o", "evaluate.exe"])
        .status()?;
    assert!(status.success());
    let run = |truth: &Path| {
        Command::new(files.project.join("evaluate.exe"))
            .current_dir(&files.project)
            .arg(truth)
            .output()
    };
    for (replacement, expected) in [
        (None, 0.75),
        (Some("1 2 3 4"), 1.0),
        (Some("1 2 3 9 4"), 0.75),
    ] {
        if let Some(value) = replacement {
            fs::write(&files.candidates, value)?;
        }
        let output = run(&files.truth)?;
        assert!(output.status.success());
        let json: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(json, serde_json::json!({"step": 1, "recall": expected}));
    }
    let missing = run(&files.project.join("absent.txt"))?;
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    Ok(())
}
