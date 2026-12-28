#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::{bail, Result};
use xtask::{assets, bundle, fixtures};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "prepare" => println!("{}", assets::prepare(false)?.display()),
        [cmd, flag] if cmd == "prepare" && flag == "--offline" => {
            println!("{}", assets::prepare(true)?.display());
        }
        [cmd] if cmd == "bundle" => {
            let (directory, zip) = bundle::bundle()?;
            println!(
                "程序目录：{}\n分发包：{}",
                directory.display(),
                zip.display()
            );
        }
        [cmd, flag, root] if cmd == "fixture" && flag == "--root" => {
            let files = fixtures::write_fixture(Path::new(root))?;
            println!("知识库：{}", files.vault.display());
            println!("工程：{}", files.project.display());
            println!("真值参数：{}", files.truth.display());
            println!("排版：{}", files.typeset.display());
        }
        _ => {
            bail!("用法：xtask prepare [--offline] | bundle | fixture --root <全新目录的绝对路径>")
        }
    }
    Ok(())
}
