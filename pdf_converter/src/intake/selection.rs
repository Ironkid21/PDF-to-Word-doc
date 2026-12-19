use crate::core::models::JobItem;
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};
use walkdir::WalkDir;

pub fn add_path(items: &mut Vec<JobItem>, path: &Path) -> Result<()> {
    if items.len() >= 30 { bail!("The submission limit is 30 selected items."); }
    if path.is_dir() {
        let root_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("Selected folder").to_string();
        let mut found = Vec::new();
        for entry in WalkDir::new(path).follow_links(false).sort_by_file_name() {
            let entry = entry?;
            if entry.file_type().is_file() && entry.path().extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("pdf")) { found.push(entry.path().to_path_buf()); }
        }
        for file in found { add_pdf(items, &file, &root_name)?; }
    } else {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("pdf") { add_pdf(items, path, "PDF")?; }
        else if ext.eq_ignore_ascii_case("zip") { bail!("ZIP intake is planned but archive extraction is not implemented in this prototype."); }
        else { bail!("Unsupported input. Select a PDF, folder or ZIP archive."); }
    }
    Ok(())
}
fn add_pdf(items: &mut Vec<JobItem>, path: &Path, kind: &str) -> Result<()> {
    if items.len() >= 30 { bail!("The submission limit of 30 selected items has been reached."); }
    let mut file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let mut hasher = Sha256::new(); let mut buf = [0u8; 64 * 1024];
    loop { let n = file.read(&mut buf)?; if n == 0 { break; } hasher.update(&buf[..n]); }
    let hash = hex::encode(hasher.finalize());
    if items.iter().any(|i| i.sha256.as_deref() == Some(&hash)) { return Ok(()); }
    let display_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("document.pdf").to_string();
    items.push(JobItem { path: path.to_path_buf(), display_name, sha256: Some(hash), source_kind: kind.to_string() });
    Ok(())
}
