use std::path::{Path, PathBuf};

/// Return a path suitable for filesystem calls on this platform.
///
/// On Windows, absolute paths get the `\\?\` extended-length prefix so paths
/// longer than the classic 260-character `MAX_PATH` limit keep working
/// (UNC paths become `\\?\UNC\server\share\...`). Relative paths and paths
/// that already carry a device prefix are returned unchanged. On every
/// other platform this is the identity function.
pub fn to_long_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if !path.is_absolute() {
            return path.to_path_buf();
        }
        let text = path.to_string_lossy().replace('/', "\\");
        if text.starts_with("\\\\?\\") || text.starts_with("\\\\.\\") {
            return PathBuf::from(text);
        }
        if let Some(unc) = text.strip_prefix("\\\\") {
            return PathBuf::from(format!("\\\\?\\UNC\\{unc}"));
        }
        PathBuf::from(format!("\\\\?\\{text}"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Path actually handed to `std::fs` calls. Events and reports always carry
/// the original, human-readable path; only the syscall layer sees the
/// long-path form.
pub(crate) fn fs_path(path: &Path) -> PathBuf {
    to_long_path(path)
}

/// True when both paths resolve to the same file (guards against copying a
/// file onto itself, which would truncate the source).
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    match (
        std::fs::canonicalize(fs_path(a)),
        std::fs::canonicalize(fs_path(b)),
    ) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}
