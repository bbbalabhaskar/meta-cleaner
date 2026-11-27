use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct EbmlHandler;

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_INFO: u32 = 0x1549_A966;
const ID_TAGS: u32 = 0x1254_C367;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_VOID: u32 = 0xEC;

// Info metadata elements to strip
const ID_WRITING_APP: u32 = 0x5741;
const ID_MUXING_APP: u32 = 0x4D80;
const ID_DATE_UTC: u32 = 0x4461;
const ID_TITLE: u32 = 0x7BA9;

#[derive(Debug, Clone)]
struct EbmlElem {
    id: u32,
    start: usize,
    payload_start: usize,
    end: usize,
    size_vint_start: usize,
    size_vint_len: usize,
    unknown_size: bool,
}

fn read_vint_id(data: &[u8], pos: usize) -> Result<(u32, usize), EngineError> {
    if pos >= data.len() {
        return Err(EngineError::Malformed {
            format: "MKV/WebM",
            detail: "Unexpected EOF reading EBML ID".to_string(),
        });
    }
    let b0 = data[pos];
    if b0 == 0 {
        return Err(EngineError::Malformed {
            format: "MKV/WebM",
            detail: "Invalid EBML ID leading zero".to_string(),
        });
    }
    let len = b0.leading_zeros() as usize + 1;
    if len > 4 || pos + len > data.len() {
        return Err(EngineError::Malformed {
            format: "MKV/WebM",
            detail: "Truncated or oversized EBML ID".to_string(),
        });
    }
    let mut id = 0u32;
    for &b in &data[pos..pos + len] {
        id = (id << 8) | b as u32;
    }
    Ok((id, len))
}

fn read_vint_size(data: &[u8], pos: usize) -> Result<(u64, usize, bool), EngineError> {
    if pos >= data.len() {
        return Err(EngineError::Malformed {
            format: "MKV/WebM",
            detail: "Unexpected EOF reading EBML size".to_string(),
        });
    }
    let b0 = data[pos];
    if b0 == 0 {
        return Err(EngineError::Malformed {
            format: "MKV/WebM",
            detail: "Invalid EBML size VINT".to_string(),
        });
    }
    let len = b0.leading_zeros() as usize + 1;
    if len > 8 || pos + len > data.len() {
        return Err(EngineError::Malformed {
            format: "MKV/WebM",
            detail: "Truncated EBML size VINT".to_string(),
        });
    }
    let mask = 0xFFu8 >> len;
    let mut val = (b0 & mask) as u64;
    let mut all_ones = (b0 & mask) == mask;
    for &b in &data[pos + 1..pos + len] {
        val = (val << 8) | b as u64;
        if b != 0xFF {
            all_ones = false;
        }
    }
    Ok((val, len, all_ones))
}

fn parse_elements(data: &[u8], start: usize, end: usize) -> Result<Vec<EbmlElem>, EngineError> {
    let mut elems = Vec::new();
    let mut pos = start;
    while pos < end {
        let elem_start = pos;
        let (id, id_len) = read_vint_id(data, pos)?;
        let size_vint_start = pos + id_len;
        let (size_val, size_len, unknown) = read_vint_size(data, size_vint_start)?;
        let payload_start = size_vint_start + size_len;
        let elem_end = if unknown {
            end
        } else {
            let sz = usize::try_from(size_val).map_err(|_| EngineError::Malformed {
                format: "MKV/WebM",
                detail: "EBML size overflow".to_string(),
            })?;
            payload_start.checked_add(sz).ok_or_else(|| EngineError::Malformed {
                format: "MKV/WebM",
                detail: "EBML element end overflow".to_string(),
            })?
        };
        if elem_end > end {
            return Err(EngineError::Malformed {
                format: "MKV/WebM",
                detail: format!("EBML element 0x{id:X} exceeds parent bounds"),
            });
        }
        elems.push(EbmlElem {
            id,
            start: elem_start,
            payload_start,
            end: elem_end,
            size_vint_start,
            size_vint_len: size_len,
            unknown_size: unknown,
        });
        pos = elem_end;
    }
    Ok(elems)
}

/// Encodes an EBML `Void` (`0xEC`) element of exact total byte length `total_len` (`>= 2`).
fn make_void_element(total_len: usize) -> Vec<u8> {
    debug_assert!(total_len >= 2);
    // Determine minimal VINT size byte width such that 1 (0xEC) + width + payload == total_len
    let mut width = 1usize;
    while width <= 8 {
        let payload_len = total_len.saturating_sub(1 + width);
        let max_val = (1u64 << (7 * width)) - 2; // reserve all-ones
        if (payload_len as u64) <= max_val {
            let mut out = Vec::with_capacity(total_len);
            out.push(ID_VOID as u8);
            let marker = 1u64 << (7 * width);
            let encoded = marker | (payload_len as u64);
            let be = encoded.to_be_bytes();
            out.extend_from_slice(&be[8 - width..]);
            out.resize(total_len, 0);
            return out;
        }
        width += 1;
    }
    // Fallback unreachable for realistic element sizes
    vec![ID_VOID as u8, 0x80]
}

fn encode_vint_size_fixed_width(val: u64, width: usize) -> Option<Vec<u8>> {
    if width == 0 || width > 8 {
        return None;
    }
    let max_val = (1u64 << (7 * width)) - 2;
    if val > max_val {
        return None;
    }
    let marker = 1u64 << (7 * width);
    let encoded = marker | val;
    let be = encoded.to_be_bytes();
    Some(be[8 - width..].to_vec())
}

fn is_stripped_info_id(id: u32) -> Option<(&'static str, &'static str)> {
    match id {
        ID_WRITING_APP => Some(("Encoder", "WritingApp")),
        ID_MUXING_APP => Some(("Encoder", "MuxingApp")),
        ID_DATE_UTC => Some(("Timestamp", "DateUTC")),
        ID_TITLE => Some(("Title", "Segment Title")),
        _ => None,
    }
}

impl EbmlHandler {
    pub fn inspect_tags(data: &[u8]) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let top = parse_elements(data, 0, data.len())?;
        if top.is_empty() || top[0].id != ID_EBML {
            return Err(EngineError::Malformed {
                format: "MKV/WebM",
                detail: "Missing EBML header element".to_string(),
            });
        }
        let mut tags = Vec::new();
        for elem in top {
            if elem.id == ID_SEGMENT {
                let children = parse_elements(data, elem.payload_start, elem.end)?;
                for child in children {
                    match child.id {
                        ID_TAGS => {
                            tags.push(MetadataTagPreview {
                                category: "Tags".to_string(),
                                name: "Matroska Tags Element".to_string(),
                                value_preview: format!("{} bytes", child.end - child.start),
                                will_strip: true,
                            });
                        }
                        ID_INFO => {
                            let info_children = parse_elements(data, child.payload_start, child.end)?;
                            for ic in info_children {
                                if let Some((cat, name)) = is_stripped_info_id(ic.id) {
                                    let preview = if ic.id == ID_DATE_UTC {
                                        format!("{} bytes", ic.end - ic.payload_start)
                                    } else {
                                        let s = String::from_utf8_lossy(&data[ic.payload_start..ic.end])
                                            .trim_end_matches('\0')
                                            .to_string();
                                        if s.len() > 64 {
                                            format!("{}...", &s[..61])
                                        } else {
                                            s
                                        }
                                    };
                                    tags.push(MetadataTagPreview {
                                        category: cat.to_string(),
                                        name: name.to_string(),
                                        value_preview: preview,
                                        will_strip: true,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(tags)
    }
}

impl Inspector for EbmlHandler {
    fn inspect(
        &self,
        data: &[u8],
        _options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        Self::inspect_tags(data)
    }
}

impl Cleaner for EbmlHandler {
    fn clean(&self, data: &[u8], _options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let top = parse_elements(data, 0, data.len())?;
        if top.is_empty() || top[0].id != ID_EBML {
            return Err(EngineError::Malformed {
                format: "MKV/WebM",
                detail: "Missing EBML header element".to_string(),
            });
        }

        let mut out = Vec::with_capacity(data.len());
        let mut stripped_items = 0usize;

        for elem in top {
            if elem.id != ID_SEGMENT {
                out.extend_from_slice(&data[elem.start..elem.end]);
                continue;
            }

            let seg_children = parse_elements(data, elem.payload_start, elem.end)?;
            let mut seg_payload = Vec::with_capacity(elem.end - elem.payload_start);

            // Check if any Tags element can be cleanly truncated (no Cluster/Cues follow it).
            let mut tags_dropped_at_end = false;

            for (idx, child) in seg_children.iter().enumerate() {
                match child.id {
                    ID_TAGS => {
                        stripped_items += 1;
                        let has_subsequent_offsets = seg_children[idx + 1..]
                            .iter()
                            .any(|later| later.id == ID_CLUSTER || later.id == ID_CUES);
                        if has_subsequent_offsets {
                            // Preserve exact Segment-relative offsets of later Clusters/Cues via EBML Void padding.
                            seg_payload.extend_from_slice(&make_void_element(child.end - child.start));
                        } else {
                            tags_dropped_at_end = true;
                        }
                    }
                    ID_INFO => {
                        // Replace stripped Info sub-elements with exact-length Void padding so Info keeps
                        // its original size and Segment-relative offsets in SeekHead/Cues stay 100% valid.
                        let info_header_len = child.payload_start - child.start;
                        seg_payload.extend_from_slice(&data[child.start..child.start + info_header_len]);
                        let info_children = parse_elements(data, child.payload_start, child.end)?;
                        for ic in info_children {
                            if is_stripped_info_id(ic.id).is_some() {
                                stripped_items += 1;
                                seg_payload.extend_from_slice(&make_void_element(ic.end - ic.start));
                            } else {
                                seg_payload.extend_from_slice(&data[ic.start..ic.end]);
                            }
                        }
                    }
                    _ => {
                        seg_payload.extend_from_slice(&data[child.start..child.end]);
                    }
                }
            }

            // If a trailing Tags element was dropped, blank out any SeekHead entry pointing to Tags.
            if tags_dropped_at_end {
                blank_tags_seek_entries(&mut seg_payload);
            }

            // Write Segment header with updated size (keeping original VINT width if known size)
            out.extend_from_slice(&data[elem.start..elem.size_vint_start]);
            if elem.unknown_size {
                out.extend_from_slice(&data[elem.size_vint_start..elem.payload_start]);
            } else if let Some(new_vint) =
                encode_vint_size_fixed_width(seg_payload.len() as u64, elem.size_vint_len)
            {
                out.extend_from_slice(&new_vint);
            } else {
                out.extend_from_slice(&data[elem.size_vint_start..elem.payload_start]);
            }
            out.extend_from_slice(&seg_payload);
        }

        Ok(CleanOutput {
            bytes: out,
            stripped_items,
        })
    }
}

fn blank_tags_seek_entries(seg_payload: &mut [u8]) {
    let Ok(children) = parse_elements(seg_payload, 0, seg_payload.len()) else {
        return;
    };
    let mut voids_to_write: Vec<(usize, usize)> = Vec::new();
    for child in children {
        if child.id == ID_SEEK_HEAD {
            let Ok(seeks) = parse_elements(seg_payload, child.payload_start, child.end) else {
                continue;
            };
            for seek in seeks {
                if seek.id == ID_SEEK {
                    let Ok(fields) = parse_elements(seg_payload, seek.payload_start, seek.end) else {
                        continue;
                    };
                    let points_to_tags = fields.iter().any(|f| {
                        f.id == ID_SEEK_ID
                            && f.end - f.payload_start == 4
                            && u32::from_be_bytes([
                                seg_payload[f.payload_start],
                                seg_payload[f.payload_start + 1],
                                seg_payload[f.payload_start + 2],
                                seg_payload[f.payload_start + 3],
                            ]) == ID_TAGS
                    });
                    if points_to_tags {
                        voids_to_write.push((seek.start, seek.end));
                    }
                }
            }
        }
    }
    for (s, e) in voids_to_write {
        let void_bytes = make_void_element(e - s);
        seg_payload[s..e].copy_from_slice(&void_bytes);
    }
}
