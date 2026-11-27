pub mod app;
pub mod ui;
pub mod worker;

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::tui::app::{AppState, FocusPane, InputMode};
use crate::tui::worker::{WorkerCommand, spawn_worker};

/// Launches the interactive Ratatui application.
pub fn run_tui(startup_path: Option<PathBuf>, ascii_mode: bool) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;

    // Ensure terminal state is restored even if an unexpected panic occurs.
    let orig_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
        orig_hook(info);
    }));

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let worker = spawn_worker();
    let mut state = AppState::with_default_roots(startup_path, ascii_mode);

    if let Some(cmd) = state.request_inspection() {
        let _ = worker.tx.send(cmd);
    }

    let res = run_event_loop(&mut terminal, &mut state, &worker.tx, &worker.rx);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    res
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    tx: &std::sync::mpsc::Sender<WorkerCommand>,
    rx: &std::sync::mpsc::Receiver<crate::tui::worker::WorkerEvent>,
) -> io::Result<()> {
    loop {
        while let Ok(evt) = rx.try_recv() {
            state.apply_worker_event(evt);
        }

        terminal.draw(|frame| ui::render(frame, state))?;

        if state.should_quit {
            break;
        }

        if event::poll(Duration::from_millis(40))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if let Some(cmd) = handle_key_event(state, key) {
                        let _ = tx.send(cmd);
                    }
                }
                Event::Mouse(mouse) => {
                    let size = terminal.size()?;
                    if let Some(cmd) = handle_mouse_event(state, mouse, size.width, size.height) {
                        let _ = tx.send(cmd);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Processes a key event into state updates and an optional background worker command.
pub fn handle_key_event(state: &mut AppState, key: KeyEvent) -> Option<WorkerCommand> {
    // Ctrl+C cancels active batch or exits cleanly
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        if state.cleaning.running {
            state.cancel_cleaning();
            return None;
        }
        state.should_quit = true;
        return None;
    }

    match state.input_mode {
        InputMode::HelpModal => {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
            ) {
                state.input_mode = InputMode::Normal;
            }
            return None;
        }
        InputMode::FilterInput => {
            match key.code {
                KeyCode::Esc => {
                    state.input_buffer.clear();
                    state.tree.filter.clear();
                    state.input_mode = InputMode::Normal;
                    state.clamp_selection();
                    return state.request_inspection();
                }
                KeyCode::Enter => {
                    state.tree.filter = state.input_buffer.clone();
                    state.input_mode = InputMode::Normal;
                    state.clamp_selection();
                    return state.request_inspection();
                }
                KeyCode::Backspace => {
                    state.input_buffer.pop();
                    state.tree.filter = state.input_buffer.clone();
                    state.clamp_selection();
                }
                KeyCode::Char(c) => {
                    state.input_buffer.push(c);
                    state.tree.filter = state.input_buffer.clone();
                    state.clamp_selection();
                }
                _ => {}
            }
            return None;
        }
        InputMode::OutputDirInput => {
            match key.code {
                KeyCode::Esc => {
                    state.input_buffer.clear();
                    state.input_mode = InputMode::Normal;
                }
                KeyCode::Enter => {
                    let trimmed = state.input_buffer.trim().to_string();
                    if trimmed.is_empty() {
                        state.custom_output_dir = None;
                        state.status_message =
                            Some("Output directory reset to default (inside folder)".to_string());
                    } else {
                        let p = PathBuf::from(&trimmed);
                        state.custom_output_dir = Some(p.clone());
                        state.status_message =
                            Some(format!("Custom output dir: {}", p.display()));
                    }
                    state.input_buffer.clear();
                    state.input_mode = InputMode::Normal;
                }
                KeyCode::Backspace => {
                    state.input_buffer.pop();
                }
                KeyCode::Char(c) => {
                    state.input_buffer.push(c);
                }
                _ => {}
            }
            return None;
        }
        InputMode::Normal => {}
    }

    match key.code {
        KeyCode::Char('q') => {
            if state.cleaning.running {
                state.cancel_cleaning();
            } else {
                state.should_quit = true;
            }
            None
        }
        KeyCode::Esc => {
            state.cancel_cleaning();
            None
        }
        KeyCode::Up | KeyCode::Char('k') => state.move_up(1),
        KeyCode::Down | KeyCode::Char('j') => state.move_down(1),
        KeyCode::PageUp => {
            if state.focus == FocusPane::InspectorOrLog {
                state.scroll_right_pane_up(8);
                None
            } else {
                state.move_up(10)
            }
        }
        KeyCode::PageDown => {
            if state.focus == FocusPane::InspectorOrLog {
                state.scroll_right_pane_down(8);
                None
            } else {
                state.move_down(10)
            }
        }
        KeyCode::Right => state.expand_selected(),
        KeyCode::Enter => state.expand_or_toggle_selected(),
        KeyCode::Left => state.collapse_selected(),
        KeyCode::Char('c') => state.start_cleaning(),
        KeyCode::Char('o') => {
            state.input_buffer = state
                .custom_output_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            state.input_mode = InputMode::OutputDirInput;
            None
        }
        KeyCode::Char('h') => state.toggle_hidden(),
        KeyCode::Char('/') => {
            state.input_buffer = state.tree.filter.clone();
            state.input_mode = InputMode::FilterInput;
            None
        }
        KeyCode::Char('r') => state.toggle_orientation(),
        KeyCode::Char('i') => state.toggle_icc(),
        KeyCode::Char('~') => state.switch_to_home(),
        KeyCode::Char('\\') => state.switch_to_system_root(),
        KeyCode::Char('?') => {
            state.input_mode = InputMode::HelpModal;
            None
        }
        KeyCode::Tab => {
            state.focus = match state.focus {
                FocusPane::Tree => FocusPane::InspectorOrLog,
                FocusPane::InspectorOrLog => FocusPane::Tree,
            };
            None
        }
        _ => None,
    }
}

fn handle_mouse_event(
    state: &mut AppState,
    mouse: MouseEvent,
    term_width: u16,
    term_height: u16,
) -> Option<WorkerCommand> {
    if state.input_mode != InputMode::Normal {
        return None;
    }
    let tree_width = (term_width as usize * 55) / 100;
    let header_height = 3usize;
    let footer_start = term_height.saturating_sub(2) as usize;
    let col = mouse.column as usize;
    let row = mouse.row as usize;

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if row > header_height && row < footer_start {
                if col < tree_width {
                    state.focus = FocusPane::Tree;
                    let clicked_line = row - (header_height + 1);
                    let target_idx = state.tree_scroll + clicked_line;
                    if target_idx == state.selected_idx {
                        return state.expand_or_toggle_selected();
                    }
                    return state.select_index(target_idx);
                } else {
                    state.focus = FocusPane::InspectorOrLog;
                }
            }
            None
        }
        MouseEventKind::ScrollUp => {
            if col < tree_width {
                state.move_up(2)
            } else {
                state.scroll_right_pane_up(2);
                None
            }
        }
        MouseEventKind::ScrollDown => {
            if col < tree_width {
                state.move_down(2)
            } else {
                state.scroll_right_pane_down(2);
                None
            }
        }
        _ => None,
    }
}
