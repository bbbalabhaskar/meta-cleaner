use std::io::Cursor;

use exif::{In, Reader, Tag, Value};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat};

use crate::engine::types::{EngineError, MetadataTagPreview};

/// Extracts EXIF orientation (1..=8) and human-readable tag previews from raw TIFF/EXIF bytes.
/// Note: `exif_tiff_bytes` should start at the TIFF header (`II*\0` or `MM\0*`), i.e. after `Exif\0\0`.
pub fn parse_exif_details(
    exif_tiff_bytes: &[u8],
) -> (Option<u16>, Vec<MetadataTagPreview>) {
    let mut tags = Vec::new();
    let mut orientation = None;

    let Ok(exif) = Reader::new().read_raw(exif_tiff_bytes.to_vec()) else {
        return (None, tags);
    };

    for field in exif.fields() {
        if field.ifd_num == In::PRIMARY
            && field.tag == Tag::Orientation
            && let Value::Short(ref v) = field.value
            && let Some(&o) = v.first()
        {
            orientation = Some(o);
        }

        let category = if is_gps_tag(field.tag) {
            "GPS"
        } else {
            "EXIF"
        };
        let preview = field.display_value().with_unit(&exif).to_string();
        let trimmed = if preview.len() > 64 {
            format!("{}...", &preview[..61])
        } else {
            preview
        };

        tags.push(MetadataTagPreview {
            category: category.to_string(),
            name: field.tag.to_string(),
            value_preview: trimmed,
            will_strip: true,
        });
    }

    (orientation, tags)
}

fn is_gps_tag(tag: Tag) -> bool {
    matches!(
        tag,
        Tag::GPSVersionID
            | Tag::GPSLatitudeRef
            | Tag::GPSLatitude
            | Tag::GPSLongitudeRef
            | Tag::GPSLongitude
            | Tag::GPSAltitudeRef
            | Tag::GPSAltitude
            | Tag::GPSTimeStamp
            | Tag::GPSSatellites
            | Tag::GPSStatus
            | Tag::GPSMeasureMode
            | Tag::GPSDOP
            | Tag::GPSSpeedRef
            | Tag::GPSSpeed
            | Tag::GPSTrackRef
            | Tag::GPSTrack
            | Tag::GPSImgDirectionRef
            | Tag::GPSImgDirection
            | Tag::GPSMapDatum
            | Tag::GPSDestLatitudeRef
            | Tag::GPSDestLatitude
            | Tag::GPSDestLongitudeRef
            | Tag::GPSDestLongitude
            | Tag::GPSDestBearingRef
            | Tag::GPSDestBearing
            | Tag::GPSDestDistanceRef
            | Tag::GPSDestDistance
            | Tag::GPSProcessingMethod
            | Tag::GPSAreaInformation
            | Tag::GPSDateStamp
            | Tag::GPSDifferential
            | Tag::GPSHPositioningError
    )
}

/// Converts an EXIF orientation tag value (1..=8) to `image::metadata::Orientation`.
pub fn to_image_orientation(exif_orientation: u16) -> Option<Orientation> {
    match exif_orientation {
        1 => Some(Orientation::NoTransforms),
        2 => Some(Orientation::FlipHorizontal),
        3 => Some(Orientation::Rotate180),
        4 => Some(Orientation::FlipVertical),
        5 => Some(Orientation::Rotate90FlipH),
        6 => Some(Orientation::Rotate90),
        7 => Some(Orientation::Rotate270FlipH),
        8 => Some(Orientation::Rotate270),
        _ => None,
    }
}

/// Decodes an image in `format`, physically applies the EXIF orientation transform so pixels
/// are upright, and re-encodes without EXIF/XMP/IPTC metadata.
pub fn reorient_image(
    data: &[u8],
    format: ImageFormat,
    exif_orientation: u16,
) -> Result<Vec<u8>, EngineError> {
    let orient = to_image_orientation(exif_orientation).unwrap_or(Orientation::NoTransforms);
    let mut img: DynamicImage = image::load_from_memory_with_format(data, format)
        .map_err(|e| EngineError::ImageCodec(e.to_string()))?;
    img.apply_orientation(orient);

    let mut out = Vec::new();
    match format {
        ImageFormat::Jpeg => {
            let rgb = img.to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut out, 95);
            encoder
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| EngineError::ImageCodec(e.to_string()))?;
        }
        ImageFormat::Png | ImageFormat::WebP | ImageFormat::Tiff => {
            img.write_to(&mut Cursor::new(&mut out), format)
                .map_err(|e| EngineError::ImageCodec(e.to_string()))?;
        }
        other => {
            return Err(EngineError::Unsupported(format!(
                "Reorientation not supported for {other:?}"
            )));
        }
    }

    Ok(out)
}
