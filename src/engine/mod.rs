pub mod atomic;
pub mod detect;
pub mod images;
pub mod naming;
pub mod types;
pub mod videos;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::engine::atomic::{read_readonly, write_atomic};
use crate::engine::detect::detect_format_from_bytes;
use crate::engine::images::bmp::BmpHandler;
use crate::engine::images::gif::GifHandler;
use crate::engine::images::jpeg::JpegHandler;
use crate::engine::images::png::PngHandler;
use crate::engine::images::tiff::TiffHandler;
use crate::engine::images::webp::WebpHandler;
use crate::engine::naming::{collect_direct_children, next_batch_output_dir, next_single_file_output};
use crate::engine::types::{
    BatchSummary, CleanFileStatus, CleanOptions, CleanOutput, Cleaner, EngineError,
    InspectionReport, Inspector, MediaFormat, MediaKind, MetadataTagPreview,
};
use crate::engine::videos::avi::AviHandler;
use crate::engine::videos::ebml::EbmlHandler;
use crate::engine::videos::isobmff::IsobmffHandler;

/// High-level inspection of a single file (strictly read-only).
pub fn inspect_file(path: &Path, options: &CleanOptions) -> Result<InspectionReport, EngineError> {
    let meta = fs::metadata(path)?;
    let data = read_readonly(path)?;
    let format = detect_format_from_bytes(&data, path);

    let (orientation, has_icc_profile, tags, note) = match &format {
        MediaFormat::Jpeg => {
            let (orient, icc, tags) = JpegHandler::inspect_details(&data, options)?;
            (orient, icc, tags, None)
        }
        MediaFormat::Png => {
            let (orient, icc, tags) = PngHandler::inspect_details(&data, options)?;
            (orient, icc, tags, None)
        }
        MediaFormat::Webp => {
            let (orient, icc, tags) = WebpHandler::inspect_details(&data, options)?;
            (orient, icc, tags, None)
        }
        MediaFormat::Gif => (None, false, GifHandler.inspect(&data, options)?, None),
        MediaFormat::Tiff => {
            let (orient, icc, tags) = TiffHandler::inspect_details(&data, options)?;
            (orient, icc, tags, None)
        }
        MediaFormat::Bmp => {
            let (icc, tags) = BmpHandler::inspect_details(&data, options)?;
            (None, icc, tags, None)
        }
        MediaFormat::Mp4 | MediaFormat::M4v | MediaFormat::Mov => {
            (None, false, IsobmffHandler.inspect(&data, options)?, None)
        }
        MediaFormat::Mkv | MediaFormat::Webm => {
            (None, false, EbmlHandler.inspect(&data, options)?, None)
        }
        MediaFormat::Avi => (None, false, AviHandler.inspect(&data, options)?, None),
        MediaFormat::Unsupported(_) => (
            None,
            false,
            Vec::new(),
            Some("Format skipped safely in pure-Rust mode (no modification).".to_string()),
        ),
    };

    Ok(InspectionReport {
        path: path.to_path_buf(),
        size_bytes: meta.len(),
        format,
        orientation,
        has_icc_profile,
        tags,
        note,
    })
}

/// Summary breakdown for a selected directory (non-recursive direct children only).
#[derive(Debug, Clone, Default)]
pub struct FolderInspectionSummary {
    pub path: PathBuf,
    pub total_files: usize,
    pub supported_images: usize,
    pub supported_videos: usize,
    pub skipped_files: usize,
    pub skipped_subdirs: usize,
    pub total_bytes: u64,
}

/// Inspects direct children of `dir` without recursing into subdirectories or `cleaned_*` folders.
pub fn inspect_folder(dir: &Path) -> Result<FolderInspectionSummary, EngineError> {
    let (files, subdirs) = collect_direct_children(dir)?;
    let mut summary = FolderInspectionSummary {
        path: dir.to_path_buf(),
        total_files: files.len(),
        skipped_subdirs: subdirs.len(),
        ..Default::default()
    };

    for file in files {
        if let Ok(meta) = fs::metadata(&file) {
            summary.total_bytes = summary.total_bytes.saturating_add(meta.len());
        }
        match detect::detect_format_from_path(&file) {
            Ok(fmt) => match fmt.kind() {
                MediaKind::Image => summary.supported_images += 1,
                MediaKind::Video => summary.supported_videos += 1,
                MediaKind::Unsupported => summary.skipped_files += 1,
            },
            Err(_) => summary.skipped_files += 1,
        }
    }

    Ok(summary)
}

/// Dispatches byte-level cleaning to the format-specific `Cleaner`.
pub fn clean_bytes_for_format(
    data: &[u8],
    format: &MediaFormat,
    options: &CleanOptions,
) -> Result<CleanOutput, EngineError> {
    match format {
        MediaFormat::Jpeg => JpegHandler.clean(data, options),
        MediaFormat::Png => PngHandler.clean(data, options),
        MediaFormat::Webp => WebpHandler.clean(data, options),
        MediaFormat::Gif => GifHandler.clean(data, options),
        MediaFormat::Tiff => TiffHandler.clean(data, options),
        MediaFormat::Bmp => BmpHandler.clean(data, options),
        MediaFormat::Mp4 | MediaFormat::M4v | MediaFormat::Mov => IsobmffHandler.clean(data, options),
        MediaFormat::Mkv | MediaFormat::Webm => EbmlHandler.clean(data, options),
        MediaFormat::Avi => AviHandler.clean(data, options),
        MediaFormat::Unsupported(_) => Err(EngineError::Unsupported(format.label())),
    }
}

/// Cleans a single file, writing the cleaned copy next to the original (`<stem>_cleaned.<ext>`).
/// Original file is opened strictly read-only and never modified.
pub fn clean_single_file(source: &Path, options: &CleanOptions) -> CleanFileStatus {
    let data = match read_readonly(source) {
        Ok(d) => d,
        Err(e) => {
            return CleanFileStatus::Failed {
                source: source.to_path_buf(),
                error: e.to_string(),
            };
        }
    };
    let bytes_before = data.len() as u64;
    let format = detect_format_from_bytes(&data, source);
    if !format.is_supported() {
        return CleanFileStatus::Skipped {
            source: source.to_path_buf(),
            reason: format!("Unsupported format: {}", format.label()),
        };
    }

    let cleaned = match clean_bytes_for_format(&data, &format, options) {
        Ok(out) => out,
        Err(e) => {
            return CleanFileStatus::Failed {
                source: source.to_path_buf(),
                error: e.to_string(),
            };
        }
    };

    let dest = match next_single_file_output(source) {
        Ok(p) => p,
        Err(e) => {
            return CleanFileStatus::Failed {
                source: source.to_path_buf(),
                error: e.to_string(),
            };
        }
    };

    if let Err(e) = write_atomic(&dest, &cleaned.bytes) {
        return CleanFileStatus::Failed {
            source: source.to_path_buf(),
            error: e.to_string(),
        };
    }

    CleanFileStatus::Cleaned {
        source: source.to_path_buf(),
        output: dest,
        format,
        bytes_before,
        bytes_after: cleaned.bytes.len() as u64,
        stripped_items: cleaned.stripped_items,
    }
}

/// Cleans direct child files inside `source_dir` (non-recursive), saving cleaned supported files
/// into `<base_dir>/cleaned_<YYYYMMDDHHMMSS>/` (where `base_dir` defaults to `source_dir`).
/// Calls `on_progress(processed, total, status)` after each item.
pub fn clean_folder_with_progress<F>(
    source_dir: &Path,
    custom_base_dir: Option<&Path>,
    options: &CleanOptions,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<(BatchSummary, Vec<CleanFileStatus>), EngineError>
where
    F: FnMut(usize, usize, &CleanFileStatus),
{
    let (files, subdirs) = collect_direct_children(source_dir)?;
    let total = files.len() + subdirs.len();
    let base_dir = custom_base_dir.unwrap_or(source_dir);
    let output_dir = next_batch_output_dir(base_dir);

    let mut summary = BatchSummary {
        total,
        output_dir: Some(output_dir.clone()),
        ..Default::default()
    };
    let mut statuses = Vec::with_capacity(total);
    let mut output_dir_created = false;
    let mut processed = 0usize;

    for subdir in subdirs {
        if cancel_flag.load(Ordering::Relaxed) {
            summary.cancelled = true;
            break;
        }
        let status = CleanFileStatus::Skipped {
            source: subdir,
            reason: "Subdirectory skipped (non-recursive mode)".to_string(),
        };
        summary.skipped += 1;
        processed += 1;
        on_progress(processed, total, &status);
        statuses.push(status);
    }

    for file in files {
        if cancel_flag.load(Ordering::Relaxed) {
            summary.cancelled = true;
            break;
        }

        let status = match read_readonly(&file) {
            Err(e) => {
                summary.failed += 1;
                CleanFileStatus::Failed {
                    source: file,
                    error: e.to_string(),
                }
            }
            Ok(data) => {
                let bytes_before = data.len() as u64;
                let format = detect_format_from_bytes(&data, &file);
                if !format.is_supported() {
                    summary.skipped += 1;
                    CleanFileStatus::Skipped {
                        source: file,
                        reason: format!("Unsupported format: {}", format.label()),
                    }
                } else {
                    match clean_bytes_for_format(&data, &format, options) {
                        Err(e) => {
                            summary.failed += 1;
                            CleanFileStatus::Failed {
                                source: file,
                                error: e.to_string(),
                            }
                        }
                        Ok(cleaned) => {
                            if !output_dir_created {
                                if let Err(e) = fs::create_dir_all(&output_dir) {
                                    summary.failed += 1;
                                    let st = CleanFileStatus::Failed {
                                        source: file,
                                        error: format!("Failed to create output directory: {e}"),
                                    };
                                    processed += 1;
                                    on_progress(processed, total, &st);
                                    statuses.push(st);
                                    continue;
                                }
                                output_dir_created = true;
                            }
                            let filename = file
                                .file_name()
                                .unwrap_or_else(|| std::ffi::OsStr::new("cleaned_file"));
                            let dest = output_dir.join(filename);
                            match write_atomic(&dest, &cleaned.bytes) {
                                Ok(()) => {
                                    summary.cleaned += 1;
                                    CleanFileStatus::Cleaned {
                                        source: file,
                                        output: dest,
                                        format,
                                        bytes_before,
                                        bytes_after: cleaned.bytes.len() as u64,
                                        stripped_items: cleaned.stripped_items,
                                    }
                                }
                                Err(e) => {
                                    summary.failed += 1;
                                    CleanFileStatus::Failed {
                                        source: file,
                                        error: e.to_string(),
                                    }
                                }
                            }
                        }
                    }
                }
            }
        };

        processed += 1;
        on_progress(processed, total, &status);
        statuses.push(status);
    }

    Ok((summary, statuses))
}

/// Inspects metadata tags for an in-memory buffer (helpful in tests).
pub fn inspect_bytes(
    data: &[u8],
    path: &Path,
    options: &CleanOptions,
) -> Result<Vec<MetadataTagPreview>, EngineError> {
    let format = detect_format_from_bytes(data, path);
    match &format {
        MediaFormat::Jpeg => JpegHandler.inspect(data, options),
        MediaFormat::Png => PngHandler.inspect(data, options),
        MediaFormat::Webp => WebpHandler.inspect(data, options),
        MediaFormat::Gif => GifHandler.inspect(data, options),
        MediaFormat::Tiff => TiffHandler.inspect(data, options),
        MediaFormat::Bmp => BmpHandler.inspect(data, options),
        MediaFormat::Mp4 | MediaFormat::M4v | MediaFormat::Mov => {
            IsobmffHandler.inspect(data, options)
        }
        MediaFormat::Mkv | MediaFormat::Webm => EbmlHandler.inspect(data, options),
        MediaFormat::Avi => AviHandler.inspect(data, options),
        MediaFormat::Unsupported(_) => Ok(Vec::new()),
    }
}
