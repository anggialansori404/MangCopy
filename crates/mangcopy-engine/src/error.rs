use std::path::PathBuf;

use thiserror::Error;

/// Typed errors returned by the engine's synchronous entry points.
///
/// Per-file failures inside a job do not surface as `EngineError`; they are
/// captured in the job's [`crate::JobReport`] so one bad file never aborts
/// the whole job.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid specification: {0}")]
    InvalidSpec(String),
    #[error("job worker thread panicked")]
    WorkerPanicked,
}

impl EngineError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        EngineError::Io {
            path: path.into(),
            source,
        }
    }
}
