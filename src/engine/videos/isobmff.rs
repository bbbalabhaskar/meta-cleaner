use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct IsobmffHandler;

#[derive(Debug, Clone)]
struct BoxSpan {
    start: usize,
    end: usize,
    header_len: usize,
    box_type: [u8; 4],
    is_size_zero: bool,
}

const CONTAINER_BOXES: &[[u8; 4]] = &[
    *b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl", *b"edts", *b"dinf", *b"mvex", *b"moof",
    *b"traf",
];

const STRIPPED_BOXES: &[[u8; 4]] = &[
    *b"udta", *b"meta", *b"ilst", *b"cprt", *b"loci", *b"usmt",
];

// Adobe XMP UUID: be7acfcb-97a9-42e8-9c71-999491e3afac
const XMP_UUID: [u8; 16] = [
    0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3, 0xAF, 0xAC,
];

fn is_quicktime_user_atom(ty: &[u8; 4]) -> bool {
    ty[0] == 0xA9 // '©' prefix: ©xyz, ©too, ©enc, ©day, ©nam, ©wrt, etc.
}

fn should_strip_box(data: &[u8], span: &BoxSpan) -> bool {
    if STRIPPED_BOXES.contains(&span.box_type) || is_quicktime_user_atom(&span.box_type) {
        return true;
    }
    if &span.box_type == b"uuid" {
        let payload_start = span.start + span.header_len;
        if payload_start + 16 <= span.end {
            let uuid = &data[payload_start..payload_start + 16];
            if uuid == XMP_UUID {
                return true;
            }
        }
        // Any uuid box inside moov/trak/etc. or metadata uuid boxes can carry vendor metadata.
        return true;
    }
    false
}

fn parse_boxes(data: &[u8], range_start: usize, range_end: usize) -> Result<Vec<BoxSpan>, EngineError> {
    let mut boxes = Vec::new();
    let mut pos = range_start;
    while pos < range_end {
        if pos + 8 > range_end {
            return Err(EngineError::Malformed {
                format: "MP4/MOV",
                detail: format!("Truncated box header at offset {pos}"),
            });
        }
        let size32 = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let box_type = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];

        let (total_len, header_len, is_size_zero) = if size32 == 1 {
            if pos + 16 > range_end {
                return Err(EngineError::Malformed {
                    format: "MP4/MOV",
                    detail: "Truncated 64-bit box largesize".to_string(),
                });
            }
            let size64 = u64::from_be_bytes([
                data[pos + 8],
                data[pos + 9],
                data[pos + 10],
                data[pos + 11],
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
                data[pos + 15],
            ]);
            if size64 < 16 {
                return Err(EngineError::Malformed {
                    format: "MP4/MOV",
                    detail: "Invalid 64-bit box size < 16".to_string(),
                });
            }
            (size64 as usize, 16usize, false)
        } else if size32 == 0 {
            (range_end - pos, 8usize, true)
        } else {
            if size32 < 8 {
                return Err(EngineError::Malformed {
                    format: "MP4/MOV",
                    detail: format!("Invalid box size {size32} < 8"),
                });
            }
            (size32 as usize, 8usize, false)
        };

        let box_end = pos.checked_add(total_len).ok_or_else(|| EngineError::Malformed {
            format: "MP4/MOV",
            detail: "Box size overflow".to_string(),
        })?;
        if box_end > range_end {
            return Err(EngineError::Malformed {
                format: "MP4/MOV",
                detail: format!(
                    "Box '{}' extends beyond container boundary",
                    String::from_utf8_lossy(&box_type)
                ),
            });
        }

        boxes.push(BoxSpan {
            start: pos,
            end: box_end,
            header_len,
            box_type,
            is_size_zero,
        });
        pos = box_end;
    }
    Ok(boxes)
}

fn inspect_recursive(
    data: &[u8],
    range_start: usize,
    range_end: usize,
    tags: &mut Vec<MetadataTagPreview>,
) -> Result<(), EngineError> {
    let boxes = parse_boxes(data, range_start, range_end)?;
    for b in boxes {
        if should_strip_box(data, &b) {
            let name = format_box_name(&b.box_type);
            let category = if &b.box_type == b"uuid" {
                "XMP / UUID"
            } else if &b.box_type == b"\xA9xyz" || &b.box_type == b"loci" {
                "GPS"
            } else {
                "Container"
            };
            tags.push(MetadataTagPreview {
                category: category.to_string(),
                name,
                value_preview: format!("{} bytes", b.end - b.start),
                will_strip: true,
            });
            continue;
        }

        if matches!(&b.box_type, b"mvhd" | b"tkhd" | b"mdhd") {
            let p = b.start + b.header_len;
            if p + 12 <= b.end {
                let version = data[p];
                let has_nonzero_time = if version == 0 {
                    data[p + 4..p + 12].iter().any(|&x| x != 0)
                } else if version == 1 && p + 20 <= b.end {
                    data[p + 4..p + 20].iter().any(|&x| x != 0)
                } else {
                    false
                };
                if has_nonzero_time {
                    tags.push(MetadataTagPreview {
                        category: "Timestamp".to_string(),
                        name: format!("{} creation/modification time", format_box_name(&b.box_type)),
                        value_preview: "Zeroed on clean".to_string(),
                        will_strip: true,
                    });
                }
            }
        }

        if CONTAINER_BOXES.contains(&b.box_type) {
            inspect_recursive(data, b.start + b.header_len, b.end, tags)?;
        }
    }
    Ok(())
}

fn format_box_name(ty: &[u8; 4]) -> String {
    if ty[0] == 0xA9 {
        format!("©{}", String::from_utf8_lossy(&ty[1..]))
    } else {
        String::from_utf8_lossy(ty).to_string()
    }
}

/// Recursively strips metadata boxes inside a container and returns `(new_bytes, stripped_count)`.
fn clean_box_tree(
    data: &[u8],
    range_start: usize,
    range_end: usize,
    stripped: &mut usize,
) -> Result<Vec<u8>, EngineError> {
    let boxes = parse_boxes(data, range_start, range_end)?;
    let mut out = Vec::with_capacity(range_end - range_start);

    for b in boxes {
        if should_strip_box(data, &b) {
            *stripped += 1;
            continue;
        }

        if CONTAINER_BOXES.contains(&b.box_type) {
            let children_bytes = clean_box_tree(data, b.start + b.header_len, b.end, stripped)?;
            write_box(&b.box_type, &children_bytes, b.is_size_zero, &mut out);
        } else if matches!(&b.box_type, b"mvhd" | b"tkhd" | b"mdhd") {
            let mut payload = data[b.start + b.header_len..b.end].to_vec();
            if !payload.is_empty() {
                let version = payload[0];
                if version == 0 && payload.len() >= 12 {
                    if payload[4..12].iter().any(|&x| x != 0) {
                        *stripped += 1;
                    }
                    payload[4..12].fill(0);
                } else if version == 1 && payload.len() >= 20 {
                    if payload[4..20].iter().any(|&x| x != 0) {
                        *stripped += 1;
                    }
                    payload[4..20].fill(0);
                }
            }
            write_box(&b.box_type, &payload, b.is_size_zero, &mut out);
        } else {
            out.extend_from_slice(&data[b.start..b.end]);
        }
    }

    Ok(out)
}

fn write_box(box_type: &[u8; 4], payload: &[u8], is_size_zero: bool, out: &mut Vec<u8>) {
    if is_size_zero {
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(payload);
        return;
    }
    let total32 = 8usize.saturating_add(payload.len());
    if let Ok(len32) = u32::try_from(total32) {
        out.extend_from_slice(&len32.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(payload);
    } else {
        let total64 = 16u64 + payload.len() as u64;
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(&total64.to_be_bytes());
        out.extend_from_slice(payload);
    }
}

#[derive(Debug, Clone, Copy)]
struct TopLevelShift {
    old_start: usize,
    old_end: usize,
    new_start: usize,
}

fn remap_offset(old_offset: u64, shifts: &[TopLevelShift]) -> u64 {
    let old = old_offset as usize;
    for s in shifts {
        if old >= s.old_start && old < s.old_end {
            return (s.new_start + (old - s.old_start)) as u64;
        }
    }
    old_offset
}

/// Patches `stco` and `co64` chunk offset tables inside a serialized container buffer (`moov` / `moof`).
fn patch_chunk_offsets_in_buffer(
    buf: &mut [u8],
    range_start: usize,
    range_end: usize,
    shifts: &[TopLevelShift],
) -> Result<(), EngineError> {
    let boxes = parse_boxes(buf, range_start, range_end)?;
    for b in boxes {
        if &b.box_type == b"stco" {
            let p = b.start + b.header_len;
            if p + 8 <= b.end {
                let count = u32::from_be_bytes([buf[p + 4], buf[p + 5], buf[p + 6], buf[p + 7]]) as usize;
                let table_start = p + 8;
                if table_start + count * 4 <= b.end {
                    for i in 0..count {
                        let off_pos = table_start + i * 4;
                        let old_off = u32::from_be_bytes([
                            buf[off_pos],
                            buf[off_pos + 1],
                            buf[off_pos + 2],
                            buf[off_pos + 3],
                        ]) as u64;
                        let new_off = remap_offset(old_off, shifts) as u32;
                        buf[off_pos..off_pos + 4].copy_from_slice(&new_off.to_be_bytes());
                    }
                }
            }
        } else if &b.box_type == b"co64" {
            let p = b.start + b.header_len;
            if p + 8 <= b.end {
                let count = u32::from_be_bytes([buf[p + 4], buf[p + 5], buf[p + 6], buf[p + 7]]) as usize;
                let table_start = p + 8;
                if table_start + count * 8 <= b.end {
                    for i in 0..count {
                        let off_pos = table_start + i * 8;
                        let old_off = u64::from_be_bytes([
                            buf[off_pos],
                            buf[off_pos + 1],
                            buf[off_pos + 2],
                            buf[off_pos + 3],
                            buf[off_pos + 4],
                            buf[off_pos + 5],
                            buf[off_pos + 6],
                            buf[off_pos + 7],
                        ]);
                        let new_off = remap_offset(old_off, shifts);
                        buf[off_pos..off_pos + 8].copy_from_slice(&new_off.to_be_bytes());
                    }
                }
            }
        } else if CONTAINER_BOXES.contains(&b.box_type) {
            patch_chunk_offsets_in_buffer(buf, b.start + b.header_len, b.end, shifts)?;
        }
    }
    Ok(())
}

impl Inspector for IsobmffHandler {
    fn inspect(
        &self,
        data: &[u8],
        _options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let mut tags = Vec::new();
        inspect_recursive(data, 0, data.len(), &mut tags)?;
        Ok(tags)
    }
}

impl Cleaner for IsobmffHandler {
    fn clean(&self, data: &[u8], _options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let top_boxes = parse_boxes(data, 0, data.len())?;
        if top_boxes.is_empty() || !top_boxes.iter().any(|b| &b.box_type == b"ftyp") {
            return Err(EngineError::Malformed {
                format: "MP4/MOV",
                detail: "Missing ftyp box".to_string(),
            });
        }

        let mut stripped = 0usize;
        let mut out_parts: Vec<(TopLevelShift, Vec<u8>, bool)> = Vec::new();
        let mut new_cursor = 0usize;

        for b in top_boxes {
            if should_strip_box(data, &b) {
                stripped += 1;
                continue;
            }

            let (bytes, needs_offset_patch) = if CONTAINER_BOXES.contains(&b.box_type) {
                let children = clean_box_tree(data, b.start + b.header_len, b.end, &mut stripped)?;
                let mut boxed = Vec::with_capacity(b.header_len + children.len());
                write_box(&b.box_type, &children, b.is_size_zero, &mut boxed);
                (boxed, &b.box_type == b"moov" || &b.box_type == b"moof")
            } else {
                (data[b.start..b.end].to_vec(), false)
            };

            let shift = TopLevelShift {
                old_start: b.start,
                old_end: b.end,
                new_start: new_cursor,
            };
            new_cursor += bytes.len();
            out_parts.push((shift, bytes, needs_offset_patch));
        }

        let shifts: Vec<TopLevelShift> = out_parts.iter().map(|(s, _, _)| *s).collect();
        let mut out = Vec::with_capacity(new_cursor);
        for (_, mut part, needs_patch) in out_parts {
            if needs_patch {
                let len = part.len();
                patch_chunk_offsets_in_buffer(&mut part, 0, len, &shifts)?;
            }
            out.extend_from_slice(&part);
        }

        Ok(CleanOutput {
            bytes: out,
            stripped_items: stripped,
        })
    }
}
