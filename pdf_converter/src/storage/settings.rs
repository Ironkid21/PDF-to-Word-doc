//! Persistent non-secret application settings.
//!
//! Runtime passwords, OCR output, PDF contents and job data do not belong in
//! this file. It stores only local paths and OCR fallback preferences.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub output_directory: PathBuf,
    pub pdfium_library_path: Option<PathBuf>,
    pub tesseract_executable_path: Option<PathBuf>,
    pub libreoffice_executable_path: Option<PathBuf>,
    /// Tesseract language codes selected as the current fallback configuration.
    /// Automatic page-level detection will choose from installed packs later.
    pub ocr_languages: Vec<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            output_directory: default_output_directory(),
            pdfium_library_path: None,
            tesseract_executable_path: None,
            libreoffice_executable_path: None,
            ocr_languages: vec!["eng".to_string()],
        }
    }
}

impl AppSettings {
    pub fn load() -> Result<Self> {
        let path = settings_file_path()?;
        if !path.is_file() {
            return Ok(Self::default());
        }

        let content = fs::read_to_string(&path)
            .with_context(|| format!("Could not read settings file '{}'", path.display()))?;
        toml::from_str(&content)
            .with_context(|| format!("Settings file '{}' is invalid TOML", path.display()))
    }

    pub fn save(&self) -> Result<PathBuf> {
        let path = settings_file_path()?;
        let parent = path.parent()
            .ok_or_else(|| anyhow::anyhow!("Settings file path has no parent directory"))?;
        fs::create_dir_all(parent)
            .with_context(|| format!("Could not create settings directory '{}'", parent.display()))?;

        let serialized = toml::to_string_pretty(self)
            .context("Could not serialize application settings")?;

        // Write a sibling temporary file first so an interrupted write is less
        // likely to leave a truncated settings file.
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, serialized)
            .with_context(|| format!("Could not write temporary settings '{}'", temporary.display()))?;

        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("Could not replace existing settings '{}'", path.display()))?;
        }
        fs::rename(&temporary, &path)
            .with_context(|| format!("Could not activate saved settings '{}'", path.display()))?;

        Ok(path)
    }

    pub fn set_output_directory(&mut self, path: &Path) {
        self.output_directory = path.to_path_buf();
    }
}

pub fn settings_file_path() -> Result<PathBuf> {
    let base = if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data)
    } else if let Some(app_data) = env::var_os("APPDATA") {
        PathBuf::from(app_data)
    } else {
        env::current_exe()
            .context("Could not locate the application directory for settings")?
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Could not locate the application directory"))?
            .join("user-data")
    };

    Ok(base.join("PDF Converter").join("settings.toml"))
}

fn default_output_directory() -> PathBuf {
    if let Some(profile) = env::var_os("USERPROFILE") {
        return PathBuf::from(profile)
            .join("Documents")
            .join("PDF Converter Output");
    }

    env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("PDF Converter Output")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_include_english_fallback_and_output_directory() {
        let settings = AppSettings::default();
        assert_eq!(settings.ocr_languages, vec!["eng".to_string()]);
        assert!(settings.output_directory.ends_with("PDF Converter Output"));
        assert!(settings.pdfium_library_path.is_none());
        assert!(settings.tesseract_executable_path.is_none());
        assert!(settings.libreoffice_executable_path.is_none());
    }

    #[test]
    fn settings_are_serializable_without_runtime_secrets() {
        let settings = AppSettings::default();
        let serialized = toml::to_string_pretty(&settings).unwrap();
        assert!(serialized.contains("output_directory"));
        assert!(serialized.contains("ocr_languages"));
        assert!(!serialized.to_ascii_lowercase().contains("password"));
    }
}
