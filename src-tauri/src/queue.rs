//! App-level job queue state machine.
//!
//! The engine still runs exactly one job at a time. This module only
//! decides which job is running, which jobs wait, and whether finishing
//! one job may automatically start the next. Keeping those decisions in
//! a small pure state machine makes the queue behaviour unit-testable
//! without Tauri or the filesystem.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::launch::LaunchJobDto;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRequest {
    pub sources: Vec<String>,
    pub destination_dir: String,
    pub operation: String,       // "copy" | "move"
    pub conflict_policy: String, // "ask" | "overwrite" | "skip" | "rename"
    pub verify_mode: String,     // "none" | "crc32" | "sha256"
}

/// One waiting or running queue entry. Ready jobs carry a complete
/// request. A shell launch without a destination is kept as
/// `launch` instead: it reaches the front, loads into the setup view,
/// and still requires the user to choose a destination and press Start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedJob {
    pub id: u64,
    pub request: Option<JobRequest>,
    pub launch: Option<LaunchJobDto>,
    /// `"setup"`, `"launch"`, `"history"`, or `"retry"`.
    pub origin: String,
    pub total_size: Option<u64>,
    pub enqueued_at_ms: i64,
}

impl QueuedJob {
    pub fn is_ready(&self) -> bool {
        self.request.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSnapshot {
    pub running: Option<QueuedJob>,
    pub waiting: Vec<QueuedJob>,
    /// A manually started queue session is in progress. When true (and
    /// not paused, with auto-advance enabled) finishing a job starts
    /// the next one without another Start press.
    pub queue_running: bool,
    pub queue_paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartNext {
    Started(QueuedJob),
    NeedsSetup(QueuedJob),
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome {
    Started(QueuedJob),
    NeedsSetup(QueuedJob),
    Queued(u64),
}

#[derive(Debug, Default)]
pub struct QueueState {
    waiting: VecDeque<QueuedJob>,
    running: Option<QueuedJob>,
    queue_running: bool,
    queue_paused: bool,
    next_id: u64,
}

impl QueueState {
    pub fn snapshot(&self) -> QueueSnapshot {
        QueueSnapshot {
            running: self.running.clone(),
            waiting: self.waiting.iter().cloned().collect(),
            queue_running: self.queue_running,
            queue_paused: self.queue_paused,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    fn assign_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn enqueue_ready(
        &mut self,
        request: JobRequest,
        origin: &str,
        total_size: Option<u64>,
        enqueued_at_ms: i64,
    ) -> u64 {
        let id = self.assign_id();
        self.waiting.push_back(QueuedJob {
            id,
            request: Some(request),
            launch: None,
            origin: origin.to_string(),
            total_size,
            enqueued_at_ms,
        });
        id
    }

    pub fn enqueue_launch(
        &mut self,
        launch: LaunchJobDto,
        origin: &str,
        total_size: Option<u64>,
        enqueued_at_ms: i64,
    ) -> u64 {
        let id = self.assign_id();
        self.waiting.push_back(QueuedJob {
            id,
            request: None,
            launch: Some(launch),
            origin: origin.to_string(),
            total_size,
            enqueued_at_ms,
        });
        id
    }

    /// Submit a job the user explicitly started from setup/retry.
    ///
    /// FIFO is preserved: if older jobs are already waiting, the new
    /// job joins the back and the oldest waiting job starts instead.
    /// If a job is already running, the submission simply queues.
    pub fn submit_and_start(
        &mut self,
        request: JobRequest,
        origin: &str,
        total_size: Option<u64>,
        enqueued_at_ms: i64,
    ) -> SubmitOutcome {
        if self.running.is_some() {
            return SubmitOutcome::Queued(self.enqueue_ready(
                request,
                origin,
                total_size,
                enqueued_at_ms,
            ));
        }
        if self.waiting.is_empty() {
            let id = self.assign_id();
            let job = QueuedJob {
                id,
                request: Some(request),
                launch: None,
                origin: origin.to_string(),
                total_size,
                enqueued_at_ms,
            };
            self.running = Some(job.clone());
            self.queue_running = true;
            self.queue_paused = false;
            return SubmitOutcome::Started(job);
        }
        self.enqueue_ready(request, origin, total_size, enqueued_at_ms);
        match self.start_next_manual() {
            StartNext::Started(job) => SubmitOutcome::Started(job),
            StartNext::NeedsSetup(job) => SubmitOutcome::NeedsSetup(job),
            StartNext::None => {
                SubmitOutcome::Queued(self.waiting.back().map(|j| j.id).unwrap_or(0))
            }
        }
    }

    /// Explicit "Start queue" / "Start next" action. This is the only
    /// way a queue that was merely assembled (never started) begins.
    pub fn start_next_manual(&mut self) -> StartNext {
        if self.running.is_some() {
            return StartNext::None;
        }
        self.queue_paused = false;
        self.pop_front_for_start()
    }

    fn pop_front_for_start(&mut self) -> StartNext {
        match self.waiting.pop_front() {
            Some(job) if job.is_ready() => {
                self.running = Some(job.clone());
                self.queue_running = true;
                StartNext::Started(job)
            }
            Some(job) => {
                // Incomplete launch: hand it to the setup view and stop
                // the queue session until the user starts it manually.
                self.queue_running = false;
                StartNext::NeedsSetup(job)
            }
            None => {
                self.queue_running = false;
                StartNext::None
            }
        }
    }

    /// Mark the running job finished and decide whether the next job
    /// may start automatically.
    pub fn finish_running(&mut self, auto_advance: bool) -> StartNext {
        self.running = None;
        if !self.queue_running {
            return StartNext::None;
        }
        if self.queue_paused {
            // Keep the session alive so Resume can continue it.
            return StartNext::None;
        }
        if !auto_advance {
            self.queue_running = false;
            return StartNext::None;
        }
        self.pop_front_for_start()
    }

    /// Pause/resume the queue (not the running job). Resuming an idle
    /// paused queue starts the next job; resuming while a job runs
    /// simply re-arms auto-advance for when it finishes.
    pub fn set_paused(&mut self, paused: bool) -> StartNext {
        self.queue_paused = paused;
        if paused || self.running.is_some() || !self.queue_running {
            return StartNext::None;
        }
        self.pop_front_for_start()
    }

    pub fn remove(&mut self, id: u64) -> bool {
        if let Some(index) = self.waiting.iter().position(|job| job.id == id) {
            self.waiting.remove(index);
            true
        } else {
            false
        }
    }

    pub fn clear_waiting(&mut self) {
        self.waiting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str) -> JobRequest {
        JobRequest {
            sources: vec![format!("/src/{name}")],
            destination_dir: "/dest".to_string(),
            operation: "copy".to_string(),
            conflict_policy: "ask".to_string(),
            verify_mode: "none".to_string(),
        }
    }

    fn launch(name: &str) -> LaunchJobDto {
        LaunchJobDto {
            sources: vec![format!("/src/{name}")],
            destination_dir: None,
            operation: Some("copy".to_string()),
            paste: false,
            error: None,
            queue_front: false,
        }
    }

    #[test]
    fn enqueue_while_idle_does_not_start_until_manual_start() {
        let mut queue = QueueState::default();
        let id = queue.enqueue_ready(request("a"), "setup", Some(10), 1);
        let snapshot = queue.snapshot();
        assert!(snapshot.running.is_none());
        assert_eq!(snapshot.waiting.len(), 1);
        assert_eq!(snapshot.waiting[0].id, id);
        assert!(!snapshot.queue_running);

        match queue.start_next_manual() {
            StartNext::Started(job) => assert_eq!(job.id, id),
            other => panic!("expected started job, got {other:?}"),
        }
        assert!(queue.snapshot().queue_running);
    }

    #[test]
    fn submit_starts_first_and_queues_while_busy() {
        let mut queue = QueueState::default();
        let first = match queue.submit_and_start(request("a"), "setup", None, 1) {
            SubmitOutcome::Started(job) => job,
            other => panic!("expected started, got {other:?}"),
        };
        let second_id = match queue.submit_and_start(request("b"), "launch", None, 2) {
            SubmitOutcome::Queued(id) => id,
            other => panic!("expected queued, got {other:?}"),
        };
        assert_eq!(queue.snapshot().running.map(|j| j.id), Some(first.id));
        assert_eq!(queue.snapshot().waiting[0].id, second_id);
    }

    #[test]
    fn submit_preserves_fifo_when_jobs_are_waiting() {
        let mut queue = QueueState::default();
        let older = queue.enqueue_ready(request("older"), "setup", None, 1);
        match queue.submit_and_start(request("newer"), "setup", None, 2) {
            SubmitOutcome::Started(job) => assert_eq!(job.id, older),
            other => panic!("expected older job to start, got {other:?}"),
        }
        assert_eq!(queue.snapshot().waiting.len(), 1);
        assert_eq!(
            queue.snapshot().waiting[0]
                .request
                .as_ref()
                .unwrap()
                .sources,
            vec!["/src/newer"]
        );
    }

    #[test]
    fn auto_advance_runs_queue_sequentially() {
        let mut queue = QueueState::default();
        queue.enqueue_ready(request("a"), "setup", None, 1);
        queue.enqueue_ready(request("b"), "setup", None, 2);
        queue.enqueue_ready(request("c"), "setup", None, 3);
        assert!(matches!(queue.start_next_manual(), StartNext::Started(_)));
        assert!(matches!(queue.finish_running(true), StartNext::Started(_)));
        assert!(matches!(queue.finish_running(true), StartNext::Started(_)));
        assert_eq!(queue.finish_running(true), StartNext::None);
        assert!(!queue.snapshot().queue_running);
    }

    #[test]
    fn auto_advance_off_waits_for_manual_start() {
        let mut queue = QueueState::default();
        queue.enqueue_ready(request("a"), "setup", None, 1);
        queue.enqueue_ready(request("b"), "setup", None, 2);
        assert!(matches!(queue.start_next_manual(), StartNext::Started(_)));
        assert_eq!(queue.finish_running(false), StartNext::None);
        assert_eq!(queue.snapshot().waiting.len(), 1);
        assert!(matches!(queue.start_next_manual(), StartNext::Started(_)));
    }

    #[test]
    fn pause_queue_finishes_current_then_resume_starts_next() {
        let mut queue = QueueState::default();
        queue.enqueue_ready(request("a"), "setup", None, 1);
        queue.enqueue_ready(request("b"), "setup", None, 2);
        assert!(matches!(queue.start_next_manual(), StartNext::Started(_)));
        assert_eq!(queue.set_paused(true), StartNext::None);
        assert_eq!(queue.finish_running(true), StartNext::None);
        assert!(queue.snapshot().queue_running);
        assert!(queue.snapshot().queue_paused);
        assert!(matches!(queue.set_paused(false), StartNext::Started(_)));
    }

    #[test]
    fn remove_and_clear_only_affect_waiting_jobs() {
        let mut queue = QueueState::default();
        let running = queue.enqueue_ready(request("run"), "setup", None, 1);
        let remove_me = queue.enqueue_ready(request("remove"), "setup", None, 2);
        queue.enqueue_ready(request("keep"), "setup", None, 3);
        assert!(matches!(queue.start_next_manual(), StartNext::Started(_)));
        assert!(!queue.remove(running));
        assert!(queue.remove(remove_me));
        assert_eq!(queue.snapshot().waiting.len(), 1);
        queue.clear_waiting();
        assert!(queue.snapshot().waiting.is_empty());
        assert!(queue.snapshot().running.is_some());
    }

    #[test]
    fn incomplete_launch_loads_setup_instead_of_auto_starting() {
        let mut queue = QueueState::default();
        queue.enqueue_ready(request("a"), "setup", None, 1);
        let launch_id = queue.enqueue_launch(launch("needs-dest"), "launch", None, 2);
        queue.enqueue_ready(request("b"), "setup", None, 3);
        assert!(matches!(queue.start_next_manual(), StartNext::Started(_)));
        match queue.finish_running(true) {
            StartNext::NeedsSetup(job) => assert_eq!(job.id, launch_id),
            other => panic!("expected needs-setup, got {other:?}"),
        }
        assert!(!queue.snapshot().queue_running);
        assert_eq!(queue.snapshot().waiting.len(), 1);
    }
}
