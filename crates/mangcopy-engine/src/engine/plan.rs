//! Job planning: expand sources into an ordered work list.

use std::fs::{self};
use std::path::{Path, PathBuf};

use crate::paths::fs_path;
use crate::JobSpec;

pub(super) enum WorkItem {
    CreateDir(PathBuf),
    File {
        source: PathBuf,
        destination: PathBuf,
        size: u64,
    },
    Failed {
        source: PathBuf,
        error: String,
    },
    Skipped {
        source: PathBuf,
        reason: String,
    },
}

pub(super) struct Plan {
    pub(super) items: Vec<WorkItem>,
    pub(super) total_files: usize,
    pub(super) total_bytes: u64,
}

pub(crate) fn planned_files(
    sources: &[PathBuf],
    destination_dir: &Path,
) -> Vec<crate::PlannedFile> {
    let spec = JobSpec::new(sources.to_vec(), destination_dir.to_path_buf());
    plan(&spec)
        .items
        .into_iter()
        .filter_map(|item| match item {
            WorkItem::File {
                source,
                destination,
                size,
            } => Some(crate::PlannedFile {
                source,
                destination,
                size,
            }),
            _ => None,
        })
        .collect()
}

pub(super) fn plan(spec: &JobSpec) -> Plan {
    let mut items = Vec::new();
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;
    for source in &spec.sources {
        expand_source(
            source,
            &spec.destination_dir,
            &mut items,
            &mut total_files,
            &mut total_bytes,
        );
    }
    Plan {
        items,
        total_files,
        total_bytes,
    }
}

fn expand_source(
    source: &Path,
    destination_dir: &Path,
    items: &mut Vec<WorkItem>,
    total_files: &mut usize,
    total_bytes: &mut u64,
) {
    let metadata = match fs::metadata(fs_path(source)) {
        Ok(md) => md,
        Err(e) => {
            *total_files += 1;
            items.push(WorkItem::Failed {
                source: source.to_path_buf(),
                error: format!("cannot read source: {e}"),
            });
            return;
        }
    };

    let name = match source.file_name() {
        Some(name) => name.to_os_string(),
        None => {
            *total_files += 1;
            items.push(WorkItem::Failed {
                source: source.to_path_buf(),
                error: "source has no file name".to_string(),
            });
            return;
        }
    };

    if metadata.is_dir() {
        let is_symlink = fs::symlink_metadata(fs_path(source))
            .map(|md| md.file_type().is_symlink())
            .unwrap_or(false);
        if is_symlink {
            *total_files += 1;
            items.push(WorkItem::Skipped {
                source: source.to_path_buf(),
                reason: "directory symlinks are not traversed".to_string(),
            });
            return;
        }
        // Guard against copying a directory into itself, which would
        // recurse forever as new folders appear inside the source.
        if let (Ok(src_canon), Ok(dest_canon)) = (
            fs::canonicalize(fs_path(source)),
            fs::canonicalize(fs_path(destination_dir)),
        ) {
            if dest_canon.join(&name).starts_with(&src_canon) {
                *total_files += 1;
                items.push(WorkItem::Failed {
                    source: source.to_path_buf(),
                    error: "destination is inside the source directory".to_string(),
                });
                return;
            }
        }
        walk_dir(
            source,
            &destination_dir.join(&name),
            items,
            total_files,
            total_bytes,
        );
    } else {
        *total_files += 1;
        *total_bytes += metadata.len();
        items.push(WorkItem::File {
            source: source.to_path_buf(),
            destination: destination_dir.join(&name),
            size: metadata.len(),
        });
    }
}

fn walk_dir(
    source_dir: &Path,
    dest_dir: &Path,
    items: &mut Vec<WorkItem>,
    total_files: &mut usize,
    total_bytes: &mut u64,
) {
    items.push(WorkItem::CreateDir(dest_dir.to_path_buf()));
    let entries = match fs::read_dir(fs_path(source_dir)) {
        Ok(entries) => entries,
        Err(e) => {
            items.push(WorkItem::Failed {
                source: source_dir.to_path_buf(),
                error: format!("cannot list directory: {e}"),
            });
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();

    for path in paths {
        let name = match path.file_name() {
            Some(name) => name.to_os_string(),
            None => continue,
        };
        let dest = dest_dir.join(&name);
        let link_md = match fs::symlink_metadata(fs_path(&path)) {
            Ok(md) => md,
            Err(e) => {
                *total_files += 1;
                items.push(WorkItem::Failed {
                    source: path,
                    error: format!("cannot stat: {e}"),
                });
                continue;
            }
        };
        if link_md.file_type().is_symlink() {
            match fs::metadata(fs_path(&path)) {
                Ok(md) if md.is_file() => {
                    *total_files += 1;
                    *total_bytes += md.len();
                    items.push(WorkItem::File {
                        source: path,
                        destination: dest,
                        size: md.len(),
                    });
                }
                Ok(_) => {
                    *total_files += 1;
                    items.push(WorkItem::Skipped {
                        source: path,
                        reason: "directory symlinks are not traversed".to_string(),
                    });
                }
                Err(e) => {
                    *total_files += 1;
                    items.push(WorkItem::Failed {
                        source: path,
                        error: format!("broken symlink: {e}"),
                    });
                }
            }
        } else if link_md.is_dir() {
            walk_dir(&path, &dest, items, total_files, total_bytes);
        } else if link_md.is_file() {
            *total_files += 1;
            *total_bytes += link_md.len();
            items.push(WorkItem::File {
                source: path,
                destination: dest,
                size: link_md.len(),
            });
        } else {
            *total_files += 1;
            items.push(WorkItem::Skipped {
                source: path,
                reason: "special file (not a regular file)".to_string(),
            });
        }
    }
}
