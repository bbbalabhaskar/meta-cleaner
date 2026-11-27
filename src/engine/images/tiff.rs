use image::ImageFormat;

use crate::engine::images::orientation::{parse_exif_details, reorient_image};
use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct TiffHandler;

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn read_u16(self, b: &[u8]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes([b[0], b[1]]),
            Self::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }

    fn read_u32(self, b: &[u8]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    fn write_u16(self, val: u16, out: &mut Vec<u8>) {
        match self {
            Self::Little => out.extend_from_slice(&val.to_le_bytes()),
            Self::Big => out.extend_from_slice(&val.to_be_bytes()),
        }
    }

    fn write_u32(self, val: u32, out: &mut Vec<u8>) {
        match self {
            Self::Little => out.extend_from_slice(&val.to_le_bytes()),
            Self::Big => out.extend_from_slice(&val.to_be_bytes()),
        }
    }

    fn encode_u32(self, val: u32) -> [u8; 4] {
        match self {
            Self::Little => val.to_le_bytes(),
            Self::Big => val.to_be_bytes(),
        }
    }
}

#[derive(Clone)]
struct IfdEntry {
    tag: u16,
    ty: u16,
    count: u32,
    raw_value_or_offset: [u8; 4],
    out_of_line: Option<Vec<u8>>,
}

const TAG_IMAGE_WIDTH: u16 = 0x0100;
const TAG_IMAGE_LENGTH: u16 = 0x0101;
const TAG_IMAGE_DESCRIPTION: u16 = 0x010E;
const TAG_MAKE: u16 = 0x010F;
const TAG_MODEL: u16 = 0x0110;
const TAG_STRIP_OFFSETS: u16 = 0x0111;
const TAG_ORIENTATION: u16 = 0x0112;
const TAG_STRIP_BYTE_COUNTS: u16 = 0x0117;
const TAG_SOFTWARE: u16 = 0x0131;
const TAG_DATETIME: u16 = 0x0132;
const TAG_ARTIST: u16 = 0x013B;
const TAG_HOST_COMPUTER: u16 = 0x013C;
const TAG_TILE_OFFSETS: u16 = 0x0144;
const TAG_TILE_BYTE_COUNTS: u16 = 0x0145;
const TAG_JPEG_INTERCHANGE_FORMAT: u16 = 0x0201;
const TAG_JPEG_INTERCHANGE_FORMAT_LENGTH: u16 = 0x0202;
const TAG_XMP: u16 = 0x02BC;
const TAG_COPYRIGHT: u16 = 0x8298;
const TAG_IPTC: u16 = 0x83BB;
const TAG_PHOTOSHOP: u16 = 0x8649;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_ICC_PROFILE: u16 = 0x8773;
const TAG_GPS_IFD: u16 = 0x8825;
const TAG_INTEROP_IFD: u16 = 0xA005;

fn tiff_type_size(ty: u16) -> Option<usize> {
    match ty {
        1 | 2 | 6 | 7 => Some(1),  // BYTE, ASCII, SBYTE, UNDEFINED
        3 | 8 => Some(2),          // SHORT, SSHORT
        4 | 9 | 11 | 13 => Some(4), // LONG, SLONG, FLOAT, IFD
        5 | 10 | 12 => Some(8),    // RATIONAL, SRATIONAL, DOUBLE
        _ => None,
    }
}

fn is_stripped_tiff_tag(tag: u16, preserve_icc: bool) -> bool {
    match tag {
        TAG_IMAGE_DESCRIPTION
        | TAG_MAKE
        | TAG_MODEL
        | TAG_SOFTWARE
        | TAG_DATETIME
        | TAG_ARTIST
        | TAG_HOST_COMPUTER
        | TAG_XMP
        | TAG_COPYRIGHT
        | TAG_IPTC
        | TAG_PHOTOSHOP
        | TAG_EXIF_IFD
        | TAG_GPS_IFD
        | TAG_INTEROP_IFD => true,
        TAG_ICC_PROFILE => !preserve_icc,
        _ => false,
    }
}

fn tag_label(tag: u16) -> (&'static str, &'static str) {
    match tag {
        TAG_IMAGE_DESCRIPTION => ("EXIF", "ImageDescription"),
        TAG_MAKE => ("EXIF", "Make"),
        TAG_MODEL => ("EXIF", "Model"),
        TAG_SOFTWARE => ("EXIF", "Software"),
        TAG_DATETIME => ("EXIF", "DateTime"),
        TAG_ARTIST => ("EXIF", "Artist"),
        TAG_HOST_COMPUTER => ("EXIF", "HostComputer"),
        TAG_XMP => ("XMP", "XMP Packet"),
        TAG_COPYRIGHT => ("EXIF", "Copyright"),
        TAG_IPTC => ("IPTC", "IPTC/NAA"),
        TAG_PHOTOSHOP => ("IPTC", "Photoshop IRB"),
        TAG_EXIF_IFD => ("EXIF", "ExifIFD"),
        TAG_GPS_IFD => ("GPS", "GPSInfoIFD"),
        TAG_INTEROP_IFD => ("EXIF", "InteropIFD"),
        TAG_ICC_PROFILE => ("ICC", "ICC Color Profile"),
        _ => ("TIFF", "Metadata Tag"),
    }
}

impl TiffHandler {
    fn parse_endian_and_ifd0(data: &[u8]) -> Result<(Endian, usize), EngineError> {
        if data.len() < 8 {
            return Err(EngineError::Malformed {
                format: "TIFF",
                detail: "Truncated TIFF header".to_string(),
            });
        }
        let endian = if &data[..4] == b"II*\0" {
            Endian::Little
        } else if &data[..4] == b"MM\0*" {
            Endian::Big
        } else {
            return Err(EngineError::Malformed {
                format: "TIFF",
                detail: "Invalid TIFF byte-order magic".to_string(),
            });
        };
        let first_ifd = endian.read_u32(&data[4..8]) as usize;
        if first_ifd < 8 || first_ifd + 2 > data.len() {
            return Err(EngineError::Malformed {
                format: "TIFF",
                detail: "Invalid IFD0 offset".to_string(),
            });
        }
        Ok((endian, first_ifd))
    }

    fn read_ifd(
        data: &[u8],
        endian: Endian,
        offset: usize,
    ) -> Result<(Vec<IfdEntry>, u32), EngineError> {
        if offset + 2 > data.len() {
            return Err(EngineError::Malformed {
                format: "TIFF",
                detail: "IFD offset out of bounds".to_string(),
            });
        }
        let count = endian.read_u16(&data[offset..offset + 2]) as usize;
        let entries_end = offset + 2 + count * 12;
        if entries_end + 4 > data.len() {
            return Err(EngineError::Malformed {
                format: "TIFF",
                detail: "Truncated IFD entries".to_string(),
            });
        }

        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let base = offset + 2 + i * 12;
            let tag = endian.read_u16(&data[base..base + 2]);
            let ty = endian.read_u16(&data[base + 2..base + 4]);
            let val_count = endian.read_u32(&data[base + 4..base + 8]);
            let mut raw = [0u8; 4];
            raw.copy_from_slice(&data[base + 8..base + 12]);

            let elem_size = tiff_type_size(ty).ok_or_else(|| EngineError::Malformed {
                format: "TIFF",
                detail: format!("Unknown TIFF field type {ty} for tag 0x{tag:04X}"),
            })?;
            let total_bytes = (val_count as usize)
                .checked_mul(elem_size)
                .ok_or_else(|| EngineError::Malformed {
                    format: "TIFF",
                    detail: "TIFF field byte count overflow".to_string(),
                })?;

            let out_of_line = if total_bytes > 4 {
                let val_off = endian.read_u32(&raw) as usize;
                if val_off + total_bytes > data.len() {
                    return Err(EngineError::Malformed {
                        format: "TIFF",
                        detail: format!("Out-of-bounds value for tag 0x{tag:04X}"),
                    });
                }
                Some(data[val_off..val_off + total_bytes].to_vec())
            } else {
                None
            };

            entries.push(IfdEntry {
                tag,
                ty,
                count: val_count,
                raw_value_or_offset: raw,
                out_of_line,
            });
        }

        let next_ifd = endian.read_u32(&data[entries_end..entries_end + 4]);
        Ok((entries, next_ifd))
    }

    fn read_u32_array(entry: &IfdEntry, endian: Endian) -> Vec<u32> {
        let mut vals = Vec::with_capacity(entry.count as usize);
        let bytes: &[u8] = match &entry.out_of_line {
            Some(b) => b.as_slice(),
            None => &entry.raw_value_or_offset,
        };
        for i in 0..entry.count as usize {
            match entry.ty {
                3 => {
                    // SHORT
                    if i * 2 + 2 <= bytes.len() {
                        vals.push(endian.read_u16(&bytes[i * 2..i * 2 + 2]) as u32);
                    }
                }
                4 | 13
                    // LONG / IFD
                    if i * 4 + 4 <= bytes.len() =>
                {
                    vals.push(endian.read_u32(&bytes[i * 4..i * 4 + 4]));
                }
                _ => {}
            }
        }
        vals
    }

    fn read_orientation(entries: &[IfdEntry], endian: Endian) -> Option<u16> {
        entries.iter().find(|e| e.tag == TAG_ORIENTATION).and_then(|e| {
            if e.ty == 3 && e.count >= 1 {
                Some(endian.read_u16(&e.raw_value_or_offset[..2]))
            } else {
                None
            }
        })
    }

    fn clean_lossless(data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let (endian, first_ifd) = Self::parse_endian_and_ifd0(data)?;
        let (entries, _next_ifd) = Self::read_ifd(data, endian, first_ifd)?;

        // Validate basic structural tags exist
        let has_dims = entries.iter().any(|e| e.tag == TAG_IMAGE_WIDTH)
            && entries.iter().any(|e| e.tag == TAG_IMAGE_LENGTH);
        if !has_dims {
            return Err(EngineError::Malformed {
                format: "TIFF",
                detail: "Missing ImageWidth/ImageLength tags".to_string(),
            });
        }

        // Collect strip or tile payloads so we can rewrite offsets cleanly
        let strip_offsets = entries
            .iter()
            .find(|e| e.tag == TAG_STRIP_OFFSETS)
            .map(|e| Self::read_u32_array(e, endian));
        let strip_counts = entries
            .iter()
            .find(|e| e.tag == TAG_STRIP_BYTE_COUNTS)
            .map(|e| Self::read_u32_array(e, endian));

        let tile_offsets = entries
            .iter()
            .find(|e| e.tag == TAG_TILE_OFFSETS)
            .map(|e| Self::read_u32_array(e, endian));
        let tile_counts = entries
            .iter()
            .find(|e| e.tag == TAG_TILE_BYTE_COUNTS)
            .map(|e| Self::read_u32_array(e, endian));

        let jpeg_off = entries
            .iter()
            .find(|e| e.tag == TAG_JPEG_INTERCHANGE_FORMAT)
            .and_then(|e| Self::read_u32_array(e, endian).into_iter().next());
        let jpeg_len = entries
            .iter()
            .find(|e| e.tag == TAG_JPEG_INTERCHANGE_FORMAT_LENGTH)
            .and_then(|e| Self::read_u32_array(e, endian).into_iter().next());

        let mut stripped_items = 0usize;
        let mut kept: Vec<IfdEntry> = Vec::new();
        for entry in entries {
            if is_stripped_tiff_tag(entry.tag, options.preserve_icc) {
                stripped_items += 1;
            } else {
                kept.push(entry);
            }
        }
        kept.sort_by_key(|e| e.tag);

        // Layout:
        // [0..8] Header
        // [8..] Pixel strip/tile blobs (aligned to 2 bytes)
        // [..] Out-of-line entry values (excluding StripOffsets/TileOffsets/JPEGInterchangeFormat which we patch)
        // [ifd_offset] IFD0 table + 4-byte NextIFD = 0
        let mut out = Vec::with_capacity(data.len());
        match endian {
            Endian::Little => out.extend_from_slice(b"II*\0"),
            Endian::Big => out.extend_from_slice(b"MM\0*"),
        }
        // Placeholder for IFD0 offset at bytes 4..8
        out.extend_from_slice(&[0u8; 4]);

        // Copy strips if present
        let new_strip_offsets = if let (Some(offs), Some(cnts)) = (&strip_offsets, &strip_counts) {
            let mut new_offs = Vec::with_capacity(offs.len());
            for (&off, &cnt) in offs.iter().zip(cnts.iter()) {
                let start = off as usize;
                let end = start.saturating_add(cnt as usize);
                if end > data.len() {
                    return Err(EngineError::Malformed {
                        format: "TIFF",
                        detail: "Strip byte range exceeds file size".to_string(),
                    });
                }
                if out.len() % 2 == 1 {
                    out.push(0);
                }
                new_offs.push(out.len() as u32);
                out.extend_from_slice(&data[start..end]);
            }
            Some(new_offs)
        } else {
            None
        };

        // Copy tiles if present
        let new_tile_offsets = if let (Some(offs), Some(cnts)) = (&tile_offsets, &tile_counts) {
            let mut new_offs = Vec::with_capacity(offs.len());
            for (&off, &cnt) in offs.iter().zip(cnts.iter()) {
                let start = off as usize;
                let end = start.saturating_add(cnt as usize);
                if end > data.len() {
                    return Err(EngineError::Malformed {
                        format: "TIFF",
                        detail: "Tile byte range exceeds file size".to_string(),
                    });
                }
                if out.len() % 2 == 1 {
                    out.push(0);
                }
                new_offs.push(out.len() as u32);
                out.extend_from_slice(&data[start..end]);
            }
            Some(new_offs)
        } else {
            None
        };

        // Copy JPEG interchange blob if present
        let new_jpeg_off = if let (Some(off), Some(len)) = (jpeg_off, jpeg_len) {
            let start = off as usize;
            let end = start.saturating_add(len as usize);
            if end > data.len() {
                return Err(EngineError::Malformed {
                    format: "TIFF",
                    detail: "JPEG interchange range exceeds file size".to_string(),
                });
            }
            if out.len() % 2 == 1 {
                out.push(0);
            }
            let new_off = out.len() as u32;
            out.extend_from_slice(&data[start..end]);
            Some(new_off)
        } else {
            None
        };

        // Patch offset arrays in `kept`
        for entry in &mut kept {
            if entry.tag == TAG_STRIP_OFFSETS
                && let Some(ref new_offs) = new_strip_offsets
            {
                write_u32_entry_payload(entry, new_offs, endian);
            } else if entry.tag == TAG_TILE_OFFSETS
                && let Some(ref new_offs) = new_tile_offsets
            {
                write_u32_entry_payload(entry, new_offs, endian);
            } else if entry.tag == TAG_JPEG_INTERCHANGE_FORMAT
                && let Some(new_off) = new_jpeg_off
            {
                write_u32_entry_payload(entry, &[new_off], endian);
            }
        }

        // Write out-of-line payloads for kept entries
        let mut entry_data_offsets: Vec<Option<u32>> = vec![None; kept.len()];
        for (idx, entry) in kept.iter().enumerate() {
            if let Some(ref payload) = entry.out_of_line {
                if out.len() % 2 == 1 {
                    out.push(0);
                }
                entry_data_offsets[idx] = Some(out.len() as u32);
                out.extend_from_slice(payload);
            }
        }

        if out.len() % 2 == 1 {
            out.push(0);
        }
        let ifd_offset = out.len() as u32;
        let ifd_off_bytes = endian.encode_u32(ifd_offset);
        out[4..8].copy_from_slice(&ifd_off_bytes);

        endian.write_u16(kept.len() as u16, &mut out);
        for (idx, entry) in kept.iter().enumerate() {
            endian.write_u16(entry.tag, &mut out);
            endian.write_u16(entry.ty, &mut out);
            endian.write_u32(entry.count, &mut out);
            if let Some(off) = entry_data_offsets[idx] {
                endian.write_u32(off, &mut out);
            } else {
                out.extend_from_slice(&entry.raw_value_or_offset);
            }
        }
        // NextIFD = 0
        endian.write_u32(0, &mut out);

        Ok(CleanOutput {
            bytes: out,
            stripped_items,
        })
    }

    pub fn inspect_details(
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<(Option<u16>, bool, Vec<MetadataTagPreview>), EngineError> {
        let (endian, first_ifd) = Self::parse_endian_and_ifd0(data)?;
        let (entries, _) = Self::read_ifd(data, endian, first_ifd)?;
        let orientation = Self::read_orientation(&entries, endian);
        let mut has_icc = false;
        let mut tags = Vec::new();

        // Parse EXIF tags via kamadak-exif on the raw TIFF bytes for rich preview
        let (_, exif_tags) = parse_exif_details(data);

        for entry in &entries {
            if entry.tag == TAG_ICC_PROFILE {
                has_icc = true;
            }
            if is_stripped_tiff_tag(entry.tag, options.preserve_icc) || entry.tag == TAG_ICC_PROFILE {
                let (cat, name) = tag_label(entry.tag);
                let preview = match entry.ty {
                    2 => {
                        let raw = entry
                            .out_of_line
                            .as_deref()
                            .unwrap_or(&entry.raw_value_or_offset);
                        let s = String::from_utf8_lossy(raw)
                            .trim_end_matches('\0')
                            .trim()
                            .to_string();
                        if s.len() > 64 {
                            format!("{}...", &s[..61])
                        } else {
                            s
                        }
                    }
                    _ => {
                        let size = entry
                            .out_of_line
                            .as_ref()
                            .map(|v| v.len())
                            .unwrap_or(4);
                        format!("{size} bytes")
                    }
                };
                tags.push(MetadataTagPreview {
                    category: cat.to_string(),
                    name: name.to_string(),
                    value_preview: preview,
                    will_strip: is_stripped_tiff_tag(entry.tag, options.preserve_icc),
                });
            }
        }

        // Merge any sub-IFD EXIF/GPS details discovered by kamadak-exif
        for t in exif_tags {
            if !tags.iter().any(|existing| existing.name == t.name) {
                tags.push(t);
            }
        }

        Ok((orientation, has_icc, tags))
    }
}

fn write_u32_entry_payload(entry: &mut IfdEntry, new_offs: &[u32], endian: Endian) {
    entry.ty = 4; // LONG
    entry.count = new_offs.len() as u32;
    if new_offs.len() == 1 {
        entry.raw_value_or_offset = endian.encode_u32(new_offs[0]);
        entry.out_of_line = None;
    } else {
        let mut buf = Vec::with_capacity(new_offs.len() * 4);
        for &o in new_offs {
            endian.write_u32(o, &mut buf);
        }
        entry.raw_value_or_offset = [0; 4];
        entry.out_of_line = Some(buf);
    }
}

impl Inspector for TiffHandler {
    fn inspect(
        &self,
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let (_, _, tags) = Self::inspect_details(data, options)?;
        Ok(tags)
    }
}

impl Cleaner for TiffHandler {
    fn clean(&self, data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let (endian, first_ifd) = Self::parse_endian_and_ifd0(data)?;
        let (entries, _) = Self::read_ifd(data, endian, first_ifd)?;
        let orientation = Self::read_orientation(&entries, endian);
        let icc_entry = if options.preserve_icc {
            entries.iter().find(|e| e.tag == TAG_ICC_PROFILE).cloned()
        } else {
            None
        };

        if options.auto_orientation
            && let Some(orient) = orientation
            && (2..=8).contains(&orient)
        {
            let reencoded = reorient_image(data, ImageFormat::Tiff, orient)?;
            let mut output = Self::clean_lossless(&reencoded, options)?;
            if let Some(icc) = icc_entry {
                output.bytes = attach_icc_to_tiff(&output.bytes, &icc)?;
            }
            output.stripped_items += 1;
            return Ok(output);
        }

        Self::clean_lossless(data, options)
    }
}

fn attach_icc_to_tiff(tiff_bytes: &[u8], icc_entry: &IfdEntry) -> Result<Vec<u8>, EngineError> {
    let (endian, first_ifd) = TiffHandler::parse_endian_and_ifd0(tiff_bytes)?;
    let (mut entries, _) = TiffHandler::read_ifd(tiff_bytes, endian, first_ifd)?;
    if entries.iter().any(|e| e.tag == TAG_ICC_PROFILE) {
        return Ok(tiff_bytes.to_vec());
    }
    entries.push(icc_entry.clone());
    entries.sort_by_key(|e| e.tag);

    let mut out = tiff_bytes.to_vec();
    let mut offsets = vec![None; entries.len()];
    for (idx, e) in entries.iter().enumerate() {
        if let Some(ref payload) = e.out_of_line {
            if out.len() % 2 == 1 {
                out.push(0);
            }
            offsets[idx] = Some(out.len() as u32);
            out.extend_from_slice(payload);
        }
    }
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let new_ifd_off = out.len() as u32;
    let ifd_bytes = endian.encode_u32(new_ifd_off);
    out[4..8].copy_from_slice(&ifd_bytes);

    endian.write_u16(entries.len() as u16, &mut out);
    for (idx, e) in entries.iter().enumerate() {
        endian.write_u16(e.tag, &mut out);
        endian.write_u16(e.ty, &mut out);
        endian.write_u32(e.count, &mut out);
        if let Some(off) = offsets[idx] {
            endian.write_u32(off, &mut out);
        } else {
            out.extend_from_slice(&e.raw_value_or_offset);
        }
    }
    endian.write_u32(0, &mut out);
    Ok(out)
}
