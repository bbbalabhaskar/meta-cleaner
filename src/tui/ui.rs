use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, List, ListItem, Paragraph, Wrap,
};

use crate::engine::types::{CleanFileStatus, MediaKind};
use crate::fs_tree::tree::NodeKind;
use crate::tui::app::{AppState, FocusPane, InputMode, InspectorContent};

struct GlyphSet {
    expanded: &'static str,
    collapsed: &'static str,
    leaf: &'static str,
    border: BorderType,
}

impl GlyphSet {
    fn for_mode(ascii: bool) -> Self {
        if ascii {
            Self {
                expanded: "[-]",
                collapsed: "[+]",
                leaf: " - ",
                border: BorderType::Plain,
            }
        } else {
            Self {
                expanded: "▾",
                collapsed: "▸",
                leaf: "•",
                border: BorderType::Rounded,
            }
        }
    }
}

pub fn render(frame: &mut Frame, state: &mut AppState) {
    let glyphs = GlyphSet::for_mode(state.ascii_mode);
    let area = frame.area();

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Header
            Constraint::Min(8),    // Split Main View
            Constraint::Length(2), // Footer / Input bar
        ])
        .split(area);

    render_header(frame, outer[0], state, &glyphs);

    let main_panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(55),
            Constraint::Percentage(45),
        ])
        .split(outer[1]);

    render_tree_pane(frame, main_panes[0], state, &glyphs);
    render_right_pane(frame, main_panes[1], state, &glyphs);
    render_footer(frame, outer[2], state);

    if state.input_mode == InputMode::HelpModal {
        render_help_modal(frame, area, &glyphs);
    }
}

fn render_header(frame: &mut Frame, area: Rect, state: &AppState, glyphs: &GlyphSet) {
    let selected_path = state
        .selected_row()
        .map(|r| r.path.display().to_string())
        .unwrap_or_else(|| "<none>".to_string());

    let mode_label = state.active_mode().label();
    let orient_badge = if state.options.auto_orientation {
        "[Orientation: Auto]"
    } else {
        "[Orientation: Off]"
    };
    let icc_badge = if state.options.preserve_icc {
        "[ICC: Keep]"
    } else {
        "[ICC: Strip]"
    };

    let line1 = Line::from(vec![
        Span::styled(
            " meta-cleaner ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  Mode: "),
        Span::styled(
            mode_label,
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(orient_badge, Style::default().fg(Color::Green)),
        Span::raw(" "),
        Span::styled(
            icc_badge,
            Style::default().fg(if state.options.preserve_icc {
                Color::Green
            } else {
                Color::Magenta
            }),
        ),
        if let Some(ref out_dir) = state.custom_output_dir {
            Span::styled(
                format!("  [Out: {}]", out_dir.display()),
                Style::default().fg(Color::LightCyan),
            )
        } else {
            Span::raw("")
        },
    ]);

    let line2 = Line::from(vec![
        Span::styled(" Path: ", Style::default().fg(Color::DarkGray)),
        Span::styled(selected_path, Style::default().fg(Color::White)),
    ]);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(glyphs.border)
        .border_style(Style::default().fg(Color::DarkGray));

    let para = Paragraph::new(vec![line1, line2]).block(block);
    frame.render_widget(para, area);
}

fn render_tree_pane(frame: &mut Frame, area: Rect, state: &mut AppState, glyphs: &GlyphSet) {
    let inner_height = area.height.saturating_sub(2) as usize;
    state.last_tree_area_height = inner_height.max(1);
    state.ensure_selection_visible();

    let rows = state.visible_rows();
    let start = state.tree_scroll.min(rows.len());
    let end = (start + inner_height.max(1)).min(rows.len());

    let mut items = Vec::with_capacity(end - start);
    for (offset, row) in rows[start..end].iter().enumerate() {
        let abs_idx = start + offset;
        let is_selected = abs_idx == state.selected_idx;

        let indent = "  ".repeat(row.depth);
        let arrow = match row.kind {
            NodeKind::Directory => {
                if row.expanded {
                    glyphs.expanded
                } else {
                    glyphs.collapsed
                }
            }
            _ => glyphs.leaf,
        };

        let (badge, badge_style, name_style) = match &row.kind {
            NodeKind::Directory => (
                "[DIR]",
                Style::default().fg(Color::Blue).add_modifier(Modifier::BOLD),
                Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
            NodeKind::File(MediaKind::Image) => (
                "[IMG]",
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                Style::default().fg(Color::White),
            ),
            NodeKind::File(MediaKind::Video) => (
                "[VID]",
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                Style::default().fg(Color::White),
            ),
            NodeKind::File(MediaKind::Unsupported) => (
                "[SKIP]",
                Style::default().fg(Color::DarkGray),
                Style::default().fg(Color::DarkGray),
            ),
            NodeKind::SymlinkLoop => (
                "[LOOP]",
                Style::default().fg(Color::Red),
                Style::default().fg(Color::Red),
            ),
            NodeKind::Error(_) => (
                "[ERR]",
                Style::default().fg(Color::Red),
                Style::default().fg(Color::Red),
            ),
        };

        let size_str = row
            .size_bytes
            .map(format_size)
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();

        let err_suffix = row
            .error
            .as_ref()
            .map(|e| format!(" - {e}"))
            .unwrap_or_default();

        let mut line = Line::from(vec![
            Span::raw(format!(" {indent}{arrow} ")),
            Span::styled(badge, badge_style),
            Span::raw(" "),
            Span::styled(row.name.clone(), name_style),
            Span::styled(size_str, Style::default().fg(Color::DarkGray)),
            Span::styled(err_suffix, Style::default().fg(Color::Red)),
        ]);

        if is_selected {
            line = line.patch_style(
                Style::default()
                    .bg(Color::Rgb(35, 55, 85))
                    .add_modifier(Modifier::BOLD),
            );
        }

        items.push(ListItem::new(line));
    }

    let filter_tag = if state.tree.filter.is_empty() {
        String::new()
    } else {
        format!(" [Filter: {}]", state.tree.filter)
    };
    let hidden_tag = if state.tree.show_hidden {
        " [Hidden: On]"
    } else {
        ""
    };
    let title = format!(" Explorer ({} items){}{} ", rows.len(), filter_tag, hidden_tag);

    let border_color = if state.focus == FocusPane::Tree {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(glyphs.border)
        .border_style(Style::default().fg(border_color));

    let list = List::new(items).block(block);
    frame.render_widget(list, area);
}

fn render_right_pane(frame: &mut Frame, area: Rect, state: &AppState, glyphs: &GlyphSet) {
    let border_color = if state.focus == FocusPane::InspectorOrLog {
        Color::Cyan
    } else {
        Color::DarkGray
    };

    if state.cleaning.visible {
        render_cleaning_panel(frame, area, state, glyphs, border_color);
        return;
    }

    let block = Block::default()
        .title(" Live Inspector ")
        .borders(Borders::ALL)
        .border_type(glyphs.border)
        .border_style(Style::default().fg(border_color));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    match &state.inspector {
        InspectorContent::Empty => {
            lines.push(Line::from(Span::styled(
                "Select a file or folder to inspect metadata.",
                Style::default().fg(Color::DarkGray),
            )));
        }
        InspectorContent::Loading => {
            lines.push(Line::from(Span::styled(
                "Inspecting headers...",
                Style::default().fg(Color::Yellow),
            )));
        }
        InspectorContent::Error(err) => {
            lines.push(Line::from(Span::styled(
                format!("Inspection error: {err}"),
                Style::default().fg(Color::Red),
            )));
        }
        InspectorContent::Folder(summary) => {
            lines.push(Line::from(vec![
                Span::styled("Folder: ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    summary.path.display().to_string(),
                    Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::from(Span::styled(
                "Mode: Non-recursive (direct children only)",
                Style::default().fg(Color::Yellow),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("Supported Images : "),
                Span::styled(
                    summary.supported_images.to_string(),
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::raw("Supported Videos : "),
                Span::styled(
                    summary.supported_videos.to_string(),
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::raw("Skipped Files    : "),
                Span::styled(
                    summary.skipped_files.to_string(),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::raw("Skipped Subdirs  : "),
                Span::styled(
                    summary.skipped_subdirs.to_string(),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::raw("Total Direct Size: "),
                Span::raw(format_size(summary.total_bytes)),
            ]));
            lines.push(Line::from(""));
            let base = state
                .custom_output_dir
                .as_deref()
                .unwrap_or(&summary.path);
            lines.push(Line::from(Span::styled(
                format!("Output target: {}/cleaned_<YYYYMMDDHHMMSS>/", base.display()),
                Style::default().fg(Color::LightCyan),
            )));
            lines.push(Line::from(Span::styled(
                "Press 'c' to clean supported files, 'o' to set custom output dir.",
                Style::default().fg(Color::DarkGray),
            )));
        }
        InspectorContent::File(report) => {
            lines.push(Line::from(vec![
                Span::styled("Format : ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    report.format.label(),
                    Style::default()
                        .fg(if report.format.is_supported() {
                            Color::Green
                        } else {
                            Color::Yellow
                        })
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Size   : ", Style::default().fg(Color::DarkGray)),
                Span::raw(format_size(report.size_bytes)),
            ]));
            if let Some(orient) = report.orientation {
                let orient_action = if state.options.auto_orientation && orient != 1 {
                    "Auto-rotate pixels upright & strip tag"
                } else {
                    "Strip orientation tag"
                };
                lines.push(Line::from(vec![
                    Span::styled("EXIF Orientation: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{orient} ({orient_action})"),
                        Style::default().fg(Color::Yellow),
                    ),
                ]));
            }
            if report.has_icc_profile {
                lines.push(Line::from(vec![
                    Span::styled("ICC Profile: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        if state.options.preserve_icc {
                            "Present (Preserved)"
                        } else {
                            "Present (Will Strip)"
                        },
                        Style::default().fg(if state.options.preserve_icc {
                            Color::Green
                        } else {
                            Color::Magenta
                        }),
                    ),
                ]));
            }
            if let Some(ref note) = report.note {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    note.clone(),
                    Style::default().fg(Color::Yellow),
                )));
            }
            lines.push(Line::from(""));
            if report.tags.is_empty() && report.format.is_supported() {
                lines.push(Line::from(Span::styled(
                    "No identifying metadata detected (file is already clean).",
                    Style::default().fg(Color::Green),
                )));
            } else if !report.tags.is_empty() {
                lines.push(Line::from(Span::styled(
                    format!("Metadata Preview ({} items):", report.tags.len()),
                    Style::default().add_modifier(Modifier::BOLD),
                )));
                for tag in &report.tags {
                    let action_span = if tag.will_strip {
                        Span::styled("[STRIP] ", Style::default().fg(Color::Red))
                    } else {
                        Span::styled("[KEEP]  ", Style::default().fg(Color::Green))
                    };
                    lines.push(Line::from(vec![
                        action_span,
                        Span::styled(
                            format!("[{}] {}: ", tag.category, tag.name),
                            Style::default().fg(Color::Cyan),
                        ),
                        Span::raw(tag.value_preview.clone()),
                    ]));
                }
            }
        }
    }

    let scroll = state
        .inspector_scroll
        .min(lines.len().saturating_sub(1)) as u16;
    let para = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    frame.render_widget(para, inner);
}

fn render_cleaning_panel(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    glyphs: &GlyphSet,
    border_color: Color,
) {
    let title = if state.cleaning.running {
        " Cleaning Progress (Esc to Cancel) "
    } else {
        " Cleaning Results (Esc to Close) "
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(glyphs.border)
        .border_style(Style::default().fg(border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // Gauge
            Constraint::Length(2), // Counters + output dir
            Constraint::Min(3),    // Scrollable status log
        ])
        .split(inner);

    let ratio = if state.cleaning.total > 0 {
        (state.cleaning.processed as f64 / state.cleaning.total as f64).clamp(0.0, 1.0)
    } else if state.cleaning.running {
        0.0
    } else {
        1.0
    };
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(Color::Cyan).bg(Color::DarkGray))
        .ratio(ratio)
        .label(format!("{} / {}", state.cleaning.processed, state.cleaning.total));
    frame.render_widget(gauge, sections[0]);

    let counters = Line::from(vec![
        Span::styled(
            format!("Cleaned: {}  ", state.cleaning.cleaned),
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("Skipped: {}  ", state.cleaning.skipped),
            Style::default().fg(Color::Yellow),
        ),
        Span::styled(
            format!("Failed: {}  ", state.cleaning.failed),
            Style::default().fg(Color::Red),
        ),
        if state.cleaning.cancelled {
            Span::styled("[CANCELLED]", Style::default().fg(Color::Red))
        } else {
            Span::raw("")
        },
    ]);
    let out_line = state
        .cleaning
        .output_dir
        .as_ref()
        .map(|p| Line::from(Span::styled(format!("Output: {}", p.display()), Style::default().fg(Color::LightCyan))))
        .unwrap_or_else(|| Line::from(""));
    frame.render_widget(Paragraph::new(vec![counters, out_line]), sections[1]);

    let log_height = sections[2].height as usize;
    let total_logs = state.cleaning.logs.len();
    let start = state.cleaning.log_scroll.min(total_logs);
    let end = (start + log_height.max(1)).min(total_logs);

    let log_items: Vec<ListItem> = state.cleaning.logs[start..end]
        .iter()
        .map(|entry| match entry {
            CleanFileStatus::Cleaned {
                source,
                bytes_before,
                bytes_after,
                stripped_items,
                ..
            } => {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| source.display().to_string());
                ListItem::new(Line::from(vec![
                    Span::styled("[CLEANED] ", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                    Span::raw(format!(
                        "{name} ({} -> {}, {stripped_items} stripped)",
                        format_size(*bytes_before),
                        format_size(*bytes_after)
                    )),
                ]))
            }
            CleanFileStatus::Skipped { source, reason } => {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| source.display().to_string());
                ListItem::new(Line::from(vec![
                    Span::styled("[SKIPPED] ", Style::default().fg(Color::Yellow)),
                    Span::raw(format!("{name} - {reason}")),
                ]))
            }
            CleanFileStatus::Failed { source, error } => {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| source.display().to_string());
                ListItem::new(Line::from(vec![
                    Span::styled("[FAILED]  ", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                    Span::raw(format!("{name} - {error}")),
                ]))
            }
        })
        .collect();

    frame.render_widget(List::new(log_items), sections[2]);
}

fn render_footer(frame: &mut Frame, area: Rect, state: &AppState) {
    let content = match state.input_mode {
        InputMode::FilterInput => vec![
            Line::from(vec![
                Span::styled(
                    " Filter (/): ",
                    Style::default().fg(Color::Black).bg(Color::Yellow),
                ),
                Span::raw(format!(" {}_", state.input_buffer)),
                Span::styled(
                    "   (Enter apply, Esc clear)",
                    Style::default().fg(Color::DarkGray),
                ),
            ]),
        ],
        InputMode::OutputDirInput => vec![
            Line::from(vec![
                Span::styled(
                    " Custom Output Dir: ",
                    Style::default().fg(Color::Black).bg(Color::Cyan),
                ),
                Span::raw(format!(" {}_", state.input_buffer)),
                Span::styled(
                    "   (Enter confirm, empty resets default, Esc cancel)",
                    Style::default().fg(Color::DarkGray),
                ),
            ]),
        ],
        InputMode::Normal | InputMode::HelpModal => {
            let status = state
                .status_message
                .as_deref()
                .unwrap_or("Ready - originals are strictly read-only.");
            vec![
                Line::from(Span::styled(
                    format!(" {status}"),
                    Style::default().fg(Color::Gray),
                )),
                Line::from(Span::styled(
                    " [j/k] Nav  [Enter/Right] Expand  [Left] Collapse  [c] Clean  [o] OutDir  [h] Hidden  [/] Filter  [r] Orient  [i] ICC  [?] Help  [q] Quit",
                    Style::default().fg(Color::DarkGray),
                )),
            ]
        }
    };

    frame.render_widget(Paragraph::new(content), area);
}

fn render_help_modal(frame: &mut Frame, area: Rect, glyphs: &GlyphSet) {
    let w = area.width.min(72);
    let h = area.height.min(22);
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    };

    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(" meta-cleaner Help (? or Esc to close) ")
        .borders(Borders::ALL)
        .border_type(glyphs.border)
        .border_style(Style::default().fg(Color::Cyan));

    let help_lines = vec![
        Line::from(Span::styled(
            "Navigation & Tree:",
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        )),
        Line::from("  Up/Down or j/k    Move selection (Mouse click & wheel supported)"),
        Line::from("  Right/Enter       Expand or collapse directory"),
        Line::from("  Left              Collapse directory or jump to parent"),
        Line::from("  h                 Toggle hidden files"),
        Line::from("  /                 Incremental filename filter"),
        Line::from("  ~ / \\             Jump to Home (~) / System Root (/ or Drives)"),
        Line::from("  Tab / PgUp / PgDn Switch pane focus / scroll inspector or log"),
        Line::from(""),
        Line::from(Span::styled(
            "Cleaning & Privacy Options:",
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        )),
        Line::from("  c                 Clean selected file (Single Mode) or folder (Batch Mode)"),
        Line::from("  o                 Set custom base output directory for Folder Mode"),
        Line::from("  r                 Toggle Auto-Apply EXIF Orientation (Default: ON)"),
        Line::from("  i                 Toggle Preserve ICC Color Profiles (Default: ON)"),
        Line::from("  Esc / Ctrl+C      Cancel active cleaning batch (leaves zero partial files)"),
        Line::from(""),
        Line::from(Span::styled(
            "Safety & Supported Formats (100% Pure Rust):",
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        )),
        Line::from("  Images : JPEG, PNG, WebP, GIF, TIFF, BMP (HEIC/AVIF/RAW safely skipped)"),
        Line::from("  Videos : MP4, M4V, MOV, MKV, WebM, AVI (FLV/3GP/MTS safely skipped)"),
    ];

    let para = Paragraph::new(help_lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(para, popup);
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
