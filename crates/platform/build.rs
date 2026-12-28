use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let prepared = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../.runtime/win-x64-vulkan/runtime-manifest.json");
    println!("cargo::rerun-if-changed={}", prepared.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("runtime-manifest.json");
    // An unprepared build still supports editing, but cannot load native runtimes.
    let manifest = match fs::read(prepared) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    fs::write(out, manifest)
}
