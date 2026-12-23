//! What the sticker maker is working on: the picture or video, its square, and
//! its sound, with WhatsApp's limits and how a longer clip is made to fit.
//!
//! Nothing here cuts a clip on its own. A clip over its limit has no
//! [`Window`] until the person picks a part of it or speeds it up, and the
//! maker offers neither sending nor saving until then.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::StickerCrop;

/// The longest an animated sticker, and its sound, may last, in seconds.
pub const LONGEST_ANIMATED: f64 = 5.0;
/// The longest the sound of a still sticker may last, in seconds.
pub const LONGEST_STILL_SOUND: f64 = 10.0;
/// The longest video or sound the maker opens, in seconds. The whole sound is
/// held in memory while the person picks a part of it.
pub const LONGEST_SOURCE: f64 = 5.0 * 60.0;
/// The most a clip may be sped up to fit. Past this it is only noise.
pub const FASTEST: f64 = 3.0;
/// A clip this little over its limit, a frame or a codec's padding, is played
/// that little bit faster rather than asked about.
const SLACK: f64 = 1.01;

/// Stops a job of the maker, and tells its answer from an older one's.
#[derive(Clone, Debug, Default)]
pub struct Token(Arc<AtomicBool>);

impl Token {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// The flag itself, for a helper that polls one.
    pub fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

impl PartialEq for Token {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A job the maker waits for. Dropping it cancels the job.
#[derive(Debug)]
pub struct Job {
    pub token: Token,
    pub kind: JobKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// Reading the chosen picture or video.
    Open,
    /// Choosing and reading a sound file.
    Sound,
    /// Drawing the frame a chosen part starts with.
    Frame,
    /// Making the sticker to look at.
    Preview,
    /// Making the sticker to send.
    Send,
    /// Making the sticker to add to favorites.
    Save,
}

impl Job {
    pub fn new(kind: JobKind) -> Self {
        Self {
            token: Token::default(),
            kind,
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

/// A chosen file on its way to becoming a [`StickerDraft`].
#[derive(Debug)]
pub enum Opening {
    Reading(Job),
    /// Why it cannot be used, in the interface's language.
    Failed(String),
}

/// Mono samples at [`crate::voice::RATE`], shared rather than copied. Equal
/// only to itself, so comparing recipes never walks minutes of sound.
#[derive(Clone)]
pub struct Samples(Arc<Vec<f32>>);

impl Samples {
    pub fn new(samples: Vec<f32>) -> Self {
        Self(Arc::new(samples))
    }

    pub fn seconds(&self) -> f64 {
        self.0.len() as f64 / f64::from(crate::voice::RATE)
    }

    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }
}

impl std::fmt::Debug for Samples {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Samples({:.2} s)", self.seconds())
    }
}

impl PartialEq for Samples {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// How a clip longer than its limit is made to fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// Keep as much as the limit allows from `start`, in seconds.
    Trim { start: f64 },
    /// Keep all of it, played faster.
    SpeedUp,
}

/// The part of a clip that goes into the sticker.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// Where the part starts in the source, in seconds.
    pub start: f64,
    /// How much of the source it takes, in seconds.
    pub source: f64,
    /// How much faster than the source it plays.
    pub factor: f64,
}

impl Window {
    /// How long the part lasts in the sticker, in seconds.
    pub fn length(&self) -> f64 {
        self.source / self.factor
    }
}

/// A video or a sound, the limit it has to meet, and how it meets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clip {
    pub seconds: f64,
    pub limit: f64,
    /// The person's choice for a clip over the limit.
    pub fit: Option<Fit>,
}

impl Clip {
    pub fn new(seconds: f64, limit: f64) -> Self {
        Self {
            seconds,
            limit,
            fit: None,
        }
    }

    /// Whether the clip is over its limit, so the person has to choose.
    pub fn too_long(&self) -> bool {
        self.seconds > self.limit * SLACK
    }

    /// Whether speeding the clip up can make it fit.
    pub fn can_speed_up(&self) -> bool {
        self.speed() <= FASTEST
    }

    /// How much faster the whole clip has to play to fit.
    pub fn speed(&self) -> f64 {
        (self.seconds / self.limit).max(1.0)
    }

    /// The latest a part as long as the limit can start.
    pub fn last_start(&self) -> f64 {
        (self.seconds - self.limit).max(0.0)
    }

    /// What goes into the sticker, or `None` while the person has not said how
    /// a clip over the limit should fit.
    pub fn window(&self) -> Option<Window> {
        let whole = Window {
            start: 0.0,
            source: self.seconds,
            factor: self.speed(),
        };
        if !self.too_long() {
            return Some(whole);
        }
        match self.fit? {
            Fit::Trim { start } => Some(Window {
                start: start.clamp(0.0, self.last_start()),
                source: self.limit,
                factor: 1.0,
            }),
            Fit::SpeedUp => self.can_speed_up().then_some(whole),
        }
    }
}

/// Where a sticker's sound came from.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundSource {
    /// The video's own, which keeps to the part of the video chosen.
    Video,
    /// A file, by name.
    File(String),
    Recording,
}

/// The one sound of the sticker being made.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub source: SoundSource,
    pub samples: Samples,
    /// The sound's own length and fit; the video's own sound follows the
    /// video's instead.
    pub clip: Clip,
}

/// The files of one sticker being made. They go when the last one using them
/// lets go: the maker closing, or a job it cancelled ending.
pub type Scratch = Arc<tempfile::TempDir>;

/// A picture or video read for the maker.
#[derive(Clone, Debug)]
pub struct Opened {
    /// The picture, or the video its frames come from.
    pub source: PathBuf,
    /// What the maker draws: the picture itself, or a frame of the video. The
    /// crop is measured in its pixels.
    pub picture: PathBuf,
    pub width: u32,
    pub height: u32,
    pub transparent: bool,
    /// A video's length in seconds.
    pub seconds: Option<f64>,
    pub sound: Option<Samples>,
    /// The video has a sound track that could not be read.
    pub sound_unreadable: bool,
    pub files: Scratch,
}

/// A made sticker: a WebP in `files`, with its sound beside it.
#[derive(Clone, Debug)]
pub struct Made {
    pub path: PathBuf,
    pub files: Scratch,
}

/// Everything that decides what the sticker is.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub source: PathBuf,
    /// The part of the video, or `None` for a still picture.
    pub video: Option<Window>,
    pub crop: StickerCrop,
    /// Keep see-through pixels instead of filling them with white.
    pub transparent: bool,
    pub emojis: Vec<String>,
    pub sound: Option<(Samples, Window)>,
}

/// A picture or video on its way to becoming a sticker.
#[derive(Debug)]
pub struct StickerDraft {
    pub source: PathBuf,
    /// What the maker draws the square over.
    pub picture: PathBuf,
    pub width: u32,
    pub height: u32,
    /// The picture has see-through pixels.
    pub transparent: bool,
    pub crop: StickerCrop,
    /// Keep see-through pixels instead of filling them with white.
    pub keep_transparent: bool,
    /// Emojis typed for search, WhatsApp's suggestions, or both.
    pub emojis: String,
    /// The video's length and fit; `None` for a still picture.
    pub video: Option<Clip>,
    /// The video's own sound, kept while another one is chosen.
    pub video_sound: Option<Samples>,
    /// The video has a sound track that could not be read.
    pub sound_unreadable: bool,
    pub sound: Option<Sound>,
    /// The choices behind the sound button are open.
    pub choosing_sound: bool,
    /// What the maker waits for.
    pub job: Option<Job>,
    /// The latest job that failed, in the interface's language.
    pub error: Option<String>,
    /// The sticker as last made, and what it was made from.
    pub made: Option<(Recipe, Made)>,
    /// The made sticker shows instead of the square.
    pub previewing: bool,
    /// The files belonging to this sticker; `None` in demos and tests.
    pub files: Option<Scratch>,
}

impl StickerDraft {
    /// A draft of a still picture, with the largest square in its middle.
    pub fn still(source: PathBuf, width: u32, height: u32, transparent: bool) -> Self {
        Self {
            picture: source.clone(),
            source,
            width,
            height,
            transparent,
            crop: StickerCrop::centered(width, height),
            keep_transparent: transparent,
            emojis: String::new(),
            video: None,
            video_sound: None,
            sound_unreadable: false,
            sound: None,
            choosing_sound: false,
            job: None,
            error: None,
            made: None,
            previewing: false,
            files: None,
        }
    }

    pub fn new(opened: Opened) -> Self {
        let mut draft = Self::still(
            opened.source,
            opened.width,
            opened.height,
            opened.transparent,
        );
        draft.picture = opened.picture;
        draft.video = opened
            .seconds
            .map(|seconds| Clip::new(seconds, LONGEST_ANIMATED));
        draft.video_sound = opened.sound;
        draft.sound_unreadable = opened.sound_unreadable;
        draft.files = Some(opened.files);
        draft.use_video_sound();
        draft
    }

    /// The longest sound this sticker may carry.
    pub fn sound_limit(&self) -> f64 {
        if self.video.is_some() {
            LONGEST_ANIMATED
        } else {
            LONGEST_STILL_SOUND
        }
    }

    /// Goes back to the video's own sound, if it has one.
    pub fn use_video_sound(&mut self) {
        self.sound = self
            .video_sound
            .clone()
            .map(|samples| self.sound_of(SoundSource::Video, samples));
    }

    /// Makes `samples` the sticker's one sound.
    pub fn use_sound(&mut self, source: SoundSource, samples: Samples) {
        self.sound = Some(self.sound_of(source, samples));
        self.error = None;
    }

    fn sound_of(&self, source: SoundSource, samples: Samples) -> Sound {
        Sound {
            source,
            clip: Clip::new(samples.seconds(), self.sound_limit()),
            samples,
        }
    }

    /// The part of the sound that goes into the sticker, or `None` while a
    /// clip over its limit waits for a choice.
    pub fn sound_window(&self) -> Option<Window> {
        let sound = self.sound.as_ref()?;
        match (&sound.source, &self.video) {
            (SoundSource::Video, Some(video)) => video.window(),
            _ => sound.clip.window(),
        }
    }

    /// What to make, or `None` while a clip over its limit waits for a choice.
    pub fn recipe(&self) -> Option<Recipe> {
        let video = match &self.video {
            Some(clip) => Some(clip.window()?),
            None => None,
        };
        let sound = match &self.sound {
            Some(sound) => Some((sound.samples.clone(), self.sound_window()?)),
            None => None,
        };
        Some(Recipe {
            source: self.source.clone(),
            video,
            crop: self.crop,
            transparent: self.transparent && self.keep_transparent,
            emojis: crate::sticker_meta::clean_emojis(&self.emojis),
            sound,
        })
    }

    /// The made sticker, while nothing about it has changed since.
    pub fn current(&self) -> Option<&Made> {
        let (recipe, made) = self.made.as_ref()?;
        (self.recipe().as_ref() == Some(recipe)).then_some(made)
    }

    /// Whether `token` is the job the maker waits for. Answers of a cancelled
    /// or replaced one are ignored.
    pub fn waits_for(&self, token: &Token) -> bool {
        self.job.as_ref().is_some_and(|job| job.token == *token)
    }
}

/// The part of a sound that goes into a sticker, at the volume it goes out
/// with. `None` once cancelled.
pub fn render_sound(samples: &Samples, window: Window, cancelled: &AtomicBool) -> Option<Vec<f32>> {
    let rate = f64::from(crate::voice::RATE);
    let samples = samples.as_slice();
    let start = ((window.start * rate).round() as usize).min(samples.len());
    let end = (((window.start + window.source) * rate).round() as usize).min(samples.len());
    let mut part = crate::timestretch::speed_up_unless(
        &samples[start..end.max(start)],
        window.factor as f32,
        cancelled,
    )?;
    // Rounding, or a sound a little longer than the video it came with, never
    // takes the sticker past its length.
    part.truncate((window.length() * rate).ceil() as usize);
    crate::voice::normalize(&mut part);
    for sample in &mut part {
        *sample = sample.clamp(-1.0, 1.0);
    }
    (!cancelled.load(Ordering::Relaxed)).then_some(part)
}

/// The file holding the sound of a sticker made here, beside its picture.
pub fn sound_file(sticker: &Path) -> PathBuf {
    sticker.with_extension("sticker.ogg")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::RATE;

    fn tone(seconds: f64) -> Samples {
        Samples::new(
            (0..(f64::from(RATE) * seconds) as usize)
                .map(|at| (at as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.2)
                .collect(),
        )
    }

    fn video(seconds: f64) -> StickerDraft {
        let mut draft = StickerDraft::still(PathBuf::from("clip.mp4"), 640, 360, false);
        draft.video = Some(Clip::new(seconds, LONGEST_ANIMATED));
        draft.video_sound = Some(tone(seconds));
        draft.use_video_sound();
        draft
    }

    #[test]
    fn a_clip_over_the_limit_waits_for_a_choice() {
        let mut clip = Clip::new(7.7, LONGEST_ANIMATED);
        assert!(clip.too_long());
        assert!(clip.can_speed_up(), "both ways are offered");
        assert_eq!(clip.window(), None, "nothing is cut without asking");

        clip.fit = Some(Fit::Trim { start: 1.5 });
        let trimmed = clip.window().expect("chosen");
        assert_eq!(
            (trimmed.start, trimmed.source, trimmed.factor),
            (1.5, 5.0, 1.0)
        );

        clip.fit = Some(Fit::SpeedUp);
        let faster = clip.window().expect("chosen");
        assert_eq!((faster.start, faster.source), (0.0, 7.7));
        assert!((faster.factor - 1.54).abs() < 1e-9);
        assert!((faster.length() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn a_trim_stays_inside_the_clip() {
        let mut clip = Clip::new(7.7, LONGEST_ANIMATED);
        clip.fit = Some(Fit::Trim { start: 60.0 });
        let window = clip.window().expect("chosen");
        assert!((window.start - 2.7).abs() < 1e-9);
        assert!(window.start + window.source <= 7.7 + 1e-9);
        clip.fit = Some(Fit::Trim { start: -3.0 });
        assert_eq!(clip.window().expect("chosen").start, 0.0);
    }

    #[test]
    fn a_short_clip_needs_no_choice_and_a_long_one_cannot_only_speed_up() {
        let short = Clip::new(3.2, LONGEST_ANIMATED);
        assert!(!short.too_long());
        let whole = short.window().expect("fits");
        assert_eq!((whole.start, whole.source, whole.factor), (0.0, 3.2, 1.0));

        // A frame's padding over the limit is not worth a question.
        let padded = Clip::new(5.03, LONGEST_ANIMATED);
        assert!(!padded.too_long());
        assert!((padded.window().expect("fits").length() - 5.0).abs() < 1e-9);

        let mut long = Clip::new(60.0, LONGEST_ANIMATED);
        assert!(!long.can_speed_up());
        long.fit = Some(Fit::SpeedUp);
        assert_eq!(long.window(), None);
    }

    #[test]
    fn a_still_sticker_takes_ten_seconds_of_sound_and_an_animated_one_five() {
        let mut still = StickerDraft::still(PathBuf::from("photo.png"), 10, 10, false);
        still.use_sound(SoundSource::File("song.mp3".into()), tone(9.0));
        assert!(still.recipe().is_some());
        still.use_sound(SoundSource::Recording, tone(11.0));
        assert_eq!(still.recipe(), None);

        let mut animated = video(3.0);
        assert!(animated.recipe().is_some());
        animated.use_sound(SoundSource::File("song.mp3".into()), tone(9.0));
        assert_eq!(animated.recipe(), None);
        animated.sound.as_mut().expect("sound").clip.fit = Some(Fit::Trim { start: 2.0 });
        let recipe = animated.recipe().expect("chosen");
        assert_eq!(recipe.sound.expect("sound").1.source, 5.0);
        animated.sound = None;
        assert!(animated.recipe().expect("silent").sound.is_none());
    }

    #[test]
    fn the_videos_own_sound_follows_the_part_chosen() {
        let mut draft = video(7.7);
        assert_eq!(draft.recipe(), None);
        draft.video.as_mut().expect("video").fit = Some(Fit::Trim { start: 2.0 });
        let recipe = draft.recipe().expect("chosen");
        assert_eq!(
            recipe.sound.as_ref().map(|(_, window)| *window),
            recipe.video
        );
        draft.video.as_mut().expect("video").fit = Some(Fit::SpeedUp);
        let recipe = draft.recipe().expect("chosen");
        assert_eq!(
            recipe.sound.as_ref().map(|(_, window)| *window),
            recipe.video
        );
    }

    #[test]
    fn a_made_sticker_is_current_until_something_changes() {
        let mut draft = video(3.0);
        let made = Made {
            path: PathBuf::from("made.webp"),
            files: Arc::new(tempfile::tempdir().expect("temp")),
        };
        draft.made = Some((draft.recipe().expect("fits"), made));
        assert!(draft.current().is_some());
        draft.crop = draft.crop.moved(5, 0, 640, 360);
        assert!(draft.current().is_none());
        draft.crop = draft.crop.moved(-5, 0, 640, 360);
        assert!(draft.current().is_some());
        draft.sound = None;
        assert!(draft.current().is_none());
    }

    #[test]
    fn the_sound_is_trimmed_sped_up_and_made_louder() {
        let running = AtomicBool::new(false);
        let source = tone(7.7);
        let seconds = |samples: &[f32]| samples.len() as f64 / f64::from(RATE);
        let mut clip = Clip::new(source.seconds(), LONGEST_ANIMATED);

        clip.fit = Some(Fit::Trim { start: 1.0 });
        let trimmed =
            render_sound(&source, clip.window().expect("window"), &running).expect("runs");
        assert!((seconds(&trimmed) - 5.0).abs() < 0.001);

        clip.fit = Some(Fit::SpeedUp);
        let faster = render_sound(&source, clip.window().expect("window"), &running).expect("runs");
        assert!((seconds(&faster) - 5.0).abs() < 0.001);

        let peak = trimmed
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(
            (0.85..=1.0).contains(&peak),
            "quiet sound is raised: {peak}"
        );
    }

    #[test]
    fn a_cancelled_sound_gives_nothing() {
        let token = Token::default();
        token.cancel();
        let source = tone(1.0);
        let window = Clip::new(1.0, LONGEST_ANIMATED).window().expect("fits");
        assert!(render_sound(&source, window, token.flag()).is_none());
    }

    #[test]
    fn dropping_a_job_cancels_it() {
        let job = Job::new(JobKind::Send);
        let token = job.token.clone();
        assert!(!token.cancelled());
        drop(job);
        assert!(token.cancelled());
        assert_ne!(token, Token::default());
    }
}
