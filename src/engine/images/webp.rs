use image::ImageFormat;

use crate::engine::images::orientation::{parse_exif_details, reorient_image};
use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct WebpHandler;

#[derive(Debug, Clone)]
struct RiffSubChunk {
    id: [u8; 4],
    payload: Vec<u8>,
}

const VP8X_FLAG_ICCP: u8 = 0x20;
const VP8X_FLAG_EXIF: u8 = 0x08;
const VP8X_FLAG_XMP: u8 = 0x04;

impl WebpHandler {
    fn parse_chunks(data: &[u8]) -> Result<Vec<RiffSubChunk>, EngineError> {
        if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
            return Err(EngineError::Malformed {
                format: "WebP",
                detail: "Missing RIFF/WEBP signature".to_string(),
            });
        }
        let declared_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let end_limit = (8usize.saturating_add(declared_size)).min(data.len());
        if declared_size < 4 || data.len() < 12 {
            return Err(EngineError::Malformed {
                format: "WebP",
                detail: "Truncated RIFF header".to_string(),
            });
        }

        let mut chunks = Vec::new();
        let mut pos = 12usize;
        while pos + 8 <= end_limit {
            let id: [u8; 4] = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
            let size = u32::from_le_bytes([
                data[pos + 4],
                data[pos + 5],
                data[pos + 6],
                data[pos + 7],
            ]) as usize;
            pos += 8;
            if pos + size > data.len() {
                return Err(EngineError::Malformed {
                    format: "WebP",
                    detail: format!(
                        "Chunk {} exceeds file length",
                        String::from_utf8_lossy(&id)
                    ),
                });
            }
            let payload = data[pos..pos + size].to_vec();
            pos += size;
            // RIFF chunks are padded to an even byte boundary.
            if size % 2 == 1 && pos < data.len() {
                pos += 1;
            }
            chunks.push(RiffSubChunk { id, payload });
        }

        if chunks.is_empty() {
            return Err(EngineError::Malformed {
                format: "WebP",
                detail: "No WebP chunks found".to_string(),
            });
        }

        Ok(chunks)
    }

    fn encode_chunks(chunks: &[RiffSubChunk]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"WEBP");
        for chunk in chunks {
            body.extend_from_slice(&chunk.id);
            let len = chunk.payload.len() as u32;
            body.extend_from_slice(&len.to_le_bytes());
            body.extend_from_slice(&chunk.payload);
            if chunk.payload.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    pub fn inspect_details(
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<(Option<u16>, bool, Vec<MetadataTagPreview>), EngineError> {
        let chunks = Self::parse_chunks(data)?;
        let mut tags = Vec::new();
        let mut orientation = None;
        let mut has_icc = false;

        for chunk in &chunks {
            match &chunk.id {
                b"EXIF" => {
                    let tiff = chunk.payload.strip_prefix(b"Exif\0\0").unwrap_or(&chunk.payload);
                    let (orient, exif_tags) = parse_exif_details(tiff);
                    if orient.is_some() {
                        orientation = orient;
                    }
                    if exif_tags.is_empty() {
                        tags.push(MetadataTagPreview {
                            category: "EXIF".to_string(),
                            name: "WebP EXIF Chunk".to_string(),
                            value_preview: format!("{} bytes", chunk.payload.len()),
                            will_strip: true,
                        });
                    } else {
                        tags.extend(exif_tags);
                    }
                }
                b"XMP " => {
                    tags.push(MetadataTagPreview {
                        category: "XMP".to_string(),
                        name: "WebP XMP Chunk".to_string(),
                        value_preview: format!("{} bytes", chunk.payload.len()),
                        will_strip: true,
                    });
                }
                b"ICCP" => {
                    has_icc = true;
                    tags.push(MetadataTagPreview {
                        category: "ICC".to_string(),
                        name: "WebP ICCP Profile".to_string(),
                        value_preview: format!("{} bytes", chunk.payload.len()),
                        will_strip: !options.preserve_icc,
                    });
                }
                _ => {}
            }
        }

        Ok((orientation, has_icc, tags))
    }
}

impl Inspector for WebpHandler {
    fn inspect(
        &self,
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let (_, _, tags) = Self::inspect_details(data, options)?;
        Ok(tags)
    }
}

impl Cleaner for WebpHandler {
    fn clean(&self, data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let chunks = Self::parse_chunks(data)?;
        let (orientation, _, _) = Self::inspect_details(data, options)?;

        let icc_chunk = if options.preserve_icc {
            chunks.iter().find(|c| &c.id == b"ICCP").cloned()
        } else {
            None
        };

        if options.auto_orientation
            && let Some(orient) = orientation
            && (2..=8).contains(&orient)
        {
            let reencoded = reorient_image(data, ImageFormat::WebP, orient)?;
            let mut clean_chunks = Self::parse_chunks(&reencoded)?;
            let stripped = strip_webp_chunks(&mut clean_chunks, options.preserve_icc);
            if let Some(icc) = icc_chunk
                && !clean_chunks.iter().any(|c| &c.id == b"ICCP")
            {
                // Ensure VP8X exists or insert ICCP cleanly if VP8X is present
                insert_webp_icc(&mut clean_chunks, icc);
            }
            return Ok(CleanOutput {
                bytes: Self::encode_chunks(&clean_chunks),
                stripped_items: stripped + 1,
            });
        }

        let mut clean_chunks = chunks;
        let stripped_items = strip_webp_chunks(&mut clean_chunks, options.preserve_icc);
        Ok(CleanOutput {
            bytes: Self::encode_chunks(&clean_chunks),
            stripped_items,
        })
    }
}

fn strip_webp_chunks(chunks: &mut Vec<RiffSubChunk>, preserve_icc: bool) -> usize {
    let mut stripped = 0usize;
    chunks.retain(|chunk| {
        let remove = match &chunk.id {
            b"EXIF" | b"XMP " => true,
            b"ICCP" => !preserve_icc,
            _ => false,
        };
        if remove {
            stripped += 1;
        }
        !remove
    });

    // Clear EXIF / XMP (and ICCP if stripped) flags in VP8X extended header so WebP remains valid.
    for chunk in chunks.iter_mut() {
        if &chunk.id == b"VP8X" && !chunk.payload.is_empty() {
            chunk.payload[0] &= !(VP8X_FLAG_EXIF | VP8X_FLAG_XMP);
            if !preserve_icc {
                chunk.payload[0] &= !VP8X_FLAG_ICCP;
            }
        }
    }

    stripped
}

fn insert_webp_icc(chunks: &mut Vec<RiffSubChunk>, icc: RiffSubChunk) {
    if let Some(vp8x_idx) = chunks.iter().position(|c| &c.id == b"VP8X") {
        if !chunks[vp8x_idx].payload.is_empty() {
            chunks[vp8x_idx].payload[0] |= VP8X_FLAG_ICCP;
        }
        chunks.insert(vp8x_idx + 1, icc);
    }
}
