//! The sticker maker's jobs and sound, from the window's side. What it draws
//! is in `ui::sticker_maker`.

use super::*;
use crate::backend::StickerUse;
use crate::sticker_draft::{
    Fit, Job, JobKind, Made, Opened, Opening, Samples, SoundSource, StickerDraft, Token,
    render_sound,
};

/// The maker's sound in the player, which names clips by message.
pub(crate) const SOUND: &str = "sticker-maker";

impl App {
    /// Starts reading a chosen picture or video, in place of what was there.
    pub(super) fn sticker_opening(&mut self, token: Token, live: bool) {
        if !live {
            token.cancel();
            return;
        }
        self.leave_sticker_maker();
        self.picker = None;
        self.sticker_opening = Some(Opening::Reading(Job {
            token,
            kind: JobKind::Open,
        }));
        self.dialog = Some(Dialog::StickerMaker);
    }

    pub(super) fn sticker_opened(&mut self, token: &Token, result: Result<Box<Opened>, String>) {
        if !matches!(&self.sticker_opening, Some(Opening::Reading(job)) if job.token == *token) {
            return;
        }
        self.sticker_opening = match result {
            Ok(opened) => {
                self.sticker_draft = Some(StickerDraft::new(*opened));
                None
            }
            Err(error) => Some(Opening::Failed(error)),
        };
    }

    /// The maker's draft, if `token` is the job it waits for, which is over.
    fn finished_sticker_job(&mut self, token: &Token) -> Option<(&mut StickerDraft, JobKind)> {
        let draft = self
            .sticker_draft
            .as_mut()
            .filter(|draft| draft.waits_for(token))?;
        let kind = draft.job.take()?.kind;
        Some((draft, kind))
    }

    pub(super) fn sticker_sound(
        &mut self,
        token: &Token,
        result: Result<Option<(String, Samples)>, String>,
    ) {
        let Some((draft, _)) = self.finished_sticker_job(token) else {
            return;
        };
        match result {
            Ok(Some((name, samples))) => {
                draft.use_sound(SoundSource::File(name), samples);
                draft.choosing_sound = false;
                self.stop_sticker_sound();
            }
            // Closing the file chooser changes nothing.
            Ok(None) => {}
            Err(error) => draft.error = Some(error),
        }
    }

    pub(super) fn sticker_frame(&mut self, token: &Token, result: Result<PathBuf, String>) {
        let Some((draft, _)) = self.finished_sticker_job(token) else {
            return;
        };
        match result {
            Ok(picture) => draft.picture = picture,
            Err(error) => draft.error = Some(error),
        }
    }

    pub(super) fn sticker_made(&mut self, token: &Token, result: Result<Option<Made>, String>) {
        let Some((draft, kind)) = self.finished_sticker_job(token) else {
            return;
        };
        match result {
            Ok(Some(made)) => {
                draft.made = draft.recipe().map(|recipe| (recipe, made));
                draft.previewing = true;
            }
            Ok(None) => {
                self.leave_sticker_maker();
                self.dialog = None;
                if kind == JobKind::Send {
                    self.reply_to = None;
                    self.follow_outgoing();
                }
            }
            // Whatever was chosen stays, to be changed or tried again.
            Err(error) => draft.error = Some(error),
        }
    }

    /// A sticker that could not be sent leaves its maker as it was, to be
    /// tried again; the refusal says why.
    pub(super) fn sticker_refused(&mut self) {
        if let Some(draft) = &mut self.sticker_draft
            && draft
                .job
                .as_ref()
                .is_some_and(|job| job.kind == JobKind::Send)
        {
            draft.job = None;
        }
    }

    pub(super) fn pick_sticker_sound(&mut self) {
        let Some(draft) = &mut self.sticker_draft else {
            return;
        };
        let job = Job::new(JobKind::Sound);
        let token = job.token.clone();
        draft.job = Some(job);
        draft.error = None;
        self.backend.send(Command::PickStickerSound { token });
    }

    pub(super) fn record_sticker_sound(&mut self) {
        let Some(draft) = &mut self.sticker_draft else {
            return;
        };
        if self.sticker_recording.is_some() {
            return;
        }
        draft.error = None;
        draft.job = None;
        // What plays here would be recorded too.
        self.player.stop();
        self.video.stop();
        self.voice_chat = None;
        self.voice_wanted = None;
        self.cancel_sticker_sound();
        self.sticker_recording = Some(self.new_recorder());
    }

    /// Ends the recording and makes it the sticker's sound. It stops by
    /// itself at the limit, which the maker shows while recording.
    pub(super) fn finish_sticker_recording(&mut self) {
        let Some(recorder) = self.sticker_recording.take() else {
            return;
        };
        let Some(draft) = &mut self.sticker_draft else {
            return;
        };
        match recorder.finish() {
            // A click too short to hold a sound.
            Ok(samples) if samples.len() < crate::voice::RATE as usize / 4 => {}
            Ok(mut samples) => {
                let most = draft.sound_limit() * f64::from(crate::voice::RATE);
                samples.truncate(most as usize);
                draft.use_sound(SoundSource::Recording, Samples::new(samples));
                draft.choosing_sound = false;
            }
            Err(error) => {
                log::warn!("recording a sticker's sound failed: {error}");
                draft.error = Some(
                    crate::i18n::gettext(self.locale, "Could not record: {error}")
                        .replace("{error}", &error),
                );
            }
        }
    }

    /// Plays the sound as the sticker will carry it, or stops it.
    pub(super) fn play_sticker_sound(&mut self) {
        if self.sticker_sound_playing() {
            self.player.stop();
            return;
        }
        let Some(draft) = &self.sticker_draft else {
            return;
        };
        let (Some(sound), Some(window)) = (&draft.sound, draft.sound_window()) else {
            return;
        };
        let samples = sound.samples.clone();
        self.video.stop();
        self.voice_chat = None;
        self.voice_clip_chat = None;
        self.voice_wanted = None;
        self.cancel_sticker_sound();
        let played = self.player.play_samples(SOUND, move || {
            Ok(render_sound(&samples, window, Token::default().flag()).unwrap_or_default())
        });
        if let Err(error) = played {
            self.toast_error(error);
        }
    }

    pub fn sticker_sound_playing(&self) -> bool {
        self.player.status(SOUND).state != crate::audio::State::Idle
    }

    fn stop_sticker_sound(&mut self) {
        if self.sticker_sound_playing() {
            self.player.stop();
        }
    }

    pub(super) fn show_sticker_frame(&mut self) {
        let Some(draft) = &mut self.sticker_draft else {
            return;
        };
        let (Some(video), Some(files)) = (&draft.video, &draft.files) else {
            return;
        };
        let at = match video.fit {
            Some(Fit::Trim { .. }) => video.window().map_or(0.0, |window| window.start),
            _ => 0.0,
        };
        let files = files.clone();
        let source = draft.source.clone();
        let job = Job::new(JobKind::Frame);
        let token = job.token.clone();
        draft.job = Some(job);
        self.backend.send(Command::StickerFrame {
            source,
            at,
            files,
            token,
        });
    }

    /// Makes the sticker for `kind`. The maker stays open, with a way to
    /// cancel, until the worker says it is done.
    pub(super) fn make_sticker(&mut self, kind: JobKind) {
        let chat = self.open_chat.clone();
        let reply = self.reply_to.clone();
        let Some(draft) = &mut self.sticker_draft else {
            return;
        };
        // Nothing is made while a clip over its limit waits for a choice.
        let Some(recipe) = draft.recipe() else {
            return;
        };
        let made = draft.current().cloned();
        let then = match kind {
            JobKind::Send => match chat {
                Some(chat) => StickerUse::Send {
                    chat,
                    quoting: reply,
                },
                None => return,
            },
            JobKind::Save => StickerUse::Favorite,
            _ if made.is_some() => {
                draft.previewing = true;
                return;
            }
            _ => StickerUse::Preview,
        };
        let job = Job::new(kind);
        let token = job.token.clone();
        draft.job = Some(job);
        draft.error = None;
        self.stop_sticker_sound();
        self.backend.send(Command::MakeSticker {
            recipe,
            made,
            then,
            token,
        });
    }

    /// Stops what the maker is waiting for, and a recording. A file that was
    /// still being read leaves nothing to work on, so the maker closes.
    pub(super) fn cancel_sticker_job(&mut self) {
        self.sticker_recording = None;
        match &mut self.sticker_draft {
            Some(draft) => draft.job = None,
            None => {
                self.sticker_opening = None;
                if self.dialog == Some(Dialog::StickerMaker) {
                    self.dialog = None;
                }
            }
        }
    }

    /// Lets go of the drafted sticker: its job, its recording, its sound and
    /// its files.
    pub(super) fn leave_sticker_maker(&mut self) {
        if self.sticker_draft.is_none() && self.sticker_opening.is_none() {
            return;
        }
        self.sticker_opening = None;
        self.sticker_draft = None;
        self.sticker_recording = None;
        self.stop_sticker_sound();
    }

    /// Runs every frame: a maker that closed, however it did, cancels its job,
    /// and a recording ends at the limit.
    pub(super) fn tick_sticker_maker(&mut self) {
        if self.dialog != Some(Dialog::StickerMaker) {
            self.leave_sticker_maker();
            return;
        }
        let Some(recorder) = &self.sticker_recording else {
            return;
        };
        let limit = self
            .sticker_draft
            .as_ref()
            .map_or(0.0, StickerDraft::sound_limit);
        if recorder.failure().is_some() || recorder.elapsed().as_secs_f64() >= limit {
            self.finish_sticker_recording();
        }
    }

    /// Whether the picture at `path` is a sticker with a sound of its own.
    pub(super) fn sticker_has_sound(&self, path: &std::path::Path) -> bool {
        crate::sticker_draft::sound_file(path).is_file()
            || self
                .open_chat
                .as_ref()
                .and_then(|chat| self.conversations.get(chat))
                .is_some_and(|conversation| {
                    conversation.messages.iter().any(|message| {
                        message.content.sticker_audio().is_some()
                            && message
                                .content
                                .media()
                                .is_some_and(|media| media.path.as_deref() == Some(path))
                    })
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sticker_draft::Clip;

    const CHAT: &str = "15550000001@s.whatsapp.net";

    struct Maker {
        app: App,
        commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
        events: std::sync::mpsc::Sender<Event>,
        ctx: egui::Context,
        files: std::path::PathBuf,
    }

    /// The maker open on a 7.7 second video with its own sound.
    fn maker() -> Maker {
        let mut app = super::super::tests::app();
        let (backend, commands, events) = Backend::recording_with_events();
        app.backend = backend;
        app.open_chat = Some(CHAT.into());
        let files = std::sync::Arc::new(tempfile::tempdir().expect("temp"));
        let token = Token::default();
        let folder = files.path().to_owned();
        events.send(Event::StickerOpening(token.clone())).unwrap();
        app.handle_events();
        assert_eq!(app.dialog, Some(Dialog::StickerMaker));
        assert!(app.sticker_draft.is_none());
        let seconds = 7.7;
        let samples = (crate::voice::RATE as f64 * seconds) as usize;
        events
            .send(Event::StickerOpened {
                token,
                result: Ok(Box::new(Opened {
                    source: PathBuf::from("clip.mp4"),
                    picture: folder.join("frame.png"),
                    width: 640,
                    height: 360,
                    transparent: false,
                    seconds: Some(seconds),
                    sound: Some(Samples::new(vec![0.1; samples])),
                    sound_unreadable: false,
                    files,
                })),
            })
            .unwrap();
        app.handle_events();
        Maker {
            app,
            commands,
            events,
            ctx: egui::Context::default(),
            files: folder,
        }
    }

    impl Maker {
        fn draft(&mut self) -> &mut StickerDraft {
            self.app.sticker_draft.as_mut().expect("a draft")
        }

        fn act(&mut self, action: Action) -> Option<Command> {
            while self.commands.try_recv().is_ok() {}
            self.app.apply(action, &self.ctx);
            std::iter::from_fn(|| self.commands.try_recv().ok()).find(|command| {
                matches!(
                    command,
                    Command::MakeSticker { .. }
                        | Command::StickerFrame { .. }
                        | Command::PickStickerSound { .. }
                )
            })
        }

        fn answer(&mut self, event: Event) {
            self.events.send(event).unwrap();
            self.app.handle_events();
        }
    }

    #[test]
    fn a_long_video_is_only_made_once_a_fit_is_chosen() {
        let mut maker = maker();
        assert!(maker.act(Action::MakeSticker { send: true }).is_none());
        assert!(maker.act(Action::RenderSticker).is_none());

        maker.draft().video.as_mut().unwrap().fit = Some(Fit::Trim { start: 1.5 });
        let Some(Command::StickerFrame { at, token, .. }) = maker.act(Action::ShowStickerFrame)
        else {
            panic!("no frame asked for");
        };
        assert_eq!(at, 1.5);
        maker.answer(Event::StickerFrame {
            token,
            result: Ok(PathBuf::from("frame-2.png")),
        });
        assert_eq!(maker.draft().picture, PathBuf::from("frame-2.png"));

        let Some(Command::MakeSticker {
            recipe,
            made: None,
            then: StickerUse::Preview,
            token,
        }) = maker.act(Action::RenderSticker)
        else {
            panic!("no preview made");
        };
        assert_eq!(recipe.video.map(|window| window.length()), Some(5.0));
        let files = std::sync::Arc::new(tempfile::tempdir().expect("temp"));
        maker.answer(Event::StickerMade {
            token,
            result: Ok(Some(Made {
                path: files.path().join("made.webp"),
                files,
            })),
        });
        assert!(maker.draft().previewing);

        // The previewed sticker is the one sent, and the maker closes only
        // once it went.
        let Some(Command::MakeSticker {
            made: Some(_),
            then: StickerUse::Send { chat, .. },
            token,
            ..
        }) = maker.act(Action::MakeSticker { send: true })
        else {
            panic!("not sent");
        };
        assert_eq!(chat, CHAT);
        assert_eq!(maker.app.dialog, Some(Dialog::StickerMaker));
        maker.answer(Event::StickerMade {
            token,
            result: Ok(None),
        });
        assert!(maker.app.dialog.is_none() && maker.app.sticker_draft.is_none());
        assert!(!maker.files.exists(), "nothing temporary stays");
    }

    #[test]
    fn a_failure_shows_in_the_maker_and_keeps_the_draft() {
        let mut maker = maker();
        maker.draft().video.as_mut().unwrap().fit = Some(Fit::SpeedUp);
        let Some(Command::MakeSticker { token, .. }) =
            maker.act(Action::MakeSticker { send: false })
        else {
            panic!("not made");
        };
        maker.answer(Event::StickerMade {
            token: token.clone(),
            result: Err("Synthetic failure".into()),
        });
        assert_eq!(maker.draft().error.as_deref(), Some("Synthetic failure"));
        assert_eq!(maker.app.dialog, Some(Dialog::StickerMaker));
        // A late answer of the same job changes nothing.
        maker.answer(Event::StickerMade {
            token,
            result: Ok(None),
        });
        assert_eq!(maker.app.dialog, Some(Dialog::StickerMaker));
    }

    #[test]
    fn a_refused_sticker_can_be_sent_again() {
        let mut maker = maker();
        maker.draft().video.as_mut().unwrap().fit = Some(Fit::SpeedUp);
        assert!(maker.act(Action::MakeSticker { send: true }).is_some());
        maker.answer(Event::SendRefused {
            chat: CHAT.into(),
            quoting: None,
            unsent: Unsent::Sticker,
            reason: Refusal::Offline,
        });
        assert!(maker.draft().job.is_none());
        assert_eq!(maker.app.dialog, Some(Dialog::StickerMaker));
        assert!(maker.act(Action::MakeSticker { send: true }).is_some());
    }

    #[test]
    fn closing_the_maker_cancels_its_job_and_drops_its_files() {
        let mut maker = maker();
        let Some(Command::PickStickerSound { token }) = maker.act(Action::PickStickerSound) else {
            panic!("no sound asked for");
        };
        assert!(!token.cancelled());
        maker.app.apply(Action::CloseDialog, &maker.ctx);
        maker.app.tick_sticker_maker();
        assert!(token.cancelled());
        assert!(maker.app.sticker_draft.is_none());
        assert!(!maker.files.exists());
    }

    #[test]
    fn cancelling_a_job_keeps_the_draft() {
        let mut maker = maker();
        let Some(Command::PickStickerSound { token }) = maker.act(Action::PickStickerSound) else {
            panic!("no sound asked for");
        };
        maker.act(Action::CancelStickerJob);
        assert!(token.cancelled());
        maker.answer(Event::StickerSound {
            token,
            result: Ok(Some(("late.mp3".into(), Samples::new(vec![0.0; 10])))),
        });
        let sound = maker.draft().sound.clone().expect("the video's own");
        assert_eq!(sound.source, SoundSource::Video);
    }

    #[test]
    fn a_file_that_cannot_be_read_says_why() {
        let mut maker = maker();
        let token = Token::default();
        maker.answer(Event::StickerOpening(token.clone()));
        assert!(maker.app.sticker_draft.is_none(), "it replaces the draft");
        maker.answer(Event::StickerOpened {
            token,
            result: Err("Synthetic refusal".into()),
        });
        assert!(matches!(
            &maker.app.sticker_opening,
            Some(Opening::Failed(reason)) if reason == "Synthetic refusal"
        ));
        maker.act(Action::CancelStickerJob);
        assert!(maker.app.dialog.is_none());
    }

    #[test]
    fn a_recording_never_passes_the_limit() {
        let mut maker = maker();
        let long = vec![0.1; crate::voice::RATE as usize * 9];
        maker.app.sticker_recording = Some(Recorder::recorded_fixture(long.clone()));
        maker.app.finish_sticker_recording();
        let sound = maker.draft().sound.clone().expect("recorded");
        assert_eq!(sound.source, SoundSource::Recording);
        assert_eq!(sound.samples.seconds(), 5.0);
        assert!(!sound.clip.too_long());

        // The same take is under a still sticker's limit.
        maker.draft().video = None;
        maker.app.sticker_recording = Some(Recorder::recorded_fixture(long));
        maker.app.finish_sticker_recording();
        let sound = maker.draft().sound.clone().expect("recorded");
        assert_eq!(sound.samples.seconds(), 9.0);
        assert_eq!(sound.clip, Clip::new(9.0, 10.0));
    }

    #[test]
    fn saving_a_stickers_picture_says_the_sound_stays() {
        let mut maker = maker();
        let sticker = maker.files.join("made.webp");
        let save = |maker: &mut Maker| {
            maker.app.toasts.clear();
            maker.act(Action::SaveAttachmentAs {
                path: sticker.clone(),
                name: "sticker.webp".into(),
            });
            maker.app.toasts.len()
        };
        assert_eq!(save(&mut maker), 0);
        std::fs::write(crate::sticker_draft::sound_file(&sticker), b"sound").unwrap();
        assert_eq!(save(&mut maker), 1);
    }
}
