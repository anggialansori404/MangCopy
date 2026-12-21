//! Copy engine: planning (source expansion) and the runner loop.

mod plan;
mod runner;

use std::fs::{self};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::paths::fs_path;
use crate::{Event, FileOutcome, FileStatus, JobControl, JobReport, JobSpec};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

use plan::plan;
use runner::Runner;

pub(crate) fn run_job(spec: JobSpec, control: JobControl, tx: Sender<Event>) -> JobReport {
    let started = Instant::now();

    if let Err(e) = fs::create_dir_all(fs_path(&spec.destination_dir)) {
        let outcomes: Vec<FileOutcome> = spec
            .sources
            .iter()
            .map(|source| FileOutcome {
                source: source.clone(),
                destination: None,
                status: FileStatus::Failed,
                bytes: 0,
                verified: None,
                source_hash: None,
                destination_hash: None,
                error: Some(format!(
                    "cannot create destination directory {}: {e}",
                    spec.destination_dir.display()
                )),
                scan: None,
            })
            .collect();
        let report = JobReport {
            total_files: outcomes.len(),
            outcomes,
            total_bytes: 0,
            bytes_done: 0,
            cancelled: false,
            elapsed: started.elapsed(),
            scan_unavailable: false,
        };
        let _ = tx.send(Event::JobStarted {
            total_files: report.total_files,
            total_bytes: 0,
        });
        for outcome in &report.outcomes {
            let _ = tx.send(Event::FileFailed {
                source: outcome.source.clone(),
                error: outcome.error.clone().unwrap_or_default(),
            });
        }
        let _ = tx.send(Event::JobFinished {
            report: report.clone(),
        });
        return report;
    }

    let plan = plan(&spec);
    let mut runner = Runner {
        effective_policy: spec.conflict_policy,
        spec,
        control,
        tx,
        total_bytes: plan.total_bytes,
        bytes_done: 0,
        last_progress: Instant::now() - PROGRESS_INTERVAL,
        cancelled: false,
    };
    runner.run(plan, started)
}

pub(crate) use plan::planned_files;
