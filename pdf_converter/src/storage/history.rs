//! Persistent SQLite job history.
//!
//! Only operational metadata is stored here: selected file names/paths,
//! statuses, timestamps, conversion methods, warnings/errors and output paths.
//! PDF contents, OCR text and archive passwords are never written to history.

use crate::{
    core::models::{ConversionMethod, JobItem},
    core::models::AppMode,
    intake::archive_manager::{extract_zip_tree, ArchiveExtractionOutcome, ArchivePasswords, SkippedArchives},
};
use anyhow::{Context, Result};
use chrono::Utc;
use fs2::FileExt;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::{
    env, fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct JobHistoryEntry {
    pub job_id: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub status: String,
    pub mode: String,
    pub input_count: usize,
    pub method_count: usize,
    pub outputs_created: usize,
    pub failed_operations: usize,
    pub warning_count: usize,
}

#[derive(Debug, Clone)]
pub struct JobHistoryEvent {
    pub event_id: i64,
    pub job_id: String,
    pub file_index: Option<usize>,
    pub event_type: String,
    pub method: Option<String>,
    pub message: String,
    pub created_at: String,
}

/// Reconstructed inputs and methods for a previously interrupted job.
#[derive(Debug)]
pub struct ResumeJobData {
    pub job_id: String,
    pub mode: AppMode,
    pub items: Vec<JobItem>,
    pub methods: Vec<ConversionMethod>,
    pub completed: Vec<CompletedMethodOutput>,
    pub settings: crate::storage::settings::AppSettings,
    /// Keeps re-extracted ZIP members alive for the resumed worker.
    pub archive_workspace: Option<tempfile::TempDir>,
}

#[derive(Debug, Clone)]
pub struct CompletedMethodOutput {
    pub file_index: usize,
    pub method: ConversionMethod,
    pub output_path: PathBuf,
}

pub struct JobHistoryStore {
    connection: Connection,
    path: PathBuf,
}

impl JobHistoryStore {
    pub fn open_default() -> Result<Self> {
        Self::open(&default_history_database_path()?)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Could not create job history folder '{}'", parent.display())
            })?;
        }

        let connection = Connection::open(path)
            .with_context(|| format!("Could not open job history database '{}'", path.display()))?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        create_schema(&connection)?;

        Ok(Self {
            connection,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn contains_job(&self, job_id: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE job_id = ?1)",
            params![job_id],
            |row| row.get(0),
        ).context("Could not check whether LAN job history already exists")
    }

    /// Call once during application startup, not every time the History window
    /// is opened. A job still running in the current app session must not be
    /// marked as interrupted when a second database connection is created.
    pub fn recover_interrupted_jobs(&mut self) -> Result<usize> {
        let now = now_rfc3339();
        let transaction = self.connection.transaction()?;
        let affected = transaction.execute(
            "UPDATE jobs
             SET status = 'Interrupted',
                 completed_at = ?1,
                 summary = 'Application exited before the job reported completion.'
             WHERE status = 'Running'",
            params![now],
        )?;
        transaction.execute(
            "UPDATE job_items
             SET status = 'Interrupted',
                 completed_at = ?1
             WHERE status IN ('Running', 'Queued')
               AND job_id IN (SELECT job_id FROM jobs WHERE status = 'Interrupted')",
            params![now],
        )?;
        transaction.execute(
            "UPDATE job_method_runs
             SET status = 'Interrupted', completed_at = ?1
             WHERE status = 'Running'
               AND job_id IN (SELECT job_id FROM jobs WHERE status = 'Interrupted')",
            params![now],
        )?;
        transaction.commit()?;
        Ok(affected)
    }

    /// Registers a fully uploaded LAN job whose host process stopped before
    /// it could create its normal worker history row. The caller must provide
    /// already hash-verified durable input paths.
    pub fn register_interrupted_lan_job(
        &mut self,
        job_id: &str,
        items: &[JobItem],
        methods: &[ConversionMethod],
        settings: &crate::storage::settings::AppSettings,
    ) -> Result<bool> {
        if self.contains_job(job_id)? {
            return Ok(false);
        }
        self.create_job(job_id, AppMode::Lan, items, methods, settings)?;
        let now = now_rfc3339();
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE jobs SET status = 'Interrupted', completed_at = ?1,
                    summary = 'LAN upload was retained, but host processing did not finish starting.'
             WHERE job_id = ?2 AND status = 'Running'",
            params![now, job_id],
        )?;
        transaction.execute(
            "UPDATE job_items SET status = 'Interrupted', completed_at = ?1 WHERE job_id = ?2",
            params![now, job_id],
        )?;
        insert_event(
            &transaction, job_id, None, "lan_job_recovered", None,
            "Recovered a fully uploaded LAN job from durable host storage.", &now,
        )?;
        transaction.commit()?;
        Ok(true)
    }

    pub fn create_job(
        &mut self,
        job_id: &str,
        mode: AppMode,
        items: &[JobItem],
        methods: &[ConversionMethod],
        settings: &crate::storage::settings::AppSettings,
    ) -> Result<()> {
        let now = now_rfc3339();
        let mode_label = match mode {
            AppMode::Standalone => "Standalone",
            AppMode::Lan => "LAN",
        };
        let transaction = self.connection.transaction()?;

        transaction.execute(
            "INSERT INTO jobs (
                job_id, created_at, started_at, status, mode,
                input_count, method_count, outputs_created, failed_operations,
                summary, settings_json
             ) VALUES (?1, ?2, ?2, 'Running', ?3, ?4, ?5, 0, 0, '', ?6)",
            params![
                job_id,
                now,
                mode_label,
                items.len() as i64,
                methods.len() as i64,
                serde_json::to_string(settings).context("Could not serialize job settings")?,
            ],
        )?;

        for (index, item) in items.iter().enumerate() {
            // ZIP members are staged under a temporary extraction directory.
            // Do not persist that ephemeral path as though it were a reusable
            // source path in history.
            let input_path = if item.source_kind.eq_ignore_ascii_case("ZIP") {
                item.archive_path.as_deref()
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_default()
            } else {
                item.path.to_string_lossy().to_string()
            };

            transaction.execute(
                "INSERT INTO job_items (
                    job_id, file_index, input_name, input_path, source_kind,
                    sha256, status
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'Queued')",
                params![
                    job_id,
                    (index + 1) as i64,
                    item.display_name,
                    input_path,
                    item.source_kind,
                    item.sha256,
                ],
            )?;
        }

        for method in methods {
            transaction.execute(
                "INSERT INTO job_methods (job_id, method)
                 VALUES (?1, ?2)",
                params![job_id, method_name(*method)],
            )?;
        }

        insert_event(
            &transaction,
            job_id,
            None,
            "job_started",
            None,
            &format!(
                "Job started: {} PDF file(s), {} conversion method(s).",
                items.len(),
                methods.len()
            ),
            &now,
        )?;

        transaction.commit()?;
        Ok(())
    }

    pub fn record_file_started(
        &mut self,
        job_id: &str,
        file_index: usize,
        input_name: &str,
    ) -> Result<()> {
        let now = now_rfc3339();
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE job_items
             SET status = 'Running', started_at = ?1
             WHERE job_id = ?2 AND file_index = ?3",
            params![now, job_id, file_index as i64],
        )?;
        insert_event(
            &transaction,
            job_id,
            Some(file_index),
            "file_started",
            None,
            input_name,
            &now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn record_output(
        &mut self,
        job_id: &str,
        file_index: usize,
        input_name: &str,
        method: ConversionMethod,
        output_path: &Path,
    ) -> Result<()> {
        let now = now_rfc3339();
        let method_name = method_name(method);
        let output_path_text = output_path.to_string_lossy().to_string();
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT INTO job_outputs (
                job_id, file_index, input_name, method, output_path, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                job_id,
                file_index as i64,
                input_name,
                method_name,
                output_path_text,
                now
            ],
        )?;
        insert_event(
            &transaction,
            job_id,
            Some(file_index),
            "output_created",
            Some(method_name),
            &output_path_text,
            &now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Atomically records a finished output and its resumable method checkpoint.
    /// A process crash cannot leave one persisted without the other.
    pub fn record_completed_method_output(
        &mut self,
        job_id: &str,
        file_index: usize,
        input_name: &str,
        method: ConversionMethod,
        output_path: &Path,
    ) -> Result<()> {
        let now = now_rfc3339();
        let name = method_name(method);
        let path = output_path.to_string_lossy().to_string();
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT INTO job_outputs (job_id, file_index, input_name, method, output_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![job_id, file_index as i64, input_name, name, path, now],
        )?;
        transaction.execute(
            "INSERT INTO job_method_runs (job_id, file_index, method, status, started_at, completed_at, output_path)
             VALUES (?1, ?2, ?3, 'Completed', ?4, ?4, ?5)
             ON CONFLICT(job_id, file_index, method) DO UPDATE SET
                status = 'Completed', completed_at = excluded.completed_at,
                output_path = excluded.output_path",
            params![job_id, file_index as i64, name, now, path],
        )?;
        insert_event(&transaction, job_id, Some(file_index), "output_created", Some(name), &path, &now)?;
        transaction.commit()?;
        Ok(())
    }

    /// Records the durable state of one file/method conversion unit.
    /// Completed records are retained when a job is later marked Interrupted.
    pub fn record_method_started(
        &mut self,
        job_id: &str,
        file_index: usize,
        method: ConversionMethod,
    ) -> Result<()> {
        let now = now_rfc3339();
        self.connection.execute(
            "INSERT INTO job_method_runs (job_id, file_index, method, status, started_at)
             VALUES (?1, ?2, ?3, 'Running', ?4)
             ON CONFLICT(job_id, file_index, method) DO UPDATE SET
                 status = 'Running', started_at = excluded.started_at,
                 completed_at = NULL, output_path = NULL",
            params![job_id, file_index as i64, method_name(method), now],
        )?;
        Ok(())
    }

    pub fn record_method_finished(
        &mut self,
        job_id: &str,
        file_index: usize,
        method: ConversionMethod,
        status: &str,
        output_path: Option<&Path>,
    ) -> Result<()> {
        let now = now_rfc3339();
        let path = output_path.map(|value| value.to_string_lossy().to_string());
        self.connection.execute(
            "INSERT INTO job_method_runs
                (job_id, file_index, method, status, completed_at, output_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(job_id, file_index, method) DO UPDATE SET
                status = excluded.status, completed_at = excluded.completed_at,
                output_path = excluded.output_path",
            params![job_id, file_index as i64, method_name(method), status, now, path],
        )?;
        Ok(())
    }

    /// Rebuilds a resumable job from original PDFs and ZIP archives.
    /// ZIP members are re-extracted and verified against their saved names and hashes.
    pub fn load_resume_data(&self, job_id: &str) -> Result<ResumeJobData> {
        let (mode, status, settings_json): (String, String, String) = self.connection.query_row(
            "SELECT mode, status, settings_json FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).context("Job history record was not found")?;
        if status != "Interrupted" && status != "Cancelled" && status != "Failed" && status != "CompletedWithErrors" {
            anyhow::bail!("Only active, interrupted, cancelled or unsuccessful jobs can be recovered (status: {status}).");
        }
        let mode = match mode.as_str() {
            "Standalone" => AppMode::Standalone,
            "LAN" => AppMode::Lan,
            _ => anyhow::bail!("Unknown job mode in history: {mode}"),
        };
        let mut items_statement = self.connection.prepare(
            "SELECT input_name, input_path, source_kind, sha256
             FROM job_items WHERE job_id = ?1 ORDER BY file_index"
        )?;
        let item_rows = items_statement.query_map(params![job_id], |row| {
            Ok(JobItem {
                display_name: row.get(0)?,
                path: PathBuf::from(row.get::<_, String>(1)?),
                source_kind: row.get(2)?,
                sha256: row.get(3)?,
                archive_path: None,
            })
        })?;
        let mut items = item_rows.collect::<std::result::Result<Vec<_>, _>>()?;
        if items.is_empty() { anyhow::bail!("This job has no saved input files."); }
        let mut archive_workspace = None;
        let zip_items = items.iter().filter(|item| item.source_kind.eq_ignore_ascii_case("ZIP")).count();
        if zip_items > 0 {
            let archive_path = items.iter()
                .find(|item| item.source_kind.eq_ignore_ascii_case("ZIP"))
                .map(|item| item.path.clone())
                .ok_or_else(|| anyhow::anyhow!("ZIP archive path is missing from job history"))?;
            if !archive_path.is_file() {
                anyhow::bail!("The original ZIP archive is missing: {}. Restore it to that location before resuming.", archive_path.display());
            }
            if items.iter().filter(|item| item.source_kind.eq_ignore_ascii_case("ZIP"))
                .any(|item| item.path != archive_path) {
                anyhow::bail!("This job contains inconsistent ZIP archive references and cannot be resumed safely.");
            }
            let extraction = extract_zip_tree(&archive_path, &ArchivePasswords::new(), &SkippedArchives::new())
                .context("Could not re-open the original ZIP archive")?;
            let extraction = match extraction {
                ArchiveExtractionOutcome::Complete(value) => value,
                ArchiveExtractionOutcome::PasswordRequired(request) => {
                    anyhow::bail!("The original ZIP archive requires a password to resume (protected item: {}). Re-submit the archive and enter its password to rebuild this job.", request.entry_name);
                }
            };
            if extraction.pdfs.len() != zip_items {
                anyhow::bail!("The ZIP archive contents no longer match the saved job (PDF count changed). Resume was stopped to protect existing checkpoints.");
            }
            let mut extracted = extraction.pdfs.iter();
            for item in items.iter_mut().filter(|item| item.source_kind.eq_ignore_ascii_case("ZIP")) {
                let member = extracted.next().expect("ZIP member count checked");
                if member.display_name != item.display_name {
                    anyhow::bail!("The ZIP archive member order or names have changed. Resume was stopped to avoid applying checkpoints to the wrong PDF.");
                }
                let actual = sha256_file(&member.path)?;
                if !item.sha256.as_deref().is_some_and(|expected| actual.eq_ignore_ascii_case(expected)) {
                    anyhow::bail!("The ZIP member '{}' has changed since the original job. Resume was stopped.", item.display_name);
                }
                item.path = member.path.clone();
            }
            archive_workspace = Some(extraction.workspace);
        }
        for item in items.iter().filter(|item| !item.source_kind.eq_ignore_ascii_case("ZIP")) {
            if !item.path.is_file() {
                anyhow::bail!("Original input '{}' is unavailable: {}", item.display_name, item.path.display());
            }
            if let Some(expected) = item.sha256.as_deref() {
                let actual = sha256_file(&item.path)?;
                if !actual.eq_ignore_ascii_case(expected) {
                    anyhow::bail!("The source file '{}' has changed since the original job. Select the correct original PDF before resuming.", item.display_name);
                }
            }
        }
        let settings: crate::storage::settings::AppSettings = serde_json::from_str(&settings_json)
            .context("The original conversion settings could not be restored from job history")?;
        let mut methods_statement = self.connection.prepare(
            "SELECT method FROM job_methods WHERE job_id = ?1 ORDER BY method"
        )?;
        let method_rows = methods_statement.query_map(params![job_id], |row| row.get::<_, String>(0))?;
        let method_names = method_rows.collect::<std::result::Result<Vec<_>, _>>()?;
        let methods = method_names.iter().map(|name| match name.as_str() {
            "Color_Table" => Ok(ConversionMethod::BilingualTable),
            "Color_Source" => Ok(ConversionMethod::WordConversion),
            _ => anyhow::bail!("Unknown conversion method in history: {name}"),
        }).collect::<Result<Vec<_>>>()?;
        let mut output_statement = self.connection.prepare(
            "SELECT r.file_index, r.method, r.output_path
             FROM job_method_runs r
             INNER JOIN job_methods m
                ON m.job_id = r.job_id AND m.method = r.method
             WHERE r.job_id = ?1 AND r.status = 'Completed'
               AND r.output_path IS NOT NULL
             ORDER BY r.file_index, r.method"
        )?;
        let output_rows = output_statement.query_map(params![job_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })?;
        let mut completed = Vec::new();
        for row in output_rows {
            let (index, name, path) = row?;
            let output_path = PathBuf::from(path);
            if output_path.is_file() && output_path.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                let method = match name.as_str() {
                    "Color_Table" => ConversionMethod::BilingualTable,
                    "Color_Source" => ConversionMethod::WordConversion,
                    _ => continue,
                };
                if index > 0 && index as usize <= items.len() {
                    completed.push(CompletedMethodOutput {
                        file_index: index as usize, method, output_path,
                    });
                }
            }
        }
        Ok(ResumeJobData { job_id: job_id.to_string(), mode, items, methods, completed, settings, archive_workspace })
    }

    /// Reopens an eligible history job while preserving its original inputs,
    /// methods, settings and completed per-method checkpoints.
    pub fn mark_job_resuming(&mut self, job_id: &str) -> Result<()> {
        let now = now_rfc3339();
        let transaction = self.connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE jobs SET status = 'Running', started_at = ?1, completed_at = NULL,
                    summary = 'Job resumed from saved checkpoints.'
             WHERE job_id = ?2 AND status IN ('Running', 'Interrupted', 'Cancelled', 'Failed', 'CompletedWithErrors')",
            params![now, job_id],
        )?;
        if changed != 1 {
            anyhow::bail!("This job is no longer eligible for resume.");
        }
        transaction.execute(
            "UPDATE job_items SET status = 'Queued', started_at = NULL, completed_at = NULL
             WHERE job_id = ?1 AND status != 'Completed'",
            params![job_id],
        )?;
        transaction.execute(
            "UPDATE job_method_runs SET status = 'Queued', started_at = NULL, completed_at = NULL
             WHERE job_id = ?1 AND status != 'Completed'",
            params![job_id],
        )?;
        insert_event(&transaction, job_id, None, "job_resumed", None,
            "Job resumed; existing completed outputs were retained.", &now)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn completed_output_for_method(
        &self,
        job_id: &str,
        file_index: usize,
        method: ConversionMethod,
    ) -> Result<Option<PathBuf>> {
        let path: Option<String> = self.connection.query_row(
            "SELECT output_path FROM job_method_runs
             WHERE job_id = ?1 AND file_index = ?2 AND method = ?3 AND status = 'Completed'",
            params![job_id, file_index as i64, method_name(method)],
            |row| row.get(0),
        ).optional()?;
        Ok(path.map(PathBuf::from))
    }

    pub fn completed_methods_for_file(
        &self,
        job_id: &str,
        file_index: usize,
    ) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT method FROM job_method_runs
             WHERE job_id = ?1 AND file_index = ?2 AND status = 'Completed'
             ORDER BY method",
        )?;
        let rows = statement.query_map(params![job_id, file_index as i64], |row| row.get(0))?;
        rows.collect::<std::result::Result<Vec<String>, _>>()
            .context("Could not read completed conversion checkpoints")
    }

    pub fn record_file_finished(
        &mut self,
        job_id: &str,
        file_index: usize,
        status: &str,
    ) -> Result<()> {
        let now = now_rfc3339();
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE job_items
             SET status = ?1, completed_at = ?2
             WHERE job_id = ?3 AND file_index = ?4",
            params![status, now, job_id, file_index as i64],
        )?;
        insert_event(
            &transaction,
            job_id,
            Some(file_index),
            "file_finished",
            None,
            status,
            &now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn record_event(
        &mut self,
        job_id: &str,
        file_index: Option<usize>,
        event_type: &str,
        method: Option<ConversionMethod>,
        message: &str,
    ) -> Result<()> {
        let now = now_rfc3339();
        let method_name = method.map(method_name);
        let transaction = self.connection.transaction()?;
        insert_event(
            &transaction,
            job_id,
            file_index,
            event_type,
            method_name,
            message,
            &now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Marks one worker job interrupted when its supervisor has exhausted
    /// process recovery or had to terminate an unresponsive child.
    pub fn mark_job_interrupted(&mut self, job_id: &str, reason: &str) -> Result<bool> {
        let now = now_rfc3339();
        let transaction = self.connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE jobs SET status = 'Interrupted', completed_at = ?1, summary = ?2
             WHERE job_id = ?3 AND status = 'Running'",
            params![now, reason, job_id],
        )?;
        if changed == 0 {
            transaction.commit()?;
            return Ok(false);
        }
        transaction.execute(
            "UPDATE job_items SET status = 'Interrupted', completed_at = ?1
             WHERE job_id = ?2 AND status IN ('Running', 'Queued')",
            params![now, job_id],
        )?;
        transaction.execute(
            "UPDATE job_method_runs SET status = 'Interrupted', completed_at = ?1
             WHERE job_id = ?2 AND status = 'Running'",
            params![now, job_id],
        )?;
        insert_event(&transaction, job_id, None, "job_interrupted", None, reason, &now)?;
        transaction.commit()?;
        Ok(true)
    }

    pub fn finish_job(
        &mut self,
        job_id: &str,
        outputs_created: usize,
        failed_operations: usize,
    ) -> Result<()> {
        let now = now_rfc3339();
        let status = if failed_operations == 0 {
            "Completed"
        } else if outputs_created > 0 {
            "CompletedWithErrors"
        } else {
            "Failed"
        };
        let summary = format!(
            "{outputs_created} output file(s) created; {failed_operations} failed operation(s)."
        );
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE jobs
             SET status = ?1, completed_at = ?2, outputs_created = ?3,
                 failed_operations = ?4, summary = ?5
             WHERE job_id = ?6",
            params![
                status,
                now,
                outputs_created as i64,
                failed_operations as i64,
                summary,
                job_id
            ],
        )?;
        // A global setup error can finish a job before any file is started.
        // Do not leave those queue items appearing pending forever in history.
        transaction.execute(
            "UPDATE job_items
             SET status = 'Failed', completed_at = ?1
             WHERE job_id = ?2 AND status = 'Queued'",
            params![now, job_id],
        )?;
        insert_event(
            &transaction,
            job_id,
            None,
            "job_finished",
            None,
            &summary,
            &now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Marks a cooperatively stopped job as Cancelled and closes any
    /// active or queued file records without deleting generated outputs.
    pub fn cancel_job(
        &mut self,
        job_id: &str,
        outputs_created: usize,
        failed_operations: usize,
    ) -> Result<()> {
        let now = now_rfc3339();
        let summary = format!(
            "Cancelled; {outputs_created} output file(s) created before cancellation; {failed_operations} failed operation(s)."
        );
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "UPDATE jobs
             SET status = 'Cancelled', completed_at = ?1, outputs_created = ?2,
                 failed_operations = ?3, summary = ?4
             WHERE job_id = ?5",
            params![
                now,
                outputs_created as i64,
                failed_operations as i64,
                summary,
                job_id
            ],
        )?;
        transaction.execute(
            "UPDATE job_items
             SET status = 'Cancelled', completed_at = ?1
             WHERE job_id = ?2 AND status IN ('Queued', 'Running')",
            params![now, job_id],
        )?;
        insert_event(
            &transaction,
            job_id,
            None,
            "job_cancelled",
            None,
            &summary,
            &now,
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn list_recent_jobs(&self, limit: usize) -> Result<Vec<JobHistoryEntry>> {
        let limit = limit.clamp(1, 500) as i64;
        let mut statement = self.connection.prepare(
            "SELECT
                j.job_id, j.created_at, j.started_at, j.completed_at, j.status,
                j.mode, j.input_count, j.method_count, j.outputs_created,
                j.failed_operations,
                (SELECT COUNT(*) FROM job_events e
                 WHERE e.job_id = j.job_id AND e.event_type = 'warning')
             FROM jobs j
             ORDER BY j.created_at DESC
             LIMIT ?1",
        )?;

        let rows = statement.query_map(params![limit], |row| {
            Ok(JobHistoryEntry {
                job_id: row.get(0)?,
                created_at: row.get(1)?,
                started_at: row.get(2)?,
                completed_at: row.get(3)?,
                status: row.get(4)?,
                mode: row.get(5)?,
                input_count: row.get::<_, i64>(6)?.max(0) as usize,
                method_count: row.get::<_, i64>(7)?.max(0) as usize,
                outputs_created: row.get::<_, i64>(8)?.max(0) as usize,
                failed_operations: row.get::<_, i64>(9)?.max(0) as usize,
                warning_count: row.get::<_, i64>(10)?.max(0) as usize,
            })
        })?;

        rows.collect::<std::result::Result<Vec<_>, _>>()
            .context("Could not read recent job history")
    }

    pub fn list_job_events(&self, job_id: &str) -> Result<Vec<JobHistoryEvent>> {
        let mut statement = self.connection.prepare(
            "SELECT event_id, job_id, file_index, event_type, method,
                    message, created_at
             FROM job_events
             WHERE job_id = ?1
             ORDER BY event_id ASC",
        )?;

        let rows = statement.query_map(params![job_id], |row| {
            Ok(JobHistoryEvent {
                event_id: row.get(0)?,
                job_id: row.get(1)?,
                file_index: row
                    .get::<_, Option<i64>>(2)?
                    .map(|value| value.max(0) as usize),
                event_type: row.get(3)?,
                method: row.get(4)?,
                message: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;

        rows.collect::<std::result::Result<Vec<_>, _>>()
            .context("Could not read job history events")
    }

    /// Deletes metadata only. Generated output files are never removed.
    pub fn delete_job_record(&mut self, job_id: &str) -> Result<bool> {
        let affected = self.connection.execute(
            "DELETE FROM jobs WHERE job_id = ?1",
            params![job_id],
        )?;
        Ok(affected > 0)
    }
}

/// Acquires the application-session lock used to protect interrupted-job
/// recovery. Keep the returned File alive for the lifetime of the app.
/// Returns None when another process already owns the lock.
pub fn acquire_history_session_lock(database_path: &Path) -> Result<Option<File>> {
    let lock_path = database_path.with_extension("session.lock");
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("Could not open history session lock '{}'", lock_path.display()))?;

    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(file)),
        Err(error)
            if error.kind() == io::ErrorKind::WouldBlock
                // Windows may report a failed byte-range lock as
                // ERROR_LOCK_VIOLATION (33) or ERROR_SHARING_VIOLATION (32)
                // instead of mapping it to WouldBlock.
                || matches!(error.raw_os_error(), Some(32 | 33)) =>
        {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| {
            format!("Could not acquire history session lock '{}'", lock_path.display())
        }),
    }
}

pub fn default_history_database_path() -> Result<PathBuf> {
    let base = if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data)
    } else if let Some(app_data) = env::var_os("APPDATA") {
        PathBuf::from(app_data)
    } else {
        env::current_exe()
            .context("Could not locate application directory for job history")?
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Could not locate application directory"))?
            .join("user-data")
    };

    Ok(base
        .join("PDF Converter")
        .join("job_history.sqlite3"))
}

fn create_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS jobs (
            job_id TEXT PRIMARY KEY NOT NULL,
            created_at TEXT NOT NULL,
            started_at TEXT,
            completed_at TEXT,
            status TEXT NOT NULL,
            mode TEXT NOT NULL,
            input_count INTEGER NOT NULL,
            method_count INTEGER NOT NULL,
            outputs_created INTEGER NOT NULL DEFAULT 0,
            failed_operations INTEGER NOT NULL DEFAULT 0,
            summary TEXT NOT NULL DEFAULT '',
            settings_json TEXT NOT NULL DEFAULT '{}'
        );

        CREATE TABLE IF NOT EXISTS job_items (
            item_id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL,
            file_index INTEGER NOT NULL,
            input_name TEXT NOT NULL,
            input_path TEXT NOT NULL,
            source_kind TEXT NOT NULL,
            sha256 TEXT,
            status TEXT NOT NULL DEFAULT 'Queued',
            started_at TEXT,
            completed_at TEXT,
            UNIQUE(job_id, file_index),
            FOREIGN KEY(job_id) REFERENCES jobs(job_id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS job_methods (
            job_id TEXT NOT NULL,
            method TEXT NOT NULL,
            PRIMARY KEY(job_id, method),
            FOREIGN KEY(job_id) REFERENCES jobs(job_id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS job_method_runs (
            job_id TEXT NOT NULL,
            file_index INTEGER NOT NULL,
            method TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'Queued',
            started_at TEXT,
            completed_at TEXT,
            output_path TEXT,
            PRIMARY KEY(job_id, file_index, method),
            FOREIGN KEY(job_id) REFERENCES jobs(job_id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS job_outputs (
            output_id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL,
            file_index INTEGER NOT NULL,
            input_name TEXT NOT NULL,
            method TEXT NOT NULL,
            output_path TEXT NOT NULL,
            created_at TEXT NOT NULL,
            FOREIGN KEY(job_id) REFERENCES jobs(job_id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS job_events (
            event_id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL,
            file_index INTEGER,
            event_type TEXT NOT NULL,
            method TEXT,
            message TEXT NOT NULL,
            created_at TEXT NOT NULL,
            FOREIGN KEY(job_id) REFERENCES jobs(job_id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_jobs_created_at
            ON jobs(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_job_events_job_id
            ON job_events(job_id, event_id);
        CREATE INDEX IF NOT EXISTS idx_job_outputs_job_id
            ON job_outputs(job_id, output_id);",
    )?;
    let has_settings_column: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('jobs') WHERE name = 'settings_json')",
        [], |row| row.get(0),
    )?;
    if !has_settings_column {
        connection.execute("ALTER TABLE jobs ADD COLUMN settings_json TEXT NOT NULL DEFAULT '{}'", [])?;
    }
    Ok(())
}

fn insert_event(
    transaction: &Transaction<'_>,
    job_id: &str,
    file_index: Option<usize>,
    event_type: &str,
    method: Option<&str>,
    message: &str,
    created_at: &str,
) -> Result<()> {
    transaction.execute(
        "INSERT INTO job_events (
            job_id, file_index, event_type, method, message, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            job_id,
            file_index.map(|value| value as i64),
            event_type,
            method,
            message,
            created_at
        ],
    )?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = File::open(path).with_context(|| format!("Could not open source file '{}' for resume verification", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 { break; }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn method_name(method: ConversionMethod) -> &'static str {
    match method {
        ConversionMethod::BilingualTable => "Color_Table",
        ConversionMethod::WordConversion => "Color_Source",
    }
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_database_path() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("pdf-history-{stamp}.sqlite3"))
    }

    fn sample_item(path: &Path, name: &str) -> JobItem {
        JobItem {
            path: path.to_path_buf(),
            display_name: name.to_string(),
            sha256: Some("fake-sha256-for-test".to_string()),
            source_kind: "PDF".to_string(),
            archive_path: None,
        }
    }

    #[test]
    fn persists_job_files_events_and_outputs() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join("private-source.pdf");
        let output = env::temp_dir().join("finished-document.doc");
        let items = vec![sample_item(&input, "private-source.pdf")];
        let methods = vec![
            ConversionMethod::BilingualTable,
            ConversionMethod::WordConversion,
        ];

        {
            let mut history = JobHistoryStore::open(&db_path).unwrap();
            history
                .create_job("job-1", AppMode::Standalone, &items, &methods, &crate::storage::settings::AppSettings::default())
                .unwrap();
            history
                .record_file_started("job-1", 1, "private-source.pdf")
                .unwrap();
            history
                .record_output(
                    "job-1",
                    1,
                    "private-source.pdf",
                    ConversionMethod::BilingualTable,
                    &output,
                )
                .unwrap();
            history
                .record_event(
                    "job-1",
                    Some(1),
                    "warning",
                    None,
                    "OCR failed on page 2.",
                )
                .unwrap();
            history
                .record_file_finished("job-1", 1, "CompletedWithErrors")
                .unwrap();
            history.finish_job("job-1", 1, 0).unwrap();
        }

        let history = JobHistoryStore::open(&db_path).unwrap();
        let jobs = history.list_recent_jobs(20).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].job_id, "job-1");
        assert_eq!(jobs[0].status, "Completed");
        assert_eq!(jobs[0].outputs_created, 1);
        assert_eq!(jobs[0].warning_count, 1);

        let events = history.list_job_events("job-1").unwrap();
        assert!(events.iter().any(|event| event.event_type == "output_created"));
        assert!(events.iter().any(|event| event.event_type == "warning"));

        drop(history);
        fs::remove_file(&db_path).ok();
        let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
        let shm_path = PathBuf::from(format!("{}-shm", db_path.display()));
        fs::remove_file(wal_path).ok();
        fs::remove_file(shm_path).ok();
    }

    #[test]
    fn deleting_history_record_does_not_delete_generated_output() {
        let db_path = temporary_database_path();
        let output = env::temp_dir().join(format!(
            "history-output-{}.doc",
            uuid::Uuid::new_v4()
        ));
        fs::write(&output, b"real output placeholder").unwrap();
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        history
            .create_job(
                "job-delete",
                AppMode::Standalone,
                &[],
                &[ConversionMethod::BilingualTable],
                &crate::storage::settings::AppSettings::default(),
            )
            .unwrap();
        history
            .record_output(
                "job-delete",
                0,
                "source.pdf",
                ConversionMethod::BilingualTable,
                &output,
            )
            .unwrap();

        assert!(history.delete_job_record("job-delete").unwrap());
        assert!(output.is_file());

        drop(history);
        fs::remove_file(output).ok();
        fs::remove_file(db_path).ok();
    }

    #[test]
    fn recovered_lan_job_uses_durable_inputs_and_can_resume_from_history() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("durable-lan-{}.pdf", uuid::Uuid::new_v4()));
        fs::write(&input, b"durable LAN recovery fixture").unwrap();
        let item = JobItem {
            path: input.clone(),
            display_name: "uploaded.pdf".into(),
            sha256: Some(sha256_file(&input).unwrap()),
            source_kind: "LAN".into(),
            archive_path: None,
        };
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        assert!(history.register_interrupted_lan_job(
            "durable-lan-job", &[item], &[ConversionMethod::WordConversion],
            &crate::storage::settings::AppSettings::default(),
        ).unwrap());
        assert!(!history.register_interrupted_lan_job(
            "durable-lan-job", &[], &[ConversionMethod::WordConversion],
            &crate::storage::settings::AppSettings::default(),
        ).unwrap());
        let resume = history.load_resume_data("durable-lan-job").unwrap();
        assert_eq!(resume.mode, AppMode::Lan);
        assert_eq!(resume.items[0].path, input);
        history.mark_job_resuming("durable-lan-job").unwrap();
        let status: String = history.connection.query_row(
            "SELECT status FROM jobs WHERE job_id = 'durable-lan-job'", [], |row| row.get(0),
        ).unwrap();
        assert_eq!(status, "Running");
        drop(history);
        fs::remove_file(&input).ok();
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn completed_output_and_method_checkpoint_are_committed_atomically() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("atomic-output-{}.pdf", uuid::Uuid::new_v4()));
        let output = env::temp_dir().join(format!("atomic-output-{}.doc", uuid::Uuid::new_v4()));
        fs::write(&input, b"atomic checkpoint fixture").unwrap();
        fs::write(&output, b"valid output bytes").unwrap();
        let item = sample_item(&input, "atomic-output.pdf");
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        history.create_job(
            "atomic-output-job", AppMode::Standalone, &[item],
            &[ConversionMethod::WordConversion],
            &crate::storage::settings::AppSettings::default(),
        ).unwrap();
        history.record_method_started("atomic-output-job", 1, ConversionMethod::WordConversion).unwrap();
        history.record_completed_method_output(
            "atomic-output-job", 1, "atomic-output.pdf", ConversionMethod::WordConversion, &output,
        ).unwrap();
        let status: String = history.connection.query_row(
            "SELECT status FROM job_method_runs WHERE job_id = 'atomic-output-job' AND file_index = 1 AND method = 'Color_Source'",
            [], |row| row.get(0),
        ).unwrap();
        let output_count: i64 = history.connection.query_row(
            "SELECT COUNT(*) FROM job_outputs WHERE job_id = 'atomic-output-job'",
            [], |row| row.get(0),
        ).unwrap();
        let saved_path: String = history.connection.query_row(
            "SELECT output_path FROM job_method_runs WHERE job_id = 'atomic-output-job' AND method = 'Color_Source'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(status, "Completed");
        assert_eq!(output_count, 1);
        assert_eq!(PathBuf::from(saved_path), output);
        drop(history);
        fs::remove_file(&input).ok();
        fs::remove_file(&output).ok();
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn marks_previous_running_jobs_and_queued_files_as_interrupted() {
        let db_path = temporary_database_path();
        let items = vec![sample_item(
            &env::temp_dir().join("interrupted-input.pdf"),
            "interrupted-input.pdf",
        )];
        {
            let mut history = JobHistoryStore::open(&db_path).unwrap();
            history
                .create_job(
                    "job-running",
                    AppMode::Standalone,
                    &items,
                    &[ConversionMethod::BilingualTable],
                    &crate::storage::settings::AppSettings::default(),
                )
                .unwrap();
            history
                .record_file_started("job-running", 1, "interrupted-input.pdf")
                .unwrap();
        }

        let mut history = JobHistoryStore::open(&db_path).unwrap();
        assert_eq!(history.recover_interrupted_jobs().unwrap(), 1);
        let jobs = history.list_recent_jobs(10).unwrap();
        assert_eq!(jobs[0].status, "Interrupted");

        let item_status: String = history
            .connection
            .query_row(
                "SELECT status FROM job_items WHERE job_id = 'job-running'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(item_status, "Interrupted");

        drop(history);
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn global_failure_marks_unstarted_files_as_failed() {
        let db_path = temporary_database_path();
        let items = vec![sample_item(
            &env::temp_dir().join("not-started.pdf"),
            "not-started.pdf",
        )];
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        history
            .create_job(
                "job-global-failure",
                AppMode::Standalone,
                &items,
                &[ConversionMethod::BilingualTable],
                &crate::storage::settings::AppSettings::default(),
            )
            .unwrap();
        history.finish_job("job-global-failure", 0, 1).unwrap();

        let item_status: String = history
            .connection
            .query_row(
                "SELECT status FROM job_items WHERE job_id = 'job-global-failure'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(item_status, "Failed");

        drop(history);
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn cancellation_marks_job_and_unfinished_items_cancelled() {
        let db_path = temporary_database_path();
        let items = vec![sample_item(
            &env::temp_dir().join("cancelled-input.pdf"),
            "cancelled-input.pdf",
        )];
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        history
            .create_job(
                "job-cancelled",
                AppMode::Standalone,
                &items,
                &[ConversionMethod::BilingualTable],
                &crate::storage::settings::AppSettings::default(),
            )
            .unwrap();
        history.cancel_job("job-cancelled", 0, 0).unwrap();

        let jobs = history.list_recent_jobs(10).unwrap();
        assert_eq!(jobs[0].status, "Cancelled");
        let item_status: String = history
            .connection
            .query_row(
                "SELECT status FROM job_items WHERE job_id = 'job-cancelled'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(item_status, "Cancelled");

        drop(history);
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn only_one_app_instance_can_hold_the_history_recovery_lock() {
        let db_path = temporary_database_path();
        let first = acquire_history_session_lock(&db_path).unwrap();
        assert!(first.is_some());

        let second = acquire_history_session_lock(&db_path).unwrap();
        assert!(second.is_none());

        drop(first);
        let third = acquire_history_session_lock(&db_path).unwrap();
        assert!(third.is_some());

        drop(third);
        fs::remove_file(db_path.with_extension("session.lock")).ok();
    }

    #[test]
    fn method_checkpoints_preserve_completed_work_when_job_is_interrupted() {
        let db_path = temporary_database_path();
        let items = vec![sample_item(
            &env::temp_dir().join("checkpoint-input.pdf"),
            "checkpoint-input.pdf",
        )];
        {
            let mut history = JobHistoryStore::open(&db_path).unwrap();
            history.create_job(
                "job-checkpoint",
                AppMode::Standalone,
                &items,
                &[ConversionMethod::BilingualTable, ConversionMethod::WordConversion],
                &crate::storage::settings::AppSettings::default(),
            ).unwrap();
            history.record_method_started(
                "job-checkpoint", 1, ConversionMethod::BilingualTable,
            ).unwrap();
            history.record_method_finished(
                "job-checkpoint", 1, ConversionMethod::BilingualTable,
                "Completed", Some(Path::new("output/result-table.doc")),
            ).unwrap();
            history.record_method_started(
                "job-checkpoint", 1, ConversionMethod::WordConversion,
            ).unwrap();
        }

        let mut history = JobHistoryStore::open(&db_path).unwrap();
        assert_eq!(history.recover_interrupted_jobs().unwrap(), 1);
        let completed = history.completed_methods_for_file("job-checkpoint", 1).unwrap();
        assert_eq!(completed, vec!["Color_Table".to_string()]);
        let interrupted: String = history.connection.query_row(
            "SELECT status FROM job_method_runs
             WHERE job_id = 'job-checkpoint' AND method = 'Color_Source'",
            [],
            |row| row.get(0),
        ).unwrap();
        assert_eq!(interrupted, "Interrupted");

        drop(history);
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn resume_rejects_modified_input_content() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("resume-modified-{}.pdf", uuid::Uuid::new_v4()));
        fs::write(&input, b"original PDF bytes").unwrap();
        let mut item = sample_item(&input, "resume-modified.pdf");
        item.sha256 = Some(sha256_file(&input).unwrap());
        {
            let mut history = JobHistoryStore::open(&db_path).unwrap();
            history.create_job(
                "resume-modified",
                AppMode::Standalone,
                &[item],
                &[ConversionMethod::BilingualTable],
                &crate::storage::settings::AppSettings::default(),
            ).unwrap();
            history.connection.execute(
                "UPDATE jobs SET status = 'Interrupted' WHERE job_id = 'resume-modified'",
                [],
            ).unwrap();
        }
        fs::write(&input, b"replaced PDF bytes").unwrap();
        let history = JobHistoryStore::open(&db_path).unwrap();
        let error = history.load_resume_data("resume-modified").unwrap_err();
        assert!(error.to_string().contains("has changed since the original job"));
        drop(history);
        fs::remove_file(&input).ok();
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn resume_uses_saved_settings_and_marks_only_incomplete_runs_queued() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("resume-state-{}.pdf", uuid::Uuid::new_v4()));
        let output = env::temp_dir().join(format!("resume-state-output-{}.doc", uuid::Uuid::new_v4()));
        fs::write(&input, b"state PDF").unwrap();
        fs::write(&output, b"existing output").unwrap();
        let mut item = sample_item(&input, "resume-state.pdf");
        item.sha256 = Some(sha256_file(&input).unwrap());
        let mut settings = crate::storage::settings::AppSettings::default();
        settings.output_directory = env::temp_dir().join("resume-original-output");
        settings.ocr_languages = vec!["eng".to_string(), "deu".to_string()];
        {
            let mut history = JobHistoryStore::open(&db_path).unwrap();
            history.create_job(
                "resume-state",
                AppMode::Standalone,
                &[item],
                &[ConversionMethod::BilingualTable, ConversionMethod::WordConversion],
                &settings,
            ).unwrap();
            history.record_method_finished(
                "resume-state", 1, ConversionMethod::BilingualTable, "Completed", Some(&output),
            ).unwrap();
            history.record_method_started(
                "resume-state", 1, ConversionMethod::WordConversion,
            ).unwrap();
            history.connection.execute(
                "UPDATE jobs SET status = 'Interrupted' WHERE job_id = 'resume-state'",
                [],
            ).unwrap();
            history.connection.execute(
                "UPDATE job_method_runs SET status = 'Interrupted' WHERE job_id = 'resume-state' AND method = 'Color_Source'",
                [],
            ).unwrap();
        }
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        let resume = history.load_resume_data("resume-state").unwrap();
        assert_eq!(resume.settings.output_directory, settings.output_directory);
        assert_eq!(resume.settings.ocr_languages, settings.ocr_languages);
        assert_eq!(resume.completed.len(), 1);
        history.mark_job_resuming("resume-state").unwrap();
        let table_status: String = history.connection.query_row(
            "SELECT status FROM job_method_runs WHERE job_id = 'resume-state' AND method = 'Color_Table'",
            [], |row| row.get(0),
        ).unwrap();
        let source_status: String = history.connection.query_row(
            "SELECT status FROM job_method_runs WHERE job_id = 'resume-state' AND method = 'Color_Source'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(table_status, "Completed");
        assert_eq!(source_status, "Queued");
        drop(history);
        fs::remove_file(&input).ok();
        fs::remove_file(&output).ok();
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn supervisor_failure_marks_a_running_job_resumable() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("supervisor-interrupted-{}.pdf", uuid::Uuid::new_v4()));
        fs::write(&input, b"supervisor interrupted fixture").unwrap();
        let mut item = sample_item(&input, "supervisor-interrupted.pdf");
        item.sha256 = Some(sha256_file(&input).unwrap());
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        history.create_job(
            "supervisor-interrupted-job", AppMode::Standalone, &[item],
            &[ConversionMethod::WordConversion],
            &crate::storage::settings::AppSettings::default(),
        ).unwrap();
        assert!(history.mark_job_interrupted(
            "supervisor-interrupted-job", "Worker process failed after its retry budget was exhausted.",
        ).unwrap());
        assert!(!history.mark_job_interrupted(
            "supervisor-interrupted-job", "Repeated interruption should be a no-op.",
        ).unwrap());
        let resume = history.load_resume_data("supervisor-interrupted-job").unwrap();
        assert_eq!(resume.mode, AppMode::Standalone);
        assert_eq!(resume.items[0].path, input);
        drop(history);
        fs::remove_file(&input).ok();
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn worker_crash_recovery_can_requeue_an_active_job_without_losing_completed_outputs() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("crash-recovery-{}.pdf", uuid::Uuid::new_v4()));
        let output = env::temp_dir().join(format!("crash-recovery-output-{}.doc", uuid::Uuid::new_v4()));
        fs::write(&input, b"worker crash recovery fixture").unwrap();
        fs::write(&output, b"durable completed output").unwrap();
        let mut item = sample_item(&input, "crash-recovery.pdf");
        item.sha256 = Some(sha256_file(&input).unwrap());
        let mut history = JobHistoryStore::open(&db_path).unwrap();
        history.create_job(
            "worker-crash-recovery",
            AppMode::Standalone,
            &[item],
            &[ConversionMethod::BilingualTable, ConversionMethod::WordConversion],
            &crate::storage::settings::AppSettings::default(),
        ).unwrap();
        history.record_method_finished(
            "worker-crash-recovery", 1, ConversionMethod::BilingualTable, "Completed", Some(&output),
        ).unwrap();
        history.record_method_started(
            "worker-crash-recovery", 1, ConversionMethod::WordConversion,
        ).unwrap();

        // A child-process crash leaves the parent job Running. The supervisor
        // must be able to resume that exact job using the existing checkpoints.
        history.mark_job_resuming("worker-crash-recovery").unwrap();
        let status: String = history.connection.query_row(
            "SELECT status FROM jobs WHERE job_id = 'worker-crash-recovery'", [], |row| row.get(0),
        ).unwrap();
        let completed: String = history.connection.query_row(
            "SELECT status FROM job_method_runs WHERE job_id = 'worker-crash-recovery' AND method = 'Color_Table'",
            [], |row| row.get(0),
        ).unwrap();
        let pending: String = history.connection.query_row(
            "SELECT status FROM job_method_runs WHERE job_id = 'worker-crash-recovery' AND method = 'Color_Source'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(status, "Running");
        assert_eq!(completed, "Completed");
        assert_eq!(pending, "Queued");
        drop(history);
        fs::remove_file(&input).ok();
        fs::remove_file(&output).ok();
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn resume_data_rejects_missing_original_inputs_and_keeps_existing_outputs() {
        let db_path = temporary_database_path();
        let input = env::temp_dir().join(format!("resume-input-{}.pdf", uuid::Uuid::new_v4()));
        let output = env::temp_dir().join(format!("resume-output-{}.doc", uuid::Uuid::new_v4()));
        fs::write(&input, b"test PDF placeholder").unwrap();
        fs::write(&output, b"test output placeholder").unwrap();
        let mut resume_item = sample_item(&input, "resume-input.pdf");
        resume_item.sha256 = Some(sha256_file(&input).unwrap());
        let items = vec![resume_item];
        {
            let mut history = JobHistoryStore::open(&db_path).unwrap();
            history.create_job(
                "resume-test", AppMode::Standalone, &items,
                &[ConversionMethod::BilingualTable, ConversionMethod::WordConversion],
                &crate::storage::settings::AppSettings::default(),
            ).unwrap();
            history.record_method_finished(
                "resume-test", 1, ConversionMethod::BilingualTable,
                "Completed", Some(&output),
            ).unwrap();
            history.connection.execute(
                "UPDATE jobs SET status = 'Interrupted' WHERE job_id = 'resume-test'",
                [],
            ).unwrap();
        }
        {
            let history = JobHistoryStore::open(&db_path).unwrap();
            let resume = history.load_resume_data("resume-test").unwrap();
            assert_eq!(resume.items.len(), 1);
            assert_eq!(resume.methods.len(), 2);
            assert_eq!(resume.completed.len(), 1);
            assert_eq!(resume.completed[0].method, ConversionMethod::BilingualTable);
            assert_eq!(resume.completed[0].output_path, output);
        }
        fs::remove_file(&input).ok();
        fs::remove_file(&output).ok();
        {
            let history = JobHistoryStore::open(&db_path).unwrap();
            assert!(history.load_resume_data("resume-test").is_err());
        }
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }

    #[test]
    fn history_schema_does_not_have_password_or_pdf_content_columns() {
        let db_path = temporary_database_path();
        let history = JobHistoryStore::open(&db_path).unwrap();
        let mut statement = history.connection.prepare(
            "SELECT name FROM pragma_table_info('jobs')
             UNION ALL
             SELECT name FROM pragma_table_info('job_items')
             UNION ALL
             SELECT name FROM pragma_table_info('job_outputs')
             UNION ALL
             SELECT name FROM pragma_table_info('job_events')",
        ).unwrap();
        let names = statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
            .join(" ")
            .to_ascii_lowercase();

        assert!(!names.contains("password"));
        assert!(!names.contains("pdf_content"));
        drop(statement);
        drop(history);
        fs::remove_file(&db_path).ok();
        fs::remove_file(format!("{}-wal", db_path.display())).ok();
        fs::remove_file(format!("{}-shm", db_path.display())).ok();
    }
}
