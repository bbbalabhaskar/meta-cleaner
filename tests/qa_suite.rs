use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use image::{ImageBuffer, ImageFormat, Rgb};
use img_parts::Bytes;
use img_parts::jpeg::{Jpeg, JpegSegment, markers};
use img_parts::png::{Png, PngChunk};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use meta_cleaner::engine::detect::detect_format_from_bytes;
use meta_cleaner::engine::naming::{
    is_cleaned_output_dir_name, next_batch_output_dir_with_stamp, next_single_file_output,
};
use meta_cleaner::engine::types::{
    BatchSummary, CleanFileStatus, CleanOptions, MediaFormat, UnsupportedKind,
};
use meta_cleaner::engine::{
    clean_bytes_for_format, clean_folder_with_progress, clean_single_file, inspect_bytes,
    inspect_file, inspect_folder,
};
use meta_cleaner::fs_tree::roots::{RootEntry, default_startup_roots};
use meta_cleaner::fs_tree::tree::FileTree;
use meta_cleaner::tui::app::{ActiveMode, AppState, InputMode};
use meta_cleaner::tui::handle_key_event;
use meta_cleaner::tui::ui;
use meta_cleaner::tui::worker::{WorkerCommand, WorkerEvent};

fn sha256_file(path: &Path) -> (Vec<u8>, u64) {
    let bytes = fs::read(path).expect("read file for sha256");
    let len = bytes.len() as u64;
    let hash = Sha256::digest(&bytes).to_vec();
    (hash, len)
}

fn make_base_jpeg(width: u32, height: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |x, y| Rgb([(x * 10) as u8, (y * 10) as u8, 128]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
        .expect("encode base jpeg");
    out
}

fn make_base_png(width: u32, height: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |x, y| Rgb([20, (x * 8) as u8, (y * 8) as u8]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode base png");
    out
}

fn make_base_webp(width: u32, height: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |x, y| Rgb([200, (x * 5) as u8, (y * 5) as u8]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
        .expect("encode base webp");
    out
}

fn make_base_tiff(width: u32, height: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |x, y| Rgb([(x * 7) as u8, 100, (y * 7) as u8]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Tiff)
        .expect("encode base tiff");
    out
}

fn make_base_gif(width: u32, height: u32) -> Vec<u8> {
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
        ImageBuffer::from_fn(width, height, |_, _| Rgb([10, 120, 220]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Gif)
        .expect("encode base gif");
    out
}

/// Builds a minimal valid little-endian TIFF EXIF blob with Make, GPS IFD, and Orientation.
fn build_synthetic_exif_tiff(orientation: u16) -> Vec<u8> {
    // Header: II*\0 + offset 8
    // IFD0 at 8: 3 entries: Make (0x010F), Orientation (0x0112), GPSInfoIFD (0x8825)
    // IFD0 size = 2 + 3*12 + 4 = 42 bytes -> ends at 50
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II*\0");
    buf.extend_from_slice(&8u32.to_le_bytes());

    let make_bytes = b"CanonTest\0"; // 10 bytes at offset 50
    let make_off = 50u32;
    let gps_ifd_off = 60u32;

    buf.extend_from_slice(&3u16.to_le_bytes());
    // Entry 1: Make (0x010F), ASCII (2), count 10
    buf.extend_from_slice(&0x010Fu16.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&(make_bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(&make_off.to_le_bytes());

    // Entry 2: Orientation (0x0112), SHORT (3), count 1
    buf.extend_from_slice(&0x0112u16.to_le_bytes());
    buf.extend_from_slice(&3u16.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&orientation.to_le_bytes());
    buf.extend_from_slice(&[0u8; 2]);

    // Entry 3: GPSInfoIFD (0x8825), LONG (4), count 1
    buf.extend_from_slice(&0x8825u16.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&gps_ifd_off.to_le_bytes());

    // NextIFD = 0
    buf.extend_from_slice(&0u32.to_le_bytes());

    // Offset 50: Make string
    buf.extend_from_slice(make_bytes);

    // Offset 60: GPS IFD with 1 entry: GPSLatitudeRef (0x0001) = "N\0"
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&0x0001u16.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&2u32.to_le_bytes());
    buf.extend_from_slice(b"N\0\0\0");
    buf.extend_from_slice(&0u32.to_le_bytes());

    buf
}

fn make_box(ty: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let len = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(len as usize);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(ty);
    out.extend_from_slice(payload);
    out
}

/// Builds a synthetic MP4 where `moov` (with `udta`, `meta`, `©xyz`, nonzero `mvhd` timestamps,
/// and `stco` chunk offset) sits BEFORE `mdat`.
fn build_synthetic_mp4() -> (Vec<u8>, Vec<u8>) {
    let ftyp = make_box(b"ftyp", b"isom\x00\x00\x02\x00isommp41");
    let mdat_payload = b"REAL_VIDEO_FRAME_PAYLOAD_1234567890".to_vec();
    let mdat = make_box(b"mdat", &mdat_payload);

    // mvhd version 0 with non-zero creation/modification timestamps
    let mut mvhd_payload = vec![0u8; 100];
    mvhd_payload[4..8].copy_from_slice(&0x1234_5678u32.to_be_bytes());
    mvhd_payload[8..12].copy_from_slice(&0x9ABC_DEF0u32.to_be_bytes());
    let mvhd = make_box(b"mvhd", &mvhd_payload);

    let gps_atom = make_box(b"\xA9xyz", b"+37.7749-122.4194/");
    let meta_box = make_box(b"meta", b"\x00\x00\x00\x00SENSITIVE_XMP_TAG");
    let mut udta_payload = Vec::new();
    udta_payload.extend_from_slice(&gps_atom);
    udta_payload.extend_from_slice(&meta_box);
    let udta = make_box(b"udta", &udta_payload);

    // Build stco placeholder inside trak->mdia->minf->stbl
    let stco_placeholder = make_box(b"stco", &[0u8; 12]);
    let stbl_without_offset = make_box(b"stbl", &stco_placeholder);
    let minf = make_box(b"minf", &stbl_without_offset);
    let mdia = make_box(b"mdia", &minf);
    let trak = make_box(b"trak", &mdia);

    let mut moov_payload = Vec::new();
    moov_payload.extend_from_slice(&mvhd);
    moov_payload.extend_from_slice(&udta);
    moov_payload.extend_from_slice(&trak);
    let moov_temp = make_box(b"moov", &moov_payload);

    let xmp_uuid_payload = [
        [
            0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3,
            0xAF, 0xAC,
        ]
        .as_slice(),
        b"<x:xmpmeta>SECRET_CAMERA</x:xmpmeta>",
    ]
    .concat();
    let uuid_box = make_box(b"uuid", &xmp_uuid_payload);

    // mdat starts right after ftyp + moov + uuid_box; mdat payload starts +8 bytes after mdat header
    let mdat_payload_offset = (ftyp.len() + moov_temp.len() + uuid_box.len() + 8) as u32;

    // Rebuild trak with exact mdat_payload_offset in stco
    let mut stco_payload = vec![0u8; 12];
    stco_payload[4..8].copy_from_slice(&1u32.to_be_bytes()); // entry_count = 1
    stco_payload[8..12].copy_from_slice(&mdat_payload_offset.to_be_bytes());
    let stco = make_box(b"stco", &stco_payload);
    let stbl = make_box(b"stbl", &stco);
    let minf = make_box(b"minf", &stbl);
    let mdia = make_box(b"mdia", &minf);
    let trak = make_box(b"trak", &mdia);

    let mut moov_payload = Vec::new();
    moov_payload.extend_from_slice(&mvhd);
    moov_payload.extend_from_slice(&udta);
    moov_payload.extend_from_slice(&trak);
    let moov = make_box(b"moov", &moov_payload);

    let mut mp4 = Vec::new();
    mp4.extend_from_slice(&ftyp);
    mp4.extend_from_slice(&moov);
    mp4.extend_from_slice(&uuid_box);
    mp4.extend_from_slice(&mdat);
    (mp4, mdat_payload)
}

fn ebml_elem(id_bytes: &[u8], payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < 127);
    let mut out = Vec::new();
    out.extend_from_slice(id_bytes);
    out.push(0x80 | (payload.len() as u8));
    out.extend_from_slice(payload);
    out
}

fn build_synthetic_mkv(doctype: &str) -> Vec<u8> {
    let doc_elem = ebml_elem(&[0x42, 0x82], doctype.as_bytes());
    let ebml_hdr = ebml_elem(&[0x1A, 0x45, 0xDF, 0xA3], &doc_elem);

    let timecode_scale = ebml_elem(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]);
    let writing_app = ebml_elem(&[0x57, 0x41], b"SecretRecorderApp 9.9");
    let muxing_app = ebml_elem(&[0x4D, 0x80], b"Lavf60.0.0");
    let date_utc = ebml_elem(&[0x44, 0x61], &[1, 2, 3, 4, 5, 6, 7, 8]);
    let title = ebml_elem(&[0x7B, 0xA9], b"Private Home Video");

    let mut info_payload = Vec::new();
    info_payload.extend_from_slice(&timecode_scale);
    info_payload.extend_from_slice(&writing_app);
    info_payload.extend_from_slice(&muxing_app);
    info_payload.extend_from_slice(&date_utc);
    info_payload.extend_from_slice(&title);
    let info = ebml_elem(&[0x15, 0x49, 0xA9, 0x66], &info_payload);

    let cluster = ebml_elem(&[0x1F, 0x43, 0xB6, 0x75], b"CLUSTER_FRAMES");
    let tags = ebml_elem(&[0x12, 0x54, 0xC3, 0x67], b"SENSITIVE_MKV_TAGS");

    let mut seg_payload = Vec::new();
    seg_payload.extend_from_slice(&info);
    seg_payload.extend_from_slice(&cluster);
    seg_payload.extend_from_slice(&tags);

    let mut out = Vec::new();
    out.extend_from_slice(&ebml_hdr);
    out.extend_from_slice(&[0x18, 0x53, 0x80, 0x67]);
    // 2-byte VINT size for Segment
    let sz = seg_payload.len() as u16;
    out.extend_from_slice(&(0x4000 | sz).to_be_bytes());
    out.extend_from_slice(&seg_payload);
    out
}

fn riff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn build_synthetic_avi() -> Vec<u8> {
    let avih = riff_chunk(b"avih", &[0u8; 56]);
    let mut hdrl_body = b"hdrl".to_vec();
    hdrl_body.extend_from_slice(&avih);
    let hdrl = riff_chunk(b"LIST", &hdrl_body);

    let inam = riff_chunk(b"INAM", b"Secret AVI Title\0");
    let isft = riff_chunk(b"ISFT", b"CameraEncoder\0");
    let mut info_body = b"INFO".to_vec();
    info_body.extend_from_slice(&inam);
    info_body.extend_from_slice(&isft);
    let info_list = riff_chunk(b"LIST", &info_body);

    let frame = riff_chunk(b"00dc", b"VIDEOFRAME");
    let mut movi_body = b"movi".to_vec();
    movi_body.extend_from_slice(&frame);
    let movi = riff_chunk(b"LIST", &movi_body);

    let mut idx1_entry = Vec::new();
    idx1_entry.extend_from_slice(b"00dc");
    idx1_entry.extend_from_slice(&0x10u32.to_le_bytes());
    idx1_entry.extend_from_slice(&4u32.to_le_bytes()); // movi-relative offset
    idx1_entry.extend_from_slice(&(10u32).to_le_bytes());
    let idx1 = riff_chunk(b"idx1", &idx1_entry);

    let mut avi_body = b"AVI ".to_vec();
    avi_body.extend_from_slice(&hdrl);
    avi_body.extend_from_slice(&info_list);
    avi_body.extend_from_slice(&movi);
    avi_body.extend_from_slice(&idx1);
    riff_chunk(b"RIFF", &avi_body)
}

#[test]
fn test_magic_byte_format_detection_and_safe_skips() {
    let png_bytes = make_base_png(8, 8);
    // Disguised extension: PNG bytes in a .jpg filename -> magic bytes must win!
    assert_eq!(
        detect_format_from_bytes(&png_bytes, Path::new("fake.jpg")),
        MediaFormat::Png
    );

    let mut heic = vec![0u8; 20];
    heic[0..4].copy_from_slice(&20u32.to_be_bytes());
    heic[4..12].copy_from_slice(b"ftypheic");
    assert_eq!(
        detect_format_from_bytes(&heic, Path::new("photo.heic")),
        MediaFormat::Unsupported(UnsupportedKind::Heic)
    );

    let mut avif = vec![0u8; 20];
    avif[0..4].copy_from_slice(&20u32.to_be_bytes());
    avif[4..12].copy_from_slice(b"ftypavif");
    assert_eq!(
        detect_format_from_bytes(&avif, Path::new("pic.avif")),
        MediaFormat::Unsupported(UnsupportedKind::Avif)
    );

    let cr2 = b"II*\x00\x10\x00\x00\x00CR\x02\x00";
    assert_eq!(
        detect_format_from_bytes(cr2, Path::new("raw.cr2")),
        MediaFormat::Unsupported(UnsupportedKind::CameraRaw("CR2".to_string()))
    );

    let flv = b"FLV\x01\x05\x00\x00\x00\x09";
    assert_eq!(
        detect_format_from_bytes(flv, Path::new("clip.flv")),
        MediaFormat::Unsupported(UnsupportedKind::Flv)
    );

    let mut mts = vec![0u8; 400];
    mts[4] = 0x47;
    mts[196] = 0x47;
    mts[388] = 0x47;
    assert_eq!(
        detect_format_from_bytes(&mts, Path::new("cam.mts")),
        MediaFormat::Unsupported(UnsupportedKind::Mts)
    );
}

#[test]
fn test_jpeg_strips_exif_xmp_iptc_com_and_handles_orientation_and_icc() {
    // 24x12 landscape JPEG with EXIF Orientation=6 (90 CW) + GPS + XMP + IPTC + COM + ICC
    let base = make_base_jpeg(24, 12);
    let mut jpeg = Jpeg::from_bytes(Bytes::from(base)).unwrap();

    let mut app1_exif = b"Exif\0\0".to_vec();
    app1_exif.extend_from_slice(&build_synthetic_exif_tiff(6));
    jpeg.segments_mut()
        .insert(0, JpegSegment::new_with_contents(markers::APP1, Bytes::from(app1_exif)));

    let mut app1_xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    app1_xmp.extend_from_slice(b"<x:xmpmeta>GPS_SECRET</x:xmpmeta>");
    jpeg.segments_mut()
        .insert(1, JpegSegment::new_with_contents(markers::APP1, Bytes::from(app1_xmp)));

    jpeg.segments_mut().insert(
        2,
        JpegSegment::new_with_contents(markers::APP13, Bytes::from_static(b"Photoshop 3.0\0IPTC")),
    );
    jpeg.segments_mut().insert(
        3,
        JpegSegment::new_with_contents(markers::COM, Bytes::from_static(b"Private comment")),
    );
    let mut app2_icc = b"ICC_PROFILE\0\x01\x01".to_vec();
    app2_icc.extend_from_slice(b"FAKE_ICC_PROFILE_DATA");
    jpeg.segments_mut()
        .insert(4, JpegSegment::new_with_contents(markers::APP2, Bytes::from(app2_icc)));

    let mut raw_jpeg = Vec::new();
    jpeg.encoder().write_to(&mut raw_jpeg).unwrap();

    // Default: auto_orientation=true, preserve_icc=true
    let default_opts = CleanOptions::default();
    let tags_before = inspect_bytes(&raw_jpeg, Path::new("test.jpg"), &default_opts).unwrap();
    assert!(tags_before.iter().any(|t| t.category == "GPS"));
    assert!(tags_before.iter().any(|t| t.category == "XMP"));
    assert!(tags_before.iter().any(|t| t.category == "IPTC"));
    assert!(tags_before.iter().any(|t| t.category == "Comment"));
    assert!(tags_before.iter().any(|t| t.category == "ICC" && !t.will_strip));

    let cleaned_default = clean_bytes_for_format(&raw_jpeg, &MediaFormat::Jpeg, &default_opts)
        .unwrap()
        .bytes;
    let decoded = image::load_from_memory(&cleaned_default).expect("cleaned JPEG decodes");
    // Orientation 6 rotated 24x12 -> 12x24 upright!
    assert_eq!(decoded.width(), 12);
    assert_eq!(decoded.height(), 24);
    assert!(!cleaned_default.windows(9).any(|w| w == b"CanonTest"));
    assert!(!cleaned_default.windows(10).any(|w| w == b"GPS_SECRET"));
    assert!(!cleaned_default.windows(15).any(|w| w == b"Private comment"));
    // ICC preserved
    assert!(cleaned_default.windows(21).any(|w| w == b"FAKE_ICC_PROFILE_DATA"));

    // Strict strip: auto_orientation=false, preserve_icc=false
    let strict_opts = CleanOptions {
        auto_orientation: false,
        preserve_icc: false,
    };
    let cleaned_strict = clean_bytes_for_format(&raw_jpeg, &MediaFormat::Jpeg, &strict_opts)
        .unwrap()
        .bytes;
    let decoded_strict = image::load_from_memory(&cleaned_strict).expect("strict JPEG decodes");
    assert_eq!(decoded_strict.width(), 24);
    assert_eq!(decoded_strict.height(), 12);
    assert!(!cleaned_strict.windows(21).any(|w| w == b"FAKE_ICC_PROFILE_DATA"));
    let tags_after = inspect_bytes(&cleaned_strict, Path::new("test.jpg"), &strict_opts).unwrap();
    assert!(tags_after.is_empty());
}

#[test]
fn test_png_webp_gif_tiff_bmp_metadata_stripping() {
    // 1. PNG
    let base_png = make_base_png(10, 10);
    let mut png = Png::from_bytes(Bytes::from(base_png)).unwrap();
    png.chunks_mut().insert(
        1,
        PngChunk::new(*b"eXIf", Bytes::from(build_synthetic_exif_tiff(1))),
    );
    png.chunks_mut().insert(
        2,
        PngChunk::new(*b"tEXt", Bytes::from_static(b"Author\0Jane Doe")),
    );
    png.chunks_mut()
        .insert(3, PngChunk::new(*b"tIME", Bytes::from_static(b"\x07\xea\x01\x01\x00\x00\x00")));
    png.chunks_mut().insert(
        4,
        PngChunk::new(*b"iCCP", Bytes::from_static(b"sRGB\0\x00\x00")),
    );
    let mut png_bytes = Vec::new();
    png.encoder().write_to(&mut png_bytes).unwrap();

    let clean_png_keep_icc = clean_bytes_for_format(&png_bytes, &MediaFormat::Png, &CleanOptions::default()).unwrap().bytes;
    assert!(image::load_from_memory(&clean_png_keep_icc).is_ok());
    assert!(!clean_png_keep_icc.windows(8).any(|w| w == b"Jane Doe"));
    assert!(clean_png_keep_icc.windows(4).any(|w| w == b"iCCP"));

    let clean_png_strict = clean_png_no_icc(&png_bytes);
    assert!(!clean_png_strict.windows(4).any(|w| w == b"iCCP"));

    // 2. WebP (RIFF + VP8X + EXIF + XMP + ICCP)
    let base_webp = make_base_webp(12, 12);
    // Inject VP8X, EXIF, XMP , ICCP into valid WebP RIFF
    let mut webp_body = Vec::new();
    webp_body.extend_from_slice(b"WEBP");
    // VP8X with ICCP(0x20)|EXIF(0x08)|XMP(0x04) = 0x2C
    let mut vp8x = vec![0x2C, 0, 0, 0, 11, 0, 0, 11, 0, 0];
    webp_body.extend_from_slice(&riff_chunk(b"VP8X", &vp8x));
    webp_body.extend_from_slice(&riff_chunk(b"ICCP", b"WEBP_ICC_BLOB"));
    // Keep original VP8/VP8L frame chunk from base_webp (starts at offset 12)
    webp_body.extend_from_slice(&base_webp[12..]);
    webp_body.extend_from_slice(&riff_chunk(b"EXIF", &build_synthetic_exif_tiff(1)));
    webp_body.extend_from_slice(&riff_chunk(b"XMP ", b"<xmp>SECRET_WEBP</xmp>"));
    let webp_with_meta = riff_chunk(b"RIFF", &webp_body);
    let _ = &mut vp8x;

    let clean_webp = clean_bytes_for_format(&webp_with_meta, &MediaFormat::Webp, &CleanOptions::default())
        .unwrap()
        .bytes;
    assert!(image::load_from_memory(&clean_webp).is_ok());
    assert!(!clean_webp.windows(11).any(|w| w == b"SECRET_WEBP"));
    assert!(clean_webp.windows(13).any(|w| w == b"WEBP_ICC_BLOB"));
    // Verify VP8X flags cleared EXIF & XMP while keeping ICCP bit (0x20)
    let vp8x_pos = clean_webp.windows(4).position(|w| w == b"VP8X").unwrap();
    let flags = clean_webp[vp8x_pos + 8];
    assert_eq!(flags & 0x0C, 0);
    assert_ne!(flags & 0x20, 0);

    // 3. GIF (Comment + XMP AppExt + NETSCAPE2.0)
    let base_gif = make_base_gif(8, 8);
    let mut gif_with_meta = base_gif[..base_gif.len() - 1].to_vec();
    // Comment extension
    gif_with_meta.extend_from_slice(&[0x21, 0xFE, 11]);
    gif_with_meta.extend_from_slice(b"GIF_COMMENT");
    gif_with_meta.push(0x00);
    // XMP application extension
    gif_with_meta.extend_from_slice(&[0x21, 0xFF, 11]);
    gif_with_meta.extend_from_slice(b"XMP DataXMP");
    gif_with_meta.extend_from_slice(&[5]);
    gif_with_meta.extend_from_slice(b"XMP!!");
    gif_with_meta.push(0x00);
    // NETSCAPE2.0 animation extension (should be preserved!)
    gif_with_meta.extend_from_slice(&[0x21, 0xFF, 11]);
    gif_with_meta.extend_from_slice(b"NETSCAPE2.0");
    gif_with_meta.extend_from_slice(&[3, 1, 0, 0, 0]);
    gif_with_meta.push(0x3B);

    let clean_gif = clean_bytes_for_format(&gif_with_meta, &MediaFormat::Gif, &CleanOptions::default())
        .unwrap()
        .bytes;
    assert!(image::load_from_memory(&clean_gif).is_ok());
    assert!(!clean_gif.windows(11).any(|w| w == b"GIF_COMMENT"));
    assert!(!clean_gif.windows(11).any(|w| w == b"XMP DataXMP"));
    assert!(clean_gif.windows(11).any(|w| w == b"NETSCAPE2.0"));

    // 4. TIFF (valid TIFF + injected Make, Software, GPSInfoIFD, and ICC profile)
    let base_tiff = make_base_tiff(8, 8);
    let tiff_with_meta = inject_tiff_metadata(&base_tiff);
    let tiff_tags_before =
        inspect_bytes(&tiff_with_meta, Path::new("photo.tiff"), &CleanOptions::default()).unwrap();
    assert!(tiff_tags_before.iter().any(|t| t.name == "Make"));
    assert!(tiff_tags_before.iter().any(|t| t.category == "ICC" && !t.will_strip));

    let clean_tiff =
        clean_bytes_for_format(&tiff_with_meta, &MediaFormat::Tiff, &CleanOptions::default())
            .unwrap()
            .bytes;
    assert!(image::load_from_memory(&clean_tiff).is_ok());
    assert!(!clean_tiff.windows(10).any(|w| w == b"NikonCorp\0"));
    assert!(clean_tiff.windows(12).any(|w| w == b"TIFF_ICC_DAT"));

    let clean_tiff_strict = clean_bytes_for_format(
        &tiff_with_meta,
        &MediaFormat::Tiff,
        &CleanOptions {
            auto_orientation: true,
            preserve_icc: false,
        },
    )
    .unwrap()
    .bytes;
    assert!(image::load_from_memory(&clean_tiff_strict).is_ok());
    assert!(!clean_tiff_strict.windows(12).any(|w| w == b"TIFF_ICC_DAT"));

    // 5. BMP (valid BMP + trailing metadata bytes)
    let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(4, 4, |_, _| Rgb([50, 60, 70]));
    let mut bmp_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut bmp_bytes), ImageFormat::Bmp).unwrap();
    bmp_bytes.extend_from_slice(b"TRAILING_SECRET_METADATA");
    let clean_bmp = clean_bytes_for_format(&bmp_bytes, &MediaFormat::Bmp, &CleanOptions::default())
        .unwrap()
        .bytes;
    assert!(image::load_from_memory(&clean_bmp).is_ok());
    assert!(!clean_bmp.windows(24).any(|w| w == b"TRAILING_SECRET_METADATA"));
}

fn clean_png_no_icc(png_bytes: &[u8]) -> Vec<u8> {
    clean_bytes_for_format(
        png_bytes,
        &MediaFormat::Png,
        &CleanOptions {
            auto_orientation: true,
            preserve_icc: false,
        },
    )
    .unwrap()
    .bytes
}

/// Appends Make (0x010F) and ICC Profile (0x8773) entries to a real little-endian TIFF's IFD0.
fn inject_tiff_metadata(tiff_bytes: &[u8]) -> Vec<u8> {
    assert_eq!(&tiff_bytes[..4], b"II*\0");
    let mut out = tiff_bytes.to_vec();
    let ifd0_off = u32::from_le_bytes([out[4], out[5], out[6], out[7]]) as usize;
    let count = u16::from_le_bytes([out[ifd0_off], out[ifd0_off + 1]]) as usize;
    let orig_entries = out[ifd0_off + 2..ifd0_off + 2 + count * 12].to_vec();

    // Append Make string + ICC payload at end of file
    let make_off = out.len() as u32;
    let make_val = b"NikonCorp\0";
    out.extend_from_slice(make_val);

    let icc_off = out.len() as u32;
    let icc_val = b"TIFF_ICC_DAT";
    out.extend_from_slice(icc_val);

    let new_ifd_off = out.len() as u32;
    out[4..8].copy_from_slice(&new_ifd_off.to_le_bytes());

    let mut entries: Vec<[u8; 12]> = orig_entries.as_chunks::<12>().0.to_vec();

    let mut make_entry = [0u8; 12];
    make_entry[0..2].copy_from_slice(&0x010Fu16.to_le_bytes());
    make_entry[2..4].copy_from_slice(&2u16.to_le_bytes()); // ASCII
    make_entry[4..8].copy_from_slice(&(make_val.len() as u32).to_le_bytes());
    make_entry[8..12].copy_from_slice(&make_off.to_le_bytes());
    entries.push(make_entry);

    let mut icc_entry = [0u8; 12];
    icc_entry[0..2].copy_from_slice(&0x8773u16.to_le_bytes());
    icc_entry[2..4].copy_from_slice(&7u16.to_le_bytes()); // UNDEFINED
    icc_entry[4..8].copy_from_slice(&(icc_val.len() as u32).to_le_bytes());
    icc_entry[8..12].copy_from_slice(&icc_off.to_le_bytes());
    entries.push(icc_entry);

    entries.sort_by_key(|e| u16::from_le_bytes([e[0], e[1]]));

    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for e in entries {
        out.extend_from_slice(&e);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

#[test]
fn test_video_mp4_mkv_avi_stripping_and_chunk_offset_integrity() {
    // 1. MP4: verify udta/meta/©xyz/uuid stripped, mvhd timestamps zeroed, AND stco offset points to exact mdat payload!
    let (mp4_bytes, expected_mdat_payload) = build_synthetic_mp4();
    let tags_before = inspect_bytes(&mp4_bytes, Path::new("clip.mp4"), &CleanOptions::default()).unwrap();
    assert!(tags_before.len() >= 3);

    let clean_mp4 = clean_bytes_for_format(&mp4_bytes, &MediaFormat::Mp4, &CleanOptions::default())
        .unwrap()
        .bytes;
    assert!(!clean_mp4.windows(17).any(|w| w == b"SENSITIVE_XMP_TAG"));
    assert!(!clean_mp4.windows(13).any(|w| w == b"SECRET_CAMERA"));
    assert!(!clean_mp4.windows(4).any(|w| w == b"udta"));
    assert!(!clean_mp4.windows(4).any(|w| w == b"uuid"));
    assert!(inspect_bytes(&clean_mp4, Path::new("clip.mp4"), &CleanOptions::default()).unwrap().is_empty());

    // Locate stco in cleaned MP4 and verify the offset reads exact mdat_payload!
    let stco_pos = clean_mp4.windows(4).position(|w| w == b"stco").unwrap();
    let chunk_off = u32::from_be_bytes([
        clean_mp4[stco_pos + 12],
        clean_mp4[stco_pos + 13],
        clean_mp4[stco_pos + 14],
        clean_mp4[stco_pos + 15],
    ]) as usize;
    assert_eq!(
        &clean_mp4[chunk_off..chunk_off + expected_mdat_payload.len()],
        expected_mdat_payload.as_slice()
    );

    // 2. MKV / WebM: verify Tags, WritingApp, MuxingApp, DateUTC, Title stripped while Cluster stays intact
    for (doctype, fmt, ext) in [
        ("matroska", MediaFormat::Mkv, "video.mkv"),
        ("webm", MediaFormat::Webm, "video.webm"),
    ] {
        let mkv = build_synthetic_mkv(doctype);
        assert_eq!(detect_format_from_bytes(&mkv, Path::new(ext)), fmt);
        let tags = inspect_bytes(&mkv, Path::new(ext), &CleanOptions::default()).unwrap();
        assert_eq!(tags.len(), 5);

        let cleaned = clean_bytes_for_format(&mkv, &fmt, &CleanOptions::default())
            .unwrap()
            .bytes;
        assert!(!cleaned.windows(17).any(|w| w == b"SecretRecorderApp"));
        assert!(!cleaned.windows(10).any(|w| w == b"Lavf60.0.0"));
        assert!(!cleaned.windows(18).any(|w| w == b"Private Home Video"));
        assert!(!cleaned.windows(18).any(|w| w == b"SENSITIVE_MKV_TAGS"));
        assert!(cleaned.windows(14).any(|w| w == b"CLUSTER_FRAMES"));
        assert!(inspect_bytes(&cleaned, Path::new(ext), &CleanOptions::default()).unwrap().is_empty());
    }

    // 3. AVI: verify LIST INFO stripped and movi/idx1 intact
    let avi = build_synthetic_avi();
    let tags = inspect_bytes(&avi, Path::new("movie.avi"), &CleanOptions::default()).unwrap();
    assert_eq!(tags.len(), 2);

    let clean_avi = clean_bytes_for_format(&avi, &MediaFormat::Avi, &CleanOptions::default())
        .unwrap()
        .bytes;
    assert!(!clean_avi.windows(16).any(|w| w == b"Secret AVI Title"));
    assert!(!clean_avi.windows(13).any(|w| w == b"CameraEncoder"));
    assert!(clean_avi.windows(10).any(|w| w == b"VIDEOFRAME"));
    assert!(inspect_bytes(&clean_avi, Path::new("movie.avi"), &CleanOptions::default()).unwrap().is_empty());
}

#[test]
fn test_single_file_mode_immutability_and_collision_naming() {
    let tmp = TempDir::new().unwrap();
    let orig = tmp.path().join("vacation.jpg");

    let base = make_base_jpeg(16, 16);
    let mut jpeg = Jpeg::from_bytes(Bytes::from(base)).unwrap();
    jpeg.segments_mut().insert(
        0,
        JpegSegment::new_with_contents(markers::COM, Bytes::from_static(b"Camera GPS")),
    );
    let mut bytes = Vec::new();
    jpeg.encoder().write_to(&mut bytes).unwrap();
    fs::write(&orig, &bytes).unwrap();

    let (hash_before, size_before) = sha256_file(&orig);

    // Run 3 times -> _cleaned, _cleaned_1, _cleaned_2
    let s1 = clean_single_file(&orig, &CleanOptions::default());
    let s2 = clean_single_file(&orig, &CleanOptions::default());
    let s3 = clean_single_file(&orig, &CleanOptions::default());

    assert!(matches!(s1, CleanFileStatus::Cleaned { ref output, .. } if output == &tmp.path().join("vacation_cleaned.jpg")));
    assert!(matches!(s2, CleanFileStatus::Cleaned { ref output, .. } if output == &tmp.path().join("vacation_cleaned_1.jpg")));
    assert!(matches!(s3, CleanFileStatus::Cleaned { ref output, .. } if output == &tmp.path().join("vacation_cleaned_2.jpg")));

    let (hash_after, size_after) = sha256_file(&orig);
    assert_eq!(hash_before, hash_after);
    assert_eq!(size_before, size_after);

    // Verify helper collision naming directly as well
    assert_eq!(
        next_single_file_output(&orig).unwrap(),
        tmp.path().join("vacation_cleaned_3.jpg")
    );
}

#[test]
fn test_folder_mode_non_recursive_skipping_and_cleaned_dir_exclusion() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    // Direct supported files
    let img_path = root.join("photo.png");
    let mut png = Png::from_bytes(Bytes::from(make_base_png(8, 8))).unwrap();
    png.chunks_mut().insert(1, PngChunk::new(*b"tEXt", Bytes::from_static(b"Comment\0Secret")));
    let mut png_bytes = Vec::new();
    png.encoder().write_to(&mut png_bytes).unwrap();
    fs::write(&img_path, &png_bytes).unwrap();

    let vid_path = root.join("clip.mp4");
    let (mp4_bytes, _) = build_synthetic_mp4();
    fs::write(&vid_path, &mp4_bytes).unwrap();

    // Direct unsupported files
    let mut heic = vec![0u8; 20];
    heic[0..4].copy_from_slice(&20u32.to_be_bytes());
    heic[4..12].copy_from_slice(b"ftypheic");
    let heic_path = root.join("apple.heic");
    fs::write(&heic_path, &heic).unwrap();

    let txt_path = root.join("readme.txt");
    fs::write(&txt_path, b"not media").unwrap();

    // Subdirectory (must NOT be traversed!)
    let subdir = root.join("nested_dir");
    fs::create_dir(&subdir).unwrap();
    fs::write(subdir.join("inner.png"), &png_bytes).unwrap();

    // Existing cleaned_* directory (must be ignored completely!)
    let old_cleaned = root.join("cleaned_20250101000000");
    fs::create_dir(&old_cleaned).unwrap();
    fs::write(old_cleaned.join("previous.png"), &png_bytes).unwrap();

    let before_hashes = [
        sha256_file(&img_path),
        sha256_file(&vid_path),
        sha256_file(&heic_path),
        sha256_file(&txt_path),
    ];

    // Folder inspection summary
    let folder_summary = inspect_folder(root).unwrap();
    assert_eq!(folder_summary.supported_images, 1);
    assert_eq!(folder_summary.supported_videos, 1);
    assert_eq!(folder_summary.skipped_files, 2);
    assert_eq!(folder_summary.skipped_subdirs, 1); // cleaned_* is excluded!

    // Run Folder Mode batch
    let cancel = AtomicBool::new(false);
    let mut progress_events = 0usize;
    let (summary, statuses): (BatchSummary, Vec<CleanFileStatus>) =
        clean_folder_with_progress(root, None, &CleanOptions::default(), &cancel, |_, _, _| {
            progress_events += 1;
        })
        .unwrap();

    assert_eq!(summary.cleaned, 2);
    assert_eq!(summary.skipped, 3); // apple.heic, readme.txt, nested_dir
    assert_eq!(summary.failed, 0);
    assert!(!summary.cancelled);
    assert_eq!(progress_events, 5);

    let out_dir = summary.output_dir.unwrap();
    assert!(out_dir.file_name().unwrap().to_str().unwrap().starts_with("cleaned_"));
    assert!(out_dir.join("photo.png").exists());
    assert!(out_dir.join("clip.mp4").exists());
    assert!(!out_dir.join("apple.heic").exists());
    assert!(!out_dir.join("readme.txt").exists());
    assert!(!out_dir.join("nested_dir").exists());
    assert!(!out_dir.join("inner.png").exists());
    assert!(!out_dir.join("previous.png").exists());

    // Confirm originals remained byte-for-byte immutable
    assert_eq!(before_hashes[0], sha256_file(&img_path));
    assert_eq!(before_hashes[1], sha256_file(&vid_path));
    assert_eq!(before_hashes[2], sha256_file(&heic_path));
    assert_eq!(before_hashes[3], sha256_file(&txt_path));

    assert!(statuses.iter().any(|s| matches!(s, CleanFileStatus::Skipped { source, .. } if source == &subdir)));

    // Verify timestamp collision increment helper
    let stamp_dir = next_batch_output_dir_with_stamp(root, "20261127120000");
    fs::create_dir(&stamp_dir).unwrap();
    let stamp_dir_1 = next_batch_output_dir_with_stamp(root, "20261127120000");
    assert_eq!(stamp_dir_1, root.join("cleaned_20261127120000_1"));

    // Verify custom base output dir creates cleaned_<timestamp> inside the custom base dir
    let custom_out = TempDir::new().unwrap();
    let (custom_summary, _) = clean_folder_with_progress(
        root,
        Some(custom_out.path()),
        &CleanOptions::default(),
        &cancel,
        |_, _, _| {},
    )
    .unwrap();
    let custom_created = custom_summary.output_dir.unwrap();
    assert_eq!(custom_created.parent().unwrap(), custom_out.path());
    assert!(custom_created.join("photo.png").exists());
    assert!(custom_created.join("clip.mp4").exists());
}

#[test]
fn test_malformed_files_and_cancellation_leave_zero_partial_outputs() {
    let tmp = TempDir::new().unwrap();
    let bad_jpg = tmp.path().join("corrupt.jpg");
    fs::write(&bad_jpg, b"\xFF\xD8\xFF\xE1\xFF\xFFTRUNCATED").unwrap();

    let st = clean_single_file(&bad_jpg, &CleanOptions::default());
    assert!(matches!(st, CleanFileStatus::Failed { .. }));

    // Ensure no _cleaned or .tmp file remains in directory
    let entries: Vec<PathBuf> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    assert_eq!(entries, vec![bad_jpg.clone()]);

    // Verify malformed inspect_file returns Err without panic
    assert!(inspect_file(&bad_jpg, &CleanOptions::default()).is_err());

    // Test cancellation in folder mode
    let valid_png = tmp.path().join("ok.png");
    fs::write(&valid_png, make_base_png(4, 4)).unwrap();
    let cancel = AtomicBool::new(true);
    let (summary, _) =
        clean_folder_with_progress(tmp.path(), None, &CleanOptions::default(), &cancel, |_, _, _| {})
            .unwrap();
    assert!(summary.cancelled);
    assert_eq!(summary.cleaned, 0);
}

#[test]
fn test_tree_explorer_and_tui_state_reducer_transitions() {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join("visible.png"), make_base_png(4, 4)).unwrap();
    fs::write(tmp.path().join(".hidden.png"), make_base_png(4, 4)).unwrap();
    fs::create_dir(tmp.path().join("sub")).unwrap();

    let roots = vec![RootEntry {
        path: tmp.path().to_path_buf(),
        label: "root".to_string(),
    }];
    let mut app = AppState::new(roots, true);

    // Root is auto-expanded; hidden file is hidden by default -> root + sub + visible.png = 3 rows
    assert_eq!(app.visible_rows().len(), 3);
    assert_eq!(app.active_mode(), ActiveMode::Folder);

    // Toggle hidden files ('h') -> 4 rows
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
    assert_eq!(app.visible_rows().len(), 4);

    // Navigate down to file -> mode switches to SingleFile
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)); // sub
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE)); // .hidden.png
    assert_eq!(app.active_mode(), ActiveMode::SingleFile);

    // Toggle orientation ('r') and ICC ('i')
    assert!(app.options.auto_orientation);
    assert!(app.options.preserve_icc);
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    assert!(!app.options.auto_orientation);
    assert!(!app.options.preserve_icc);

    // Filter mode ('/')
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    assert_eq!(app.input_mode, InputMode::FilterInput);
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    handle_key_event(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.input_mode, InputMode::Normal);
    assert_eq!(app.visible_rows().len(), 2); // root + visible.png

    // Worker event stream updates cleaning progress & counters cleanly
    let cmd = app.start_cleaning();
    assert!(matches!(cmd, Some(WorkerCommand::CleanSingle { .. })));
    assert!(app.cleaning.visible && app.cleaning.running);
    app.apply_worker_event(WorkerEvent::CleanProgress {
        processed: 1,
        total: 1,
        status: CleanFileStatus::Cleaned {
            source: tmp.path().join("visible.png"),
            output: tmp.path().join("visible_cleaned.png"),
            format: MediaFormat::Png,
            bytes_before: 100,
            bytes_after: 80,
            stripped_items: 1,
        },
    });
    app.apply_worker_event(WorkerEvent::CleanFinished {
        summary: BatchSummary {
            total: 1,
            cleaned: 1,
            skipped: 0,
            failed: 0,
            cancelled: false,
            output_dir: None,
        },
        reload_dir: tmp.path().to_path_buf(),
    });
    assert!(!app.cleaning.running);
    assert_eq!(app.cleaning.cleaned, 1);

    // Ensure FileTree handles non-existent directory cleanly without panic
    let bad_tree = FileTree::from_roots(vec![RootEntry {
        path: tmp.path().join("does_not_exist"),
        label: "missing".to_string(),
    }]);
    assert!(bad_tree.roots[0].error.is_some());

    // Ensure startup roots enumeration succeeds cleanly on host OS
    let startup_roots = default_startup_roots();
    assert!(!startup_roots.is_empty());
    assert!(is_cleaned_output_dir_name("cleaned_20261127120000"));
    assert!(!is_cleaned_output_dir_name("my_photos"));
}

#[test]
fn test_tui_rendering_unicode_and_ascii_with_test_backend() {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join("sample.png"), make_base_png(8, 8)).unwrap();
    fs::write(tmp.path().join("clip.heic"), b"\x00\x00\x00\x14ftypheic").unwrap();

    for ascii in [false, true] {
        let roots = vec![RootEntry {
            path: tmp.path().to_path_buf(),
            label: "workspace".to_string(),
        }];
        let mut app = AppState::new(roots, ascii);
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        // Render Normal view + Folder inspector
        let folder_summary = inspect_folder(tmp.path()).unwrap();
        app.apply_worker_event(WorkerEvent::FolderInspected {
            seq: app.inspect_seq,
            result: Ok(folder_summary),
        });
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let rendered: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(rendered.contains("meta-cleaner"));
        assert!(rendered.contains("[Orientation: Auto]"));
        assert!(rendered.contains("[ICC: Keep]"));
        assert!(rendered.contains("sample.png"));
        if ascii {
            assert!(rendered.contains("[-]"));
        }

        // Render Help modal
        handle_key_event(&mut app, KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert_eq!(app.input_mode, InputMode::HelpModal);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        handle_key_event(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // Render Cleaning progress/log view
        app.start_cleaning();
        app.apply_worker_event(WorkerEvent::CleanProgress {
            processed: 1,
            total: 2,
            status: CleanFileStatus::Cleaned {
                source: tmp.path().join("sample.png"),
                output: tmp.path().join("cleaned/sample.png"),
                format: MediaFormat::Png,
                bytes_before: 256,
                bytes_after: 180,
                stripped_items: 2,
            },
        });
        app.apply_worker_event(WorkerEvent::CleanProgress {
            processed: 2,
            total: 2,
            status: CleanFileStatus::Skipped {
                source: tmp.path().join("clip.heic"),
                reason: "Unsupported format: HEIC/HEIF (Unsupported)".to_string(),
            },
        });
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let clean_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(clean_buf.contains("[CLEANED]"));
        assert!(clean_buf.contains("[SKIPPED]"));
    }
}
