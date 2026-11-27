use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct AviHandler;

#[derive(Debug, Clone)]
struct AviChunk {
    id: [u8; 4],
    start: usize,
    payload_start: usize,
    payload_len: usize,
    padded_end: usize,
}

fn parse_riff_chunks(data: &[u8], start: usize, end: usize) -> Result<Vec<AviChunk>, EngineError> {
    let mut chunks = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let id = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(size).ok_or_else(|| EngineError::Malformed {
            format: "AVI",
            detail: "RIFF chunk size overflow".to_string(),
        })?;
        if payload_end > end {
            return Err(EngineError::Malformed {
                format: "AVI",
                detail: format!("Chunk '{}' exceeds AVI bounds", String::from_utf8_lossy(&id)),
            });
        }
        let padded_end = if size % 2 == 1 && payload_end < end {
            payload_end + 1
        } else {
            payload_end
        };
        chunks.push(AviChunk {
            id,
            start: pos,
            payload_start,
            payload_len: size,
            padded_end,
        });
        pos = padded_end;
    }
    Ok(chunks)
}

fn is_info_list(data: &[u8], chunk: &AviChunk) -> bool {
    &chunk.id == b"LIST"
        && chunk.payload_len >= 4
        && &data[chunk.payload_start..chunk.payload_start + 4] == b"INFO"
}

fn is_hdrl_list(data: &[u8], chunk: &AviChunk) -> bool {
    &chunk.id == b"LIST"
        && chunk.payload_len >= 4
        && &data[chunk.payload_start..chunk.payload_start + 4] == b"hdrl"
}

fn is_movi_list(data: &[u8], chunk: &AviChunk) -> bool {
    &chunk.id == b"LIST"
        && chunk.payload_len >= 4
        && &data[chunk.payload_start..chunk.payload_start + 4] == b"movi"
}

fn is_metadata_chunk_id(id: &[u8; 4]) -> bool {
    matches!(id, b"EXIF" | b"XMP " | b"IDIT")
}

fn write_riff_chunk(id: &[u8; 4], payload: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

impl AviHandler {
    fn validate_root(data: &[u8]) -> Result<usize, EngineError> {
        if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"AVI " {
            return Err(EngineError::Malformed {
                format: "AVI",
                detail: "Missing RIFF/AVI header".to_string(),
            });
        }
        let riff_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let end = (8usize.saturating_add(riff_size)).min(data.len());
        Ok(end)
    }

    pub fn inspect_tags(data: &[u8]) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let end = Self::validate_root(data)?;
        let chunks = parse_riff_chunks(data, 12, end)?;
        let mut tags = Vec::new();

        for chunk in chunks {
            if is_info_list(data, &chunk) {
                let sub = parse_riff_chunks(data, chunk.payload_start + 4, chunk.payload_start + chunk.payload_len)?;
                if sub.is_empty() {
                    tags.push(MetadataTagPreview {
                        category: "RIFF INFO".to_string(),
                        name: "LIST INFO".to_string(),
                        value_preview: format!("{} bytes", chunk.payload_len),
                        will_strip: true,
                    });
                } else {
                    for s in sub {
                        let txt = String::from_utf8_lossy(
                            &data[s.payload_start..s.payload_start + s.payload_len],
                        )
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                        tags.push(MetadataTagPreview {
                            category: "RIFF INFO".to_string(),
                            name: String::from_utf8_lossy(&s.id).to_string(),
                            value_preview: if txt.len() > 64 {
                                format!("{}...", &txt[..61])
                            } else {
                                txt
                            },
                            will_strip: true,
                        });
                    }
                }
            } else if is_metadata_chunk_id(&chunk.id) {
                tags.push(MetadataTagPreview {
                    category: "Container".to_string(),
                    name: String::from_utf8_lossy(&chunk.id).to_string(),
                    value_preview: format!("{} bytes", chunk.payload_len),
                    will_strip: true,
                });
            } else if is_hdrl_list(data, &chunk) {
                let sub = parse_riff_chunks(data, chunk.payload_start + 4, chunk.payload_start + chunk.payload_len)?;
                for s in sub {
                    if is_info_list(data, &s) || is_metadata_chunk_id(&s.id) {
                        tags.push(MetadataTagPreview {
                            category: "RIFF INFO".to_string(),
                            name: String::from_utf8_lossy(&s.id).to_string(),
                            value_preview: format!("{} bytes", s.payload_len),
                            will_strip: true,
                        });
                    }
                }
            }
        }

        Ok(tags)
    }
}

impl Inspector for AviHandler {
    fn inspect(
        &self,
        data: &[u8],
        _options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        Self::inspect_tags(data)
    }
}

impl Cleaner for AviHandler {
    fn clean(&self, data: &[u8], _options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let end = Self::validate_root(data)?;
        let chunks = parse_riff_chunks(data, 12, end)?;

        let mut body = Vec::with_capacity(end);
        body.extend_from_slice(b"AVI ");
        let mut stripped_items = 0usize;

        let mut orig_movi_data_start: Option<usize> = None;
        let mut new_movi_data_start: Option<usize> = None;

        for chunk in chunks {
            if is_info_list(data, &chunk) || is_metadata_chunk_id(&chunk.id) {
                stripped_items += 1;
                continue;
            }

            if is_hdrl_list(data, &chunk) {
                let sub = parse_riff_chunks(
                    data,
                    chunk.payload_start + 4,
                    chunk.payload_start + chunk.payload_len,
                )?;
                let mut hdrl_body = Vec::with_capacity(chunk.payload_len);
                hdrl_body.extend_from_slice(b"hdrl");
                for s in sub {
                    if is_info_list(data, &s) || is_metadata_chunk_id(&s.id) {
                        stripped_items += 1;
                        continue;
                    }
                    hdrl_body.extend_from_slice(&data[s.start..s.padded_end]);
                }
                write_riff_chunk(b"LIST", &hdrl_body, &mut body);
                continue;
            }

            if is_movi_list(data, &chunk) {
                orig_movi_data_start = Some(chunk.payload_start + 4);
                new_movi_data_start = Some(8 + body.len() + 12);
                body.extend_from_slice(&data[chunk.start..chunk.padded_end]);
                continue;
            }

            if &chunk.id == b"idx1" {
                let mut idx_payload =
                    data[chunk.payload_start..chunk.payload_start + chunk.payload_len].to_vec();
                // Standard AVI idx1 offsets are relative to movi data start (first offset == 4).
                // If a muxer wrote file-absolute offsets (>= orig_movi_data_start), shift them cleanly.
                if let (Some(orig_m), Some(new_m)) = (orig_movi_data_start, new_movi_data_start)
                    && orig_m != new_m
                    && idx_payload.len() >= 16
                {
                    let delta = orig_m as isize - new_m as isize;
                    let first_off = u32::from_le_bytes([
                        idx_payload[8],
                        idx_payload[9],
                        idx_payload[10],
                        idx_payload[11],
                    ]) as usize;
                    if first_off >= orig_m {
                        for entry in idx_payload.as_chunks_mut::<16>().0 {
                            let old = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]])
                                as isize;
                            let adjusted = (old - delta).max(0) as u32;
                            entry[8..12].copy_from_slice(&adjusted.to_le_bytes());
                        }
                    }
                }
                write_riff_chunk(b"idx1", &idx_payload, &mut body);
                continue;
            }

            body.extend_from_slice(&data[chunk.start..chunk.padded_end]);
        }

        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);

        Ok(CleanOutput {
            bytes: out,
            stripped_items,
        })
    }
}
