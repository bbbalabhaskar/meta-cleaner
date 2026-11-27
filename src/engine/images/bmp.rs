use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct BmpHandler;

const PROFILE_EMBEDDED: u32 = 0x4D42_4544; // 'MBED'
const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'

impl BmpHandler {
    fn validate_header(data: &[u8]) -> Result<(usize, usize, usize), EngineError> {
        if data.len() < 26 || &data[..2] != b"BM" {
            return Err(EngineError::Malformed {
                format: "BMP",
                detail: "Missing BM signature or truncated header".to_string(),
            });
        }
        let bf_off_bits = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;
        let dib_size = u32::from_le_bytes([data[14], data[15], data[16], data[17]]) as usize;
        if !matches!(dib_size, 12 | 40 | 52 | 56 | 64 | 108 | 124) || 14 + dib_size > data.len() {
            return Err(EngineError::Malformed {
                format: "BMP",
                detail: "Unsupported or truncated DIB header".to_string(),
            });
        }
        if bf_off_bits > data.len() {
            return Err(EngineError::Malformed {
                format: "BMP",
                detail: "Pixel offset exceeds file length".to_string(),
            });
        }

        // Compute declared pixel array byte length if possible
        let declared_end = compute_declared_pixel_end(data, bf_off_bits, dib_size).min(data.len());
        Ok((bf_off_bits, dib_size, declared_end))
    }

    pub fn inspect_details(
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<(bool, Vec<MetadataTagPreview>), EngineError> {
        let (_bf_off_bits, dib_size, declared_end) = Self::validate_header(data)?;
        let mut tags = Vec::new();
        let mut has_icc = false;

        if dib_size == 124 && data.len() >= 14 + 124 {
            // BITMAPV5HEADER: bV5CSType at 14+56..60, bV5ProfileData at 14+112..116, bV5ProfileSize at 14+116..120
            let cs_type = u32::from_le_bytes([data[70], data[71], data[72], data[73]]);
            let prof_size = u32::from_le_bytes([data[130], data[131], data[132], data[133]]);
            if cs_type == PROFILE_EMBEDDED && prof_size > 0 {
                has_icc = true;
                tags.push(MetadataTagPreview {
                    category: "ICC".to_string(),
                    name: "BMP V5 Embedded ICC Profile".to_string(),
                    value_preview: format!("{prof_size} bytes"),
                    will_strip: !options.preserve_icc,
                });
            }
        }

        if declared_end < data.len() {
            let trailing = data.len() - declared_end;
            // Don't double-count an embedded ICC profile located after pixels
            let is_only_icc = has_icc && dib_size == 124 && {
                let prof_data_off =
                    14usize + u32::from_le_bytes([data[126], data[127], data[128], data[129]]) as usize;
                let prof_size =
                    u32::from_le_bytes([data[130], data[131], data[132], data[133]]) as usize;
                prof_data_off >= declared_end && prof_data_off + prof_size == data.len()
            };
            if !is_only_icc {
                tags.push(MetadataTagPreview {
                    category: "Container".to_string(),
                    name: "Trailing Metadata / Padding".to_string(),
                    value_preview: format!("{trailing} bytes"),
                    will_strip: true,
                });
            }
        }

        Ok((has_icc, tags))
    }
}

fn compute_declared_pixel_end(data: &[u8], bf_off_bits: usize, dib_size: usize) -> usize {
    if dib_size == 12 {
        let w = u16::from_le_bytes([data[18], data[19]]) as usize;
        let h = u16::from_le_bytes([data[20], data[21]]) as usize;
        let bpp = u16::from_le_bytes([data[24], data[25]]) as usize;
        let stride = (w * bpp).div_ceil(32) * 4;
        bf_off_bits.saturating_add(stride * h)
    } else {
        let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]).unsigned_abs() as usize;
        let h = i32::from_le_bytes([data[22], data[23], data[24], data[25]]).unsigned_abs() as usize;
        let bpp = u16::from_le_bytes([data[28], data[29]]) as usize;
        let size_image = u32::from_le_bytes([data[34], data[35], data[36], data[37]]) as usize;
        let computed = ((w * bpp).div_ceil(32) * 4).saturating_mul(h);
        let pixel_bytes = if size_image > 0 { size_image } else { computed };
        bf_off_bits.saturating_add(pixel_bytes)
    }
}

impl Inspector for BmpHandler {
    fn inspect(
        &self,
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let (_, tags) = Self::inspect_details(data, options)?;
        Ok(tags)
    }
}

impl Cleaner for BmpHandler {
    fn clean(&self, data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let (_bf_off_bits, dib_size, declared_end) = Self::validate_header(data)?;
        let mut out = data.to_vec();
        let mut stripped_items = 0usize;

        let mut keep_end = declared_end;
        if dib_size == 124 && out.len() >= 14 + 124 {
            let cs_type = u32::from_le_bytes([out[70], out[71], out[72], out[73]]);
            let prof_data = u32::from_le_bytes([out[126], out[127], out[128], out[129]]) as usize;
            let prof_size = u32::from_le_bytes([out[130], out[131], out[132], out[133]]) as usize;
            let prof_abs_start = 14usize.saturating_add(prof_data);
            let prof_abs_end = prof_abs_start.saturating_add(prof_size);

            if cs_type == PROFILE_EMBEDDED && prof_size > 0 && prof_abs_end <= out.len() {
                if !options.preserve_icc {
                    out[70..74].copy_from_slice(&LCS_SRGB.to_le_bytes());
                    out[126..130].copy_from_slice(&0u32.to_le_bytes());
                    out[130..134].copy_from_slice(&0u32.to_le_bytes());
                    stripped_items += 1;
                } else {
                    keep_end = keep_end.max(prof_abs_end);
                }
            }
        }

        if keep_end < out.len() {
            out.truncate(keep_end);
            stripped_items += 1;
        }

        let new_size = out.len() as u32;
        out[2..6].copy_from_slice(&new_size.to_le_bytes());

        Ok(CleanOutput {
            bytes: out,
            stripped_items,
        })
    }
}
