//! Batch verification utility. Never replaces the input files.
#[path = "../codec.rs"]
mod codec;
use anyhow::{Context, Result, ensure};
use std::{collections::HashMap, fs, io::Write, path::PathBuf};
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(args.next().context("songs directory required")?);
    let output = PathBuf::from(args.next().context("empty staging directory required")?);
    fs::create_dir(&output)?;
    let mut folders = fs::read_dir(&input)?.collect::<std::io::Result<Vec<_>>>()?;
    folders.sort_by_key(|f| f.file_name());
    let mut known = HashMap::new();
    let mut report = fs::File::create(output.join("verified.tsv"))?;
    for folder in folders {
        ensure!(folder.file_type()?.is_dir(), "Unexpected song entry");
        let path = folder.path().join("session.iem");
        let dest = output.join(folder.file_name()).with_extension("iem");
        let mut file = tempfile::NamedTempFile::new_in(&output)?;
        let digest = codec::verified_v1(&path, file.as_file_mut())?;
        let duplicate = known.get(&digest);
        if let Some(other) = duplicate {
            fs::hard_link(other, &dest)?;
        } else {
            file.persist(&dest)?;
        }
        let hash = digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        writeln!(
            report,
            "{}\t{}\t{}\t{}\t{}",
            folder.file_name().to_string_lossy(),
            path.metadata()?.len(),
            dest.metadata()?.len(),
            hash,
            duplicate.is_some()
        )?;
        report.flush()?;
        println!(
            "Verified {}: {} -> {}",
            folder.file_name().to_string_lossy(),
            path.metadata()?.len(),
            dest.metadata()?.len()
        );
        known.insert(digest, dest);
    }
    Ok(())
}
