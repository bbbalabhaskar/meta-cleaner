use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct GifHandler;

impl GifHandler {
    fn process(
        data: &[u8],
        strip: bool,
    ) -> Result<(Vec<MetadataTagPreview>, Vec<u8>, usize), EngineError> {
        if data.len() < 14 || (&data[..6] != b"GIF87a" && &data[..6] != b"GIF89a") {
            return Err(EngineError::Malformed {
                format: "GIF",
                detail: "Missing GIF87a/GIF89a header".to_string(),
            });
        }

        let mut out = Vec::new();
        let mut tags = Vec::new();
        let mut stripped = 0usize;

        // Logical Screen Descriptor starts at offset 6 (7 bytes)
        let packed = data[10];
        let has_gct = (packed & 0x80) != 0;
        let gct_len = if has_gct {
            3 * (1usize << ((packed & 0x07) + 1))
        } else {
            0
        };
        let mut pos = 13 + gct_len;
        if pos > data.len() {
            return Err(EngineError::Malformed {
                format: "GIF",
                detail: "Truncated Global Color Table".to_string(),
            });
        }
        if strip {
            out.extend_from_slice(&data[..pos]);
        }

        while pos < data.len() {
            let introducer = data[pos];
            match introducer {
                0x3B => {
                    // GIF Trailer
                    if strip {
                        out.push(0x3B);
                    }
                    return Ok((tags, out, stripped));
                }
                0x2C => {
                    // Image Descriptor (10 bytes total including 0x2C)
                    let block_start = pos;
                    if pos + 10 > data.len() {
                        return Err(EngineError::Malformed {
                            format: "GIF",
                            detail: "Truncated Image Descriptor".to_string(),
                        });
                    }
                    let lct_packed = data[pos + 9];
                    let has_lct = (lct_packed & 0x80) != 0;
                    let lct_len = if has_lct {
                        3 * (1usize << ((lct_packed & 0x07) + 1))
                    } else {
                        0
                    };
                    pos += 10 + lct_len;
                    // LZW minimum code size (1 byte) + sub-blocks
                    if pos >= data.len() {
                        return Err(EngineError::Malformed {
                            format: "GIF",
                            detail: "Truncated image LZW data".to_string(),
                        });
                    }
                    pos += 1;
                    pos = skip_sub_blocks(data, pos)?;
                    if strip {
                        out.extend_from_slice(&data[block_start..pos]);
                    }
                }
                0x21 => {
                    // Extension Introducer
                    let block_start = pos;
                    if pos + 2 > data.len() {
                        return Err(EngineError::Malformed {
                            format: "GIF",
                            detail: "Truncated extension block".to_string(),
                        });
                    }
                    let label = data[pos + 1];
                    pos += 2;

                    match label {
                        0xFE => {
                            // Comment Extension
                            let sub_start = pos;
                            pos = skip_sub_blocks(data, pos)?;
                            let preview = collect_sub_block_text(&data[sub_start..pos]);
                            tags.push(MetadataTagPreview {
                                category: "Comment".to_string(),
                                name: "GIF Comment Extension".to_string(),
                                value_preview: preview,
                                will_strip: true,
                            });
                            stripped += 1;
                        }
                        0xFF => {
                            // Application Extension: 1 byte block size (usually 11) + identifier
                            if pos >= data.len() {
                                return Err(EngineError::Malformed {
                                    format: "GIF",
                                    detail: "Truncated Application Extension".to_string(),
                                });
                            }
                            let app_block_len = data[pos] as usize;
                            if pos + 1 + app_block_len > data.len() {
                                return Err(EngineError::Malformed {
                                    format: "GIF",
                                    detail: "Invalid Application Extension length".to_string(),
                                });
                            }
                            let app_id = &data[pos + 1..pos + 1 + app_block_len];
                            let is_animation_ext =
                                app_id == b"NETSCAPE2.0" || app_id == b"ANIMEXTS1.0";
                            pos += 1 + app_block_len;
                            pos = skip_sub_blocks(data, pos)?;

                            if is_animation_ext {
                                if strip {
                                    out.extend_from_slice(&data[block_start..pos]);
                                }
                            } else {
                                let app_name = String::from_utf8_lossy(app_id).trim().to_string();
                                tags.push(MetadataTagPreview {
                                    category: if app_name.contains("XMP") {
                                        "XMP".to_string()
                                    } else {
                                        "Application".to_string()
                                    },
                                    name: format!("GIF AppExt ({app_name})"),
                                    value_preview: format!("{} bytes", pos - block_start),
                                    will_strip: true,
                                });
                                stripped += 1;
                            }
                        }
                        _ => {
                            // Graphic Control Extension (0xF9), Plain Text (0x01), etc. -> keep
                            pos = skip_sub_blocks(data, pos)?;
                            if strip {
                                out.extend_from_slice(&data[block_start..pos]);
                            }
                        }
                    }
                }
                other => {
                    return Err(EngineError::Malformed {
                        format: "GIF",
                        detail: format!("Unexpected block introducer 0x{other:02X}"),
                    });
                }
            }
        }

        // Some valid GIFs omit the trailing 0x3B byte; append cleanly if needed.
        if strip {
            out.push(0x3B);
        }
        Ok((tags, out, stripped))
    }
}

fn skip_sub_blocks(data: &[u8], mut pos: usize) -> Result<usize, EngineError> {
    loop {
        if pos >= data.len() {
            return Err(EngineError::Malformed {
                format: "GIF",
                detail: "Unterminated GIF sub-block chain".to_string(),
            });
        }
        let len = data[pos] as usize;
        pos += 1;
        if len == 0 {
            return Ok(pos);
        }
        if pos + len > data.len() {
            return Err(EngineError::Malformed {
                format: "GIF",
                detail: "Truncated GIF sub-block".to_string(),
            });
        }
        pos += len;
    }
}

fn collect_sub_block_text(slice: &[u8]) -> String {
    let mut text = Vec::new();
    let mut i = 0;
    while i < slice.len() {
        let len = slice[i] as usize;
        i += 1;
        if len == 0 || i + len > slice.len() {
            break;
        }
        text.extend_from_slice(&slice[i..i + len]);
        i += len;
    }
    let s = String::from_utf8_lossy(&text).trim().to_string();
    if s.len() > 64 {
        format!("{}...", &s[..61])
    } else if s.is_empty() {
        format!("{} bytes", text.len())
    } else {
        s
    }
}

impl Inspector for GifHandler {
    fn inspect(
        &self,
        data: &[u8],
        _options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let (tags, _, _) = Self::process(data, false)?;
        Ok(tags)
    }
}

impl Cleaner for GifHandler {
    fn clean(&self, data: &[u8], _options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let (_, bytes, stripped_items) = Self::process(data, true)?;
        Ok(CleanOutput {
            bytes,
            stripped_items,
        })
    }
}
