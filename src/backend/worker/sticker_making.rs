//! The sticker maker's side of the runtime: choosing files, and handing the
//! reading and making to blocking threads. Each job carries a `Token`; a
//! cancelled one ends without a word, and its files go with it.

use super::super::{StickerUse, sticker_clip};
use super::*;
use crate::sticker_draft::{Made, Recipe, Scratch, Token};

const PICTURES: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];
const VIDEOS: [&str; 7] = ["mp4", "m4v", "mov", "webm", "mkv", "avi", "3gp"];
const SOUNDS: [&str; 6] = ["mp3", "m4a", "wav", "ogg", "opus", "mp4"];

impl Worker {
    fn making_dir(&self) -> PathBuf {
        self.dirs.sticker_cache_dir().join("making")
    }

    pub(super) fn pick_sticker_source(&self) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        let making = self.making_dir();
        tokio::task::spawn_blocking(move || {
            let both: Vec<&str> = PICTURES.into_iter().chain(VIDEOS).collect();
            // Closing the file chooser changes nothing.
            let Some(path) = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(locale, "Make a sticker"))
                .add_filter(crate::i18n::gettext(locale, "Pictures and videos"), &both)
                .pick_file()
            else {
                return;
            };
            let token = Token::default();
            let _ = events.send(Event::StickerOpening(token.clone()));
            waker.wake();
            let result = sticker_clip::scratch(&making)
                .and_then(|files| sticker_clip::open(&path, files, &token))
                .map(Box::new)
                .map_err(|error| sticker_failure(locale, &error));
            let _ = events.send(Event::StickerOpened { token, result });
            waker.wake();
        });
    }

    pub(super) fn pick_sticker_sound(&self, token: Token) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        tokio::task::spawn_blocking(move || {
            let chosen = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(locale, "Choose a sound"))
                .add_filter(crate::i18n::gettext(locale, "Sounds and videos"), &SOUNDS)
                .pick_file();
            let result = match chosen {
                Some(path) if !token.cancelled() => sticker_clip::open_sound(&path, &token)
                    .map(|samples| {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        Some((name, samples))
                    })
                    .map_err(|error| sticker_failure(locale, &error)),
                _ => Ok(None),
            };
            let _ = events.send(Event::StickerSound { token, result });
            waker.wake();
        });
    }

    pub(super) fn draw_sticker_frame(
        &self,
        source: PathBuf,
        at: f64,
        files: Scratch,
        token: Token,
    ) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        tokio::task::spawn_blocking(move || {
            let result = sticker_clip::frame(&source, at, &files, &token)
                .map_err(|error| sticker_failure(locale, &error));
            let _ = events.send(Event::StickerFrame { token, result });
            waker.wake();
        });
    }

    pub(super) fn make_sticker(
        &self,
        recipe: Recipe,
        made: Option<Made>,
        then: StickerUse,
        token: Token,
    ) {
        let commands = self.commands.clone();
        let making = self.making_dir();
        tokio::task::spawn_blocking(move || {
            // Each making has a folder of its own, so sending one never waits
            // on, or loses, the files of the next.
            let result = match made {
                Some(made) => Ok(made),
                None => sticker_clip::scratch(&making)
                    .and_then(|files| sticker_clip::make(&recipe, files, &token)),
            };
            let _ = commands.send(Command::StickerMade {
                result,
                then,
                token,
            });
        });
    }

    /// Uses a made sticker, unless its maker was cancelled or closed. The
    /// maker stays open with the reason when it could not be made or sent.
    pub(super) fn sticker_made(
        &mut self,
        result: Result<Made, String>,
        then: StickerUse,
        token: Token,
    ) {
        if token.cancelled() {
            return;
        }
        let result = match (result, then) {
            (Err(error), _) => Err(crate::i18n::gettext(
                self.locale,
                "Could not make the sticker: {error}",
            )
            .replace("{error}", &sticker_failure(self.locale, &error))),
            (Ok(made), StickerUse::Preview) => Ok(Some(made)),
            (Ok(made), StickerUse::Favorite) => {
                self.favorite_sticker(&made.path);
                self.emit(Event::Info(
                    crate::i18n::gettext(self.locale, "Added to favorites").into_owned(),
                ));
                Ok(None)
            }
            (Ok(made), StickerUse::Send { chat, quoting }) => {
                if !self.send_sticker(chat, made.path, quoting, Some(made.files)) {
                    // `SendRefused` gives the reason and the maker back.
                    return;
                }
                Ok(None)
            }
        };
        self.emit(Event::StickerMade { token, result });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StickerCrop;
    use crate::sticker_draft::{Clip, LONGEST_STILL_SOUND, Samples, sound_file};

    fn worker() -> (
        Worker,
        tempfile::TempDir,
        std::sync::mpsc::Receiver<Event>,
        mpsc::UnboundedReceiver<Command>,
    ) {
        let (mut worker, events, commands, _wa) = receipt_tests::worker();
        let root = tempfile::tempdir().expect("temp");
        worker.dirs = crate::paths::AppDirs::under(root.path()).as_account();
        (worker, root, events, commands)
    }

    fn recipe(root: &Path) -> Recipe {
        let source = root.join("photo.png");
        image::RgbaImage::from_pixel(40, 40, image::Rgba([10, 200, 90, 255]))
            .save(&source)
            .expect("writes");
        let samples = Samples::new(
            (0..crate::voice::RATE)
                .map(|at| (at as f32 * 0.05).sin() * 0.3)
                .collect(),
        );
        let window = Clip::new(1.0, LONGEST_STILL_SOUND).window().expect("fits");
        Recipe {
            source,
            video: None,
            crop: StickerCrop::centered(40, 40),
            transparent: false,
            emojis: vec!["🎈".to_owned()],
            sound: Some((samples, window)),
        }
    }

    async fn made(
        worker: &mut Worker,
        commands: &mut mpsc::UnboundedReceiver<Command>,
        recipe: Recipe,
        then: StickerUse,
        token: Token,
    ) {
        worker.make_sticker(recipe, None, then, token);
        let done = commands.recv().await.expect("made");
        worker.handle_command(done).await;
    }

    #[tokio::test]
    async fn a_favorite_and_a_pack_keep_a_made_stickers_sound() {
        let (mut worker, root, events, mut commands) = worker();
        let recipe = recipe(root.path());
        made(
            &mut worker,
            &mut commands,
            recipe,
            StickerUse::Favorite,
            Token::default(),
        )
        .await;
        assert!(events.try_iter().any(|event| matches!(
            event,
            Event::StickerMade {
                result: Ok(None),
                ..
            }
        )));
        let saved = crate::backend::sticker_store::saved(&worker.dirs.saved_sticker_dir());
        assert_eq!(saved.len(), 1, "the sound is not listed as a sticker");
        let sound = std::fs::read(sound_file(&saved[0])).expect("the sound came along");
        let options = sticker_sound_options(&sound).expect("Opus");
        assert_eq!(options.duration_seconds, Some(1));
        assert_eq!(options.ptt, Some(false));

        let pack =
            crate::backend::sticker_store::create_local_pack(root.path(), "Loud", 1).expect("pack");
        crate::backend::sticker_store::set_member(&pack, &saved[0], true).expect("files");
        let member = pack.join(saved[0].file_name().expect("name"));
        assert!(sound_file(&member).is_file());
        crate::backend::sticker_store::set_member(&pack, &saved[0], false).expect("takes out");
        assert!(!sound_file(&member).exists());

        worker.unfavorite_sticker(&saved[0]);
        assert!(!sound_file(&saved[0]).exists());
        let left = std::fs::read_dir(worker.making_dir())
            .expect("folder")
            .count();
        assert_eq!(left, 0, "nothing temporary stays behind");
    }

    #[tokio::test]
    async fn a_cancelled_sticker_goes_nowhere() {
        let (mut worker, root, events, mut commands) = worker();
        let recipe = recipe(root.path());
        let token = Token::default();
        worker.make_sticker(recipe, None, StickerUse::Favorite, token.clone());
        let done = commands.recv().await.expect("answers");
        // Cancelled after it was made, before anything was done with it.
        token.cancel();
        worker.handle_command(done).await;
        assert!(events.try_iter().next().is_none());
        assert!(crate::backend::sticker_store::saved(&worker.dirs.saved_sticker_dir()).is_empty());
        assert_eq!(
            std::fs::read_dir(worker.making_dir())
                .expect("folder")
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn sending_offline_keeps_the_maker_open_with_the_reason() {
        let (mut worker, root, events, mut commands) = worker();
        let recipe = recipe(root.path());
        made(
            &mut worker,
            &mut commands,
            recipe,
            StickerUse::Send {
                chat: "200@s.whatsapp.net".into(),
                quoting: None,
            },
            Token::default(),
        )
        .await;
        let events: Vec<_> = events.try_iter().collect();
        assert!(matches!(
            events.as_slice(),
            [Event::SendRefused {
                unsent: Unsent::Sticker,
                reason: Refusal::Offline,
                ..
            }]
        ));
    }

    /// A reply and a disappearing chat's timer go on the sticker inside the
    /// wrapper its sound adds.
    #[test]
    fn a_reply_and_a_timer_reach_a_sticker_with_sound() {
        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some({
            let mut sticker = wa::message::StickerMessage::default();
            sticker.mimetype = Some("image/webp".to_owned());
            sticker
        });
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("quoted".to_owned());
        let shown = crate::model::Quoted {
            chat: None,
            id: "quoted".to_owned(),
            sender: "200@s.whatsapp.net".to_owned(),
            sender_name: None,
            summary: "Synthetic".to_owned(),
            labelled: Some(false),
            mentions: Vec::new(),
        };
        attach_quote(&mut message, Some((context, shown))).expect("attaches");
        let mut prepared = Prepared {
            message,
            content: Content::Sticker {
                media: media(Some(&"image/webp".to_owned()), Some(1), None, None),
                animated: true,
                audio: None,
            },
            thumbnail: None,
            bytes: vec![0],
            mime: "image/webp".to_owned(),
            file_name: None,
        };
        let mut audio = wa::message::AudioMessage::default();
        audio.seconds = Some(5);
        with_sticker_sound(&mut prepared, audio);
        assert_eq!(
            apply_ephemeral_expiration(&mut prepared.message, Some(86_400)),
            Some(86_400)
        );
        let sticker = sticker_of(&prepared.message).expect("sticker");
        let context = sticker.context_info.as_option().expect("context");
        assert_eq!(context.stanza_id.as_deref(), Some("quoted"));
        assert_eq!(context.expiration, Some(86_400));
        let sound = sticker_audio_of(&prepared.message).expect("sound");
        assert_eq!(sound.seconds, Some(5));
    }
}
