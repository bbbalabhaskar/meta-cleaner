use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

/// Broad category for UI badges and folder breakdowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Unsupported,
}

/// Specific unsupported container or file type encountered during detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedKind {
    Heic,
    Avif,
    CameraRaw(String),
    Flv,
    ThreeGp,
    Mts,
    Other(String),
}

/// Detected media format based on magic-byte signatures (with extension fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaFormat {
    Jpeg,
    Png,
    Webp,
    Gif,
    Tiff,
    Bmp,
    Mp4,
    M4v,
    Mov,
    Mkv,
    Webm,
    Avi,
    Unsupported(UnsupportedKind),
}

impl MediaFormat {
    /// Returns the broad category for this format.
    pub fn kind(&self) -> MediaKind {
        match self {
            Self::Jpeg | Self::Png | Self::Webp | Self::Gif | Self::Tiff | Self::Bmp => {
                MediaKind::Image
            }
            Self::Mp4 | Self::M4v | Self::Mov | Self::Mkv | Self::Webm | Self::Avi => {
                MediaKind::Video
            }
            Self::Unsupported(_) => MediaKind::Unsupported,
        }
    }

    /// Returns true if this format is safely supported for lossless cleaning.
    pub fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported(_))
    }

    /// Human-readable display label for the format.
    pub fn label(&self) -> String {
        match self {
            Self::Jpeg => "JPEG".to_string(),
            Self::Png => "PNG".to_string(),
            Self::Webp => "WebP".to_string(),
            Self::Gif => "GIF".to_string(),
            Self::Tiff => "TIFF".to_string(),
            Self::Bmp => "BMP".to_string(),
            Self::Mp4 => "MP4".to_string(),
            Self::M4v => "M4V".to_string(),
            Self::Mov => "MOV".to_string(),
            Self::Mkv => "MKV".to_string(),
            Self::Webm => "WebM".to_string(),
            Self::Avi => "AVI".to_string(),
            Self::Unsupported(u) => match u {
                UnsupportedKind::Heic => "HEIC/HEIF (Unsupported)".to_string(),
                UnsupportedKind::Avif => "AVIF (Unsupported)".to_string(),
                UnsupportedKind::CameraRaw(ext) => format!("Camera RAW {ext} (Unsupported)"),
                UnsupportedKind::Flv => "FLV (Unsupported)".to_string(),
                UnsupportedKind::ThreeGp => "3GP (Unsupported)".to_string(),
                UnsupportedKind::Mts => "MTS/M2TS (Unsupported)".to_string(),
                UnsupportedKind::Other(desc) => format!("{desc} (Unsupported)"),
            },
        }
    }
}

impl fmt::Display for MediaFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.label())
    }
}

/// User-configurable metadata cleaning options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanOptions {
    /// Auto-apply EXIF orientation to pixels before stripping EXIF (ON by default).
    pub auto_orientation: bool,
    /// Preserve embedded ICC color profiles (ON by default).
    pub preserve_icc: bool,
}

impl Default for CleanOptions {
    fn default() -> Self {
        Self {
            auto_orientation: true,
            preserve_icc: true,
        }
    }
}

/// A single metadata tag, chunk, or box detected during inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataTagPreview {
    pub category: String,
    pub name: String,
    pub value_preview: String,
    pub will_strip: bool,
}

/// Result of inspecting a single file's headers and metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectionReport {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub format: MediaFormat,
    pub orientation: Option<u16>,
    pub has_icc_profile: bool,
    pub tags: Vec<MetadataTagPreview>,
    pub note: Option<String>,
}

/// Outcome of cleaning a single file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanFileStatus {
    Cleaned {
        source: PathBuf,
        output: PathBuf,
        format: MediaFormat,
        bytes_before: u64,
        bytes_after: u64,
        stripped_items: usize,
    },
    Skipped {
        source: PathBuf,
        reason: String,
    },
    Failed {
        source: PathBuf,
        error: String,
    },
}

/// Summary counters for a single-file or batch cleaning run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchSummary {
    pub total: usize,
    pub cleaned: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub output_dir: Option<PathBuf>,
}

/// Errors produced by the metadata inspection/cleaning engine.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Unsupported format: {0}")]
    Unsupported(String),
    #[error("Malformed or corrupted {format} container: {detail}")]
    Malformed { format: &'static str, detail: String },
    #[error("Image decode/encode error: {0}")]
    ImageCodec(String),
    #[error("Operation cancelled")]
    Cancelled,
}

/// Trait for format-specific metadata inspection without modifying files.
pub trait Inspector {
    fn inspect(
        &self,
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError>;
}

/// Trait for format-specific non-destructive metadata stripping.
pub trait Cleaner {
    fn clean(&self, data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError>;
}

/// Output bytes and count of stripped metadata items from a `Cleaner`.
#[derive(Debug, Clone)]
pub struct CleanOutput {
    pub bytes: Vec<u8>,
    pub stripped_items: usize,
}
