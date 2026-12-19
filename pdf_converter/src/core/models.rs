use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppMode { Standalone, Lan }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConversionMethod { BilingualTable, WordConversion }
impl ConversionMethod { pub fn label(self) -> &'static str { match self { Self::BilingualTable => "Bilingual Table", Self::WordConversion => "Word Conversion" } } }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobItem { pub path: PathBuf, pub display_name: String, pub sha256: Option<String>, pub source_kind: String }
