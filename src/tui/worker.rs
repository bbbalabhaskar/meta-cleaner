use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use crate::engine::{
    FolderInspectionSummary, clean_folder_with_progress, clean_single_file, inspect_file,
    inspect_folder,
};
use crate::engine::types::{BatchSummary, CleanFileStatus, CleanOptions, InspectionReport};

/// Commands sent from the TUI event loop to the background worker thread.
#[derive(Debug)]
pub enum WorkerCommand {
    InspectFile {
        seq: u64,
        path: PathBuf,
        options: CleanOptions,
    },
    InspectFolder {
        seq: u64,
        path: PathBuf,
    },
    CleanSingle {
        path: PathBuf,
        options: CleanOptions,
    },
    CleanFolder {
        dir: PathBuf,
        custom_base_dir: Option<PathBuf>,
        options: CleanOptions,
        cancel: Arc<AtomicBool>,
    },
}

/// Events streamed from the background worker thread back to the TUI.
#[derive(Debug)]
pub enum WorkerEvent {
    FileInspected {
        seq: u64,
        result: Result<InspectionReport, String>,
    },
    FolderInspected {
        seq: u64,
        result: Result<FolderInspectionSummary, String>,
    },
    CleanStarted {
        total: usize,
    },
    CleanProgress {
        processed: usize,
        total: usize,
        status: CleanFileStatus,
    },
    CleanFinished {
        summary: BatchSummary,
        reload_dir: PathBuf,
    },
    CleanError {
        error: String,
    },
}

pub struct WorkerHandle {
    pub tx: Sender<WorkerCommand>,
    pub rx: Receiver<WorkerEvent>,
}

/// Spawns the background worker thread for non-blocking inspection and cleaning.
pub fn spawn_worker() -> WorkerHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    let (evt_tx, evt_rx) = mpsc::channel::<WorkerEvent>();

    thread::Builder::new()
        .name("meta-cleaner-worker".to_string())
        .spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    WorkerCommand::InspectFile { seq, path, options } => {
                        let result = inspect_file(&path, &options).map_err(|e| e.to_string());
                        let _ = evt_tx.send(WorkerEvent::FileInspected { seq, result });
                    }
                    WorkerCommand::InspectFolder { seq, path } => {
                        let result = inspect_folder(&path).map_err(|e| e.to_string());
                        let _ = evt_tx.send(WorkerEvent::FolderInspected { seq, result });
                    }
                    WorkerCommand::CleanSingle { path, options } => {
                        let _ = evt_tx.send(WorkerEvent::CleanStarted { total: 1 });
                        let status = clean_single_file(&path, &options);
                        let mut summary = BatchSummary {
                            total: 1,
                            ..Default::default()
                        };
                        match &status {
                            CleanFileStatus::Cleaned { .. } => summary.cleaned = 1,
                            CleanFileStatus::Skipped { .. } => summary.skipped = 1,
                            CleanFileStatus::Failed { .. } => summary.failed = 1,
                        }
                        let _ = evt_tx.send(WorkerEvent::CleanProgress {
                            processed: 1,
                            total: 1,
                            status,
                        });
                        let reload_dir = path.parent().map(PathBuf::from).unwrap_or(path);
                        let _ = evt_tx.send(WorkerEvent::CleanFinished {
                            summary,
                            reload_dir,
                        });
                    }
                    WorkerCommand::CleanFolder {
                        dir,
                        custom_base_dir,
                        options,
                        cancel,
                    } => {
                        let _ = evt_tx.send(WorkerEvent::CleanStarted { total: 0 });
                        let res = clean_folder_with_progress(
                            &dir,
                            custom_base_dir.as_deref(),
                            &options,
                            &cancel,
                            |processed, total, status| {
                                let _ = evt_tx.send(WorkerEvent::CleanProgress {
                                    processed,
                                    total,
                                    status: status.clone(),
                                });
                            },
                        );
                        match res {
                            Ok((summary, _)) => {
                                let _ = evt_tx.send(WorkerEvent::CleanFinished {
                                    summary,
                                    reload_dir: dir,
                                });
                            }
                            Err(e) => {
                                let _ = evt_tx.send(WorkerEvent::CleanError {
                                    error: e.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        })
        .expect("Failed to spawn worker thread");

    WorkerHandle {
        tx: cmd_tx,
        rx: evt_rx,
    }
}
