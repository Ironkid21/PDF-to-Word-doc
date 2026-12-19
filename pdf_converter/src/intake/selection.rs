use crate::core::models::{JobItem, SubmissionItem};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};
use walkdir::WalkDir;

/// Add one user-selected item. The 30-item limit applies to selected paths,
/// not to the number of PDFs found inside a selected folder or ZIP.
pub fn add_path(items: &mut Vec<SubmissionItem>, path: &Path) -> Result<()> {
    if items.len() >= 30 {
        bail!("The submission limit is 30 selected items.");
    }
    if !path.exists() {
        bail!("The selected path no longer exists: {}", path.display());
    }

    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let kind = if path.is_dir() {
        "Folder"
    } else if ext.eq_ignore_ascii_case("pdf") {
        "PDF"
    } else if ext.eq_ignore_ascii_case("zip") {
        "ZIP"
    } else {
        bail!("Unsupported input. Select a PDF, folder or ZIP archive.");
    };

    if kind == "ZIP" && items.iter().any(|i| i.kind == "ZIP") {
        bail!("Only one ZIP archive is allowed per submission.");
    }

    // Avoid adding the same selected path twice. Content-level duplicate
    // checks are applied to discovered PDFs separately.
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if items.iter().any(|i| i.path == canonical) {
        return Ok(());
    }

    let display_name = path.file_name().and_then(|s| s.to_str())
        .unwrap_or(if kind == "Folder" { "Selected folder" } else { "Selected item" })
        .to_string();

    items.push(SubmissionItem {
        path: canonical,
        display_name,
        kind: kind.to_string(),
    });
    Ok(())
}

/// Expand selected PDFs and folders into an ordered PDF work list.
/// ZIP expansion is intentionally handled by the archive manager, not here.
pub fn discover_pdfs(items: &[SubmissionItem]) -> (Vec<JobItem>, Vec<String>) {
    let mut pdfs = Vec::new();
    let mut warnings = Vec::new();
    let mut seen_hashes = std::collections::HashSet::new();

    for selected in items {
        match selected.kind.as_str() {
            "PDF" => {
                if let Err(e) = add_pdf(&mut pdfs, &mut seen_hashes, &selected.path, "PDF") {
                    warnings.push(e.to_string());
                }
            }
            "Folder" => {
                let mut discovered = Vec::new();
                for entry in WalkDir::new(&selected.path).follow_links(false).sort_by_file_name() {
                    match entry {
                        Ok(entry) if entry.file_type().is_file()
                            && entry.path().extension().and_then(|s| s.to_str())
                                .is_some_and(|s| s.eq_ignore_ascii_case("pdf")) => {
                                    discovered.push(entry.path().to_path_buf());
                                }
                        Ok(_) => {}
                        Err(e) => warnings.push(format!("Folder scan warning in {}: {e}", selected.display_name)),
                    }
                }
                if discovered.is_empty() {
                    warnings.push(format!("No PDF files were found in folder: {}", selected.display_name));
                }
                for file in discovered {
                    if let Err(e) = add_pdf(&mut pdfs, &mut seen_hashes, &file, "Folder") {
                        warnings.push(e.to_string());
                    }
                }
            }
            "ZIP" => warnings.push(format!(
                "ZIP archive '{}' is selected, but safe archive extraction has not yet been implemented.",
                selected.display_name
            )),
            _ => warnings.push(format!("Unsupported submission item: {}", selected.display_name)),
        }
    }
    (pdfs, warnings)
}

fn add_pdf(
    items: &mut Vec<JobItem>,
    seen_hashes: &mut std::collections::HashSet<String>,
    path: &Path,
    kind: &str,
) -> Result<()> {
    let mut file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    let hash = hex::encode(hasher.finalize());
    if !seen_hashes.insert(hash.clone()) {
        return Ok(());
    }
    let display_name = path.file_name().and_then(|s| s.to_str())
        .unwrap_or("document.pdf").to_string();
    items.push(JobItem {
        path: path.to_path_buf(),
        display_name,
        sha256: Some(hash),
        source_kind: kind.to_string(),
    });
    Ok(())
}
