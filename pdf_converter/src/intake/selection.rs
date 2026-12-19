use crate::core::models::{JobItem, SubmissionItem};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};
use tempfile::TempDir;
use walkdir::WalkDir;
use super::archive_manager::{
    ArchivePasswordRequest, ArchivePasswords, ArchiveExtractionOutcome, SkippedArchives,
};

pub fn add_path(items: &mut Vec<SubmissionItem>, path: &Path) -> Result<()> {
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

    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if items.iter().any(|item| item.path == canonical) {
        return Ok(());
    }

    if items.len() >= 30 {
        bail!("The submission limit is 30 selected items.");
    }
    if kind == "ZIP" && items.iter().any(|item| item.kind == "ZIP") {
        bail!("Only one ZIP archive is allowed per submission.");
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

/// Expands selected items into the FIFO PDF work list after method selection.
/// The returned TempDir must be retained until the job no longer needs PDFs
/// extracted from the selected ZIP archive. A password request pauses discovery.
pub fn discover_pdfs(
    items: &[SubmissionItem],
    passwords: &ArchivePasswords,
    skipped_archives: &SkippedArchives,
) -> std::result::Result<(Vec<JobItem>, Vec<String>, Option<TempDir>), ArchivePasswordRequest> {
    let mut pdfs = Vec::new();
    let mut warnings = Vec::new();
    let mut seen_hashes = std::collections::HashSet::new();
    let mut archive_workspace = None;

    for selected in items {
        match selected.kind.as_str() {
            "PDF" => {
                if let Err(error) = add_pdf(
                    &mut pdfs,
                    &mut seen_hashes,
                    &selected.path,
                    "PDF",
                    None,
                    None,
                ) {
                    warnings.push(error.to_string());
                }
            }
            "Folder" => {
                let mut discovered = Vec::new();
                let mut skipped_types = std::collections::BTreeMap::<String, usize>::new();

                for entry in WalkDir::new(&selected.path)
                    .follow_links(false)
                    .sort_by_file_name()
                {
                    match entry {
                        Ok(entry) if entry.file_type().is_file() => {
                            let path = entry.path();
                            let is_pdf = path.extension().and_then(|s| s.to_str())
                                .is_some_and(|s| s.eq_ignore_ascii_case("pdf"));

                            if is_pdf {
                                discovered.push(path.to_path_buf());
                            } else {
                                let extension = path.extension().and_then(|s| s.to_str())
                                    .map(|s| format!(".{}", s.to_ascii_lowercase()))
                                    .unwrap_or_else(|| "(no extension)".to_string());
                                *skipped_types.entry(extension).or_insert(0) += 1;
                            }
                        }
                        Ok(_) => {}
                        Err(error) => warnings.push(format!(
                            "Folder scan warning in {}: {error}",
                            selected.display_name
                        )),
                    }
                }

                if discovered.is_empty() {
                    warnings.push(format!(
                        "No PDF files were found in folder: {}",
                        selected.display_name
                    ));
                }

                if !skipped_types.is_empty() {
                    let summary = skipped_types.iter()
                        .map(|(extension, count)| format!("{extension}: {count}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    warnings.push(format!(
                        "Unsupported files skipped in '{}': {summary}",
                        selected.display_name
                    ));
                }

                for file in discovered {
                    if let Err(error) = add_pdf(
                        &mut pdfs,
                        &mut seen_hashes,
                        &file,
                        "Folder",
                        None,
                        None,
                    ) {
                        warnings.push(error.to_string());
                    }
                }
            }
            "ZIP" => {
                match super::archive_manager::extract_zip_tree(
                    &selected.path,
                    passwords,
                    skipped_archives,
                ) {
                    Ok(ArchiveExtractionOutcome::Complete(extraction)) => {
                        warnings.extend(extraction.warnings.iter().cloned());
                        for extracted in &extraction.pdfs {
                            if let Err(error) = add_pdf(
                                &mut pdfs,
                                &mut seen_hashes,
                                &extracted.path,
                                "ZIP",
                                Some(extracted.display_name.clone()),
                                Some(selected.path.clone()),
                            ) {
                                warnings.push(error.to_string());
                            }
                        }
                        archive_workspace = Some(extraction.workspace);
                    }
                    Ok(ArchiveExtractionOutcome::PasswordRequired(request)) => {
                        return Err(request);
                    }
                    Err(error) => warnings.push(format!(
                        "ZIP archive '{}' could not be processed: {error:#}",
                        selected.display_name
                    )),
                }
            }
            _ => warnings.push(format!(
                "Unsupported submission item: {}",
                selected.display_name
            )),
        }
    }

    Ok((pdfs, warnings, archive_workspace))
}

fn add_pdf(
    items: &mut Vec<JobItem>,
    seen_hashes: &mut std::collections::HashSet<String>,
    path: &Path,
    kind: &str,
    display_name_override: Option<String>,
    archive_path: Option<std::path::PathBuf>,
) -> Result<()> {
    let mut file = File::open(path)
        .with_context(|| format!("Cannot open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];

    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    let hash = hex::encode(hasher.finalize());
    if !seen_hashes.insert(hash.clone()) {
        return Ok(());
    }

    let display_name = display_name_override.unwrap_or_else(|| {
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("document.pdf")
            .to_string()
    });

    items.push(JobItem {
        path: path.to_path_buf(),
        display_name,
        sha256: Some(hash),
        source_kind: kind.to_string(),
        archive_path,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use super::super::archive_manager::{ArchivePasswords, SkippedArchives};

    fn temp_dir(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "pdf-converter-{label}-{}",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn selected_folder_counts_as_one_item_and_discovers_nested_pdfs() {
        let root = temp_dir("folder");
        fs::create_dir_all(root.join("nested/deeper")).unwrap();
        fs::write(root.join("a.PDF"), b"first test pdf").unwrap();
        fs::write(root.join("nested/deeper/b.pdf"), b"second test pdf").unwrap();

        let mut selected = Vec::new();
        add_path(&mut selected, &root).unwrap();

        assert_eq!(selected.len(), 1, "a folder counts as one selected item");
        assert_eq!(selected[0].kind, "Folder");

        let (pdfs, warnings, workspace) = discover_pdfs(
            &selected,
            &ArchivePasswords::new(),
            &SkippedArchives::new(),
        ).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(pdfs.len(), 2, "nested PDFs are discovered for processing");
        assert!(workspace.is_none());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_one_zip_is_allowed() {
        let root = temp_dir("zip");
        fs::create_dir_all(&root).unwrap();
        let first = root.join("one.zip");
        let second = root.join("two.zip");
        fs::write(&first, b"placeholder").unwrap();
        fs::write(&second, b"placeholder").unwrap();

        let mut selected = Vec::new();
        add_path(&mut selected, &first).unwrap();
        assert!(add_path(&mut selected, &second).is_err());
        assert_eq!(selected.len(), 1);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn submission_is_limited_to_thirty_selected_items() {
        let root = temp_dir("limit");
        fs::create_dir_all(&root).unwrap();
        let mut selected = Vec::new();

        for index in 0..31 {
            let path = root.join(format!("file-{index}.pdf"));
            fs::write(&path, format!("pdf {index}")).unwrap();
            let result = add_path(&mut selected, &path);
            if index < 30 {
                assert!(result.is_ok());
            } else {
                assert!(result.is_err());
            }
        }

        assert_eq!(selected.len(), 30);
        fs::remove_dir_all(root).unwrap();
    }
}
