//! Native offline Word DOCX output pipeline.
//! Both methods write editable OOXML directly without an external office app.
use crate::{conversion::docx_generator::{generate_and_validate_bilingual_table_docx_with_progress, generate_and_validate_word_conversion_docx_with_progress, DocxGenerationReport}, core::models::ConversionMethod, engine::layout_pipeline::PageLayoutStore};
use super::legacy_doc_exporter::{convert_docx_to_doc_with_word, LegacyDocExporter};
use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
#[derive(Debug, Clone)]
pub struct WordGenerationReport { pub method: ConversionMethod, pub output_path: PathBuf, pub docx_report: DocxGenerationReport }
pub fn generate_word_document(store: &PageLayoutStore, method: ConversionMethod, output_docx: &Path) -> Result<WordGenerationReport> {
    generate_word_document_with_progress(store, method, output_docx, |_, _| {})
}

pub fn generate_word_document_with_progress<F>(
    store: &PageLayoutStore, method: ConversionMethod, output_docx: &Path, on_progress: F,
) -> Result<WordGenerationReport>
where F: FnMut(usize, usize) {
    validate_output_path(output_docx)?;
    let is_doc = has_extension(output_docx, "doc");
    let workspace = tempfile::tempdir()?;
    let docx_path = if is_doc { workspace.path().join("document.docx") } else { output_docx.to_path_buf() };
    let docx_report = match method {
        ConversionMethod::BilingualTable => generate_and_validate_bilingual_table_docx_with_progress(store, &docx_path, on_progress)?,
        ConversionMethod::WordConversion => generate_and_validate_word_conversion_docx_with_progress(store, &docx_path, on_progress)?,
    };
    if is_doc {
        export_doc(&docx_path, output_docx)?;
    }
    Ok(WordGenerationReport { method, output_path: output_docx.to_path_buf(), docx_report })
}
/// The bundled LibreOffice first; Microsoft Word if that is missing or fails.
fn export_doc(docx: &Path, doc: &Path) -> Result<()> {
    let first = match LegacyDocExporter::discover()? {
        Some(exporter) => match exporter.convert_docx_to_doc(docx, doc) {
            Ok(_) => return Ok(()),
            Err(error) => error,
        },
        None => anyhow!("LibreOffice was not found."),
    };
    convert_docx_to_doc_with_word(docx, doc)
        .map_err(|second| anyhow!("Could not create the .doc file. {first:#} Word fallback: {second:#}"))
}

fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension().and_then(|value| value.to_str()).is_some_and(|value| value.eq_ignore_ascii_case(expected))
}
fn validate_output_path(path: &Path) -> Result<()> {
    if !has_extension(path, "doc") && !has_extension(path, "docx") { return Err(anyhow!("The Word output path must end in .doc or .docx.")); }
    if path.exists() { return Err(anyhow!("The final DOCX output already exists and will not be overwritten: {}", path.display())); }
    Ok(())
}
pub fn suggested_word_path(output_directory: &Path, input_display_name: &str, method: ConversionMethod) -> PathBuf {
    let raw_stem = Path::new(input_display_name).file_stem().and_then(|stem| stem.to_str()).unwrap_or("converted-document");
    let mut stem = raw_stem.chars().map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c }).collect::<String>();
    stem = stem.trim_matches(|c| c == ' ' || c == '.').to_string(); if stem.is_empty() { stem = "converted-document".into(); }
    if matches!(stem.to_ascii_uppercase().as_str(), "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9") { stem.insert_str(0, "document_"); }
    let suffix = match method { ConversionMethod::BilingualTable => "Color_Table", ConversionMethod::WordConversion => "Color_Source" };
    output_directory.join(format!("{stem}_{suffix}.doc"))
}
#[cfg(test)] mod tests {
 use super::*; use uuid::Uuid;
 #[test] fn rejects_non_word_path() { assert!(validate_output_path(Path::new("output.pdf")).is_err()); }
 #[test] fn rejects_existing_without_overwrite() { let p=std::env::temp_dir().join(format!("existing-{}.docx",Uuid::new_v4())); std::fs::write(&p,b"keep").unwrap(); assert!(validate_output_path(&p).is_err()); assert_eq!(std::fs::read(&p).unwrap(),b"keep"); std::fs::remove_file(p).unwrap(); }
 #[test] fn accepts_new_docx_path() { assert!(validate_output_path(&std::env::temp_dir().join(format!("new-{}.docx",Uuid::new_v4()))).is_ok()); }
 #[test] fn names_both_methods_as_doc() { let d=PathBuf::from("C:/PDF Output"); assert_eq!(suggested_word_path(&d,"Annual Report.final.pdf",ConversionMethod::BilingualTable),d.join("Annual Report.final_Color_Table.doc")); assert_eq!(suggested_word_path(&d,"Annual Report.final.pdf",ConversionMethod::WordConversion),d.join("Annual Report.final_Color_Source.doc")); }
}
