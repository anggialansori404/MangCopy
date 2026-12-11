use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::paths::fs_path;
use crate::{EngineError, JobControl, VerifyMode, WaitOutcome};

const HASH_BUFFER_SIZE: usize = 1024 * 1024;

/// Result of comparing a source file against its copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    pub mode: VerifyMode,
    pub source_hash: String,
    pub destination_hash: String,
    pub matches: bool,
}

enum Hasher {
    Crc32(crc32fast::Hasher),
    Sha256(Box<Sha256>),
}

impl Hasher {
    fn new(mode: VerifyMode) -> Self {
        match mode {
            VerifyMode::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
            // VerifyMode::None never reaches here; callers check first.
            _ => Hasher::Sha256(Box::new(Sha256::new())),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            Hasher::Crc32(h) => h.update(data),
            Hasher::Sha256(h) => h.update(data),
        }
    }

    fn finalize_hex(self) -> String {
        match self {
            Hasher::Crc32(h) => format!("{:08x}", h.finalize()),
            Hasher::Sha256(h) => format!("{:x}", h.finalize()),
        }
    }
}

/// SHA-256 of an in-memory slice, lowercase hex.
pub fn hash_bytes_sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// CRC32 (IEEE) of an in-memory slice, 8-digit lowercase hex.
pub fn hash_bytes_crc32(data: &[u8]) -> String {
    let mut h = crc32fast::Hasher::new();
    h.update(data);
    format!("{:08x}", h.finalize())
}

/// Hash a file by streaming it; the file is never loaded into memory.
pub fn hash_file(path: &Path, mode: VerifyMode) -> Result<String, EngineError> {
    if mode == VerifyMode::None {
        return Err(EngineError::InvalidSpec(
            "hash_file requires VerifyMode::Crc32 or VerifyMode::Sha256".to_string(),
        ));
    }
    match hash_file_controlled(path, mode, None, None, u64::MAX)? {
        HashOutcome::Hash(hash) => Ok(hash),
        _ => Err(EngineError::InvalidSpec(
            "hashing was cancelled".to_string(),
        )),
    }
}

/// Result of a controlled hash pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HashOutcome {
    Hash(String),
    Cancelled,
    Skipped,
}

/// Like [`hash_file`], but honours pause/cancel/skip between chunks.
/// `skip_source` is the job file this hash belongs to (source path),
/// so a skip-current-file request interrupts verification too.
pub(crate) fn hash_file_controlled(
    path: &Path,
    mode: VerifyMode,
    control: Option<&JobControl>,
    skip_source: Option<&Path>,
    since_generation: u64,
) -> Result<HashOutcome, EngineError> {
    let mut file = File::open(fs_path(path)).map_err(|e| EngineError::io(path.to_path_buf(), e))?;
    let mut hasher = Hasher::new(mode);
    let mut buffer = vec![0u8; HASH_BUFFER_SIZE];
    loop {
        if let Some(control) = control {
            match control.wait_while_paused_for(skip_source, since_generation) {
                WaitOutcome::Continue => {}
                WaitOutcome::Cancelled => return Ok(HashOutcome::Cancelled),
                WaitOutcome::Skipped => return Ok(HashOutcome::Skipped),
            }
        }
        let read = file
            .read(&mut buffer)
            .map_err(|e| EngineError::io(path.to_path_buf(), e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(HashOutcome::Hash(hasher.finalize_hex()))
}

/// Verify-only mode: hash-compare a source file against an existing copy
/// without copying anything.
pub fn verify_pair(
    source: &Path,
    destination: &Path,
    mode: VerifyMode,
) -> Result<VerifyOutcome, EngineError> {
    if mode == VerifyMode::None {
        return Err(EngineError::InvalidSpec(
            "verify_pair requires VerifyMode::Crc32 or VerifyMode::Sha256".to_string(),
        ));
    }
    let source_hash = hash_file(source, mode)?;
    let destination_hash = hash_file(destination, mode)?;
    Ok(VerifyOutcome {
        mode,
        matches: source_hash == destination_hash,
        source_hash,
        destination_hash,
    })
}
