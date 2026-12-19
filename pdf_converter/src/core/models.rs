use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppMode { Standalone, Lan }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConversionMethod { BilingualTable, WordConversion }

impl ConversionMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::BilingualTable => "Bilingual Table",
            Self::WordConversion => "Word Conversion",
        }
    }
}

/// One item explicitly selected by the user. The 30-item submission limit
/// applies to these records, not to PDFs discovered inside a folder/archive.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmissionItem {
    pub path: PathBuf,
    pub display_name: String,
    /// "PDF", "Folder" or "ZIP"
    pub kind: String,
}

/// One PDF expanded from a selected PDF, folder or archive for the FIFO queue.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobItem {
    pub path: PathBuf,
    pub display_name: String,
    pub sha256: Option<String>,
    pub source_kind: String,
    /// Original ZIP path for members extracted into a temporary workspace.
    #[serde(default)]
    pub archive_path: Option<PathBuf>,
}
