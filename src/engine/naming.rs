use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Local;

use crate::engine::types::EngineError;

/// Computes the collision-safe destination path for Single File Mode:
/// `<parent>/<stem>_cleaned.<ext>`, or `<stem>_cleaned_1.<ext>`, `<stem>_cleaned_2.<ext>`, ...
pub fn next_single_file_output(source: &Path) -> Result<PathBuf, EngineError> {
    let parent = source.parent().ok_or_else(|| {
        EngineError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Source file has no parent directory",
        ))
    })?;
    let stem = source
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("file");
    let ext = source.extension().and_then(OsStr::to_str);

    let make_name = |suffix: Option<usize>| -> PathBuf {
        let base = match suffix {
            None => format!("{stem}_cleaned"),
            Some(n) => format!("{stem}_cleaned_{n}"),
        };
        match ext {
            Some(e) if !e.is_empty() => parent.join(format!("{base}.{e}")),
            _ => parent.join(base),
        }
    };

    let first = make_name(None);
    if !first.exists() {
        return Ok(first);
    }

    let mut idx = 1usize;
    loop {
        let candidate = make_name(Some(idx));
        if !candidate.exists() {
            return Ok(candidate);
        }
        idx += 1;
    }
}

/// Computes a unique `cleaned_<YYYYMMDDHHMMSS>` directory path inside `base_dir`,
/// appending `_1`, `_2`, ... if triggered multiple times within the same second.
pub fn next_batch_output_dir(base_dir: &Path) -> PathBuf {
    let ts = Local::now().format("%Y%m%d%H%M%S").to_string();
    next_batch_output_dir_with_stamp(base_dir, &ts)
}

/// Deterministic helper for testing timestamped batch directory naming.
pub fn next_batch_output_dir_with_stamp(base_dir: &Path, stamp: &str) -> PathBuf {
    let base_name = format!("cleaned_{stamp}");
    let first = base_dir.join(&base_name);
    if !first.exists() {
        return first;
    }

    let mut idx = 1usize;
    loop {
        let candidate = base_dir.join(format!("{base_name}_{idx}"));
        if !candidate.exists() {
            return candidate;
        }
        idx += 1;
    }
}

/// Returns true if a directory name matches `cleaned_*` and should be ignored in listings/batches.
pub fn is_cleaned_output_dir_name(name: &str) -> bool {
    name.starts_with("cleaned_")
}

/// Lists direct child entries of `dir` for non-recursive Folder Mode.
/// Returns `(files, skipped_subdirs)` where `cleaned_*` directories are excluded completely
/// and non-`cleaned_*` subdirectories are reported in `skipped_subdirs`.
pub fn collect_direct_children(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), EngineError> {
    let mut files = Vec::new();
    let mut subdirs = Vec::new();

    for entry_res in fs::read_dir(dir)? {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            // Treat symlinks conservatively: inspect target metadata only to categorize, never recurse.
            if let Ok(target_meta) = fs::metadata(&path) {
                if target_meta.is_dir() {
                    if let Some(name) = path.file_name().and_then(OsStr::to_str)
                        && is_cleaned_output_dir_name(name)
                    {
                        continue;
                    }
                    subdirs.push(path);
                } else if target_meta.is_file() {
                    files.push(path);
                }
            }
            continue;
        }
        if meta.is_dir() {
            if let Some(name) = path.file_name().and_then(OsStr::to_str)
                && is_cleaned_output_dir_name(name)
            {
                continue;
            }
            subdirs.push(path);
        } else if meta.is_file() {
            files.push(path);
        }
    }

    files.sort();
    subdirs.sort();
    Ok((files, subdirs))
}
