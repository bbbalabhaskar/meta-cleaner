use image::ImageFormat;
use img_parts::Bytes;
use img_parts::jpeg::{Jpeg, JpegSegment, markers};

use crate::engine::images::orientation::{parse_exif_details, reorient_image};
use crate::engine::types::{CleanOptions, CleanOutput, Cleaner, EngineError, Inspector, MetadataTagPreview};

pub struct JpegHandler;

const EXIF_HEADER: &[u8] = b"Exif\0\0";
const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const XMP_EXT_HEADER: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
const ICC_HEADER: &[u8] = b"ICC_PROFILE\0";
const JFIF_HEADER: &[u8] = b"JFIF\0";
const JFXX_HEADER: &[u8] = b"JFXX\0";
const ADOBE_HEADER: &[u8] = b"Adobe\0";

impl JpegHandler {
    fn parse(data: &[u8]) -> Result<Jpeg, EngineError> {
        Jpeg::from_bytes(Bytes::copy_from_slice(data)).map_err(|e| EngineError::Malformed {
            format: "JPEG",
            detail: e.to_string(),
        })
    }

    /// Extracts EXIF orientation, ICC segments, and metadata tag previews.
    pub fn inspect_details(
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<(Option<u16>, bool, Vec<MetadataTagPreview>), EngineError> {
        let jpeg = Self::parse(data)?;
        let mut tags = Vec::new();
        let mut orientation = None;
        let mut has_icc = false;

        for seg in jpeg.segments() {
            let marker = seg.marker();
            let contents = seg.contents();

            match marker {
                markers::APP0 => {
                    if contents.starts_with(JFXX_HEADER) {
                        tags.push(MetadataTagPreview {
                            category: "Thumbnail".to_string(),
                            name: "JFXX Embedded Thumbnail".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: true,
                        });
                    }
                }
                markers::APP1 => {
                    if let Some(tiff) = contents.strip_prefix(EXIF_HEADER) {
                        let (orient, exif_tags) = parse_exif_details(tiff);
                        if orient.is_some() {
                            orientation = orient;
                        }
                        if exif_tags.is_empty() {
                            tags.push(MetadataTagPreview {
                                category: "EXIF".to_string(),
                                name: "APP1 EXIF Block".to_string(),
                                value_preview: format!("{} bytes", contents.len()),
                                will_strip: true,
                            });
                        } else {
                            tags.extend(exif_tags);
                        }
                    } else if contents.starts_with(XMP_HEADER) || contents.starts_with(XMP_EXT_HEADER)
                    {
                        tags.push(MetadataTagPreview {
                            category: "XMP".to_string(),
                            name: "APP1 XMP Packet".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: true,
                        });
                    } else {
                        tags.push(MetadataTagPreview {
                            category: "APP1".to_string(),
                            name: "Non-EXIF APP1".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: true,
                        });
                    }
                }
                markers::APP2 => {
                    if contents.starts_with(ICC_HEADER) {
                        has_icc = true;
                        tags.push(MetadataTagPreview {
                            category: "ICC".to_string(),
                            name: "ICC Color Profile (APP2)".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: !options.preserve_icc,
                        });
                    } else {
                        tags.push(MetadataTagPreview {
                            category: "APP2".to_string(),
                            name: "APP2 Extension Segment".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: true,
                        });
                    }
                }
                markers::APP13 => {
                    tags.push(MetadataTagPreview {
                        category: "IPTC".to_string(),
                        name: "APP13 IPTC / Photoshop IRB".to_string(),
                        value_preview: format!("{} bytes", contents.len()),
                        will_strip: true,
                    });
                }
                markers::APP14 => {
                    if !contents.starts_with(ADOBE_HEADER) {
                        tags.push(MetadataTagPreview {
                            category: "APP14".to_string(),
                            name: "APP14 Metadata".to_string(),
                            value_preview: format!("{} bytes", contents.len()),
                            will_strip: true,
                        });
                    }
                }
                markers::COM => {
                    let preview = String::from_utf8_lossy(contents).trim().to_string();
                    tags.push(MetadataTagPreview {
                        category: "Comment".to_string(),
                        name: "JPEG COM".to_string(),
                        value_preview: if preview.len() > 64 {
                            format!("{}...", &preview[..61])
                        } else {
                            preview
                        },
                        will_strip: true,
                    });
                }
                m if (markers::APP3..=markers::APP12).contains(&m) || m == markers::APP15 => {
                    let num = m - markers::APP0;
                    tags.push(MetadataTagPreview {
                        category: format!("APP{num}"),
                        name: format!("Application Segment APP{num}"),
                        value_preview: format!("{} bytes", contents.len()),
                        will_strip: true,
                    });
                }
                _ => {}
            }
        }

        Ok((orientation, has_icc, tags))
    }
}

impl Inspector for JpegHandler {
    fn inspect(
        &self,
        data: &[u8],
        options: &CleanOptions,
    ) -> Result<Vec<MetadataTagPreview>, EngineError> {
        let (_, _, tags) = Self::inspect_details(data, options)?;
        Ok(tags)
    }
}

impl Cleaner for JpegHandler {
    fn clean(&self, data: &[u8], options: &CleanOptions) -> Result<CleanOutput, EngineError> {
        let jpeg = Self::parse(data)?;
        let (orientation, _, _) = Self::inspect_details(data, options)?;

        // Collect preserved ICC segments in case we need to re-attach after pixel re-orientation.
        let icc_segments: Vec<JpegSegment> = if options.preserve_icc {
            jpeg.segments()
                .iter()
                .filter(|s| s.marker() == markers::APP2 && s.contents().starts_with(ICC_HEADER))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        // If auto-orientation is enabled and image is rotated/flipped (2..=8), orient pixels cleanly.
        if options.auto_orientation
            && let Some(orient) = orientation
            && (2..=8).contains(&orient)
        {
            let reencoded = reorient_image(data, ImageFormat::Jpeg, orient)?;
            let mut clean_jpeg = Self::parse(&reencoded)?;
            let stripped = strip_jpeg_segments(&mut clean_jpeg, options.preserve_icc);
            if options.preserve_icc && !icc_segments.is_empty() {
                insert_icc_segments(&mut clean_jpeg, &icc_segments);
            }
            let mut out = Vec::with_capacity(reencoded.len());
            clean_jpeg.encoder().write_to(&mut out)?;
            return Ok(CleanOutput {
                bytes: out,
                stripped_items: stripped + 1,
            });
        }

        // Lossless segment-level stripping (no pixel re-encoding).
        let mut clean_jpeg = jpeg;
        let stripped_items = strip_jpeg_segments(&mut clean_jpeg, options.preserve_icc);
        let mut out = Vec::with_capacity(data.len());
        clean_jpeg.encoder().write_to(&mut out)?;
        Ok(CleanOutput {
            bytes: out,
            stripped_items,
        })
    }
}

fn strip_jpeg_segments(jpeg: &mut Jpeg, preserve_icc: bool) -> usize {
    let mut stripped = 0usize;
    let segments = jpeg.segments_mut();
    let mut i = 0;
    while i < segments.len() {
        let marker = segments[i].marker();
        let contents = segments[i].contents();
        let should_strip = match marker {
            markers::APP0 => !contents.starts_with(JFIF_HEADER),
            markers::APP1 | markers::APP13 | markers::COM => true,
            markers::APP2 => !(preserve_icc && contents.starts_with(ICC_HEADER)),
            markers::APP14 => !contents.starts_with(ADOBE_HEADER),
            m if (markers::APP3..=markers::APP12).contains(&m) || m == markers::APP15 => true,
            _ => false,
        };
        if should_strip {
            segments.remove(i);
            stripped += 1;
        } else {
            i += 1;
        }
    }
    stripped
}

fn insert_icc_segments(jpeg: &mut Jpeg, icc_segments: &[JpegSegment]) {
    let segments = jpeg.segments_mut();
    // Insert right after SOI/APP0 if present, otherwise at index 0.
    let insert_idx = segments
        .iter()
        .position(|s| s.marker() != markers::APP0)
        .unwrap_or(0);
    for (offset, seg) in icc_segments.iter().enumerate() {
        segments.insert(insert_idx + offset, seg.clone());
    }
}
