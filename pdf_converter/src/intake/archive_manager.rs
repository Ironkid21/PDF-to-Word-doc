use anyhow::{bail, Context, Result};
use fs2::available_space;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use zeroize::Zeroizing;
use zip::{result::ZipError, ZipArchive};

const MIB: u64 = 1024 * 1024;
const MAX_NESTED_ARCHIVE_DEPTH: usize = 64;

pub type ArchivePasswords = HashMap<String, Zeroizing<String>>;
pub type SkippedArchives = HashSet<String>;

#[derive(Debug, Clone)]
pub struct ExtractedPdf {
    pub path: PathBuf,
    pub display_name: String,
}

#[derive(Debug, Clone)]
pub struct ArchivePasswordRequest {
    /// Stable label for the archive whose entries need this password.
    pub archive_label: String,
    pub entry_name: String,
    pub password_rejected: bool,
}

pub enum ArchiveExtractionOutcome {
    Complete(ArchiveExtraction),
    PasswordRequired(ArchivePasswordRequest),
}

/// Owns extracted files for the duration of the conversion job.
/// Dropping this value removes the temporary workspace.
pub struct ArchiveExtraction {
    pub workspace: TempDir,
    pub pdfs: Vec<ExtractedPdf>,
    pub warnings: Vec<String>,
}

/// Extract only PDFs and nested ZIPs. Encrypted entries request a password
/// from the UI and cause discovery to pause; the password is kept only in
/// memory by the application and is never written to disk or logs.
pub fn extract_zip_tree(
    archive_path: &Path,
    passwords: &ArchivePasswords,
    skipped_archives: &SkippedArchives,
) -> Result<ArchiveExtractionOutcome> {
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

    let password_request = match visit_archive(
        archive_path,
        &label,
        output.workspace.path(),
        0,
        &mut next_file_id,
        &mut output.pdfs,
        &mut output.warnings,
        passwords,
        skipped_archives,
    ) {
        Ok(request) => request,
        Err(error) => {
            output.warnings.push(format!(
                "Could not read ZIP archive '{}': {error:#}",
                archive_path.display()
            ));
            None
        }
    };

    if let Some(request) = password_request {
        // Dropping output cleans the partially extracted workspace. A retry
        // starts from a clean state with the newly supplied password.
        drop(output);
        return Ok(ArchiveExtractionOutcome::PasswordRequired(request));
    }

    if output.pdfs.is_empty() && output.warnings.is_empty() {
        output.warnings.push(format!(
            "No PDF files were found in ZIP archive '{}'.",
            archive_path.display()
        ));
    }

    Ok(ArchiveExtractionOutcome::Complete(output))
}

#[allow(clippy::too_many_arguments)]
fn visit_archive(
    archive_path: &Path,
    archive_label: &str,
    workspace: &Path,
    depth: usize,
    next_file_id: &mut u64,
    pdfs: &mut Vec<ExtractedPdf>,
    warnings: &mut Vec<String>,
    passwords: &ArchivePasswords,
    skipped_archives: &SkippedArchives,
) -> Result<Option<ArchivePasswordRequest>> {
    if depth > MAX_NESTED_ARCHIVE_DEPTH {
        warnings.push(format!(
            "Nested ZIP '{}' was skipped because the nesting depth exceeds the safety limit of {}.",
            archive_label, MAX_NESTED_ARCHIVE_DEPTH
        ));
        return Ok(None);
    }

    let file = File::open(archive_path)
        .with_context(|| format!("Cannot open ZIP archive '{}'", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("Invalid or damaged ZIP archive '{}'", archive_label))?;
    let mut skipped_types = BTreeMap::<String, usize>::new();

    for index in 0..archive.len() {
        // Read metadata without attempting to decrypt the entry.
        let (entry_name, is_dir, is_symlink, is_file, encrypted, enclosed_name, expected_size) = {
            let metadata = match archive.by_index_raw(index) {
                Ok(entry) => entry,
                Err(error) => {
                    warnings.push(format!(
                        "Entry {} in '{}' could not be read: {}",
                        index + 1, archive_label, error
                    ));
                    continue;
                }
            };
            (
                metadata.name().to_string(),
                metadata.is_dir(),
                metadata.is_symlink(),
                metadata.is_file(),
                metadata.encrypted(),
                metadata.enclosed_name(),
                metadata.size(),
            )
        };

        if is_dir {
            continue;
        }
        if is_symlink {
            warnings.push(format!(
                "Symbolic-link entry '{}' in '{}' was skipped.",
                entry_name, archive_label
            ));
            continue;
        }
        if !is_file {
            warnings.push(format!(
                "Non-regular archive entry '{}' in '{}' was skipped.",
                entry_name, archive_label
            ));
            continue;
        }

        let Some(safe_relative_path) = enclosed_name else {
            warnings.push(format!(
                "Unsafe archive path '{}' in '{}' was skipped.",
                entry_name, archive_label
            ));
            continue;
        };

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

        if encrypted && skipped_archives.contains(archive_label) {
            warnings.push(format!(
                "Password-protected archive '{}' was skipped at the user's request.",
                archive_label
            ));
            break;
        }

        let mut entry = if encrypted {
            let Some(password) = passwords.get(archive_label) else {
                return Ok(Some(ArchivePasswordRequest {
                    archive_label: archive_label.to_string(),
                    entry_name,
                    password_rejected: false,
                }));
            };

            match archive.by_index_decrypt(index, password.as_bytes()) {
                Ok(entry) => entry,
                Err(ZipError::InvalidPassword) => {
                    return Ok(Some(ArchivePasswordRequest {
                        archive_label: archive_label.to_string(),
                        entry_name,
                        password_rejected: true,
                    }));
                }
                Err(error) => {
                    warnings.push(format!(
                        "Protected entry '{}' in '{}' could not be opened: {}",
                        entry_name, archive_label, error
                    ));
                    continue;
                }
            }
        } else {
            match archive.by_index(index) {
                Ok(entry) => entry,
                Err(error) => {
                    warnings.push(format!(
                        "Entry '{}' in '{}' could not be opened: {}",
                        entry_name, archive_label, error
                    ));
                    continue;
                }
            }
        };

        let is_nested_zip = extension == "zip";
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
            match visit_archive(
                &output_path,
                &source_name,
                workspace,
                depth + 1,
                next_file_id,
                pdfs,
                warnings,
                passwords,
                skipped_archives,
            ) {
                Ok(Some(request)) => {
                    let _ = fs::remove_file(&output_path);
                    return Ok(Some(request));
                }
                Ok(None) => {}
                Err(error) => warnings.push(format!(
                    "Nested ZIP '{}' could not be fully processed: {error:#}",
                    source_name
                )),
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

    Ok(None)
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
    use zip::{write::SimpleFileOptions, AesMode, CompressionMethod, ZipWriter};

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

    fn make_password_zip(name: &str, bytes: &[u8], password: &str) -> Vec<u8> {
        let cursor = Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(cursor);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .with_aes_encryption(AesMode::Aes256, password);
        writer.start_file(name, options).unwrap();
        writer.write_all(bytes).unwrap();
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

    fn empty_passwords() -> ArchivePasswords {
        HashMap::new()
    }

    fn empty_skips() -> SkippedArchives {
        HashSet::new()
    }

    #[test]
    fn extracts_pdfs_and_skips_other_files() {
        let bytes = make_zip(vec![
            ("one.pdf", b"pdf-one".to_vec()),
            ("notes.txt", b"not a PDF".to_vec()),
            ("two.PDF", b"pdf-two".to_vec()),
        ]);
        let path = write_temp_zip(&bytes, "simple");

        let result = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(result) = result else {
            panic!("unexpected password prompt");
        };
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

        let result = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(result) = result else {
            panic!("unexpected password prompt");
        };
        assert_eq!(result.pdfs.len(), 3);
        assert!(result.pdfs[0].display_name.ends_with("first.pdf"));
        assert!(result.pdfs[1].display_name.ends_with("inside.pdf"));
        assert!(result.pdfs[2].display_name.ends_with("last.pdf"));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn encrypted_archive_requests_password_then_rejects_wrong_password_and_accepts_right_password() {
        let bytes = make_password_zip("secret.pdf", b"secret-pdf-data", "correct horse");
        let path = write_temp_zip(&bytes, "encrypted");
        let label = path.file_name().unwrap().to_string_lossy().to_string();

        let first = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::PasswordRequired(request) = first else {
            panic!("expected a password request");
        };
        assert_eq!(request.archive_label, label);
        assert!(!request.password_rejected);

        let mut wrong = empty_passwords();
        wrong.insert(label.clone(), Zeroizing::new("not correct".to_string()));
        let second = extract_zip_tree(&path, &wrong, &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::PasswordRequired(request) = second else {
            panic!("expected incorrect password to be rejected");
        };
        assert!(request.password_rejected);

        let mut correct = empty_passwords();
        correct.insert(label, Zeroizing::new("correct horse".to_string()));
        let third = extract_zip_tree(&path, &correct, &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(extraction) = third else {
            panic!("correct password should unlock archive");
        };
        assert_eq!(extraction.pdfs.len(), 1);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn protected_nested_zip_uses_a_separate_password_request() {
        let inner = make_password_zip("inside.pdf", b"nested-pdf", "inner-key");
        let outer = make_zip(vec![("inner.zip", inner)]);
        let path = write_temp_zip(&outer, "outer");
        let outer_label = path.file_name().unwrap().to_string_lossy().to_string();

        let first = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::PasswordRequired(request) = first else {
            panic!("expected password for nested archive");
        };
        assert!(request.archive_label.starts_with(&outer_label));
        assert!(request.entry_name.ends_with("inside.pdf"));

        let mut passwords = empty_passwords();
        passwords.insert(
            request.archive_label.clone(),
            Zeroizing::new("inner-key".to_string()),
        );
        let second = extract_zip_tree(&path, &passwords, &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(extraction) = second else {
            panic!("nested password should unlock nested archive");
        };
        assert_eq!(extraction.pdfs.len(), 1);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn skip_choice_skips_protected_archive_and_keeps_other_parent_pdfs() {
        let protected = make_password_zip("private.pdf", b"private", "secret");
        let outer = make_zip(vec![
            ("before.pdf", b"before".to_vec()),
            ("locked.zip", protected),
            ("after.pdf", b"after".to_vec()),
        ]);
        let path = write_temp_zip(&outer, "skip");

        let request = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::PasswordRequired(request) = request else {
            panic!("expected a password request");
        };

        let mut skipped = empty_skips();
        skipped.insert(request.archive_label);
        let result = extract_zip_tree(&path, &empty_passwords(), &skipped).unwrap();
        let ArchiveExtractionOutcome::Complete(result) = result else {
            panic!("skipped archive should not ask for password again");
        };
        assert_eq!(result.pdfs.len(), 2);
        assert!(result.pdfs[0].display_name.ends_with("before.pdf"));
        assert!(result.pdfs[1].display_name.ends_with("after.pdf"));
        assert!(result.warnings.iter().any(|warning| warning.contains("user's request")));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn unsafe_traversal_paths_are_skipped_without_writing_outside_workspace() {
        let bytes = make_zip(vec![
            ("../escape.pdf", b"escape".to_vec()),
            ("safe.pdf", b"safe".to_vec()),
        ]);
        let path = write_temp_zip(&bytes, "traversal");

        let result = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(result) = result else {
            panic!("unexpected password prompt");
        };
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

        let result = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(result) = result else {
            panic!("unexpected password prompt");
        };
        assert_eq!(result.pdfs.len(), 2);
        assert!(result.pdfs[0].display_name.ends_with("first.pdf"));
        assert!(result.pdfs[1].display_name.ends_with("last.pdf"));
        assert!(result.warnings.iter().any(|warning| warning.contains("broken.zip")));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_outer_archive_returns_a_warning_and_keeps_workspace() {
        let path = write_temp_zip(b"this is not a zip archive", "invalid");
        let result = extract_zip_tree(&path, &empty_passwords(), &empty_skips()).unwrap();
        let ArchiveExtractionOutcome::Complete(result) = result else {
            panic!("unexpected password prompt");
        };
        assert!(result.pdfs.is_empty());
        assert!(!result.warnings.is_empty());
        assert!(result.workspace.path().exists());

        fs::remove_file(path).unwrap();
    }
}
