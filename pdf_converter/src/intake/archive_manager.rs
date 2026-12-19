use anyhow::{bail, Context, Result};
use fs2::available_space;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use zip::{read::ZipFile, ZipArchive};

const MIB: u64 = 1024 * 1024;
const MAX_NESTED_ARCHIVE_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub struct ExtractedPdf {
    pub path: PathBuf,
    pub display_name: String,
}

/// Owns temporary extracted files for the duration of a conversion job.
/// Dropping this value removes its temporary workspace.
pub struct ArchiveExtraction {
    pub workspace: TempDir,
    pub pdfs: Vec<ExtractedPdf>,
    pub warnings: Vec<String>,
}

/// Extract only PDF entries and nested ZIPs, visiting nested archives
/// depth-first at the position where each nested ZIP appears in its parent.
/// Untrusted archive paths are never used as physical output paths.
pub fn extract_zip_tree(archive_path: &Path) -> Result<ArchiveExtraction> {
    if !archive_path.is_file() {
        bail!("ZIP archive does not exist or is not a file: {}", archive_path.display());
    }

    let workspace = tempfile::Builder::new()
        .prefix("pdf-converter-archive-")
        .tempdir()
        .context("Could not create a temporary archive workspace")?;

    let mut output = ArchiveExtraction {
        workspace,
        pdfs: Vec::new(),
        warnings: Vec::new(),
    };
    let mut next_file_id = 1_u64;
    let label = archive_path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Selected ZIP")
        .to_string();

    if let Err(error) = visit_archive(
        archive_path,
        &label,
        output.workspace.path(),
        0,
        &mut next_file_id,
        &mut output.pdfs,
        &mut output.warnings,
    ) {
        output.warnings.push(format!(
            "Could not read ZIP archive '{}': {error:#}",
            archive_path.display()
        ));
    }

    if output.pdfs.is_empty() && output.warnings.is_empty() {
        output.warnings.push(format!(
            "No PDF files were found in ZIP archive '{}'.",
            archive_path.display()
        ));
    }

    Ok(output)
}

fn visit_archive(
    archive_path: &Path,
    archive_label: &str,
    workspace: &Path,
    depth: usize,
    next_file_id: &mut u64,
    pdfs: &mut Vec<ExtractedPdf>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if depth > MAX_NESTED_ARCHIVE_DEPTH {
        warnings.push(format!(
            "Nested ZIP '{}' was skipped because the nesting depth exceeds the safety limit of {}.",
            archive_label, MAX_NESTED_ARCHIVE_DEPTH
        ));
        return Ok(());
    }

    let file = File::open(archive_path)
        .with_context(|| format!("Cannot open ZIP archive '{}'", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("Invalid or damaged ZIP archive '{}'", archive_label))?;
    let mut skipped_types = BTreeMap::<String, usize>::new();

    for index in 0..archive.len() {
        let mut entry = match archive.by_index(index) {
            Ok(entry) => entry,
            Err(error) => {
                warnings.push(format!(
                    "Entry {} in '{}' could not be read: {}",
                    index + 1, archive_label, error
                ));
                continue;
            }
        };

        let entry_name = entry.name().to_string();
        if entry.is_dir() {
            continue;
        }
        if entry.is_symlink() {
            warnings.push(format!(
                "Symbolic-link entry '{}' in '{}' was skipped.",
                entry_name, archive_label
            ));
            continue;
        }
        if !entry.is_file() {
            warnings.push(format!(
                "Non-regular archive entry '{}' in '{}' was skipped.",
                entry_name, archive_label
            ));
            continue;
        }

        // Validate the archive's path, but never use it to create a disk path.
        let Some(safe_relative_path) = entry.enclosed_name() else {
            warnings.push(format!(
                "Unsafe archive path '{}' in '{}' was skipped.",
                entry_name, archive_label
            ));
            continue;
        };

        if entry.encrypted() {
            warnings.push(format!(
                "Password-protected entry '{}' in '{}' was skipped. Password entry support is not yet connected to the user interface.",
                entry_name, archive_label
            ));
            continue;
        }

        let extension = safe_relative_path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if extension != "pdf" && extension != "zip" {
            *skipped_types
                .entry(if extension.is_empty() {
                    "(no extension)".to_string()
                } else {
                    format!(".{extension}")
                })
                .or_insert(0) += 1;
            continue;
        }

        let is_nested_zip = extension == "zip";
        let expected_size = entry.size();
        let file_id = *next_file_id;
        *next_file_id = (*next_file_id).saturating_add(1);
        let output_path = workspace.join(if is_nested_zip {
            format!("nested_{file_id:010}.zip")
        } else {
            format!("document_{file_id:010}.pdf")
        });

        let copy_result = copy_entry_with_disk_guard(
            &mut entry,
            &output_path,
            expected_size,
            workspace,
        );
        drop(entry);

        if let Err(error) = copy_result {
            let _ = fs::remove_file(&output_path);
            warnings.push(format!(
                "Entry '{}' in '{}' could not be extracted: {error:#}",
                entry_name, archive_label
            ));
            continue;
        }

        let source_name = format!("{archive_label} > {entry_name}");
        if is_nested_zip {
            if let Err(error) = visit_archive(
                &output_path,
                &source_name,
                workspace,
                depth + 1,
                next_file_id,
                pdfs,
                warnings,
            ) {
                warnings.push(format!(
                    "Nested ZIP '{}' could not be fully processed: {error:#}",
                    source_name
                ));
            }
            let _ = fs::remove_file(&output_path);
        } else {
            pdfs.push(ExtractedPdf {
                path: output_path,
                display_name: source_name,
            });
        }
    }

    if !skipped_types.is_empty() {
        let summary = skipped_types
            .iter()
            .map(|(extension, count)| format!("{extension}: {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        warnings.push(format!(
            "Unsupported files skipped in '{}': {summary}",
            archive_label
        ));
    }

    Ok(())
}

fn copy_entry_with_disk_guard<R: Read>(
    reader: &mut R,
    output_path: &Path,
    declared_size: u64,
    workspace: &Path,
) -> Result<()> {
    let available = available_space(workspace)
        .context("Could not determine free disk space for the temporary workspace")?;
    let reserve = (available / 20).clamp(1 * MIB, 512 * MIB);
    let usable = available.saturating_sub(reserve);

    if declared_size > usable {
        bail!(
            "The entry declares {} bytes, but only {} bytes are available after preserving a safety reserve. Free disk space and retry.",
            declared_size,
            usable
        );
    }

    let read_limit = declared_size
        .checked_add(1)
        .context("Archive entry declares an unsupported size")?;

    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output_path)
        .with_context(|| format!("Could not create temporary file '{}'", output_path.display()))?;

    let mut bounded_reader = reader.take(read_limit);
    let copied = match io::copy(&mut bounded_reader, &mut output) {
        Ok(copied) => copied,
        Err(error) => {
            drop(output);
            let _ = fs::remove_file(output_path);
            return Err(error).context("Decompression or archive integrity check failed");
        }
    };

    if copied != declared_size {
        drop(output);
        let _ = fs::remove_file(output_path);
        bail!(
            "The archive declared {} bytes but produced {} bytes. The entry may be damaged or malformed.",
            declared_size,
            copied
        );
    }

    output.flush().context("Could not flush extracted temporary file")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    fn make_zip(entries: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        for (name, bytes) in entries {
            writer.start_file(name, options).unwrap();
            writer.write_all(&bytes).unwrap();
        }

        writer.finish().unwrap().into_inner()
    }

    fn write_temp_zip(bytes: &[u8], label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pdf-converter-{}-{}.zip",
            label,
            uuid::Uuid::new_v4()
        ));
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn extracts_pdfs_and_skips_other_files() {
        let bytes = make_zip(vec![
            ("one.pdf", b"pdf-one".to_vec()),
            ("notes.txt", b"not a PDF".to_vec()),
            ("two.PDF", b"pdf-two".to_vec()),
        ]);
        let path = write_temp_zip(&bytes, "simple");

        let result = extract_zip_tree(&path).unwrap();
        assert_eq!(result.pdfs.len(), 2);
        assert!(result.pdfs[0].display_name.ends_with("one.pdf"));
        assert!(result.pdfs[1].display_name.ends_with("two.PDF"));
        assert!(result.warnings.iter().any(|warning| warning.contains(".txt: 1")));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn extracts_nested_zip_in_depth_first_archive_order() {
        let nested = make_zip(vec![("inside.pdf", b"inside".to_vec())]);
        let outer = make_zip(vec![
            ("first.pdf", b"first".to_vec()),
            ("nested.zip", nested),
            ("last.pdf", b"last".to_vec()),
        ]);
        let path = write_temp_zip(&outer, "nested");

        let result = extract_zip_tree(&path).unwrap();
        assert_eq!(result.pdfs.len(), 3);
        assert!(result.pdfs[0].display_name.ends_with("first.pdf"));
        assert!(result.pdfs[1].display_name.ends_with("inside.pdf"));
        assert!(result.pdfs[2].display_name.ends_with("last.pdf"));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn unsafe_traversal_paths_are_skipped_without_writing_outside_workspace() {
        let bytes = make_zip(vec![
            ("../escape.pdf", b"escape".to_vec()),
            ("safe.pdf", b"safe".to_vec()),
        ]);
        let path = write_temp_zip(&bytes, "traversal");

        let result = extract_zip_tree(&path).unwrap();
        assert_eq!(result.pdfs.len(), 1);
        assert!(result.pdfs[0].display_name.ends_with("safe.pdf"));
        assert!(result.warnings.iter().any(|warning| warning.contains("Unsafe archive path")));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn corrupt_nested_zip_does_not_prevent_later_parent_entries() {
        let outer = make_zip(vec![
            ("first.pdf", b"first".to_vec()),
            ("broken.zip", b"not a zip".to_vec()),
            ("last.pdf", b"last".to_vec()),
        ]);
        let path = write_temp_zip(&outer, "broken-nested");

        let result = extract_zip_tree(&path).unwrap();
        assert_eq!(result.pdfs.len(), 2);
        assert!(result.pdfs[0].display_name.ends_with("first.pdf"));
        assert!(result.pdfs[1].display_name.ends_with("last.pdf"));
        assert!(result.warnings.iter().any(|warning| warning.contains("broken.zip")));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_outer_archive_returns_a_warning_and_keeps_workspace() {
        let path = write_temp_zip(b"this is not a zip archive", "invalid");
        let result = extract_zip_tree(&path).unwrap();
        assert!(result.pdfs.is_empty());
        assert!(!result.warnings.is_empty());
        assert!(result.workspace.path().exists());

        fs::remove_file(path).unwrap();
    }
}
