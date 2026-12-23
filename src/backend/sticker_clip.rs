//! Reads a picture, video, or sound for the sticker maker, and makes the
//! sticker: a still or animated WebP under WhatsApp's limits, with its sound
//! as mono OGG/Opus in a file beside it.
//!
//! Everything here runs on a blocking thread, polls its [`Token`], and writes
//! only inside the sticker's own scratch folder.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::sticker_draft::{
    LONGEST_SOURCE, Made, Opened, Recipe, Samples, Scratch, Token, Window, render_sound, sound_file,
};

use super::sticker_maker::{self, SIDE};

/// The largest picture file read.
const LARGEST_PICTURE: u64 = 64 * 1024 * 1024;
/// The largest video file opened. It is read as it is decoded, never whole.
const LARGEST_VIDEO: u64 = 1024 * 1024 * 1024;
/// Longest side a video is decoded at. The maker's square is measured in this
/// size, and the sticker is cut from it.
const VIDEO_SIDE: u32 = 1280;
/// WhatsApp rejects animated stickers of 500 KB and more.
const ANIMATED_LIMIT: usize = 500_000;
/// Frames a second of an animated sticker, at its best.
const FPS: f64 = 15.0;
/// Quality and frames kept (every nth) an animated sticker is tried at, best
/// first, until it fits [`ANIMATED_LIMIT`].
const ATTEMPTS: [(f32, usize); 8] = [
    (75.0, 1),
    (60.0, 1),
    (45.0, 1),
    (30.0, 1),
    (30.0, 2),
    (15.0, 2),
    (10.0, 3),
    (1.0, 5),
];
/// Longest a conversion by ffmpeg may take.
const CONVERSION: Duration = Duration::from_secs(180);
/// Scratch folders this old were left by a crash.
const ABANDONED: Duration = Duration::from_secs(24 * 60 * 60);
/// What a scratch folder's name starts with.
const PREFIX: &str = "making-";

/// Said of a job stopped on request, which nobody is told about.
const CANCELLED: &str = "cancelled";

fn running(token: &Token) -> Result<(), String> {
    if token.cancelled() {
        return Err(CANCELLED.to_owned());
    }
    Ok(())
}

/// A folder under `root` for one sticker's files. Clears what a crash left.
pub fn scratch(root: &Path) -> Result<Scratch, String> {
    let io = |error: std::io::Error| error.to_string();
    std::fs::create_dir_all(root).map_err(io)?;
    for entry in std::fs::read_dir(root).map_err(io)?.flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(PREFIX);
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > ABANDONED);
        if ours && old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir_in(root)
        .map(Arc::new)
        .map_err(io)
}

/// Reads the picture or video at `path` for the maker.
pub fn open(path: &Path, files: Scratch, token: &Token) -> Result<Opened, String> {
    let file =
        std::fs::File::open(path).map_err(|error| format!("Could not open the file: {error}"))?;
    let size = file
        .metadata()
        .map_err(|error| format!("Could not open the file: {error}"))?
        .len();
    let mut head = Vec::new();
    (&file)
        .take(64)
        .read_to_end(&mut head)
        .map_err(|error| format!("Could not open the file: {error}"))?;
    if image::guess_format(&head).is_ok() {
        let (width, height, transparent) = sticker_maker::inspect(&read_picture(path)?)?;
        running(token)?;
        return Ok(Opened {
            source: path.to_owned(),
            picture: path.to_owned(),
            width,
            height,
            transparent,
            seconds: None,
            sound: None,
            sound_unreadable: false,
            files,
        });
    }
    if size > LARGEST_VIDEO {
        return Err("This video is too large. Choose one of up to 1 GB".to_owned());
    }
    let opened = match open_video(path, &files, token) {
        Err(Unopened::Unreadable) if crate::animation::ffmpeg_present() => {
            let converted = files.path().join("converted.mp4");
            convert(path, &converted, token).and_then(|()| open_video(&converted, &files, token))
        }
        opened => opened,
    };
    opened.map_err(|error| match error {
        Unopened::Unreadable => {
            "This video's format cannot be read here. Use an MP4 with H.264 video, or install ffmpeg"
                .to_owned()
        }
        Unopened::Failed(error) => error,
    })
}

fn read_picture(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LARGEST_PICTURE + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("Could not open the file: {error}"))?;
    if bytes.len() as u64 > LARGEST_PICTURE {
        return Err("This picture is too large. Choose one of up to 64 MB".to_owned());
    }
    Ok(bytes)
}

/// Why a video did not open.
enum Unopened {
    /// Its format is not decoded in-process.
    Unreadable,
    Failed(String),
}

impl From<String> for Unopened {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

fn open_video(path: &Path, files: &Scratch, token: &Token) -> Result<Opened, Unopened> {
    let mut first = None;
    let length = crate::video::each_frame(path, Duration::ZERO, VIDEO_SIDE, |_, image| {
        first = Some(image);
        false
    })
    .map_err(|reason| {
        log::debug!("a video for a sticker did not open: {reason}");
        Unopened::Unreadable
    })?;
    let image = first.ok_or(Unopened::Unreadable)?;
    running(token)?;
    if length.is_zero() {
        return Err(Unopened::Unreadable);
    }
    if length.as_secs_f64() > LONGEST_SOURCE {
        return Err(Unopened::Failed(
            "This video is too long. Choose one of up to 5 minutes".to_owned(),
        ));
    }
    let [width, height] = image.resolution();
    let picture = save_frame(&image, files, Duration::ZERO)?;
    let (sound, sound_unreadable) = match crate::video::sound_samples(
        path,
        Duration::from_secs_f64(LONGEST_SOURCE * 1.1),
        token.flag(),
    ) {
        Ok(sound) => (sound.filter(|samples| !samples.is_empty()), false),
        Err(reason) => {
            running(token)?;
            log::debug!("a video's sound for a sticker did not open: {reason}");
            (None, true)
        }
    };
    running(token)?;
    Ok(Opened {
        source: path.to_owned(),
        picture,
        width: width as u32,
        height: height as u32,
        transparent: false,
        seconds: Some(length.as_secs_f64()),
        sound: sound.map(Samples::new),
        sound_unreadable,
        files: files.clone(),
    })
}

/// Converts a video ZapFast does not decode with the system's `ffmpeg`, to
/// the kind it does. Only local files are read, whatever the video refers to.
fn convert(path: &Path, target: &Path, token: &Token) -> Result<(), Unopened> {
    let scale = format!(
        "scale='min({VIDEO_SIDE},iw)':'min({VIDEO_SIDE},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2"
    );
    let mut command = Command::new("ffmpeg");
    command
        .args(["-v", "error", "-nostdin", "-y"])
        .args(["-protocol_whitelist", "file", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-dn"])
        // A second past the limit, so a longer video is still told apart.
        .args(["-t", &(LONGEST_SOURCE + 1.0).to_string()])
        .args(["-vf", &scale, "-r", "30", "-c:v", "h264"])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "2"])
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// Keeps a console window from flashing up.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|_| Unopened::Unreadable)?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(None) if !token.cancelled() && started.elapsed() < CONVERSION => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(Some(_)) => return Err(Unopened::Unreadable),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                running(token)?;
                return Err(Unopened::Unreadable);
            }
        }
    }
}

/// Writes the frame shown at `at` for the maker to draw.
fn save_frame(image: &egui::ColorImage, files: &Scratch, at: Duration) -> Result<PathBuf, String> {
    let path = files.path().join(format!("frame-{}.png", at.as_millis()));
    rgba(image)
        .ok_or("Could not encode the sticker")?
        .save(&path)
        .map_err(|error| format!("Could not write the picture: {error}"))?;
    Ok(path)
}

fn rgba(image: &egui::ColorImage) -> Option<image::RgbaImage> {
    let bytes = image
        .pixels()
        .iter()
        .flat_map(|pixel| pixel.to_array())
        .collect();
    let [width, height] = image.resolution();
    image::RgbaImage::from_raw(width as u32, height as u32, bytes)
}

/// The frame of the video at `source` shown `at` seconds in.
pub fn frame(source: &Path, at: f64, files: &Scratch, token: &Token) -> Result<PathBuf, String> {
    let at = Duration::from_secs_f64(at.max(0.0));
    let mut shown = None;
    crate::video::each_frame(source, at, VIDEO_SIDE, |_, image| {
        shown = Some(image);
        false
    })
    .map_err(|_| UNREADABLE_VIDEO.to_owned())?;
    running(token)?;
    save_frame(&shown.ok_or(UNREADABLE_VIDEO)?, files, at)
}

const UNREADABLE_VIDEO: &str = "This video could not be read to its end";

/// Reads a sound file, or the sound of a video file.
pub fn open_sound(path: &Path, token: &Token) -> Result<Samples, String> {
    let samples =
        crate::audio::decode_clip(path, Duration::from_secs_f64(LONGEST_SOURCE), token.flag())
            .map_err(|reason| {
                if token.cancelled() {
                    CANCELLED.to_owned()
                } else if reason == crate::audio::TOO_LONG {
                    "This sound is too long. Choose one of up to 5 minutes".to_owned()
                } else {
                    log::debug!("a sound for a sticker did not open: {reason}");
                    "This sound could not be read. Use an MP3, M4A, WAV, OGG, or MP4 file"
                        .to_owned()
                }
            })?;
    if samples.is_empty() {
        return Err("This file has no sound".to_owned());
    }
    Ok(Samples::new(samples))
}

/// Makes the sticker in `files`, with its sound beside it.
pub fn make(recipe: &Recipe, files: Scratch, token: &Token) -> Result<Made, String> {
    let sound = match &recipe.sound {
        Some((samples, window)) => {
            let samples = render_sound(samples, *window, token.flag()).ok_or(CANCELLED)?;
            Some(crate::voice::encode(&samples)?)
        }
        None => None,
    };
    let sound_hash = sound.as_deref().map(super::sticker_store::content_hash);
    let webp = match recipe.video {
        Some(window) => {
            let frames = cut(recipe, window, token)?;
            let end = (window.length() * 1000.0).round() as i32;
            let finish =
                |webp: Vec<u8>| sticker_maker::tagged(webp, &recipe.emojis, sound_hash.as_deref());
            encode_animated(&frames, end, ANIMATED_LIMIT, token, finish)?
        }
        None => sticker_maker::make(
            &read_picture(&recipe.source)?,
            recipe.crop,
            recipe.transparent,
            &recipe.emojis,
            sound_hash.as_deref(),
        )?,
    };
    running(token)?;
    let io = |error: std::io::Error| format!("Could not write the picture: {error}");
    let path = files.path().join(format!(
        "{}.webp",
        super::sticker_store::content_hash(&webp)
    ));
    std::fs::write(&path, webp).map_err(io)?;
    if let Some(sound) = sound {
        std::fs::write(sound_file(&path), sound).map_err(io)?;
    }
    Ok(Made { path, files })
}

/// A sticker-sized frame and when it shows, in milliseconds.
type StickerFrame = (image::RgbaImage, i32);

/// The square of every frame the sticker shows, at its size.
fn cut(recipe: &Recipe, window: Window, token: &Token) -> Result<Vec<StickerFrame>, String> {
    let mut frames: Vec<StickerFrame> = Vec::new();
    let mut due = 0.0;
    let mut failed = false;
    crate::video::each_frame(
        &recipe.source,
        Duration::from_secs_f64(window.start),
        VIDEO_SIDE,
        |at, image| {
            let shown = ((at.as_secs_f64() - window.start) / window.factor).max(0.0);
            if token.cancelled() || shown >= window.length() - 0.001 {
                return false;
            }
            if shown + 0.001 < due {
                return true;
            }
            while due <= shown + 0.001 {
                due += 1.0 / FPS;
            }
            let Some(picture) = rgba(&image) else {
                failed = true;
                return false;
            };
            let crop = recipe.crop.clamped(picture.width(), picture.height());
            let square = image::imageops::crop_imm(&picture, crop.x, crop.y, crop.side, crop.side)
                .to_image();
            let square =
                image::imageops::resize(&square, SIDE, SIDE, image::imageops::FilterType::Triangle);
            // The first frame shows from the start, and times only go up.
            let time = match frames.last() {
                None => 0,
                Some((_, last)) => ((shown * 1000.0).round() as i32).max(last + 1),
            };
            frames.push((square, time));
            true
        },
    )
    .map_err(|_| UNREADABLE_VIDEO.to_owned())?;
    running(token)?;
    if failed || frames.is_empty() {
        return Err(UNREADABLE_VIDEO.to_owned());
    }
    Ok(frames)
}

/// Encodes frames ending at `end` milliseconds as an animated WebP, lowering
/// quality and then the frame rate until `finish`'s result fits `limit`.
fn encode_animated(
    frames: &[StickerFrame],
    end: i32,
    limit: usize,
    token: &Token,
    finish: impl Fn(Vec<u8>) -> Vec<u8>,
) -> Result<Vec<u8>, String> {
    let mut attempt = 0;
    while let Some((quality, every)) = ATTEMPTS.get(attempt) {
        let webp = finish(encode_at(frames, end, *quality, *every, token)?);
        if webp.len() <= limit {
            return Ok(webp);
        }
        // Far over the limit, the next step down would only take time.
        attempt += if webp.len() > limit.saturating_mul(3) && attempt + 2 < ATTEMPTS.len() {
            2
        } else {
            1
        };
    }
    Err("This video has too much detail for a sticker. Choose another part of it".to_owned())
}

fn encode_at(
    frames: &[StickerFrame],
    end: i32,
    quality: f32,
    every: usize,
    token: &Token,
) -> Result<Vec<u8>, String> {
    use webp_animation::prelude::*;
    let failed = |_| "Could not encode the sticker".to_owned();
    let mut encoder = Encoder::new_with_options(
        (SIDE, SIDE),
        EncoderOptions {
            encoding_config: Some(EncodingConfig {
                quality,
                encoding_type: EncodingType::Lossy(LossyEncodingConfig::default()),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .map_err(failed)?;
    for (frame, time) in frames.iter().step_by(every) {
        running(token)?;
        encoder.add_frame(frame.as_raw(), *time).map_err(failed)?;
    }
    let last = frames.last().map_or(0, |(_, time)| *time);
    Ok(encoder
        .finalize(end.max(last + 1))
        .map_err(failed)?
        .to_vec())
}

/// Videos made up for tests: solid halves that change with time.
#[cfg(test)]
pub(crate) mod synthetic {
    use super::*;
    use openh264::formats::{RgbSliceU8, YUVBuffer};

    /// The colours of the left and right halves `at` a tenth of a second.
    pub fn halves(frame: usize) -> ([u8; 3], [u8; 3]) {
        let level = (frame * 3).min(250) as u8;
        ([level, 40, 40], [40, 40, 250 - level])
    }

    /// Writes an H.264 MP4 of 160 by 96 pixels at ten frames a second.
    pub fn video(path: &Path, frames: usize) {
        const SIZE: (usize, usize) = (160, 96);
        let mut encoder = openh264::encoder::Encoder::new().expect("encoder");
        let mut samples = Vec::new();
        let (mut sps, mut pps) = (Vec::new(), Vec::new());
        for frame in 0..frames {
            let (left, right) = halves(frame);
            let rgb: Vec<u8> = (0..SIZE.0 * SIZE.1)
                .flat_map(|at| {
                    if at % SIZE.0 < SIZE.0 / 2 {
                        left
                    } else {
                        right
                    }
                })
                .collect();
            let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, SIZE));
            if frame % 10 == 0 {
                encoder.force_intra_frame();
            }
            let stream = encoder.encode(&yuv).expect("encodes").to_vec();
            let mut sample = Vec::new();
            let mut key = false;
            for unit in units(&stream) {
                match unit[0] & 0x1f {
                    7 => sps = unit.to_vec(),
                    8 => pps = unit.to_vec(),
                    kind => {
                        key |= kind == 5;
                        sample.extend_from_slice(&(unit.len() as u32).to_be_bytes());
                        sample.extend_from_slice(unit);
                    }
                }
            }
            samples.push((sample, key));
        }
        let brand = mp4::FourCC::from(*b"isom");
        let mut writer = mp4::Mp4Writer::write_start(
            std::fs::File::create(path).expect("creates"),
            &mp4::Mp4Config {
                major_brand: brand,
                minor_version: 512,
                compatible_brands: vec![brand],
                timescale: 1000,
            },
        )
        .expect("starts");
        let mut track = mp4::TrackConfig::from(mp4::MediaConfig::AvcConfig(mp4::AvcConfig {
            width: SIZE.0 as u16,
            height: SIZE.1 as u16,
            seq_param_set: sps,
            pic_param_set: pps,
        }));
        track.timescale = 1000;
        writer.add_track(&track).expect("track");
        for (index, (bytes, is_sync)) in samples.into_iter().enumerate() {
            let sample = mp4::Mp4Sample {
                start_time: index as u64 * 100,
                duration: 100,
                rendering_offset: 0,
                is_sync,
                bytes: bytes.into(),
            };
            writer.write_sample(1, &sample).expect("sample");
        }
        writer.write_end().expect("ends");
    }

    /// The NAL units of an Annex B stream.
    fn units(stream: &[u8]) -> Vec<&[u8]> {
        let starts: Vec<usize> = stream
            .windows(3)
            .enumerate()
            .filter(|(_, window)| *window == [0, 0, 1])
            .map(|(at, _)| at + 3)
            .collect();
        starts
            .iter()
            .enumerate()
            .map(|(index, &start)| {
                let mut end = starts.get(index + 1).map_or(stream.len(), |next| next - 3);
                while end > start && stream[end - 1] == 0 {
                    end -= 1;
                }
                &stream[start..end]
            })
            .filter(|unit| !unit.is_empty())
            .collect()
    }

    /// A stereo 16-bit WAV of a tone.
    pub fn wav(path: &Path, seconds: f64) {
        const RATE: u32 = 8000;
        let frames = (seconds * f64::from(RATE)) as u32;
        let data = frames * 4;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&RATE.to_le_bytes());
        bytes.extend_from_slice(&(RATE * 4).to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data.to_le_bytes());
        for frame in 0..frames {
            let sample = ((frame as f32 * 0.3).sin() * 3000.0) as i16;
            bytes.extend_from_slice(&sample.to_le_bytes());
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("writes");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StickerCrop;
    use crate::sticker_draft::{Fit, SoundSource, StickerDraft};

    const SAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/video/sample.mp4"
    );

    fn files() -> Scratch {
        Arc::new(tempfile::tempdir().expect("temp"))
    }

    fn opened(path: &Path) -> StickerDraft {
        StickerDraft::new(open(path, files(), &Token::default()).expect("opens"))
    }

    /// An animated WebP's canvas frames and when each ends.
    fn animation(path: &Path) -> Vec<(image::RgbaImage, i32)> {
        let bytes = std::fs::read(path).expect("reads");
        let decoder = webp_animation::Decoder::new(&bytes).expect("webp");
        assert_eq!(decoder.dimensions(), (SIDE, SIDE));
        decoder
            .into_iter()
            .map(|frame| {
                let picture = image::RgbaImage::from_raw(SIDE, SIDE, frame.data().to_vec());
                (picture.expect("a full frame"), frame.timestamp())
            })
            .collect()
    }

    /// The acceptance case: a 7.7 second video asks, and both answers give a
    /// five second sticker.
    #[test]
    fn a_long_video_is_trimmed_or_sped_up_as_chosen() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("clip.mp4");
        synthetic::video(&path, 77);
        let mut draft = opened(&path);
        let clip = draft.video.expect("a video");
        assert!((clip.seconds - 7.7).abs() < 0.05, "{}", clip.seconds);
        assert!(clip.too_long() && clip.can_speed_up());
        assert_eq!((draft.width, draft.height), (160, 96));
        assert!(draft.sound.is_none() && !draft.sound_unreadable);
        assert!(draft.recipe().is_none(), "nothing is cut without asking");

        // Only the left half, whose red grows with time.
        draft.crop = StickerCrop {
            x: 0,
            y: 10,
            side: 70,
        };
        let red = |picture: &image::RgbaImage| i32::from(picture.get_pixel(256, 256)[0]);
        let near = |found: i32, frame: usize| {
            let wanted = i32::from(synthetic::halves(frame).0[0]);
            assert!((found - wanted).abs() < 25, "{found}, not {wanted}");
        };
        for (fit, first, last) in [(Fit::Trim { start: 2.0 }, 20, 69), (Fit::SpeedUp, 0, 76)] {
            draft.video.as_mut().expect("a video").fit = Some(fit);
            let recipe = draft.recipe().expect("chosen");
            let made = make(&recipe, files(), &Token::default()).expect("makes");
            assert!(std::fs::metadata(&made.path).expect("made").len() <= ANIMATED_LIMIT as u64);
            assert!(!sound_file(&made.path).exists());
            let frames = animation(&made.path);
            assert!(frames.len() > 20, "it moves");
            assert_eq!(frames.last().expect("frames").1, 5000, "five seconds");
            near(red(&frames[0].0), first);
            near(red(&frames[frames.len() - 1].0), last);
        }
    }

    #[test]
    fn a_videos_own_sound_goes_with_it() {
        let draft = opened(Path::new(SAMPLE));
        let sound = draft.sound.as_ref().expect("its own sound");
        assert_eq!(sound.source, SoundSource::Video);
        assert!((sound.samples.seconds() - 3.0).abs() < 0.2);
        let recipe = draft.recipe().expect("under the limit");
        let made = make(&recipe, files(), &Token::default()).expect("makes");
        let bytes = std::fs::read(sound_file(&made.path)).expect("sound");
        assert!(bytes.starts_with(b"OggS"));
        let head = bytes
            .windows(8)
            .position(|window| window == b"OpusHead")
            .expect("Opus");
        assert_eq!(bytes[head + 9], 1, "mono");
        let samples = crate::voice::decode(&bytes).expect("decodes");
        let seconds = samples.len() as f64 / f64::from(crate::voice::RATE);
        assert!((2.8..=5.0).contains(&seconds), "{seconds}");
    }

    #[test]
    fn the_same_picture_with_another_sound_is_another_sticker() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("photo.png");
        image::RgbaImage::from_pixel(64, 48, image::Rgba([200, 30, 60, 255]))
            .save(&path)
            .expect("writes");
        let mut draft = opened(&path);
        assert!(draft.video.is_none());
        let silent = make(&draft.recipe().expect("still"), files(), &Token::default());
        let silent = silent.expect("makes");
        assert!(!sound_file(&silent.path).exists());
        assert_eq!(still_size(&silent.path), (SIDE, SIDE));

        let mut names = vec![silent.path.file_name().map(ToOwned::to_owned)];
        for seconds in [1.0, 8.2] {
            let sound = dir.path().join("sound.wav");
            synthetic::wav(&sound, seconds);
            let samples = open_sound(&sound, &Token::default()).expect("reads");
            assert!((samples.seconds() - seconds).abs() < 0.05);
            draft.use_sound(SoundSource::File("sound.wav".into()), samples);
            let recipe = draft.recipe().expect("under ten seconds");
            let made = make(&recipe, files(), &Token::default()).expect("makes");
            assert!(sound_file(&made.path).is_file());
            names.push(made.path.file_name().map(ToOwned::to_owned));
        }
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 3);
    }

    fn still_size(path: &Path) -> (u32, u32) {
        let picture = image::open(path).expect("a still WebP");
        (picture.width(), picture.height())
    }

    #[test]
    fn a_frame_is_drawn_from_the_part_chosen() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("clip.mp4");
        synthetic::video(&path, 40);
        let files = files();
        let shown = frame(&path, 3.0, &files, &Token::default()).expect("draws");
        let picture = image::open(shown).expect("reads").to_rgba8();
        assert_eq!(picture.dimensions(), (160, 96));
        let wanted = i32::from(synthetic::halves(30).0[0]);
        assert!((i32::from(picture.get_pixel(20, 48)[0]) - wanted).abs() < 25);
    }

    #[test]
    fn a_detailed_animation_loses_quality_to_fit() {
        // Noise, which compresses worst.
        let mut state = 1u32;
        let frames: Vec<StickerFrame> = (0..6)
            .map(|index| {
                let picture = image::RgbaImage::from_fn(SIDE, SIDE, |_, _| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let [a, b, c, _] = state.to_be_bytes();
                    image::Rgba([a, b, c, 255])
                });
                (picture, index * 66)
            })
            .collect();
        let token = Token::default();
        let whole = encode_at(&frames, 400, ATTEMPTS[0].0, 1, &token).expect("encodes");
        let limit = whole.len() / 2;
        let fitted = encode_animated(&frames, 400, limit, &token, |webp| webp).expect("fits");
        assert!(fitted.len() <= limit);
        let refused = encode_animated(&frames, 400, 1000, &token, |webp| webp);
        assert!(refused.expect_err("too small a limit").contains("detail"));
    }

    #[test]
    fn unreadable_files_say_so() {
        let dir = tempfile::tempdir().expect("temp");
        let token = Token::default();
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"not really a video").expect("writes");
        let error = open(&video, files(), &token).expect_err("no video");
        assert!(error.contains("format cannot be read"), "{error}");
        let picture = dir.path().join("photo.png");
        std::fs::write(&picture, b"\x89PNG\r\n\x1a\nbroken").expect("writes");
        let error = open(&picture, files(), &token).expect_err("no picture");
        assert!(error.contains("picture could not be read"), "{error}");
        let error = open_sound(&video, &token).expect_err("no sound");
        assert!(error.contains("sound could not be read"), "{error}");
        assert!(open(&dir.path().join("missing"), files(), &token).is_err());
    }

    #[test]
    fn a_cancelled_job_stops_and_leaves_no_files() {
        let root = tempfile::tempdir().expect("temp");
        let path = root.path().join("clip.mp4");
        synthetic::video(&path, 20);
        let making = root.path().join("making");
        let recipe = opened(&path).recipe().expect("short");
        let token = Token::default();
        token.cancel();
        let scratch_files = scratch(&making).expect("folder");
        assert!(make(&recipe, scratch_files, &token).is_err());
        assert!(open(&path, scratch(&making).expect("folder"), &token).is_err());
        assert_eq!(std::fs::read_dir(&making).expect("lists").count(), 0);
    }

    #[test]
    fn a_long_sound_is_refused() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("sound.wav");
        synthetic::wav(&path, 2.0);
        let running = std::sync::atomic::AtomicBool::new(false);
        let error = crate::audio::decode_clip(&path, Duration::from_secs(1), &running);
        assert_eq!(error.expect_err("too long"), crate::audio::TOO_LONG);
    }
}
