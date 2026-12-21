//! Frontend-facing DTOs and engine-event conversion.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::queue::QueuedJob;
use mangcopy_engine::{
    Event, FileStatus, JobReport, ScanFinding, ScanOutcome, ScanVerdict, VerifyMode,
};
use serde::Serialize;

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlannedFileDto {
    pub(crate) source: String,
    pub(crate) destination: String,
    pub(crate) size: u64,
}

/// Clipboard file list for in-app paste, with the operation detected
/// from the drop effect (`"copy"` for Ctrl+C, `"move"` for Ctrl+X).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClipboardFilesDto {
    pub(crate) sources: Vec<String>,
    pub(crate) operation: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceInfoDto {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) is_dir: bool,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScanFindingDto {
    pub(crate) rule_id: String,
    pub(crate) reason_code: String,
    pub(crate) detector: String,
    pub(crate) sha256: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScanOutcomeDto {
    /// `"safe"` | `"caution"` | `"danger"`.
    pub(crate) verdict: String,
    pub(crate) findings: Vec<ScanFindingDto>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScanCautionFileDto {
    pub(crate) source: String,
    pub(crate) findings: Vec<ScanFindingDto>,
}

pub(crate) fn finding_dtos(findings: &[ScanFinding]) -> Vec<ScanFindingDto> {
    findings
        .iter()
        .map(|f| ScanFindingDto {
            rule_id: f.rule_id.clone(),
            reason_code: f.reason_code.clone(),
            detector: f.detector.clone(),
            sha256: f.sha256.clone(),
        })
        .collect()
}

pub(crate) fn scan_dto(scan: &Option<ScanOutcome>) -> Option<ScanOutcomeDto> {
    scan.as_ref().map(|scan| ScanOutcomeDto {
        verdict: match scan.verdict {
            ScanVerdict::Safe => "safe",
            ScanVerdict::Caution => "caution",
            ScanVerdict::Danger => "danger",
        }
        .to_string(),
        findings: finding_dtos(&scan.findings),
    })
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutcomeDto {
    pub(crate) source: String,
    pub(crate) destination: Option<String>,
    pub(crate) status: String,
    pub(crate) bytes: u64,
    pub(crate) verified: Option<bool>,
    pub(crate) source_hash: Option<String>,
    pub(crate) destination_hash: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) scan: Option<ScanOutcomeDto>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastFinishedDto {
    pub(crate) job_id: u64,
    pub(crate) report: ReportDto,
}

/// Backend job state for the frontend watchdog: whether a job is
/// running, plus the last finished job's report for state recovery.
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JobStateDto {
    pub(crate) running: bool,
    pub(crate) last_finished: Option<LastFinishedDto>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportDto {
    pub(crate) outcomes: Vec<OutcomeDto>,
    pub(crate) total_files: usize,
    pub(crate) total_bytes: u64,
    pub(crate) bytes_done: u64,
    pub(crate) cancelled: bool,
    pub(crate) elapsed_ms: u64,
    pub(crate) scan_unavailable: bool,
}

/// Engine events reshaped for the frontend (camelCase, paths as strings,
/// timestamps as unix millis). `jobStarted` carries the queued job and
/// its planned file list so auto-advanced jobs can rebuild the copy
/// view without a separate round-trip.
#[derive(Debug, Serialize, Clone)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum JobEventDto {
    JobStarted {
        job_id: u64,
        job: Box<QueuedJob>,
        planned_files: Vec<PlannedFileDto>,
        total_files: usize,
        total_bytes: u64,
    },
    FileStarted {
        source: String,
        destination: String,
        size: u64,
    },
    Progress {
        bytes_done: u64,
        bytes_total: u64,
        current_file: Option<String>,
        file_bytes_done: u64,
        file_bytes_total: u64,
    },
    Conflict {
        source: String,
        destination: String,
        source_size: u64,
        destination_size: u64,
        source_modified_ms: Option<i64>,
        destination_modified_ms: Option<i64>,
    },
    ScanCaution {
        files: Vec<ScanCautionFileDto>,
    },
    ScanBlocked {
        source: String,
        findings: Vec<ScanFindingDto>,
    },
    FileDone {
        source: String,
        destination: String,
        bytes: u64,
    },
    FileSkipped {
        source: String,
        reason: String,
    },
    FileFailed {
        source: String,
        error: String,
    },
    Verifying {
        source: String,
        destination: String,
        mode: String,
    },
    FileVerified {
        source: String,
        destination: String,
        ok: bool,
        mode: String,
        source_hash: Option<String>,
        destination_hash: Option<String>,
    },
    JobFinished {
        job_id: u64,
        report: ReportDto,
        /// True when another ready job is about to auto-start, so the
        /// frontend should stay in the running view instead of showing
        /// a done summary that would immediately be replaced.
        will_advance: bool,
    },
}

pub(crate) fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn time_ms(time: Option<SystemTime>) -> Option<i64> {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn status_string(status: FileStatus) -> String {
    match status {
        FileStatus::Copied => "copied",
        FileStatus::Moved => "moved",
        FileStatus::Skipped => "skipped",
        FileStatus::Failed => "failed",
        FileStatus::Cancelled => "cancelled",
    }
    .to_string()
}

pub(crate) fn mode_string(mode: VerifyMode) -> String {
    match mode {
        VerifyMode::None => "none",
        VerifyMode::Crc32 => "crc32",
        VerifyMode::Sha256 => "sha256",
    }
    .to_string()
}

pub(crate) fn report_dto(report: &JobReport) -> ReportDto {
    ReportDto {
        outcomes: report
            .outcomes
            .iter()
            .map(|o| OutcomeDto {
                source: path_string(&o.source),
                destination: o.destination.as_deref().map(path_string),
                status: status_string(o.status),
                bytes: o.bytes,
                verified: o.verified,
                source_hash: o.source_hash.clone(),
                destination_hash: o.destination_hash.clone(),
                error: o.error.clone(),
                scan: scan_dto(&o.scan),
            })
            .collect(),
        total_files: report.total_files,
        total_bytes: report.total_bytes,
        bytes_done: report.bytes_done,
        cancelled: report.cancelled,
        elapsed_ms: report.elapsed.as_millis() as u64,
        scan_unavailable: report.scan_unavailable,
    }
}

pub(crate) struct EventContext {
    pub(crate) job: QueuedJob,
    pub(crate) planned_files: Vec<PlannedFileDto>,
    pub(crate) will_advance: bool,
}

pub(crate) fn event_dto(event: Event, context: &EventContext) -> JobEventDto {
    match event {
        Event::JobStarted {
            total_files,
            total_bytes,
        } => JobEventDto::JobStarted {
            job_id: context.job.id,
            job: Box::new(context.job.clone()),
            planned_files: context.planned_files.clone(),
            total_files,
            total_bytes,
        },
        Event::FileStarted {
            source,
            destination,
            size,
        } => JobEventDto::FileStarted {
            source: path_string(&source),
            destination: path_string(&destination),
            size,
        },
        Event::Progress {
            bytes_done,
            bytes_total,
            current_file,
            file_bytes_done,
            file_bytes_total,
        } => JobEventDto::Progress {
            bytes_done,
            bytes_total,
            current_file: current_file.as_deref().map(path_string),
            file_bytes_done,
            file_bytes_total,
        },
        Event::Conflict {
            source,
            destination,
            source_size,
            destination_size,
            source_modified,
            destination_modified,
        } => JobEventDto::Conflict {
            source: path_string(&source),
            destination: path_string(&destination),
            source_size,
            destination_size,
            source_modified_ms: time_ms(source_modified),
            destination_modified_ms: time_ms(destination_modified),
        },
        Event::ScanCaution { files } => JobEventDto::ScanCaution {
            files: files
                .iter()
                .map(|f| ScanCautionFileDto {
                    source: path_string(&f.source),
                    findings: finding_dtos(&f.findings),
                })
                .collect(),
        },
        Event::ScanBlocked { source, findings } => JobEventDto::ScanBlocked {
            source: path_string(&source),
            findings: finding_dtos(&findings),
        },
        Event::FileDone {
            source,
            destination,
            bytes,
        } => JobEventDto::FileDone {
            source: path_string(&source),
            destination: path_string(&destination),
            bytes,
        },
        Event::FileSkipped { source, reason } => JobEventDto::FileSkipped {
            source: path_string(&source),
            reason,
        },
        Event::FileFailed { source, error } => JobEventDto::FileFailed {
            source: path_string(&source),
            error,
        },
        Event::Verifying {
            source,
            destination,
            mode,
        } => JobEventDto::Verifying {
            source: path_string(&source),
            destination: path_string(&destination),
            mode: mode_string(mode),
        },
        Event::FileVerified {
            source,
            destination,
            ok,
            mode,
            source_hash,
            destination_hash,
        } => JobEventDto::FileVerified {
            source: path_string(&source),
            destination: path_string(&destination),
            ok,
            mode: mode_string(mode),
            source_hash,
            destination_hash,
        },
        Event::JobFinished { report } => JobEventDto::JobFinished {
            job_id: context.job.id,
            report: report_dto(&report),
            will_advance: context.will_advance,
        },
    }
}

#[cfg(test)]
mod dto_tests {
    use super::*;
    use crate::queue::{JobRequest, QueuedJob};
    use mangcopy_engine::FileOutcome;
    use std::time::Duration;

    fn context() -> EventContext {
        EventContext {
            job: QueuedJob {
                id: 7,
                request: Some(JobRequest {
                    sources: vec!["C:\\src\\a.log".to_string()],
                    destination_dir: "D:\\USSI".to_string(),
                    operation: "copy".to_string(),
                    conflict_policy: "ask".to_string(),
                    verify_mode: "none".to_string(),
                }),
                launch: None,
                origin: "launch".to_string(),
                total_size: None,
                enqueued_at_ms: 0,
            },
            planned_files: vec![PlannedFileDto {
                source: "C:\\src\\a.log".to_string(),
                destination: "D:\\USSI\\a.log".to_string(),
                size: 152_000,
            }],
            will_advance: false,
        }
    }

    fn json(event: Event) -> serde_json::Value {
        serde_json::to_value(event_dto(event, &context())).expect("DTO must serialize")
    }

    /// The frontend switches on `type` and reads camelCase fields; a
    /// shape drift here silently wedges the UI (e.g. stuck at 100% in
    /// the running view). Pin every variant's tag and field names.
    #[test]
    fn job_event_dto_shapes_match_frontend() {
        let started = json(Event::JobStarted {
            total_files: 1,
            total_bytes: 152_000,
        });
        assert_eq!(started["type"], "jobStarted");
        assert_eq!(started["jobId"], 7);
        assert_eq!(started["totalFiles"], 1);
        assert_eq!(started["totalBytes"], 152_000);
        assert_eq!(started["plannedFiles"][0]["destination"], "D:\\USSI\\a.log");
        assert_eq!(started["job"]["request"]["conflictPolicy"], "ask");
        assert_eq!(started["job"]["request"]["destinationDir"], "D:\\USSI");

        let conflict = json(Event::Conflict {
            source: "C:\\src\\a.log".into(),
            destination: "D:\\USSI\\a.log".into(),
            source_size: 152_000,
            destination_size: 100,
            source_modified: None,
            destination_modified: None,
        });
        assert_eq!(conflict["type"], "conflict");
        assert_eq!(conflict["sourceSize"], 152_000);
        assert_eq!(conflict["destinationSize"], 100);
        assert!(conflict["sourceModifiedMs"].is_null());
        assert!(conflict["destinationModifiedMs"].is_null());

        let progress = json(Event::Progress {
            bytes_done: 152_000,
            bytes_total: 152_000,
            current_file: None,
            file_bytes_done: 0,
            file_bytes_total: 0,
        });
        assert_eq!(progress["type"], "progress");
        assert_eq!(progress["bytesDone"], 152_000);
        assert!(progress["currentFile"].is_null());

        let done = json(Event::FileDone {
            source: "C:\\src\\a.log".into(),
            destination: "D:\\USSI\\a.log".into(),
            bytes: 152_000,
        });
        assert_eq!(done["type"], "fileDone");
        assert_eq!(done["bytes"], 152_000);

        // The transition that wedged v0.4.0 at 100%: pin it exactly.
        let finished = json(Event::JobFinished {
            report: JobReport {
                outcomes: vec![FileOutcome {
                    source: "C:\\src\\a.log".into(),
                    destination: Some("D:\\USSI\\a.log".into()),
                    status: FileStatus::Copied,
                    bytes: 152_000,
                    verified: None,
                    source_hash: None,
                    destination_hash: None,
                    error: None,
                    scan: None,
                }],
                total_files: 1,
                total_bytes: 152_000,
                bytes_done: 152_000,
                cancelled: false,
                elapsed: Duration::from_millis(12),
                scan_unavailable: false,
            },
        });
        assert_eq!(finished["type"], "jobFinished");
        assert_eq!(finished["jobId"], 7);
        assert_eq!(finished["willAdvance"], false);
        assert_eq!(finished["report"]["totalFiles"], 1);
        assert_eq!(finished["report"]["bytesDone"], 152_000);
        assert_eq!(finished["report"]["cancelled"], false);
        assert_eq!(finished["report"]["elapsedMs"], 12);
        assert_eq!(finished["report"]["scanUnavailable"], false);
        assert!(finished["report"]["outcomes"][0]["scan"].is_null());

        let blocked = json(Event::ScanBlocked {
            source: "E:\\invoice.pdf.exe".into(),
            findings: vec![ScanFinding {
                rule_id: "double_extension".to_string(),
                reason_code: "reason.doubleExtension".to_string(),
                detector: "jagapc".to_string(),
                sha256: None,
            }],
        });
        assert_eq!(blocked["type"], "scanBlocked");
        assert_eq!(
            blocked["findings"][0]["reasonCode"],
            "reason.doubleExtension"
        );
        assert_eq!(finished["report"]["outcomes"][0]["status"], "copied");
        assert_eq!(
            finished["report"]["outcomes"][0]["destination"],
            "D:\\USSI\\a.log"
        );
    }
}
