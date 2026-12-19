//! Unified output pipeline from the page-layout model to legacy Word DOC.
//!
//! The selected method first creates an editable streaming DOCX intermediate,
//! then the configured local LibreOffice executable converts it to binary
//! Word 97-2003 .doc. Temporary DOCX files are removed with the temporary
//! workspace after conversion succeeds or fails.

use crate::{
    conversion::{
        docx_generator::{
            generate_and_validate_bilingual_table_docx,
            generate_and_validate_word_conversion_docx,
            DocxGenerationReport,
        },
        legacy_doc_exporter::{LegacyDocExportReport, LegacyDocExporter},
    },
    core::models::ConversionMethod,
    engine::layout_pipeline::PageLayoutStore,
};
use anyhow::{anyhow, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::Builder;

#[derive(Debug, Clone)]
pub struct LegacyWordGenerationReport {
    pub method: ConversionMethod,
    pub intermediate_docx_report: DocxGenerationReport,
    pub legacy_doc_report: LegacyDocExportReport,
}

/// Runs the complete document-output portion of a conversion job.
///
/// This function starts after PDF parsing/OCR has populated PageLayoutStore.
/// It does not run PDF intake or OCR itself. It creates a temporary DOCX using
/// the selected method, asks the configured existing LibreOffice installation
/// to convert it into a genuine legacy DOC, validates the output container,
/// and removes the intermediate DOCX workspace.
pub fn generate_legacy_word_document(
    store: &PageLayoutStore,
    method: ConversionMethod,
    exporter: &LegacyDocExporter,
    output_doc: &Path,
) -> Result<LegacyWordGenerationReport> {
    validate_output_path(output_doc)?;

    let output_parent = output_doc
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(output_parent).with_context(|| {
        format!(
            "Could not create output directory '{}'",
            output_parent.display()
        )
    })?;

    let workspace = Builder::new()
        .prefix("pdf-converter-word-output-")
        .tempdir_in(output_parent)
        .context("Could not create the temporary Word-output workspace")?;
    let intermediate_docx = workspace.path().join("intermediate.docx");

    let intermediate_docx_report = match method {
        ConversionMethod::BilingualTable => {
            generate_and_validate_bilingual_table_docx(store, &intermediate_docx)?
        }
        ConversionMethod::WordConversion => {
            generate_and_validate_word_conversion_docx(store, &intermediate_docx)?
        }
    };

    let legacy_doc_report = exporter
        .convert_docx_to_doc(&intermediate_docx, output_doc)
        .with_context(|| {
            format!(
                "Could not create the final legacy Word document for {}",
                method.label()
            )
        })?;

    // The TempDir is dropped on return, removing the intermediate DOCX and
    // any other temporary content after the legacy export has completed.
    drop(workspace);

    Ok(LegacyWordGenerationReport {
        method,
        intermediate_docx_report,
        legacy_doc_report,
    })
}

fn validate_output_path(output_doc: &Path) -> Result<()> {
    if !output_doc
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("doc"))
    {
        return Err(anyhow!(
            "The final Word output path must use the .doc extension."
        ));
    }

    if output_doc.exists() {
        return Err(anyhow!(
            "The final DOC output already exists and will not be overwritten: {}",
            output_doc.display()
        ));
    }

    Ok(())
}

/// Creates an output filename beside the input using the selected method.
///
/// This is only a naming helper. It does not create or overwrite files.
pub fn suggested_legacy_doc_path(
    output_directory: &Path,
    input_display_name: &str,
    method: ConversionMethod,
) -> PathBuf {
    let raw_stem = Path::new(input_display_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("converted-document");
    let mut stem = raw_stem
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(character, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    stem = stem.trim_matches(|character| character == ' ' || character == '.').to_string();

    if stem.is_empty() {
        stem = "converted-document".to_string();
    }

    let reserved_name = matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5"
            | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5"
            | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if reserved_name {
        stem.insert_str(0, "document_");
    }

    let method_suffix = match method {
        ConversionMethod::BilingualTable => "Color_Table",
        ConversionMethod::WordConversion => "Color_Source",
    };

    output_directory.join(format!("{stem}_{method_suffix}.doc"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};
    use uuid::Uuid;

    #[test]
    fn rejects_docx_output_path_before_any_conversion() {
        let path = std::env::temp_dir().join("wrong-extension.docx");
        assert!(validate_output_path(&path).is_err());
    }

    #[test]
    fn rejects_existing_doc_output_instead_of_overwriting_it() {
        let path = std::env::temp_dir().join(format!("existing-output-{}.doc", Uuid::new_v4()));
        fs::write(&path, b"keep existing content").unwrap();

        let result = validate_output_path(&path);
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep existing content");

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn accepts_a_new_doc_output_path() {
        let path = std::env::temp_dir().join(format!("new-output-{}.doc", Uuid::new_v4()));
        assert!(validate_output_path(&path).is_ok());
    }

    #[test]
    fn suggested_paths_include_the_selected_conversion_method() {
        let output = PathBuf::from("C:/PDF Output");
        assert_eq!(
            suggested_legacy_doc_path(
                &output,
                "Annual Report.final.pdf",
                ConversionMethod::BilingualTable
            ),
            output.join("Annual Report.final_Color_Table.doc")
        );
        assert_eq!(
            suggested_legacy_doc_path(
                &output,
                "Annual Report.final.pdf",
                ConversionMethod::WordConversion
            ),
            output.join("Annual Report.final_Color_Source.doc")
        );
    }

    #[test]
    fn suggested_path_sanitizes_windows_invalid_characters() {
        assert_eq!(
            suggested_legacy_doc_path(
                Path::new("output"),
                "client:report?.pdf",
                ConversionMethod::WordConversion
            ),
            PathBuf::from("output/client_report__Color_Source.doc")
        );
    }

    #[test]
    fn suggested_path_avoids_reserved_windows_device_names() {
        assert_eq!(
            suggested_legacy_doc_path(
                Path::new("output"),
                "CON.pdf",
                ConversionMethod::BilingualTable
            ),
            PathBuf::from("output/document_CON_Color_Table.doc")
        );
    }

    #[test]
    fn suggested_path_uses_a_safe_fallback_for_empty_names() {
        assert_eq!(
            suggested_legacy_doc_path(
                Path::new("output"),
                "",
                ConversionMethod::WordConversion
            ),
            PathBuf::from("output/converted-document_Color_Source.doc")
        );
    }
}
