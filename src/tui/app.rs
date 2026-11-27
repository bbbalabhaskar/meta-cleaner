use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::engine::FolderInspectionSummary;
use crate::engine::types::{CleanFileStatus, CleanOptions, InspectionReport};
use crate::fs_tree::roots::{RootEntry, default_startup_roots, home_root_entry, system_root_entries};
use crate::fs_tree::tree::{FileTree, NodeKind, VisibleRow};
use crate::tui::worker::{WorkerCommand, WorkerEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMode {
    SingleFile,
    Folder,
    None,
}

impl ActiveMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::SingleFile => "Single File",
            Self::Folder => "Folder",
            Self::None => "None",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    FilterInput,
    OutputDirInput,
    HelpModal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Tree,
    InspectorOrLog,
}

#[derive(Debug, Clone)]
pub enum InspectorContent {
    Empty,
    Loading,
    File(InspectionReport),
    Folder(FolderInspectionSummary),
    Error(String),
}

#[derive(Debug, Clone, Default)]
pub struct CleaningPanelState {
    pub visible: bool,
    pub running: bool,
    pub processed: usize,
    pub total: usize,
    pub cleaned: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub output_dir: Option<PathBuf>,
    pub logs: Vec<CleanFileStatus>,
    pub log_scroll: usize,
    pub error_banner: Option<String>,
}

/// Pure application state and reducer for the TUI (unit-testable without a terminal).
pub struct AppState {
    pub tree: FileTree,
    pub selected_idx: usize,
    pub tree_scroll: usize,
    pub inspector_scroll: usize,
    pub options: CleanOptions,
    pub custom_output_dir: Option<PathBuf>,
    pub input_mode: InputMode,
    pub input_buffer: String,
    pub focus: FocusPane,
    pub ascii_mode: bool,
    pub inspector: InspectorContent,
    pub inspect_seq: u64,
    pub cleaning: CleaningPanelState,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub status_message: Option<String>,
    pub should_quit: bool,
    pub last_tree_area_height: usize,
}

impl AppState {
    pub fn new(roots: Vec<RootEntry>, ascii_mode: bool) -> Self {
        let tree = FileTree::from_roots(roots);
        Self {
            tree,
            selected_idx: 0,
            tree_scroll: 0,
            inspector_scroll: 0,
            options: CleanOptions::default(),
            custom_output_dir: None,
            input_mode: InputMode::Normal,
            input_buffer: String::new(),
            focus: FocusPane::Tree,
            ascii_mode,
            inspector: InspectorContent::Empty,
            inspect_seq: 0,
            cleaning: CleaningPanelState::default(),
            cancel_flag: None,
            status_message: None,
            should_quit: false,
            last_tree_area_height: 20,
        }
    }

    pub fn with_default_roots(startup_path: Option<PathBuf>, ascii_mode: bool) -> Self {
        let roots = match startup_path {
            Some(p) if p.is_dir() => vec![RootEntry {
                label: p.display().to_string(),
                path: p,
            }],
            _ => default_startup_roots(),
        };
        Self::new(roots, ascii_mode)
    }

    pub fn visible_rows(&self) -> Vec<VisibleRow> {
        self.tree.visible_rows()
    }

    pub fn selected_row(&self) -> Option<VisibleRow> {
        let rows = self.visible_rows();
        rows.get(self.selected_idx).cloned()
    }

    pub fn active_mode(&self) -> ActiveMode {
        match self.selected_row() {
            Some(row) => match row.kind {
                NodeKind::Directory => ActiveMode::Folder,
                NodeKind::File(_) => ActiveMode::SingleFile,
                NodeKind::SymlinkLoop | NodeKind::Error(_) => ActiveMode::None,
            },
            None => ActiveMode::None,
        }
    }

    pub fn clamp_selection(&mut self) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.selected_idx = 0;
            self.tree_scroll = 0;
        } else if self.selected_idx >= len {
            self.selected_idx = len - 1;
        }
        self.ensure_selection_visible();
    }

    pub fn ensure_selection_visible(&mut self) {
        let h = self.last_tree_area_height.max(1);
        if self.selected_idx < self.tree_scroll {
            self.tree_scroll = self.selected_idx;
        } else if self.selected_idx >= self.tree_scroll + h {
            self.tree_scroll = self.selected_idx + 1 - h;
        }
    }

    pub fn move_up(&mut self, steps: usize) -> Option<WorkerCommand> {
        if self.selected_idx > 0 {
            self.selected_idx = self.selected_idx.saturating_sub(steps);
            self.ensure_selection_visible();
            self.inspector_scroll = 0;
            return self.request_inspection();
        }
        None
    }

    pub fn move_down(&mut self, steps: usize) -> Option<WorkerCommand> {
        let len = self.visible_rows().len();
        if len > 0 && self.selected_idx + 1 < len {
            self.selected_idx = (self.selected_idx + steps).min(len - 1);
            self.ensure_selection_visible();
            self.inspector_scroll = 0;
            return self.request_inspection();
        }
        None
    }

    pub fn select_index(&mut self, idx: usize) -> Option<WorkerCommand> {
        let len = self.visible_rows().len();
        if idx < len {
            self.selected_idx = idx;
            self.ensure_selection_visible();
            self.inspector_scroll = 0;
            return self.request_inspection();
        }
        None
    }

    pub fn expand_or_toggle_selected(&mut self) -> Option<WorkerCommand> {
        let row = self.selected_row()?;
        if matches!(row.kind, NodeKind::Directory) {
            if row.expanded {
                self.tree.collapse(&row.indices);
            } else {
                self.tree.expand(&row.indices);
            }
            self.clamp_selection();
            return self.request_inspection();
        }
        None
    }

    pub fn expand_selected(&mut self) -> Option<WorkerCommand> {
        let row = self.selected_row()?;
        if matches!(row.kind, NodeKind::Directory) && !row.expanded {
            self.tree.expand(&row.indices);
            self.clamp_selection();
            return self.request_inspection();
        }
        None
    }

    pub fn collapse_selected(&mut self) -> Option<WorkerCommand> {
        let row = self.selected_row()?;
        if matches!(row.kind, NodeKind::Directory) && row.expanded {
            self.tree.collapse(&row.indices);
            self.clamp_selection();
            return self.request_inspection();
        }
        // If on a child item or collapsed dir, jump to parent directory
        if row.indices.len() > 1 {
            let parent_indices = &row.indices[..row.indices.len() - 1];
            let rows = self.visible_rows();
            if let Some(pos) = rows.iter().position(|r| r.indices == parent_indices) {
                self.selected_idx = pos;
                self.ensure_selection_visible();
                return self.request_inspection();
            }
        }
        None
    }

    pub fn toggle_hidden(&mut self) -> Option<WorkerCommand> {
        self.tree.show_hidden = !self.tree.show_hidden;
        self.clamp_selection();
        self.status_message = Some(if self.tree.show_hidden {
            "Hidden files: shown".to_string()
        } else {
            "Hidden files: hidden".to_string()
        });
        self.request_inspection()
    }

    pub fn toggle_orientation(&mut self) -> Option<WorkerCommand> {
        self.options.auto_orientation = !self.options.auto_orientation;
        self.status_message = Some(if self.options.auto_orientation {
            "EXIF Orientation: Auto-Apply ON".to_string()
        } else {
            "EXIF Orientation: OFF (Raw Strip)".to_string()
        });
        self.request_inspection()
    }

    pub fn toggle_icc(&mut self) -> Option<WorkerCommand> {
        self.options.preserve_icc = !self.options.preserve_icc;
        self.status_message = Some(if self.options.preserve_icc {
            "ICC Color Profile: Keep ON".to_string()
        } else {
            "ICC Color Profile: Strip (Strict 100%)".to_string()
        });
        self.request_inspection()
    }

    pub fn switch_to_system_root(&mut self) -> Option<WorkerCommand> {
        self.tree.set_roots(system_root_entries());
        self.selected_idx = 0;
        self.tree_scroll = 0;
        self.status_message = Some("Switched to system root".to_string());
        self.request_inspection()
    }

    pub fn switch_to_home(&mut self) -> Option<WorkerCommand> {
        if let Some(home) = home_root_entry() {
            self.tree.set_roots(vec![home]);
            self.selected_idx = 0;
            self.tree_scroll = 0;
            self.status_message = Some("Switched to home directory (~)".to_string());
            return self.request_inspection();
        }
        None
    }

    pub fn request_inspection(&mut self) -> Option<WorkerCommand> {
        let Some(row) = self.selected_row() else {
            self.inspector = InspectorContent::Empty;
            return None;
        };
        self.inspect_seq = self.inspect_seq.wrapping_add(1);
        match row.kind {
            NodeKind::File(_) => {
                self.inspector = InspectorContent::Loading;
                Some(WorkerCommand::InspectFile {
                    seq: self.inspect_seq,
                    path: row.path,
                    options: self.options,
                })
            }
            NodeKind::Directory => {
                self.inspector = InspectorContent::Loading;
                Some(WorkerCommand::InspectFolder {
                    seq: self.inspect_seq,
                    path: row.path,
                })
            }
            NodeKind::SymlinkLoop | NodeKind::Error(_) => {
                self.inspector = InspectorContent::Error(
                    row.error
                        .unwrap_or_else(|| "Entry cannot be inspected".to_string()),
                );
                None
            }
        }
    }

    pub fn start_cleaning(&mut self) -> Option<WorkerCommand> {
        if self.cleaning.running {
            self.status_message = Some("Cleaning already in progress (Esc to cancel)".to_string());
            return None;
        }
        let row = self.selected_row()?;
        match row.kind {
            NodeKind::File(_) => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.cancel_flag = Some(cancel);
                self.cleaning = CleaningPanelState {
                    visible: true,
                    running: true,
                    total: 1,
                    ..Default::default()
                };
                Some(WorkerCommand::CleanSingle {
                    path: row.path,
                    options: self.options,
                })
            }
            NodeKind::Directory => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.cancel_flag = Some(cancel.clone());
                self.cleaning = CleaningPanelState {
                    visible: true,
                    running: true,
                    ..Default::default()
                };
                Some(WorkerCommand::CleanFolder {
                    dir: row.path,
                    custom_base_dir: self.custom_output_dir.clone(),
                    options: self.options,
                    cancel,
                })
            }
            NodeKind::SymlinkLoop | NodeKind::Error(_) => {
                self.status_message = Some("Cannot clean selected entry".to_string());
                None
            }
        }
    }

    pub fn cancel_cleaning(&mut self) {
        if self.cleaning.running {
            if let Some(ref flag) = self.cancel_flag {
                flag.store(true, Ordering::Relaxed);
            }
            self.status_message = Some("Cancelling batch operation...".to_string());
        } else if self.cleaning.visible {
            self.cleaning.visible = false;
        }
    }

    pub fn apply_worker_event(&mut self, evt: WorkerEvent) {
        match evt {
            WorkerEvent::FileInspected { seq, result } => {
                if seq == self.inspect_seq {
                    self.inspector = match result {
                        Ok(report) => InspectorContent::File(report),
                        Err(err) => InspectorContent::Error(err),
                    };
                }
            }
            WorkerEvent::FolderInspected { seq, result } => {
                if seq == self.inspect_seq {
                    self.inspector = match result {
                        Ok(summary) => InspectorContent::Folder(summary),
                        Err(err) => InspectorContent::Error(err),
                    };
                }
            }
            WorkerEvent::CleanStarted { total } => {
                self.cleaning.visible = true;
                self.cleaning.running = true;
                self.cleaning.total = total;
            }
            WorkerEvent::CleanProgress {
                processed,
                total,
                status,
            } => {
                self.cleaning.processed = processed;
                self.cleaning.total = total;
                match &status {
                    CleanFileStatus::Cleaned { .. } => self.cleaning.cleaned += 1,
                    CleanFileStatus::Skipped { .. } => self.cleaning.skipped += 1,
                    CleanFileStatus::Failed { .. } => self.cleaning.failed += 1,
                }
                self.cleaning.logs.push(status);
                // Keep auto-scrolling log to newest items unless scrolled up manually
                let visible_log_lines = 10usize;
                if self.cleaning.logs.len() > visible_log_lines {
                    self.cleaning.log_scroll = self.cleaning.logs.len() - visible_log_lines;
                }
            }
            WorkerEvent::CleanFinished {
                summary,
                reload_dir,
            } => {
                self.cleaning.running = false;
                self.cleaning.cancelled = summary.cancelled;
                self.cleaning.output_dir = summary.output_dir;
                self.cancel_flag = None;
                self.reload_matching_dir(&reload_dir);
                self.status_message = Some(if summary.cancelled {
                    format!(
                        "Cancelled: {} cleaned, {} skipped, {} failed",
                        summary.cleaned, summary.skipped, summary.failed
                    )
                } else {
                    format!(
                        "Done: {} cleaned, {} skipped, {} failed",
                        summary.cleaned, summary.skipped, summary.failed
                    )
                });
            }
            WorkerEvent::CleanError { error } => {
                self.cleaning.running = false;
                self.cleaning.error_banner = Some(error.clone());
                self.cancel_flag = None;
                self.status_message = Some(format!("Cleaning failed: {error}"));
            }
        }
    }

    fn reload_matching_dir(&mut self, dir: &PathBuf) {
        let rows = self.visible_rows();
        if let Some(row) = rows.iter().find(|r| &r.path == dir && r.expanded) {
            let idx = row.indices.clone();
            self.tree.reload_dir(&idx);
            self.clamp_selection();
        }
    }

    pub fn scroll_right_pane_down(&mut self, lines: usize) {
        if self.cleaning.visible {
            let max_scroll = self.cleaning.logs.len().saturating_sub(1);
            self.cleaning.log_scroll = (self.cleaning.log_scroll + lines).min(max_scroll);
        } else {
            self.inspector_scroll = self.inspector_scroll.saturating_add(lines);
        }
    }

    pub fn scroll_right_pane_up(&mut self, lines: usize) {
        if self.cleaning.visible {
            self.cleaning.log_scroll = self.cleaning.log_scroll.saturating_sub(lines);
        } else {
            self.inspector_scroll = self.inspector_scroll.saturating_sub(lines);
        }
    }
}
