//! Shared application state managed by Tauri.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Mutex;

use crate::launch::LaunchJobDto;
use crate::queue::QueueState;
use crate::storage::{HistoryEntry, Settings, StoragePaths};
use mangcopy_engine::JobControl;

use crate::dto::LastFinishedDto;
use crate::paste_intercept;

#[derive(Default)]
pub(crate) struct AppState {
    /// Control handle of the currently running job, if any.
    pub(crate) control: Mutex<Option<JobControl>>,
    /// Runnable / needs-setup jobs waiting behind the running job.
    pub(crate) queue: Mutex<QueueState>,
    /// Launch requests that arrived while idle, waiting for the
    /// frontend to preload the first one into the setup view. Launches
    /// that arrive while a job runs go straight into `queue` instead.
    pub(crate) pending_launches: Mutex<VecDeque<LaunchJobDto>>,
    pub(crate) settings: Mutex<Settings>,
    pub(crate) history: Mutex<Vec<HistoryEntry>>,
    pub(crate) storage_paths: Mutex<Option<StoragePaths>>,
    pub(crate) history_counter: AtomicU64,
    /// Most recent finished job, kept so the frontend can recover the
    /// done state if a `jobFinished` event is ever lost in transit
    /// (the UI must never sit at 100% in the running view forever).
    pub(crate) last_finished: Mutex<Option<LastFinishedDto>>,
    /// Running Ctrl+V intercept hook + worker, when the setting is on.
    pub(crate) intercept: Mutex<Option<paste_intercept::InterceptHandle>>,
    /// Source lists of intercepted cut-paste (move) jobs. When such a
    /// job finishes successfully the clipboard is cleared, matching
    /// Explorer; on cancel/failure it is left untouched.
    pub(crate) pending_cut_clear: Mutex<Vec<Vec<String>>>,
    /// On-finish sleep/shutdown countdown cancellation. The
    /// generation guards against a stale countdown thread acting
    /// after a newer one was scheduled or cancelled.
    pub(crate) on_finish_cancelled: AtomicBool,
    pub(crate) on_finish_generation: AtomicU64,
    /// Scan-caution answer remembered for this app session only:
    /// copy (`true`) / skip (`false`) unrecognized files without
    /// asking again. Never persisted.
    pub(crate) scan_caution_session: Mutex<Option<bool>>,
}
