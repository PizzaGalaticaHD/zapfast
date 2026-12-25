//! How a photo leaves the computer: the quality choice of the attachment
//! preview, the bytes each choice sends (so the preview's size is what goes),
//! and the short video a motion photo file carries after its picture.

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{
    STATUS_VIDEO_MAX_BYTES, STATUS_VIDEO_MAX_SECONDS, StatusVideoInfo, StatusVideoRefusal,
};

/// How a photo goes out, chosen per send in the attachment preview, with a
/// default in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhotoQuality {
    /// Scaled down to [`SMALLER_SIDE`] and recompressed, for a lighter send.
    Smaller,
    /// A JPEG goes with its own bytes; other pictures become a JPEG.
    #[default]
    Standard,
    /// The file as it is, as a document when it is not a plain JPEG.
    Original,
}

impl PhotoQuality {
    pub const ALL: [Self; 3] = [Self::Smaller, Self::Standard, Self::Original];

    pub fn label(self, locale: crate::i18n::Locale) -> Cow<'static, str> {
        match self {
            Self::Smaller => crate::i18n::gettext(locale, "Smaller"),
            Self::Standard => crate::i18n::gettext(locale, "Standard"),
            Self::Original => crate::i18n::gettext(locale, "Original"),
        }
    }
}

/// Longest side of a [`PhotoQuality::Smaller`] photo.
pub const SMALLER_SIDE: u32 = 1600;
const STANDARD_JPEG: u8 = 88;
const SMALLER_JPEG: u8 = 80;

/// The pictures WhatsApp's photo message can carry, once encoded as JPEG.
pub fn is_picture_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/png" | "image/webp" | "image/bmp" | "image/tiff"
    )
}

/// Whether a picture must leave as a document to keep its exact file. Only a
/// photo message carries a JPEG, and a motion photo sent as one would lose
/// the video inside it or carry it twice. View once is a photo message only.
pub fn goes_as_document(mime: &str, quality: PhotoQuality, view_once: bool, motion: bool) -> bool {
    quality == PhotoQuality::Original
        && !view_once
        && is_picture_mime(mime)
        && (mime != "image/jpeg" || motion)
}

/// A photo ready to upload.
pub struct Picture {
    pub jpeg: Vec<u8>,
    /// Size as it reads upright.
    pub width: u32,
    pub height: u32,
    /// The upright picture, for the thumbnail.
    pub upright: image::DynamicImage,
}

pub fn encode_jpeg(image: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
        .encode_image(&image.to_rgb8())
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Scales a picture down to fit [`SMALLER_SIDE`]; a smaller one keeps its size.
fn smaller(image: &image::DynamicImage) -> Cow<'_, image::DynamicImage> {
    if image.width().max(image.height()) <= SMALLER_SIDE {
        Cow::Borrowed(image)
    } else {
        Cow::Owned(image.resize(
            SMALLER_SIDE,
            SMALLER_SIDE,
            image::imageops::FilterType::Lanczos3,
        ))
    }
}

/// Prepares a picture file's bytes as a photo message. EXIF orientation is
/// applied to the size and, when the JPEG is re-encoded, to its pixels; a
/// JPEG that goes as it is keeps its own bytes and its tag.
pub fn encode_picture(
    bytes: Vec<u8>,
    mime: &str,
    quality: PhotoQuality,
) -> Result<Picture, String> {
    let (decoded, orientation) = crate::bounded_image::decode_oriented(&bytes)?;
    let unrotated = orientation == image::metadata::Orientation::NoTransforms;
    let is_jpeg = mime == "image/jpeg";
    let (width, height) = (decoded.width(), decoded.height());
    let (jpeg, width, height) = match quality {
        PhotoQuality::Original if is_jpeg => (bytes, width, height),
        PhotoQuality::Original | PhotoQuality::Standard => {
            if is_jpeg && unrotated {
                (bytes, width, height)
            } else {
                (encode_jpeg(&decoded, STANDARD_JPEG)?, width, height)
            }
        }
        PhotoQuality::Smaller => {
            let scaled = smaller(&decoded);
            let encoded = encode_jpeg(&scaled, SMALLER_JPEG)?;
            // Never heavier than the upright original.
            if is_jpeg && unrotated && bytes.len() <= encoded.len() {
                (bytes, width, height)
            } else {
                (encoded, scaled.width(), scaled.height())
            }
        }
    };
    Ok(Picture {
        jpeg,
        width,
        height,
        upright: decoded,
    })
}

/// A pasted picture's bytes, and whether they go as a document: Original
/// keeps them lossless as a PNG file, unless view once needs a photo.
pub fn encode_pasted(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    quality: PhotoQuality,
    view_once: bool,
) -> Result<(Vec<u8>, bool), String> {
    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "Clipboard image data is invalid".to_owned())?;
    let image = image::DynamicImage::ImageRgba8(image);
    if quality == PhotoQuality::Original && !view_once {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        return Ok((bytes.into_inner(), true));
    }
    let jpeg = if quality == PhotoQuality::Smaller {
        encode_jpeg(&smaller(&image), SMALLER_JPEG)?
    } else {
        encode_jpeg(&image, STANDARD_JPEG)?
    };
    Ok((jpeg, false))
}

/// Box types an MP4 may hold at its top level; a motion photo's clip ends at
/// the first thing that is not one (Samsung appends its own trailer).
const TOP_BOXES: [&[u8; 4]; 12] = [
    b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"uuid", b"meta", b"pdin", b"sidx",
    b"moof", b"mfra",
];
/// Brands of video MP4s. HEIC and AVIF start with `ftyp` too.
const VIDEO_BRANDS: [&[u8; 4]; 11] = [
    b"isom", b"iso2", b"iso4", b"iso5", b"iso6", b"mp41", b"mp42", b"avc1", b"M4V ", b"MSNV",
    b"3gp4",
];

fn be32(bytes: &[u8], at: usize) -> Option<u64> {
    let word = bytes.get(at..at + 4)?;
    Some(u64::from(u32::from_be_bytes(word.try_into().ok()?)))
}

/// Walks the top-level boxes from `start`, returning where the MP4 ends once
/// it has both its index and its media.
fn mp4_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut at = start;
    let (mut index, mut media) = (false, false);
    while let (Some(size), Some(kind)) = (be32(bytes, at), bytes.get(at + 4..at + 8)) {
        if !TOP_BOXES.iter().any(|known| kind == known.as_slice()) {
            break;
        }
        let size = match size {
            0 => (bytes.len() - at) as u64,
            1 => bytes
                .get(at + 8..at + 16)
                .and_then(|word| Some(u64::from_be_bytes(word.try_into().ok()?)))?,
            size => size,
        };
        let Some(end) = usize::try_from(size)
            .ok()
            .filter(|size| *size >= 8)
            .and_then(|size| at.checked_add(size))
            .filter(|end| *end <= bytes.len())
        else {
            break;
        };
        index |= kind == b"moov";
        media |= kind == b"mdat";
        at = end;
    }
    (index && media).then_some(at)
}

/// The MP4 a motion photo appends to its JPEG, as Google's and Samsung's
/// cameras save it, as a range of `bytes`.
pub fn motion_clip(bytes: &[u8]) -> Option<Range<usize>> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut from = 4;
    while let Some(found) = bytes
        .get(from..)?
        .windows(4)
        .position(|window| window == b"ftyp")
    {
        let name = from + found;
        from = name + 4;
        let start = name - 4;
        let brand = bytes.get(name + 4..name + 8)?;
        let size = be32(bytes, start)?;
        if (8..=1024).contains(&size)
            && VIDEO_BRANDS.iter().any(|known| brand == known.as_slice())
            && let Some(end) = mp4_end(bytes, start)
        {
            return Some(start..end);
        }
    }
    None
}

/// The boxes one after another in `bytes`, as their kind and body. Each step
/// moves past at least a header, so a damaged file ends the walk.
fn boxes(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let kind = bytes.get(4..8)?;
        let (header, size) = match be32(bytes, 0)? {
            0 => (8, bytes.len()),
            1 => {
                let size = u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?);
                (16, usize::try_from(size).ok()?)
            }
            size => (8, usize::try_from(size).ok()?),
        };
        let body = bytes.get(header..size)?;
        bytes = &bytes[size..];
        Some((kind, body))
    })
}

/// The bodies of the boxes of one kind directly inside `bytes`.
fn inside<'a>(bytes: &'a [u8], kind: &'static [u8; 4]) -> impl Iterator<Item = &'a [u8]> {
    boxes(bytes)
        .filter(move |(found, _)| *found == kind.as_slice())
        .map(|(_, body)| body)
}

/// Whether the clip is H.264, which every WhatsApp plays. HEVC motion photos
/// go as their picture alone. This reads only the sample descriptions: the
/// `mp4` reader never returns from some damaged files, and this one is a
/// file from the computer.
pub fn clip_is_h264(clip: &[u8]) -> bool {
    inside(clip, b"moov")
        .flat_map(|movie| inside(movie, b"trak"))
        .flat_map(|track| inside(track, b"mdia"))
        .flat_map(|media| inside(media, b"minf"))
        .flat_map(|information| inside(information, b"stbl"))
        .flat_map(|table| inside(table, b"stsd"))
        // The descriptions follow a version word and their count.
        .filter_map(|descriptions| descriptions.get(8..))
        .flat_map(boxes)
        .any(|(kind, _)| kind == b"avc1" || kind == b"avc3")
}

/// What a staged file becomes on the other side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sends {
    Photo,
    Video,
    /// A file with its own name, the picture or video hidden behind a tile.
    Document,
    /// Audio and anything else whose choice makes no difference.
    File,
}

/// What a motion photo file sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionNote {
    #[default]
    None,
    /// The picture and its moving part both go.
    Included,
    /// The original file goes as a document, motion and all.
    Inside,
    /// Only the picture goes.
    PictureOnly,
}

/// What the preview says about one staged file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub sends: Sends,
    /// Bytes that leave the computer.
    pub size: u64,
    /// The file's own size.
    pub original: u64,
    pub motion: MotionNote,
}

/// Reads a video picked for a status post and says whether it can go as it
/// is, with its bytes when it can. Nothing is converted. Meant for a thread of
/// its own.
pub fn status_video(path: &Path) -> Result<(Vec<u8>, StatusVideoInfo), StatusVideoRefusal> {
    if mime_guess2::from_path(path).first_or_octet_stream() != "video/mp4" {
        return Err(StatusVideoRefusal::NotMp4);
    }
    // The size is asked before reading, so a huge file is never loaded.
    let size = std::fs::metadata(path)
        .map_err(|_| StatusVideoRefusal::Unreadable)?
        .len();
    if size > STATUS_VIDEO_MAX_BYTES {
        return Err(StatusVideoRefusal::TooLarge);
    }
    let bytes = std::fs::read(path).map_err(|_| StatusVideoRefusal::Unreadable)?;
    let info = inspect_status_video(&bytes)?;
    Ok((bytes, info))
}

/// [`status_video`]'s checks of the file's contents.
fn inspect_status_video(bytes: &[u8]) -> Result<StatusVideoInfo, StatusVideoRefusal> {
    let size = bytes.len() as u64;
    if size > STATUS_VIDEO_MAX_BYTES {
        return Err(StatusVideoRefusal::TooLarge);
    }
    let mp4 = mp4::Mp4Reader::read_header(std::io::Cursor::new(bytes), size)
        .map_err(|_| StatusVideoRefusal::Unreadable)?;
    let track = mp4
        .tracks()
        .values()
        .find(|track| track.track_type().ok() == Some(mp4::TrackType::Video))
        .ok_or(StatusVideoRefusal::Unreadable)?;
    if track.media_type().ok() != Some(mp4::MediaType::H264) {
        return Err(StatusVideoRefusal::Codec);
    }
    check_status_length(mp4.duration())?;
    let poster = crate::animation::poster(bytes).ok_or(StatusVideoRefusal::Unreadable)?;
    // A frame that cannot be decoded here may not play on a phone either.
    let picture = poster.picture.ok_or(StatusVideoRefusal::Codec)?;
    let picture = image::DynamicImage::ImageRgb8(picture).thumbnail(320, 320);
    let mut thumbnail = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut thumbnail, 70)
        .encode_image(&picture.to_rgb8())
        .map_err(|_| StatusVideoRefusal::Unreadable)?;
    Ok(StatusVideoInfo {
        size,
        seconds: poster.seconds.max(1),
        width: poster.width,
        height: poster.height,
        thumbnail: thumbnail.into(),
    })
}

/// A length of zero is one the file does not tell, so it cannot be vouched
/// for. A clip a fraction over the limit rounds down to it.
fn check_status_length(length: std::time::Duration) -> Result<(), StatusVideoRefusal> {
    if length.is_zero() {
        Err(StatusVideoRefusal::Unreadable)
    } else if length.as_secs_f64().round() > f64::from(STATUS_VIDEO_MAX_SECONDS) {
        Err(StatusVideoRefusal::TooLong)
    } else {
        Ok(())
    }
}

/// Reads a staged file and works out what sending it would upload. Meant for a
/// thread of its own: a large photo takes a moment to recompress.
pub fn plan(path: &Path, quality: PhotoQuality, view_once: bool, document: bool) -> Option<Plan> {
    let original = std::fs::metadata(path).ok()?.len();
    let mime = mime_guess2::from_path(path)
        .first_or_octet_stream()
        .to_string();
    let plain = |sends| {
        Some(Plan {
            sends,
            size: original,
            original,
            motion: MotionNote::None,
        })
    };
    if document {
        return plain(Sends::Document);
    }
    if mime == "video/mp4" {
        return plain(Sends::Video);
    }
    if mime.starts_with("video/") {
        return plain(Sends::Document);
    }
    if !is_picture_mime(&mime) {
        return plain(Sends::File);
    }
    let bytes = std::fs::read(path).ok()?;
    let clip = motion_clip(&bytes).filter(|_| mime == "image/jpeg");
    if goes_as_document(&mime, quality, view_once, clip.is_some()) {
        return Some(Plan {
            sends: Sends::Document,
            size: original,
            original,
            motion: if clip.is_some() {
                MotionNote::Inside
            } else {
                MotionNote::None
            },
        });
    }
    let moving = clip
        .as_ref()
        .is_some_and(|range| !view_once && clip_is_h264(&bytes[range.clone()]));
    let note = match (&clip, moving) {
        (None, _) => MotionNote::None,
        (Some(_), true) => MotionNote::Included,
        (Some(_), false) => MotionNote::PictureOnly,
    };
    let clip_size = clip
        .as_ref()
        .filter(|_| moving)
        .map_or(0, |range| range.len() as u64);
    // The video never travels inside the photo message.
    let still = match &clip {
        Some(range) => bytes[..range.start].to_vec(),
        None => bytes,
    };
    let picture = encode_picture(still, &mime, quality).ok()?;
    Some(Plan {
        sends: Sends::Photo,
        size: picture.jpeg.len() as u64 + clip_size,
        original,
        motion: note,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const CLIP: &[u8] = include_bytes!("../tests/fixtures/video/sample.mp4");

    fn picked(name: &str, bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join(name);
        std::fs::write(&path, bytes).expect("written");
        (directory, path)
    }

    /// A one-sample MP4 lasting `length` milliseconds in `media`: enough of a
    /// file for what the status checks read of its headers.
    fn mp4_of(media: mp4::MediaConfig, length: u32) -> Vec<u8> {
        let brand = mp4::FourCC::from(*b"isom");
        let mut writer = mp4::Mp4Writer::write_start(
            std::io::Cursor::new(Vec::new()),
            &mp4::Mp4Config {
                major_brand: brand,
                minor_version: 512,
                compatible_brands: vec![brand],
                timescale: 1000,
            },
        )
        .expect("starts");
        let mut track = mp4::TrackConfig::from(media);
        track.timescale = 1000;
        writer.add_track(&track).expect("track");
        writer
            .write_sample(
                1,
                &mp4::Mp4Sample {
                    start_time: 0,
                    duration: length,
                    rendering_offset: 0,
                    is_sync: true,
                    bytes: vec![0; 8].into(),
                },
            )
            .expect("sample");
        writer.write_end().expect("ends");
        writer.into_writer().into_inner()
    }

    fn h264() -> mp4::MediaConfig {
        mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
            width: 320,
            height: 180,
            seq_param_set: vec![0x67, 0x42, 0x00, 0x1e],
            pic_param_set: vec![0x68, 0xce],
        })
    }

    #[test]
    fn a_small_h264_video_goes_to_the_status_as_it_is() {
        let (_directory, path) = picked("clip.mp4", CLIP);
        let (bytes, info) = status_video(&path).expect("accepted");
        assert_eq!(bytes, CLIP, "nothing is converted");
        assert_eq!((info.width, info.height, info.seconds), (320, 180, 3));
        assert_eq!(info.size, CLIP.len() as u64);
        assert!(info.thumbnail.starts_with(&[0xFF, 0xD8]), "a JPEG frame");
    }

    #[test]
    fn a_status_video_that_cannot_go_says_why() {
        let refusal = |name: &str, bytes: &[u8]| {
            let (_directory, path) = picked(name, bytes);
            status_video(&path).map(|_| ()).expect_err("refused")
        };
        assert_eq!(refusal("clip.mov", CLIP), StatusVideoRefusal::NotMp4);
        assert_eq!(refusal("clip.webm", CLIP), StatusVideoRefusal::NotMp4);
        assert_eq!(
            refusal("broken.mp4", b"not a video"),
            StatusVideoRefusal::Unreadable
        );
        let hevc = mp4::MediaConfig::HevcConfig(mp4::HevcConfig {
            width: 320,
            height: 180,
        });
        assert_eq!(
            refusal("hevc.mp4", &mp4_of(hevc, 3000)),
            StatusVideoRefusal::Codec
        );
        assert_eq!(
            refusal("long.mp4", &mp4_of(h264(), 61_000)),
            StatusVideoRefusal::TooLong
        );
        let (_directory, path) = picked("big.mp4", CLIP);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_len(STATUS_VIDEO_MAX_BYTES + 1))
            .expect("grown");
        assert_eq!(
            status_video(&path).err(),
            Some(StatusVideoRefusal::TooLarge)
        );
    }

    #[test]
    fn a_status_videos_length_is_held_to_the_limit() {
        let millis = std::time::Duration::from_millis;
        assert_eq!(check_status_length(millis(60_000)), Ok(()));
        assert_eq!(check_status_length(millis(60_400)), Ok(()));
        assert_eq!(
            check_status_length(millis(60_600)),
            Err(StatusVideoRefusal::TooLong)
        );
        assert_eq!(
            check_status_length(millis(0)),
            Err(StatusVideoRefusal::Unreadable),
            "a length the file does not tell cannot be vouched for"
        );
    }

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image =
            image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, |x, y| {
                image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8])
            }));
        encode_jpeg(&image, 95).expect("encodes")
    }

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(body);
        bytes
    }

    /// Enough of an MP4 for the trailer search, not a playable one.
    fn fake_clip() -> Vec<u8> {
        let mut clip = atom(b"ftyp", b"mp42\0\0\0\0mp42isom");
        clip.extend(atom(b"mdat", &[7; 64]));
        clip.extend(atom(b"moov", &[0; 32]));
        clip
    }

    #[test]
    fn standard_keeps_a_plain_jpeg_and_smaller_shrinks_it() {
        let bytes = jpeg(2400, 1800);
        let standard =
            encode_picture(bytes.clone(), "image/jpeg", PhotoQuality::Standard).expect("standard");
        assert_eq!(standard.jpeg, bytes);
        assert_eq!((standard.width, standard.height), (2400, 1800));
        let small =
            encode_picture(bytes.clone(), "image/jpeg", PhotoQuality::Smaller).expect("smaller");
        assert_eq!((small.width, small.height), (1600, 1200));
        assert!(small.jpeg.len() < bytes.len());
        let original =
            encode_picture(bytes.clone(), "image/jpeg", PhotoQuality::Original).expect("original");
        assert_eq!(original.jpeg, bytes);
    }

    #[test]
    fn prepare_picture_applies_exif_orientation() {
        use image::ImageEncoder as _;

        // 32x16 wide image: left half red, right half blue.
        let raw_img = image::RgbImage::from_fn(32, 16, |x, _| {
            if x < 16 {
                image::Rgb([240, 20, 20])
            } else {
                image::Rgb([20, 20, 240])
            }
        });
        let make_exif_jpeg = |tag: u8| {
            let mut jpeg = Vec::new();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95);
            encoder
                .set_exif_metadata(vec![
                    0x49, 0x49, 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, tag, 0, 0, 0,
                    0, 0, 0, 0,
                ])
                .expect("sets EXIF orientation");
            encoder.encode_image(&raw_img).expect("encodes JPEG");
            jpeg
        };

        // Orientation 1 (identity): original JPEG bytes pass through untouched.
        let upright = make_exif_jpeg(1);
        let prepared = encode_picture(upright.clone(), "image/jpeg", PhotoQuality::Standard)
            .expect("prepares orient 1");
        assert_eq!(prepared.jpeg, upright);
        assert_eq!((prepared.width, prepared.height), (32, 16));

        // Orientation 6 (90° CW): 32x16 -> 16x32, baked into the pixels.
        let turned = encode_picture(make_exif_jpeg(6), "image/jpeg", PhotoQuality::Standard)
            .expect("prepares orient 6");
        assert_eq!((turned.width, turned.height), (16, 32));
        let decoded = image::load_from_memory(&turned.jpeg)
            .expect("decodes baked orient 6")
            .to_rgb8();
        assert_eq!(decoded.dimensions(), (16, 32));
        assert!(decoded.get_pixel(8, 4)[0] > 180 && decoded.get_pixel(8, 4)[2] < 80);
        assert!(decoded.get_pixel(8, 28)[2] > 180 && decoded.get_pixel(8, 28)[0] < 80);
    }

    #[test]
    fn original_keeps_other_pictures_as_documents() {
        use PhotoQuality::*;
        assert!(goes_as_document("image/png", Original, false, false));
        assert!(goes_as_document("image/jpeg", Original, false, true));
        assert!(!goes_as_document("image/jpeg", Original, false, false));
        assert!(!goes_as_document("image/png", Original, true, false));
        assert!(!goes_as_document("image/png", Standard, false, false));
        assert!(!goes_as_document("video/mp4", Original, false, false));
    }

    #[test]
    fn a_pasted_original_is_a_lossless_file() {
        let rgba = vec![9, 8, 7, 255, 1, 2, 3, 0];
        let (png, document) =
            encode_pasted(2, 1, rgba.clone(), PhotoQuality::Original, false).expect("png");
        assert!(document);
        let back = image::load_from_memory(&png).expect("decodes").to_rgba8();
        assert_eq!(back.as_raw(), &rgba);
        let (jpeg, document) =
            encode_pasted(2, 1, rgba.clone(), PhotoQuality::Original, true).expect("view once");
        assert!(!document);
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn the_video_after_a_jpeg_is_found() {
        let photo = jpeg(64, 48);
        let clip = fake_clip();
        let mut motion = photo.clone();
        motion.extend(&clip);
        assert_eq!(
            motion_clip(&motion),
            Some(photo.len()..photo.len() + clip.len())
        );
        // A vendor trailer between them, and one after.
        let mut samsung = photo.clone();
        samsung.extend(b"MotionPhoto_Data");
        let start = samsung.len();
        samsung.extend(&clip);
        samsung.extend(b"SEFT trailer");
        assert_eq!(motion_clip(&samsung), Some(start..start + clip.len()));
        assert_eq!(motion_clip(&photo), None);
        assert_eq!(motion_clip(b"ftyp"), None);
        let mut truncated = photo.clone();
        truncated.extend(&clip[..clip.len() - 8]);
        assert_eq!(motion_clip(&truncated), None, "no index, no clip");
        let mut heic = photo;
        heic.extend(atom(b"ftyp", b"heic\0\0\0\0mif1heic"));
        heic.extend(atom(b"mdat", &[0; 8]));
        heic.extend(atom(b"moov", &[0; 8]));
        assert_eq!(motion_clip(&heic), None, "a still HEIC is not a video");
    }

    #[test]
    fn a_clip_that_is_not_h264_is_left_behind() {
        assert!(!clip_is_h264(&fake_clip()));
        assert!(!clip_is_h264(b"not a video"));
    }

    #[test]
    fn a_motion_photo_sends_both_parts_except_in_view_once() {
        let clip = include_bytes!("../tests/fixtures/video/sample.mp4");
        assert!(clip_is_h264(clip));
        let photo = jpeg(64, 48);
        let mut inside = photo.clone();
        inside.extend_from_slice(clip);
        let dir = tempfile::tempdir().expect("temporary folder");
        let path = dir.path().join("motion.jpg");
        std::fs::write(&path, &inside).expect("writes");
        let standard = plan(&path, PhotoQuality::Standard, false, false).expect("plan");
        assert_eq!(standard.sends, Sends::Photo);
        assert_eq!(standard.motion, MotionNote::Included);
        assert_eq!(standard.size, (photo.len() + clip.len()) as u64);
        let once = plan(&path, PhotoQuality::Standard, true, false).expect("plan");
        assert_eq!(once.motion, MotionNote::PictureOnly);
        assert_eq!(once.size, photo.len() as u64);
    }

    #[test]
    fn the_plan_says_what_goes() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let photo = dir.path().join("photo.jpg");
        let bytes = jpeg(2400, 1800);
        std::fs::write(&photo, &bytes).expect("writes");
        let standard = plan(&photo, PhotoQuality::Standard, false, false).expect("plan");
        assert_eq!(standard.sends, Sends::Photo);
        assert_eq!(standard.size, bytes.len() as u64);
        let small = plan(&photo, PhotoQuality::Smaller, false, false).expect("plan");
        assert!(small.size < standard.size);
        assert_eq!(small.original, standard.size);

        let clip = dir.path().join("video.mov");
        std::fs::write(&clip, b"not really").expect("writes");
        let mov = plan(&clip, PhotoQuality::Standard, false, false).expect("plan");
        assert_eq!(mov.sends, Sends::Document);

        let motion = dir.path().join("motion.jpg");
        let mut inside = jpeg(64, 48);
        inside.extend(fake_clip());
        std::fs::write(&motion, &inside).expect("writes");
        let original = plan(&motion, PhotoQuality::Original, false, false).expect("plan");
        assert_eq!(original.sends, Sends::Document);
        assert_eq!(original.motion, MotionNote::Inside);
        assert_eq!(original.size, inside.len() as u64);
        let still = plan(&motion, PhotoQuality::Standard, false, false).expect("plan");
        assert_eq!(still.motion, MotionNote::PictureOnly, "not H.264");
    }
}
