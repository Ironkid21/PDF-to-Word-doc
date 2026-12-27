//! Offline OCR adapter for a portable or already-installed Tesseract executable.
//!
//! The Windows release package includes Tesseract and the English traineddata.
//! Additional models can be downloaded only through the explicit Settings
//! permission action; normal discovery and conversion remain offline.

use anyhow::{anyhow, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

const OCR_PROCESS_TIMEOUT_SECONDS: u64 = 300;
use thiserror::Error;

#[derive(Debug, Clone)]
pub struct TesseractEngine {
    executable: PathBuf,
    version: String,
    available_languages: BTreeSet<String>,
    tessdata_directory: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WordStyle {
    pub size_points: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrWordBox {
    /// Real font styling, known only for text read from the PDF itself.
    pub style: Option<WordStyle>,
    pub page_number: u32,
    pub block_number: u32,
    pub paragraph_number: u32,
    pub line_number: u32,
    pub word_number: u32,
    /// Pixel coordinates in the input image, origin at its top-left corner.
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// Tesseract confidence percentage, normally 0..=100.
    pub confidence: f32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrPageResult {
    pub text: String,
    pub words: Vec<OcrWordBox>,
    /// Languages requested from Tesseract. This is not a per-word language
    /// classification when more than one traineddata model was selected.
    pub languages: Vec<String>,
    /// Unicode writing systems actually observed in recognized text. This is
    /// script classification, not a claim that a specific language was found.
    pub detected_scripts: Vec<String>,
    pub engine_version: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("No OCR language was selected.")]
    EmptyLanguageSelection,
    #[error("Invalid Tesseract language code: {0}")]
    InvalidLanguageCode(String),
    #[error("Required Tesseract language pack(s) are not installed: {missing:?}")]
    MissingLanguagePacks { missing: Vec<String> },
    #[error("OCR input image does not exist: {0}")]
    ImageNotFound(PathBuf),
    #[error("Tesseract returned a non-success exit code ({status}): {stderr}")]
    ProcessFailed { status: String, stderr: String },
    #[error("Tesseract output was not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),
    #[error("Tesseract OCR exceeded the {seconds}-second time limit and was stopped.")]
    ProcessTimeout { seconds: u64 },
    #[error("Tesseract process could not be started: {0}")]
    ProcessIo(#[from] std::io::Error),
}

impl TesseractEngine {
    /// Finds the portable runtime beside the application first, then machine installs.
    ///
    /// TESSERACT_EXE remains an explicit override. Discovery itself never downloads models.
    pub fn discover() -> Result<Option<Self>> {
        let mut candidates = Vec::<PathBuf>::new();

        if let Some(path) = std::env::var_os("TESSERACT_EXE") {
            candidates.push(PathBuf::from(path));
        }

        // Prefer the application-local portable runtime over machine-wide installs.
        if let Ok(executable) = std::env::current_exe() {
            if let Some(directory) = executable.parent() {
                candidates.push(directory.join("tesseract").join("tesseract.exe"));
                candidates.push(directory.join("ocr").join("tesseract.exe"));
            }
        }

        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(local_app_data)
                    .join("Programs")
                    .join("Tesseract-OCR")
                    .join("tesseract.exe"),
            );
        }

        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            candidates.push(
                PathBuf::from(program_files)
                    .join("Tesseract-OCR")
                    .join("tesseract.exe"),
            );
        }

        if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
            candidates.push(
                PathBuf::from(program_files_x86)
                    .join("Tesseract-OCR")
                    .join("tesseract.exe"),
            );
        }

        candidates.push(PathBuf::from("tesseract"));

        let mut visited = HashSet::new();
        for candidate in candidates {
            if !visited.insert(candidate.clone()) {
                continue;
            }
            match Self::probe_executable(candidate) {
                Ok(Some(engine)) => return Ok(Some(engine)),
                Ok(None) => continue,
                Err(error) => {
                    // Continue searching other conventional locations. If no
                    // valid executable is found, the caller gets None.
                    tracing::debug!("Tesseract candidate was not usable: {error:#}");
                }
            }
        }

        Ok(None)
    }

    /// Probes an exact executable path, useful for the future Settings page.
    pub fn from_executable(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err(anyhow!(
                "Tesseract executable does not exist: {}",
                path.display()
            ));
        }

        Self::probe_executable(path.to_path_buf())?
            .ok_or_else(|| anyhow!("The selected file is not a working Tesseract executable."))
    }

    fn probe_executable(executable: PathBuf) -> Result<Option<Self>> {
        let version_output = match crate::infrastructure::process::quiet_command(&executable).arg("--version").output() {
            Ok(output) if output.status.success() => output,
            Ok(_) => return Ok(None),
            Err(_) => return Ok(None),
        };

        let version_text = String::from_utf8_lossy(&version_output.stdout);
        let version_stderr = String::from_utf8_lossy(&version_output.stderr);
        let combined = if version_text.trim().is_empty() {
            version_stderr.to_string()
        } else {
            version_text.to_string()
        };
        let version = combined.lines().next().unwrap_or("Tesseract (version unknown)")
            .trim().to_string();

        let mut candidates = Vec::new();
        if let Some(directory) = user_tessdata_directory()
            .filter(|directory| directory_has_traineddata(directory)) {
            candidates.push(directory);
        }
        if let Some(directory) = std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from)
            .filter(|directory| directory.is_dir()) {
            if !candidates.contains(&directory) { candidates.push(directory); }
        }
        if let Some(directory) = executable.parent()
            .map(|parent| parent.join("tessdata"))
            .filter(|directory| directory.is_dir()) {
            if !candidates.contains(&directory) { candidates.push(directory); }
        }

        let mut tessdata_directory = None;
        let mut available_languages = BTreeSet::new();
        for directory in candidates {
            let output = crate::infrastructure::process::quiet_command(&executable)
                .arg("--list-langs")
                .arg("--tessdata-dir")
                .arg(&directory)
                .output();
            if let Ok(output) = output {
                if output.status.success() {
                    let mut language_text = String::from_utf8_lossy(&output.stdout).to_string();
                    language_text.push('\n');
                    language_text.push_str(&String::from_utf8_lossy(&output.stderr));
                    let languages = parse_language_list(&language_text);
                    if !languages.is_empty() {
                        tessdata_directory = Some(directory);
                        available_languages = languages;
                        break;
                    }
                }
            }
        }

        // Let Tesseract use its normal environment/install lookup if none of
        // the explicit directories supplied a loadable model. A valid
        // executable with no models remains discoverable so Settings can
        // offer the opt-in per-user model download.
        if available_languages.is_empty() {
            if let Ok(output) = crate::infrastructure::process::quiet_command(&executable).arg("--list-langs").output() {
                if output.status.success() {
                    let mut language_text = String::from_utf8_lossy(&output.stdout).to_string();
                    language_text.push('\n');
                    language_text.push_str(&String::from_utf8_lossy(&output.stderr));
                    available_languages = parse_language_list(&language_text);
                }
            }
        }

        Ok(Some(Self {
            executable,
            version,
            available_languages,
            tessdata_directory,
        }))
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn available_languages(&self) -> &BTreeSet<String> {
        &self.available_languages
    }

    pub fn missing_languages(&self, requested: &[String]) -> Vec<String> {
        requested
            .iter()
            .filter(|language| !self.available_languages.contains(language.as_str()))
            .cloned()
            .collect()
    }

    pub fn tessdata_directory(&self) -> Option<&Path> {
        self.tessdata_directory.as_deref()
    }

    /// Downloads only explicitly requested missing models into the current
    /// user's AppData directory. Conversion remains fully offline unless the
    /// user invokes this method from the Settings permission button.
    pub fn download_language_models(&self, requested: &[String]) -> Result<PathBuf> {
        let mut unique_requested = Vec::new();
        for language in requested {
            if !unique_requested.contains(language) {
                unique_requested.push(language.clone());
            }
        }
        if unique_requested.is_empty() {
            return Err(anyhow!("Select at least one OCR language before downloading models."));
        }
        for language in &unique_requested {
            if !is_valid_language_code(language) {
                return Err(anyhow!("Invalid Tesseract language code '{language}'. Use codes such as eng, fra, deu or chi_sim."));
            }
        }

        let target = user_tessdata_directory()
            .ok_or_else(|| anyhow!("Windows LOCALAPPDATA is unavailable; cannot create a per-user OCR model folder."))?;
        fs::create_dir_all(&target)
            .with_context(|| format!("Could not create OCR model directory '{}'", target.display()))?;

        // Keep the bundled English model and any already-installed selected
        // models available after Tesseract switches to the per-user directory.
        let bundled = std::env::current_exe().ok()
            .and_then(|path| path.parent().map(|directory| directory.join("tesseract").join("tessdata")));
        let configured_tessdata = std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from);
        let mut preserve = BTreeSet::from(["eng".to_string()]);
        preserve.extend(unique_requested.iter().cloned());
        let mut installed_by_this_download = BTreeSet::new();
        for language in preserve {
            let destination = target.join(format!("{language}.traineddata"));
            if destination.is_file() && fs::metadata(&destination).map(|m| m.len() > 1024).unwrap_or(false) {
                continue;
            }
            let mut copied = false;
            for source in [self.tessdata_directory.as_deref(), configured_tessdata.as_deref(), bundled.as_deref()].into_iter().flatten() {
                let candidate = source.join(format!("{language}.traineddata"));
                if candidate.is_file() && candidate != destination {
                    fs::copy(&candidate, &destination).with_context(|| {
                        format!("Could not copy existing OCR model '{}' into the user model folder", candidate.display())
                    })?;
                    installed_by_this_download.insert(language.clone());
                    copied = true;
                    break;
                }
            }
            if copied { continue; }
        }

        let installed_languages = Self::from_executable(&self.executable)
            .map(|engine| engine.available_languages)
            .unwrap_or_default();

        const TESSDATA_FAST_REVISION: &str = "87416418657359cb625c412a48b6e1d6d41c29bd";
        const MAX_MODEL_BYTES: u64 = 100 * 1024 * 1024;
        for language in &unique_requested {
            let destination = target.join(format!("{language}.traineddata"));
            if installed_languages.contains(language) {
                continue;
            }
            // A previous interrupted or corrupt download must not block retry.
            if destination.exists() {
                fs::remove_file(&destination)?;
            }
            let temporary = target.join(format!(".{language}.{}.download", uuid::Uuid::new_v4()));
            let url = format!(
                "https://raw.githubusercontent.com/tesseract-ocr/tessdata_fast/{TESSDATA_FAST_REVISION}/{language}.traineddata"
            );
            let output = crate::infrastructure::process::quiet_command("curl.exe")
                .args(["--fail", "--location", "--silent", "--show-error", "--connect-timeout", "20", "--max-time", "300", "--max-filesize", "100000000", "--retry", "2", "--retry-delay", "1", "--output"])
                .arg(&temporary)
                .arg(&url)
                .output()
                .with_context(|| "Could not start curl.exe to download the OCR language model. Windows curl is required for optional model downloads.")?;
            if !output.status.success() {
                let _ = fs::remove_file(&temporary);
                return Err(anyhow!(
                    "Could not download the '{language}' OCR model from the official Tesseract tessdata_fast repository: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            let size = fs::metadata(&temporary)
                .with_context(|| format!("Downloaded '{language}' OCR model is missing"))?.len();
            if !(1024..=MAX_MODEL_BYTES).contains(&size) {
                let _ = fs::remove_file(&temporary);
                return Err(anyhow!("Downloaded '{language}' OCR model has an invalid size ({size} bytes)."));
            }
            if destination.exists() { fs::remove_file(&destination)?; }
            fs::rename(&temporary, &destination)
                .with_context(|| format!("Could not install the '{language}' OCR model into '{}'", target.display()))?;
            installed_by_this_download.insert(language.clone());
        }

        let validated = match Self::from_executable(&self.executable) {
            Ok(engine) => engine,
            Err(error) => {
                for language in &installed_by_this_download {
                    let _ = fs::remove_file(target.join(format!("{language}.traineddata")));
                }
                return Err(anyhow!("Tesseract could not validate the downloaded OCR models; the new files were removed so you can retry: {error:#}"));
            }
        };
        let still_missing = validated.missing_languages(&unique_requested);
        if !still_missing.is_empty() {
            for language in &still_missing {
                let _ = fs::remove_file(target.join(format!("{language}.traineddata")));
            }
            return Err(anyhow!(
                "Tesseract could not load the downloaded model(s): {}. The incomplete files were removed so you can retry.",
                still_missing.join(", ")
            ));
        }

        Ok(target)
    }

    /// Runs Tesseract on one already-rendered page image and returns word boxes
    /// from its TSV output. Call this from a worker thread, not the GUI update
    /// loop. PDF page rendering is a separate pipeline component.
    pub fn recognize_image(
        &self,
        image_path: &Path,
        requested_languages: &[String],
    ) -> std::result::Result<OcrPageResult, OcrError> {
        if requested_languages.is_empty() {
            return Err(OcrError::EmptyLanguageSelection);
        }
        for language in requested_languages {
            if !is_valid_language_code(language) {
                return Err(OcrError::InvalidLanguageCode(language.clone()));
            }
        }
        if !image_path.is_file() {
            return Err(OcrError::ImageNotFound(image_path.to_path_buf()));
        }

        let missing = self.missing_languages(requested_languages);
        if !missing.is_empty() {
            return Err(OcrError::MissingLanguagePacks { missing });
        }

        let language_argument = requested_languages.join("+");

        // Capture to temporary files rather than pipes. A dense page can produce
        // substantial TSV output; file-backed capture prevents a full pipe from
        // blocking Tesseract while the parent waits for process completion.
        let mut stdout_file = tempfile::tempfile()?;
        let mut stderr_file = tempfile::tempfile()?;
        let stdout_capture = stdout_file.try_clone()?;
        let stderr_capture = stderr_file.try_clone()?;

        let mut command = crate::infrastructure::process::quiet_command(&self.executable);
        command.arg(image_path).arg("-");
        if let Some(directory) = self.tessdata_directory.as_ref() {
            command.arg("--tessdata-dir").arg(directory);
        }
        let mut child = command
            .arg("-l")
            .arg(&language_argument)
            .arg("--oem")
            .arg("1")
            .arg("--psm")
            .arg("3")
            .arg("tsv")
            .stdout(Stdio::from(stdout_capture))
            .stderr(Stdio::from(stderr_capture))
            .spawn()?;

        let status = wait_for_child(&mut child, OCR_PROCESS_TIMEOUT_SECONDS)?;

        stdout_file.seek(SeekFrom::Start(0))?;
        stderr_file.seek(SeekFrom::Start(0))?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        stdout_file.read_to_end(&mut stdout)?;
        stderr_file.read_to_end(&mut stderr)?;

        if !status.success() {
            return Err(OcrError::ProcessFailed {
                status: status.to_string(),
                stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
            });
        }

        let tsv = String::from_utf8(stdout)?;
        let (text, words, warnings) = parse_tesseract_tsv(&tsv);

        let detected_scripts = detect_scripts(&text);
        Ok(OcrPageResult {
            text,
            words,
            languages: requested_languages.to_vec(),
            detected_scripts,
            engine_version: self.version.clone(),
            warnings,
        })
    }
}

/// Waits for Tesseract without allowing a single page to stall the worker
/// indefinitely. On timeout, terminate and reap the direct child process.
fn wait_for_child(
    child: &mut Child,
    timeout_seconds: u64,
) -> std::result::Result<ExitStatus, OcrError> {
    match child.wait_timeout(Duration::from_secs(timeout_seconds))? {
        Some(status) => Ok(status),
        None => {
            // Reap the process after termination so it does not remain as a
            // zombie/stranded child. This does not guarantee termination of
            // any grandchildren spawned by a custom wrapper executable.
            let _ = child.kill();
            let _ = child.wait();
            Err(OcrError::ProcessTimeout {
                seconds: timeout_seconds,
            })
        }
    }
}

fn user_tessdata_directory() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))?;
    Some(PathBuf::from(base).join("PDF-to-Word").join("Tesseract").join("tessdata"))
}

fn directory_has_traineddata(directory: &Path) -> bool {
    fs::read_dir(directory).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry.path().extension().is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("traineddata"))
        })
    })
}

fn parse_language_list(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| is_valid_language_code(line))
        .map(str::to_string)
        .collect()
}

fn is_valid_language_code(language: &str) -> bool {
    !language.is_empty()
        && language.len() <= 16
        && language
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Classifies writing systems from recognized Unicode letters without
/// downloading language models or guessing a language within a shared script.
fn detect_scripts(text: &str) -> Vec<String> {
    let mut counts = BTreeMap::<&'static str, usize>::new();
    for character in text.chars().filter(|character| character.is_alphabetic()) {
        let code = character as u32;
        let script = match code {
            0x0041..=0x024F => Some("Latin"),
            0x0370..=0x03FF => Some("Greek"),
            0x0400..=0x052F => Some("Cyrillic"),
            0x0590..=0x05FF => Some("Hebrew"),
            0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF => Some("Arabic"),
            0x0900..=0x097F => Some("Devanagari"),
            0x0980..=0x09FF => Some("Bengali"),
            0x0B80..=0x0BFF => Some("Tamil"),
            0x0C00..=0x0C7F => Some("Telugu"),
            0x0E00..=0x0E7F => Some("Thai"),
            0x3040..=0x309F => Some("Hiragana"),
            0x30A0..=0x30FF => Some("Katakana"),
            0x3400..=0x4DBF | 0x4E00..=0x9FFF => Some("Han"),
            0xAC00..=0xD7AF => Some("Hangul"),
            _ => None,
        };
        if let Some(script) = script {
            *counts.entry(script).or_default() += 1;
        }
    }
    counts.into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(script, _)| script.to_string())
        .collect()
}

fn parse_tesseract_tsv(tsv: &str) -> (String, Vec<OcrWordBox>, Vec<String>) {
    let mut words = Vec::new();
    let mut warnings = Vec::new();

    for (line_index, line) in tsv.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with("level\t") {
            continue;
        }

        // The final TSV field is free text. splitn keeps any later tabs in it.
        let columns: Vec<&str> = line.splitn(12, '\t').collect();
        if columns.len() != 12 {
            warnings.push(format!(
                "Malformed Tesseract TSV row {} was skipped.",
                line_index + 1
            ));
            continue;
        }

        let level = match columns[0].parse::<u8>() {
            Ok(value) => value,
            Err(_) => {
                warnings.push(format!(
                    "Tesseract TSV row {} has an invalid level and was skipped.",
                    line_index + 1
                ));
                continue;
            }
        };
        if level != 5 {
            continue;
        }

        let text = columns[11].trim();
        if text.is_empty() {
            continue;
        }

        let parsed = (
            columns[1].parse::<u32>(),
            columns[2].parse::<u32>(),
            columns[3].parse::<u32>(),
            columns[4].parse::<u32>(),
            columns[5].parse::<u32>(),
            columns[6].parse::<i32>(),
            columns[7].parse::<i32>(),
            columns[8].parse::<i32>(),
            columns[9].parse::<i32>(),
            columns[10].parse::<f32>(),
        );

        let (
            Ok(page_number),
            Ok(block_number),
            Ok(paragraph_number),
            Ok(line_number),
            Ok(word_number),
            Ok(left),
            Ok(top),
            Ok(width),
            Ok(height),
            Ok(confidence),
        ) = parsed
        else {
            warnings.push(format!(
                "Tesseract TSV word row {} contains invalid numeric data and was skipped.",
                line_index + 1
            ));
            continue;
        };

        // Invalid or out-of-image geometry can otherwise poison layout
        // clustering and create negative/NaN-sized Word objects. Tesseract
        // word rows must have a positive rectangle and a finite confidence.
        if left < 0 || top < 0 || width <= 0 || height <= 0
            || !confidence.is_finite()
            || !(0.0..=100.0).contains(&confidence)
        {
            warnings.push(format!(
                "Tesseract TSV word row {} has invalid bounds or confidence and was skipped.",
                line_index + 1
            ));
            continue;
        }

        words.push(OcrWordBox {
            style: None,
            page_number,
            block_number,
            paragraph_number,
            line_number,
            word_number,
            left,
            top,
            width,
            height,
            confidence,
            text: text.to_string(),
        });
    }

    let mut grouped_lines = BTreeMap::<(u32, u32, u32, u32), Vec<&str>>::new();
    for word in &words {
        grouped_lines
            .entry((
                word.page_number,
                word.block_number,
                word.paragraph_number,
                word.line_number,
            ))
            .or_default()
            .push(word.text.as_str());
    }

    let text = grouped_lines
        .into_values()
        .map(|line_words| line_words.join(" "))
        .collect::<Vec<_>>()
        .join("\n");

    (text, words, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn stops_a_tesseract_child_that_exceeds_its_time_limit() {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg("sleep 5")
            .spawn()
            .unwrap();

        let result = wait_for_child(&mut child, 1);
        assert!(matches!(result, Err(OcrError::ProcessTimeout { seconds: 1 })));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[cfg(windows)]
    #[test]
    fn stops_a_tesseract_child_that_exceeds_its_time_limit() {
        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping -n 6 127.0.0.1 > nul"])
            .spawn()
            .unwrap();

        let result = wait_for_child(&mut child, 1);
        assert!(matches!(result, Err(OcrError::ProcessTimeout { seconds: 1 })));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn parses_word_boxes_and_reconstructs_line_breaks_from_tsv() {
        let tsv = concat!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "1\t1\t0\t0\t0\t0\t0\t0\t640\t480\t-1\t\n",
            "5\t1\t1\t1\t1\t1\t10\t20\t30\t12\t98.5\tHello\n",
            "5\t1\t1\t1\t1\t2\t45\t20\t25\t12\t96.0\tworld!\n",
            "5\t1\t1\t1\t2\t1\t10\t40\t28\t12\t94.2\tNext\n",
            "5\t1\t1\t1\t2\t2\t42\t40\t20\t12\t92.1\tline\n"
        );

        let (text, words, warnings) = parse_tesseract_tsv(tsv);
        assert_eq!(text, "Hello world!\nNext line");
        assert_eq!(words.len(), 4);
        assert_eq!(words[0].left, 10);
        assert_eq!(words[0].top, 20);
        assert_eq!(words[0].width, 30);
        assert_eq!(words[0].height, 12);
        assert!((words[0].confidence - 98.5).abs() < 0.01);
        assert!(warnings.is_empty());
    }

    #[test]
    fn skips_non_word_rows_and_reports_malformed_rows() {
        let tsv = concat!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "4\t1\t1\t1\t1\t0\t10\t20\t100\t12\t-1\t\n",
            "not-a-level\t1\t1\t1\t1\t1\t10\t20\t10\t12\t90\tOops\n",
            "5\t1\t1\t1\t1\t1\t10\t20\t10\t12\t90\tOkay\n"
        );

        let (text, words, warnings) = parse_tesseract_tsv(tsv);
        assert_eq!(text, "Okay");
        assert_eq!(words.len(), 1);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn detects_multiple_unicode_scripts_without_claiming_languages() {
        assert_eq!(
            detect_scripts("Hello தமிழ் العربية"),
            vec!["Arabic".to_string(), "Latin".to_string(), "Tamil".to_string()]
        );
        assert_eq!(
            detect_scripts("中文かなカナ한글"),
            vec!["Han".to_string(), "Hangul".to_string(), "Hiragana".to_string(), "Katakana".to_string()]
        );
        assert!(detect_scripts("123 !?").is_empty());
    }

    #[test]
    fn skips_word_rows_with_invalid_geometry_or_confidence() {
        let tsv = concat!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "5\t1\t1\t1\t1\t1\t-1\t20\t10\t12\t90\tNegativeLeft\n",
            "5\t1\t1\t1\t1\t2\t10\t20\t0\t12\t90\tZeroWidth\n",
            "5\t1\t1\t1\t1\t3\t10\t20\t10\t12\tNaN\tBadConfidence\n",
            "5\t1\t1\t1\t1\t4\t10\t20\t10\t12\t90\tValid\n"
        );
        let (text, words, warnings) = parse_tesseract_tsv(tsv);
        assert_eq!(text, "Valid");
        assert_eq!(words.len(), 1);
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn accepts_simple_tesseract_language_codes_only() {
        assert!(is_valid_language_code("eng"));
        assert!(is_valid_language_code("chi_sim"));
        assert!(is_valid_language_code("en-GB"));
        assert!(!is_valid_language_code(""));
        assert!(!is_valid_language_code("eng+fra"));
        assert!(!is_valid_language_code("../eng"));
        assert!(!is_valid_language_code("english language"));
    }

    #[test]
    fn reads_installed_languages_from_tesseract_list_output() {
        let output = concat!(
            "List of available languages in \"C:\\Program Files\\Tesseract-OCR\tessdata\" (3):\n",
            "eng\n",
            "osd\n",
            "chi_sim\n"
        );

        let languages = parse_language_list(output);
        assert_eq!(languages.len(), 3);
        assert!(languages.contains("eng"));
        assert!(languages.contains("chi_sim"));
        assert!(languages.contains("osd"));
    }
}

#[cfg(test)]
mod language_download_tests {
    use super::*;

    #[test]
    fn language_model_download_rejects_path_traversal_codes_before_network_access() {
        let engine = TesseractEngine {
            executable: PathBuf::from("tesseract.exe"),
            version: "test".to_string(),
            available_languages: BTreeSet::new(),
            tessdata_directory: None,
        };
        let error = engine.download_language_models(&["../eng".to_string()]).unwrap_err();
        assert!(error.to_string().contains("Invalid Tesseract language code"));
    }

    #[test]
    fn tesseract_language_codes_accept_multilingual_underscore_codes() {
        assert!(is_valid_language_code("eng"));
        assert!(is_valid_language_code("chi_sim"));
        assert!(is_valid_language_code("srp_latn"));
        assert!(!is_valid_language_code("../eng"));
        assert!(!is_valid_language_code("chi/sim"));
    }
}
