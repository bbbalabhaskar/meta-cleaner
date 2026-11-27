use image::ImageFormat;
use img_parts::Bytes;
use img_parts::png::{Png, PngChunk};

use crate::engine::images::orientation::{parse_exif_details, reorient_image};
use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct PngHandler;

const CHUNK_EXIF: [u8; 4] = *b"eXIf";
const CHUNK_TEXT: [u8; 4] = *b"tEXt";
const CHUNK_ZTXT: [u8; 4] = *b"zTXt";
const CHUNK_ITXT: [u8; 4] = *b"iTXt";
const CHUNK_TIME: [u8; 4] = *b"tIME";
const CHUNK_ICCP: [u8; 4] = *b"iCCP";
const CHUNK_IHDR: [u8; 4] = *b"IHDR";

impl PngHandler {
    fn parse(data: &[u8]) -> Result<Png, EngineError> {
        Png::from_bytes(Bytes::copy_from_slice(data)).map_err(|e| EngineError::Malformed {
            format: "PNG",
            detail: e.to_string(),
        })
    }

    pub fn inspect_details(
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<(Option<u16>, bool, Vec<MetadataTagPreview>), EngineError> {
        let png = Self::parse(data)?;
        let mut tags = Vec::new();
        let mut orientation = None;
        let mut has_icc = false;

        for chunk in png.chunks() {
            let kind = chunk.kind();
            let contents = chunk.contents();
            match kind {
                CHUNK_EXIF => {
                    let (orient, exif_tags) = parse_exif_details(contents);
                    if orient.is_some() {
                        orientation = orient;
                    }
                    if exif_tags.is_empty() {
                        tags.push(MetadataTagPreview {
                            category: "EXIF".to_string(),
                            name: "eXIf Chunk".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: true,
                        });
                    } else {
                        tags.extend(exif_tags);
                    }
                }
                CHUNK_TEXT | CHUNK_ZTXT | CHUNK_ITXT => {
                    let key = contents
                        .split(|&b| b == 0)
                        .next()
                        .map(|k| String::from_utf8_lossy(k).to_string())
                        .unwrap_or_else(|| "Text".to_string());
                    let chunk_name = String::from_utf8_lossy(&kind).to_string();
                    tags.push(MetadataTagPreview {
                        category: "PNG Text".to_string(),
                        name: format!("{chunk_name}: {key}"),
                        value_preview: format!("{} bytes", contents.len()),
                        will_strip: true,
                    });
                }
                CHUNK_TIME => {
                    tags.push(MetadataTagPreview {
                        category: "Timestamp".to_string(),
                        name: "tIME Chunk".to_string(),
                        value_preview: format!("{} bytes", contents.len()),
                        will_strip: true,
                    });
                }
                CHUNK_ICCP => {
                    has_icc = true;
                    tags.push(MetadataTagPreview {
                        category: "ICC".to_string(),
                        name: "iCCP Color Profile".to_string(),
                        value_preview: format!("{} bytes", contents.len()),
                        will_strip: !options.preserve_icc,
                    });
                }
                _ => {}
            }
        }

        Ok((orientation, has_icc, tags))
    }
}

impl Inspector for PngHandler {
    fn inspect(
        &self,
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let (_, _, tags) = Self::inspect_details(data, options)?;
        Ok(tags)
    }
}

impl Cleaner for PngHandler {
    fn clean(&self, data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let png = Self::parse(data)?;
        let (orientation, _, _) = Self::inspect_details(data, options)?;

        let icc_chunk: Option<PngChunk> = if options.preserve_icc {
            png.chunks().iter().find(|c| c.kind() == CHUNK_ICCP).cloned()
        } else {
            None
        };

        if options.auto_orientation
            && let Some(orient) = orientation
            && (2..=8).contains(&orient)
        {
            let reencoded = reorient_image(data, ImageFormat::Png, orient)?;
            let mut clean_png = Self::parse(&reencoded)?;
            let stripped = strip_png_chunks(&mut clean_png, options.preserve_icc);
            if let Some(icc) = icc_chunk
                && !clean_png.chunks().iter().any(|c| c.kind() == CHUNK_ICCP)
            {
                let insert_idx = clean_png
                    .chunks()
                    .iter()
                    .position(|c| c.kind() == CHUNK_IHDR)
                    .map(|i| i + 1)
                    .unwrap_or(0);
                clean_png.chunks_mut().insert(insert_idx, icc);
            }
            let mut out = Vec::with_capacity(reencoded.len());
            clean_png.encoder().write_to(&mut out)?;
            return Ok(CleanOutput {
                bytes: out,
                stripped_items: stripped + 1,
            });
        }

        let mut clean_png = png;
        let stripped_items = strip_png_chunks(&mut clean_png, options.preserve_icc);
        let mut out = Vec::with_capacity(data.len());
        clean_png.encoder().write_to(&mut out)?;
        Ok(CleanOutput {
            bytes: out,
            stripped_items,
        })
    }
}

fn strip_png_chunks(png: &mut Png, preserve_icc: bool) -> usize {
    let mut stripped = 0usize;
    let chunks = png.chunks_mut();
    let mut i = 0;
    while i < chunks.len() {
        let kind = chunks[i].kind();
        let should_strip = match kind {
            CHUNK_EXIF | CHUNK_TEXT | CHUNK_ZTXT | CHUNK_ITXT | CHUNK_TIME => true,
            CHUNK_ICCP => !preserve_icc,
            _ => false,
        };
        if should_strip {
            chunks.remove(i);
            stripped += 1;
        } else {
            i += 1;
        }
    }
    stripped
}
