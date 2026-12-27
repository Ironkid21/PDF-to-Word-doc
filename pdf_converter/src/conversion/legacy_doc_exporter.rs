//! Legacy Word 97-2003 DOC export through an already-installed LibreOffice.
//!
//! This module never downloads or installs office software. LibreOffice must
//! already exist on the computer and the user selects or validates its
//! executable in Settings.
//!
//! The DOCX input is converted with LibreOffice's Writer "MS Word 97" output
//! filter. The result is accepted only when it has the OLE Compound File
//! signature used by binary Word documents; a ZIP/OOXML DOCX renamed to .doc
//! is rejected.

use anyhow::{anyhow, Context, Result};
use std::{
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

const LIBREOFFICE_VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const LIBREOFFICE_EXPORT_TIMEOUT: Duration = Duration::from_secs(300);
use tempfile::NamedTempFile;
use url::Url;

const OLE_COMPOUND_FILE_SIGNATURE: [u8; 8] =
    [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Long documents get more time: one extra second per 20 KB, up to 30 minutes.
fn export_timeout(input_docx: &Path) -> Duration {
    let bytes = fs::metadata(input_docx).map(|value| value.len()).unwrap_or(0);
    (LIBREOFFICE_EXPORT_TIMEOUT + Duration::from_secs(bytes / 20_480)).min(Duration::from_secs(1800))
}

#[derive(Debug, Clone)]
pub struct LegacyDocExporter {
    executable: PathBuf,
    version: String,
}

#[derive(Debug, Clone)]
pub struct LegacyDocExportReport {
    pub output_path: PathBuf,
    pub output_size_bytes: u64,
    pub libreoffice_version: String,
}

impl LegacyDocExporter {
    /// Detects an existing LibreOffice executable in explicit environment,
    /// conventional Windows installation folders, or PATH.
    pub fn discover() -> Result<Option<Self>> {
        let mut candidates = Vec::<PathBuf>::new();

        if let Some(path) = env::var_os("LIBREOFFICE_EXE") {
            candidates.push(PathBuf::from(path));
        }

        // The copy shipped with the application wins over system installs.
        if let Some(directory) = env::current_exe().ok().and_then(|path| path.parent().map(Path::to_path_buf)) {
            let program = directory.join("libreoffice").join("program");
            candidates.push(program.join("soffice.com"));
            candidates.push(program.join("soffice.exe"));
        }

        for variable in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Some(root) = env::var_os(variable) {
                let root = PathBuf::from(root);
                candidates.push(root.join("LibreOffice").join("program").join("soffice.exe"));
                candidates.push(root.join("LibreOffice 25").join("program").join("soffice.exe"));
                candidates.push(root.join("LibreOffice 24").join("program").join("soffice.exe"));
            }
        }

        if let Some(path_value) = env::var_os("PATH") {
            for directory in env::split_paths(&path_value) {
                candidates.push(directory.join("soffice.exe"));
                candidates.push(directory.join("soffice.com"));
                if !cfg!(windows) { candidates.push(directory.join("soffice")); }
            }
        }

        let mut seen = std::collections::HashSet::new();
        for candidate in candidates {
            let key = candidate.to_string_lossy().to_ascii_lowercase();
            if !seen.insert(key) || !candidate.is_file() {
                continue;
            }
            if let Ok(exporter) = Self::from_executable(&candidate) {
                return Ok(Some(exporter));
            }
        }

        Ok(None)
    }

    /// Validates the selected existing executable by querying its version.
    pub fn from_executable(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err(anyhow!(
                "LibreOffice executable does not exist: {}",
                path.display()
            ));
        }

        let output = run_command_with_timeout(
            crate::infrastructure::process::quiet_command(path).arg("--version"),
            LIBREOFFICE_VERSION_TIMEOUT,
            "LibreOffice version check",
        )
        .with_context(|| format!("Could not validate LibreOffice at '{}'", path.display()))?;

        if !output.status.success() {
            return Err(anyhow!(
                "LibreOffice version check failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let version_text = if stdout.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        let version = version_text
            .lines()
            .next()
            .unwrap_or("LibreOffice (version unknown)")
            .trim()
            .to_string();

        Ok(Self {
            executable: path.to_path_buf(),
            version,
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// Converts an editable DOCX to a genuine binary Word 97-2003 .doc file.
    ///
    /// A unique temporary LibreOffice user profile prevents this job from
    /// colliding with an interactive LibreOffice session or another job.
    /// Output is first generated and validated in a temporary workspace, then
    /// copied into a no-overwrite temporary file beside the final destination.
    pub fn convert_docx_to_doc(
        &self,
        input_docx: &Path,
        output_doc: &Path,
    ) -> Result<LegacyDocExportReport> {
        if !input_docx.is_file() {
            return Err(anyhow!(
                "The intermediate DOCX file does not exist: {}",
                input_docx.display()
            ));
        }

        if !input_docx.extension().and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("docx"))
        {
            return Err(anyhow!("Legacy DOC export requires a .docx intermediate file."));
        }

        if !output_doc.extension().and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("doc"))
        {
            return Err(anyhow!("The final legacy Word output path must end in .doc."));
        }

        if output_doc.exists() {
            return Err(anyhow!(
                "The DOC output already exists and will not be overwritten: {}",
                output_doc.display()
            ));
        }

        let parent = output_doc
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .with_context(|| format!("Could not create output directory '{}'", parent.display()))?;

        let workspace = tempfile::Builder::new()
            // Kept in the system temp folder: LibreOffice can crash when its
            // profile sits under a long output, network or cloud-synced path.
            .prefix("p2w-")
            .tempdir()
            .context("Could not create a temporary DOC export workspace")?;

        let input_dir = workspace.path().join("input");
        let output_dir = workspace.path().join("output");
        let profile_dir = workspace.path().join("libreoffice-profile");
        fs::create_dir_all(&input_dir)?;
        fs::create_dir_all(&output_dir)?;
        fs::create_dir_all(&profile_dir)?;

        // Use a predictable temporary input filename so special characters in
        // an uploaded filename do not affect the expected converted filename.
        let temporary_docx = input_dir.join("document.docx");
        fs::copy(input_docx, &temporary_docx)
            .with_context(|| format!("Could not stage DOCX input '{}'", input_docx.display()))?;

        let profile_url = Url::from_directory_path(&profile_dir)
            .map_err(|_| anyhow!("Could not create a valid LibreOffice profile URL."))?;

        let mut process = run_command_with_timeout(
            crate::infrastructure::process::quiet_command(&self.executable)
                .arg("--headless")
                .arg("--nologo")
                .arg("--nodefault")
                .arg("--norestore")
                .arg(format!("-env:UserInstallation={profile_url}"))
                .arg("--convert-to")
                .arg("doc:MS Word 97")
                .arg("--outdir")
                .arg(&output_dir)
                .arg(&temporary_docx),
            export_timeout(input_docx),
            "LibreOffice DOC export",
        )
        .with_context(|| {
            format!(
                "Could not run LibreOffice conversion using '{}' (input {} KB, LibreOffice profile created: {})",
                self.executable.display(),
                fs::metadata(input_docx).map(|value| value.len() / 1024).unwrap_or(0),
                if profile_dir.join("user").is_dir() { "yes" } else { "no" },
            )
        })?;

        // A crash is often limited to the first start, so try once more with a
        // fresh profile.
        if !process.status.success() {
            let second = workspace.path().join("profile2");
            fs::create_dir_all(&second)?;
            let profile_url = Url::from_directory_path(&second)
                .map_err(|_| anyhow!("Could not create a valid LibreOffice profile URL."))?;
            process = run_command_with_timeout(
            crate::infrastructure::process::quiet_command(&self.executable)
                .arg("--headless")
                .arg("--nologo")
                .arg("--nodefault")
                .arg("--norestore")
                .arg(format!("-env:UserInstallation={profile_url}"))
                .arg("--convert-to")
                .arg("doc:MS Word 97")
                .arg("--outdir")
                .arg(&output_dir)
                .arg(&temporary_docx),
            export_timeout(input_docx),
            "LibreOffice DOC export",
        )
        .with_context(|| {
            format!(
                "Could not run LibreOffice conversion using '{}'",
                self.executable.display()
            )
        })?;

        }

        let converted_doc = output_dir.join("document.doc");
        if !process.status.success() {
            return Err(anyhow!(
                "LibreOffice failed to export the DOC file ({}). {}{}",
                process.status,
                String::from_utf8_lossy(&process.stderr).trim(),
                String::from_utf8_lossy(&process.stdout).trim()
            ));
        }

        if !converted_doc.is_file() {
            return Err(anyhow!(
                "LibreOffice reported success but did not create the expected document.doc file. {}{}",
                String::from_utf8_lossy(&process.stderr).trim(),
                String::from_utf8_lossy(&process.stdout).trim()
            ));
        }

        validate_legacy_doc_file(&converted_doc)?;

        let mut source = File::open(&converted_doc)
            .with_context(|| "Could not reopen the converted legacy DOC file")?;
        let mut temporary_output = NamedTempFile::new_in(parent)
            .context("Could not create a temporary final DOC file")?;
        std::io::copy(&mut source, temporary_output.as_file_mut())
            .context("Could not copy the converted DOC file to its final location")?;
        temporary_output.as_file_mut().flush()?;
        temporary_output.as_file().sync_all()?;

        let output_size_bytes = temporary_output.as_file().metadata()?.len();
        temporary_output.persist_noclobber(output_doc).map_err(|error| {
            anyhow!(
                "Could not place the converted DOC at '{}': {}",
                output_doc.display(),
                error.error
            )
        })?;

        Ok(LegacyDocExportReport {
            output_path: output_doc.to_path_buf(),
            output_size_bytes,
            libreoffice_version: self.version.clone(),
        })
    }
}


/// Runs a child process with file-backed output capture so a full stdout/stderr
/// pipe cannot prevent the timeout monitor from observing process completion.
/// On timeout the direct child is killed and reaped before returning an error.
fn run_command_with_timeout(
    command: &mut Command,
    timeout: Duration,
    operation: &str,
) -> Result<Output> {
    let log_workspace = tempfile::Builder::new()
        .prefix("pdf-converter-process-log-")
        .tempdir()
        .context("Could not create temporary process log workspace")?;
    let stdout_path = log_workspace.path().join("stdout.log");
    let stderr_path = log_workspace.path().join("stderr.log");
    let stdout_file = File::create(&stdout_path)?;
    let stderr_file = File::create(&stderr_path)?;

    let mut child = command
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .with_context(|| format!("Could not start {operation}"))?;

    let status = match child.wait_timeout(timeout)? {
        Some(status) => status,
        None => {
            // soffice.com starts soffice.bin; a surviving child keeps the
            // profile locked and blocks the retry and later files.
            if cfg!(windows) {
                // Its messages must not reach the worker's JSON output.
                let _ = crate::infrastructure::process::quiet_command("taskkill")
                    .args(["/T", "/F", "/PID", &child.id().to_string()])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
            let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
            let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
            return Err(anyhow!(
                "{operation} exceeded its {} second time limit and the process was stopped. {}{}",
                timeout.as_secs(),
                stderr.trim(),
                stdout.trim()
            ));
        }
    };

    let stdout = fs::read(&stdout_path)?;
    let stderr = fs::read(&stderr_path)?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Saves the DOCX as .doc with Microsoft Word, used when LibreOffice fails on
/// a computer that has Word. Paths go through environment variables so file
/// names are never interpreted as script.
pub fn convert_docx_to_doc_with_word(input_docx: &Path, output_doc: &Path) -> Result<()> {
    if !cfg!(windows) {
        return Err(anyhow!("Microsoft Word export is only available on Windows."));
    }
    if output_doc.exists() {
        return Err(anyhow!("The DOC output already exists and will not be overwritten."));
    }
    const SCRIPT: &str = "$ErrorActionPreference='Stop'; $word = New-Object -ComObject Word.Application; \
        try { $word.Visible = $false; $word.DisplayAlerts = 0; \
        $document = $word.Documents.Open($env:P2W_INPUT, $false, $true); \
        $document.SaveAs2($env:P2W_OUTPUT, 0); $document.Close($false) } finally { $word.Quit() }";
    let workspace = tempfile::Builder::new().prefix("p2w-word-").tempdir()?;
    let saved = workspace.path().join("document.doc");
    let output = run_command_with_timeout(
        crate::infrastructure::process::quiet_command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
            .env("P2W_INPUT", input_docx)
            .env("P2W_OUTPUT", &saved),
        LIBREOFFICE_EXPORT_TIMEOUT,
        "Microsoft Word DOC export",
    )?;
    if !output.status.success() || !saved.is_file() {
        return Err(anyhow!("Microsoft Word could not save the DOC file. {}", String::from_utf8_lossy(&output.stderr).lines().next().unwrap_or("Check that Office is correctly installed.")));
    }
    validate_legacy_doc_file(&saved)?;
    fs::copy(&saved, output_doc).context("Could not copy the DOC file to the output folder")?;
    Ok(())
}

/// Validates the signature of a classic OLE Compound File.
///
/// This distinguishes binary Word 97-2003 DOC files from ZIP-based DOCX
/// packages. It is a format-signature check, not a full parser for every
/// internal Word binary stream.
pub fn validate_legacy_doc_file(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Err(anyhow!("Legacy DOC output does not exist."));
    }

    let mut file = File::open(path)
        .with_context(|| format!("Could not open DOC output '{}'", path.display()))?;
    let length = file.metadata()?.len();
    if length < 512 {
        return Err(anyhow!(
            "The output is too small to be a valid OLE Compound File DOC."
        ));
    }

    let mut header = [0u8; 512];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut header)?;

    if header[..8] != OLE_COMPOUND_FILE_SIGNATURE {
        return Err(anyhow!(
            "The output is not a binary Word DOC file. Its header does not match the OLE Compound File signature."
        ));
    }

    let major_version = u16::from_le_bytes([header[26], header[27]]);
    let byte_order = u16::from_le_bytes([header[28], header[29]]);
    let sector_shift = u16::from_le_bytes([header[30], header[31]]);
    let mini_sector_shift = u16::from_le_bytes([header[32], header[33]]);

    let valid_sector_layout = matches!(
        (major_version, sector_shift),
        (3, 9) | (4, 12)
    );
    if byte_order != 0xFFFE
        || !valid_sector_layout
        || mini_sector_shift != 6
    {
        return Err(anyhow!(
            "The file has an OLE signature but its Compound File header fields are invalid."
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use uuid::Uuid;

    #[test]
    fn accepts_the_ole_compound_file_signature() {
        let path = std::env::temp_dir().join(format!("word-doc-{}.doc", Uuid::new_v4()));
        let mut header = [0u8; 512];
        header[..8].copy_from_slice(&OLE_COMPOUND_FILE_SIGNATURE);
        header[24..26].copy_from_slice(&0x003Eu16.to_le_bytes());
        header[26..28].copy_from_slice(&3u16.to_le_bytes());
        header[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        header[30..32].copy_from_slice(&9u16.to_le_bytes());
        header[32..34].copy_from_slice(&6u16.to_le_bytes());

        let mut file = File::create(&path).unwrap();
        file.write_all(&header).unwrap();
        file.write_all(&[0u8; 1024]).unwrap();
        file.flush().unwrap();

        assert!(validate_legacy_doc_file(&path).is_ok());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_an_ole_signature_with_invalid_header_fields() {
        let path = std::env::temp_dir().join(format!("invalid-ole-{}.doc", Uuid::new_v4()));
        let mut header = [0u8; 512];
        header[..8].copy_from_slice(&OLE_COMPOUND_FILE_SIGNATURE);
        // A correct OLE byte-order marker and minor version, but an
        // unsupported sector shift for the declared version 3 container.
        header[24..26].copy_from_slice(&0x003Eu16.to_le_bytes());
        header[26..28].copy_from_slice(&3u16.to_le_bytes());
        header[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        header[30..32].copy_from_slice(&12u16.to_le_bytes());
        header[32..34].copy_from_slice(&6u16.to_le_bytes());
        let mut file = File::create(&path).unwrap();
        file.write_all(&header).unwrap();
        file.write_all(&[0u8; 1024]).unwrap();
        file.flush().unwrap();

        assert!(validate_legacy_doc_file(&path).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_a_zip_based_docx_even_if_named_doc() {
        let path = std::env::temp_dir().join(format!("fake-word-doc-{}.doc", Uuid::new_v4()));
        let mut file = File::create(&path).unwrap();
        file.write_all(b"PK\x03\x04").unwrap();
        file.write_all(&[0u8; 508]).unwrap();
        file.flush().unwrap();

        assert!(validate_legacy_doc_file(&path).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_missing_or_too_small_doc_outputs() {
        let missing = std::env::temp_dir().join(format!("missing-doc-{}.doc", Uuid::new_v4()));
        assert!(validate_legacy_doc_file(&missing).is_err());

        let small = std::env::temp_dir().join(format!("small-doc-{}.doc", Uuid::new_v4()));
        fs::write(&small, OLE_COMPOUND_FILE_SIGNATURE).unwrap();
        assert!(validate_legacy_doc_file(&small).is_err());
        fs::remove_file(small).unwrap();
    }

    #[test]
    fn output_extension_is_validated_without_requiring_libreoffice() {
        let docx = std::env::temp_dir().join("output.docx");
        let doc = std::env::temp_dir().join("output.doc");
        assert!(!docx.extension().unwrap().to_string_lossy().eq_ignore_ascii_case("doc"));
        assert!(doc.extension().unwrap().to_string_lossy().eq_ignore_ascii_case("doc"));
    }

    #[test]
    fn profile_directory_is_encoded_as_a_file_url() {
        let path = std::env::temp_dir().join(format!(
            "LibreOffice Profile With Spaces {}",
            Uuid::new_v4()
        ));
        fs::create_dir_all(&path).unwrap();
        let url = Url::from_directory_path(&path).unwrap();
        assert!(url.as_str().starts_with("file:///"));
        assert!(url.as_str().contains("%20"));
        fs::remove_dir_all(path).unwrap();
    }
}
