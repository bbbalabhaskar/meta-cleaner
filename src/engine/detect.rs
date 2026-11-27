use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::engine::types::{EngineError, MediaFormat, UnsupportedKind};

const HEADER_PROBE_BYTES: usize = 4096;

/// Detects a file's media format primarily via magic bytes / container signatures,
/// using file extension only to disambiguate TIFF-derived Camera RAW formats or unknown blobs.
pub fn detect_format_from_path(path: &Path) -> Result<MediaFormat, EngineError> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; HEADER_PROBE_BYTES];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
    Ok(detect_format_from_bytes(&buf, path))
}

/// Detects a file's media format from an in-memory header slice and optional path extension.
pub fn detect_format_from_bytes(data: &[u8], path: &Path) -> MediaFormat {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // 1. JPEG: FF D8 FF
    if data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF {
        return MediaFormat::Jpeg;
    }

    // 2. PNG: 89 50 4E 47 0D 0A 1A 0A
    if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        return MediaFormat::Png;
    }

    // 3. GIF: GIF87a / GIF89a
    if data.len() >= 6 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        return MediaFormat::Gif;
    }

    // 4. RIFF containers (WebP, AVI)
    if data.len() >= 12 && &data[..4] == b"RIFF" {
        let form = &data[8..12];
        if form == b"WEBP" {
            return MediaFormat::Webp;
        }
        if form == b"AVI " {
            return MediaFormat::Avi;
        }
        return MediaFormat::Unsupported(UnsupportedKind::Other(format!(
            "RIFF ({})",
            String::from_utf8_lossy(form)
        )));
    }

    // 5. TIFF / Camera RAW (CR2, NEF, ARW, DNG, ORF, RW2, PEF, SRW)
    if data.len() >= 4
        && ((data[0] == b'I' && data[1] == b'I' && data[2] == 0x2A && data[3] == 0x00)
            || (data[0] == b'M' && data[1] == b'M' && data[2] == 0x00 && data[3] == 0x2A))
    {
        // Canon CR2 signature at offset 8..10: "CR" + 0x02 0x00
        if data.len() >= 10 && &data[8..10] == b"CR" {
            return MediaFormat::Unsupported(UnsupportedKind::CameraRaw("CR2".to_string()));
        }
        // Check known Camera RAW extensions built on TIFF containers so we never corrupt RAW MakerNotes/IFDs.
        match ext.as_str() {
            "dng" | "cr2" | "nef" | "nrw" | "arw" | "sr2" | "srf" | "orf" | "rw2" | "pef"
            | "srw" => {
                return MediaFormat::Unsupported(UnsupportedKind::CameraRaw(
                    ext.to_ascii_uppercase(),
                ));
            }
            _ => return MediaFormat::Tiff,
        }
    }

    // Olympus ORF IIRO/IIRS
    if data.len() >= 4 && (&data[..4] == b"IIRO" || &data[..4] == b"IIRS") {
        return MediaFormat::Unsupported(UnsupportedKind::CameraRaw("ORF".to_string()));
    }

    // Fujifilm RAF
    if data.len() >= 16 && data.starts_with(b"FUJIFILMCCD-RAW ") {
        return MediaFormat::Unsupported(UnsupportedKind::CameraRaw("RAF".to_string()));
    }

    // Canon CR3 (ISOBMFF ftypcrx )
    // Handled below in ftyp check as well.

    // 6. BMP: 'B' 'M' + valid DIB header size at offset 14
    if data.len() >= 26 && &data[..2] == b"BM" {
        let dib_size = u32::from_le_bytes([data[14], data[15], data[16], data[17]]);
        if matches!(dib_size, 12 | 40 | 52 | 56 | 64 | 108 | 124) {
            return MediaFormat::Bmp;
        }
    }

    // 7. ISOBMFF (ftyp box at offset 4): MP4, M4V, MOV, HEIC/HEIF, AVIF, 3GP, CR3
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        let major = &data[8..12];
        let compat = if data.len() >= 16 { &data[16..] } else { &[] };
        if is_brand(major, compat, &[b"heic", b"heix", b"hevc", b"hevx", b"mif1", b"msf1"]) {
            return MediaFormat::Unsupported(UnsupportedKind::Heic);
        }
        if is_brand(major, compat, &[b"avif", b"avis"]) {
            return MediaFormat::Unsupported(UnsupportedKind::Avif);
        }
        if major == b"crx " {
            return MediaFormat::Unsupported(UnsupportedKind::CameraRaw("CR3".to_string()));
        }
        if major.starts_with(b"3gp") || major.starts_with(b"3g2") {
            return MediaFormat::Unsupported(UnsupportedKind::ThreeGp);
        }
        if major == b"qt  " {
            return MediaFormat::Mov;
        }
        if major == b"M4V " || major == b"m4v " {
            return MediaFormat::M4v;
        }
        if matches!(
            major,
            b"mp41" | b"mp42" | b"isom" | b"iso2" | b"iso5" | b"avc1" | b"f4v " | b"dash"
        ) || ext == "mp4"
            || ext == "m4v"
            || ext == "mov"
        {
            if ext == "mov" {
                return MediaFormat::Mov;
            }
            if ext == "m4v" {
                return MediaFormat::M4v;
            }
            return MediaFormat::Mp4;
        }
        return MediaFormat::Unsupported(UnsupportedKind::Other(format!(
            "ISOBMFF ({})",
            String::from_utf8_lossy(major)
        )));
    }

    // 8. EBML (Matroska MKV / WebM): 1A 45 DF A3
    if data.len() >= 4 && data[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        if let Some(doc_type) = probe_ebml_doctype(data) {
            if doc_type.eq_ignore_ascii_case("webm") {
                return MediaFormat::Webm;
            }
            if doc_type.eq_ignore_ascii_case("matroska") {
                return MediaFormat::Mkv;
            }
        }
        if ext == "webm" {
            return MediaFormat::Webm;
        }
        return MediaFormat::Mkv;
    }

    // 9. FLV: "FLV\x01"
    if data.len() >= 4 && &data[..4] == b"FLV\x01" {
        return MediaFormat::Unsupported(UnsupportedKind::Flv);
    }

    // 10. MTS / M2TS (BDAV MPEG-2 TS: 192-byte packets with 0x47 sync byte at offset 4, 196, ...)
    if data.len() >= 389 && data[4] == 0x47 && data[196] == 0x47 && data[388] == 0x47 {
        return MediaFormat::Unsupported(UnsupportedKind::Mts);
    }

    // 11. Extension-only classification for recognized unsupported types when magic bytes weren't matched
    match ext.as_str() {
        "heic" | "heif" => MediaFormat::Unsupported(UnsupportedKind::Heic),
        "avif" => MediaFormat::Unsupported(UnsupportedKind::Avif),
        "dng" | "cr2" | "nef" | "arw" | "cr3" | "orf" | "rw2" | "raf" => {
            MediaFormat::Unsupported(UnsupportedKind::CameraRaw(ext.to_ascii_uppercase()))
        }
        "flv" => MediaFormat::Unsupported(UnsupportedKind::Flv),
        "3gp" | "3g2" => MediaFormat::Unsupported(UnsupportedKind::ThreeGp),
        "mts" | "m2ts" => MediaFormat::Unsupported(UnsupportedKind::Mts),
        "" => MediaFormat::Unsupported(UnsupportedKind::Other("Unknown".to_string())),
        other => MediaFormat::Unsupported(UnsupportedKind::Other(other.to_ascii_uppercase())),
    }
}

fn is_brand(major: &[u8], compat: &[u8], candidates: &[&[u8; 4]]) -> bool {
    if candidates.iter().any(|c| major == *c) {
        return true;
    }
    // Check first few compatible brands if major is generic like "mif1"
    let mut pos = 0;
    while pos + 4 <= compat.len() && pos < 64 {
        let brand = &compat[pos..pos + 4];
        if candidates.iter().any(|c| brand == *c) {
            return true;
        }
        pos += 4;
    }
    false
}

/// Scans the EBML header bytes for DocType element ID `0x42 0x82`.
fn probe_ebml_doctype(data: &[u8]) -> Option<String> {
    let limit = data.len().min(256);
    for i in 0..limit.saturating_sub(4) {
        if data[i] == 0x42 && data[i + 1] == 0x82 {
            let size_byte = data[i + 2];
            if size_byte & 0x80 != 0 {
                let len = (size_byte & 0x7F) as usize;
                let start = i + 3;
                if len > 0 && len <= 32 && start + len <= limit {
                    let s = String::from_utf8_lossy(&data[start..start + len])
                        .trim_end_matches('\0')
                        .to_string();
                    return Some(s);
                }
            }
        }
    }
    None
}
