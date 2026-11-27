use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine::types::EngineError;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Opens `path` strictly read-only and reads its full contents into memory.
/// Guarantees the source file is never opened for writing or modified.
pub fn read_readonly(path: &Path) -> Result<Vec<u8>, EngineError> {
    let mut file = OpenOptions::new().read(true).open(path)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

/// RAII guard for an uncommitted temporary output file.
/// If dropped without calling `commit()`, the temporary file is removed so no partial
/// or corrupted output ever remains on disk.
struct TempFileGuard {
    path: PathBuf,
    committed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            committed: false,
        }
    }

    fn commit(mut self, final_dest: &Path) -> Result<(), EngineError> {
        fs::rename(&self.path, final_dest)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Writes `bytes` to `dest` atomically via a unique temporary file in `dest`'s parent directory.
/// Ensures parent directory exists and cleans up the temp file on any error.
pub fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), EngineError> {
    let parent = dest.parent().ok_or_else(|| {
        EngineError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Destination path has no parent directory",
        ))
    })?;
    if !parent.exists() {
        fs::create_dir_all(parent)?;
    }

    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".meta_cleaner_{pid}_{seq}.tmp");
    let tmp_path = parent.join(tmp_name);

    let guard = TempFileGuard::new(tmp_path.clone());
    {
        let mut file: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    guard.commit(dest)
}
