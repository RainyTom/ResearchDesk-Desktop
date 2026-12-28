#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::env;
use std::error::Error;
use std::fs;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let truth_path = PathBuf::from(args.next().ok_or("缺少真值文件的绝对路径")?);
    if !truth_path.is_absolute() || args.next().is_some() {
        return Err("仅接受一个真值文件的绝对路径".into());
    }
    let mut truth = fs::read_to_string(truth_path)?
        .split_whitespace()
        .map(str::parse::<u64>)
        .collect::<Result<HashSet<_>, _>>()?;
    if truth.is_empty() {
        return Err("真值集合不能为空".into());
    }
    let candidates = fs::read_to_string("candidates.txt")?;
    let mut ids = candidates.split_whitespace();
    let mut hits = 0;
    for _ in 0..4 {
        let id = ids.next().ok_or("候选不足四项")?.parse::<u64>()?;
        if truth.remove(&id) {
            hits += 1;
        }
    }
    println!(r#"{{"step":1,"recall":{:.2}}}"#, f64::from(hits) / 4.0);
    Ok(())
}
