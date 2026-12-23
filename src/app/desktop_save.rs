//! The window's side of "Save to Desktop": the button's actions, the save that
//! waits for a download, and what the worker answers.

use std::path::{Path, PathBuf};

use super::App;
use crate::backend::Command;
use crate::desktop_save::{SaveError, State};
use crate::model::{Action, Content};

impl App {
    /// The button was clicked: copy the document, downloading it first when
    /// it is not here yet.
    pub(super) fn save_to_desktop(&mut self, chat: String, message: String, ctx: &egui::Context) {
        if matches!(self.desktop_saves.get(&chat, &message), Some(State::Saving)) {
            return;
        }
        let Some(content) = self
            .conversations
            .get(&chat)
            .and_then(|conversation| conversation.message(&message))
            .map(|row| row.content.clone())
        else {
            return;
        };
        // Documents only: nothing else has the button, and a view-once or
        // otherwise unavailable message is never a document.
        let Content::Document { media, .. } = &content else {
            return;
        };
        if let Some(path) = media.path.clone() {
            self.start_desktop_copy(chat, message, &content, path);
            return;
        }
        self.desktop_saves
            .set(&chat, &message, State::Waiting(Box::new(content)));
        self.apply(
            Action::Download {
                manual: true,
                card: None,
                chat,
                message,
            },
            ctx,
        );
    }

    fn start_desktop_copy(
        &mut self,
        chat: String,
        message: String,
        content: &Content,
        source: PathBuf,
    ) {
        let name = crate::ui::conversation::attachment_name(content, &source);
        self.desktop_saves.set(&chat, &message, State::Saving);
        self.backend.send(Command::SaveToDesktop {
            chat,
            message,
            source,
            name,
        });
    }

    /// A download finished: save it if the button asked for it. Downloads
    /// nobody asked to save stay where they are.
    pub(super) fn desktop_save_arrived(
        &mut self,
        chat: &str,
        message: &str,
        result: &Result<PathBuf, String>,
    ) {
        let Some(content) = self.desktop_saves.take_waiting(chat, message) else {
            return;
        };
        // A failure shows in the card, which offers to try again.
        if let Ok(path) = result {
            self.start_desktop_copy(chat.to_owned(), message.to_owned(), &content, path.clone());
        }
    }

    pub(super) fn saved_to_desktop(
        &mut self,
        chat: &str,
        message: &str,
        source: PathBuf,
        result: Result<PathBuf, SaveError>,
    ) {
        match result {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.desktop_saves.set(chat, message, State::Saved(path));
                // A locked app says nothing about the person's files.
                if !self.app_lock.is_locked() {
                    let said = crate::i18n::gettext(self.locale, "Saved to the Desktop: {name}")
                        .replace("{name}", &name);
                    self.toast(said);
                }
            }
            Err(error) => {
                self.desktop_saves.forget(chat, message);
                if error == SaveError::SourceMissing {
                    // Says so and gives the card its download back.
                    self.attachment_missing(source);
                } else {
                    let said = error.message(self.locale);
                    self.toast_error(said);
                }
            }
        }
    }

    /// Shows the saved copy in its folder, never opening it.
    pub(super) fn show_desktop_copy(&mut self, chat: String, message: String) {
        match self
            .desktop_saves
            .saved(&chat, &message)
            .map(Path::to_path_buf)
        {
            Some(path) => self.backend.send(Command::ShowFileInFolder {
                chat,
                message,
                path,
            }),
            None => {
                self.desktop_saves.forget(&chat, &message);
                self.toast_error(crate::i18n::gettext(
                    self.locale,
                    "The copy is no longer on the Desktop.",
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, Event};
    use crate::model::{Chat, Delivery, Media, MediaState, Message};
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    const ADA: &str = "15550001111@s.whatsapp.net";

    fn document(id: &str, path: Option<PathBuf>) -> Message {
        let mut message = text(id);
        message.content = Content::Document {
            media: Media {
                mime: "application/pdf".into(),
                size: 10,
                width: None,
                height: None,
                album: None,
                path,
                state: MediaState::Idle,
            },
            file_name: "Notes.pdf".into(),
            caption: None,
            pages: None,
        };
        message
    }

    fn text(id: &str) -> Message {
        Message {
            id: id.into(),
            chat: ADA.into(),
            sender: ADA.into(),
            sender_name: None,
            from_me: false,
            timestamp: 1,
            history_order: None,
            content: Content::text("hello"),
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    struct Window {
        app: App,
        commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
        ctx: egui::Context,
        // Holds the app's folders and the "Desktop" the tests write into.
        directory: tempfile::TempDir,
    }

    impl Window {
        fn new(path: Option<&str>) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let mut app = App::headless(AppDirs::under(directory.path()), Settings::default()).0;
            let (backend, commands) = Backend::recording();
            app.backend = backend;
            app.chats.push(Chat::new(ADA.into(), "Ada".into()));
            let path = path.map(|name| {
                let path = directory.path().join(name);
                std::fs::write(&path, b"%PDF").unwrap();
                path
            });
            app.conversations
                .entry(ADA.into())
                .or_default()
                .merge(vec![document("doc", path)], false);
            Self {
                app,
                commands,
                ctx: egui::Context::default(),
                directory,
            }
        }

        fn click(&mut self) {
            self.app.apply(
                Action::SaveToDesktop {
                    chat: ADA.into(),
                    message: "doc".into(),
                },
                &self.ctx,
            );
        }

        fn sent(&mut self) -> Vec<Command> {
            std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
        }

        fn downloaded(&mut self, result: Result<PathBuf, String>) {
            self.app.apply_backend_event(
                Event::Media {
                    card: None,
                    chat: ADA.into(),
                    message: "doc".into(),
                    result,
                },
                true,
            );
        }

        fn answered(&mut self, source: PathBuf, result: Result<PathBuf, SaveError>) {
            self.app.apply_backend_event(
                Event::SavedToDesktop {
                    chat: ADA.into(),
                    message: "doc".into(),
                    source,
                    result,
                },
                true,
            );
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.directory.path().join(name);
            std::fs::write(&path, b"%PDF").unwrap();
            path
        }

        fn toasts(&self) -> Vec<String> {
            self.app
                .toasts
                .iter()
                .map(|toast| toast.message.clone())
                .collect()
        }
    }

    fn saves(commands: &[Command]) -> Vec<(&Path, &str)> {
        commands
            .iter()
            .filter_map(|command| match command {
                Command::SaveToDesktop { source, name, .. } => {
                    Some((source.as_path(), name.as_str()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_downloaded_document_is_copied_under_its_own_name() {
        let mut window = Window::new(Some("cached"));
        let source = window.directory.path().join("cached");
        window.click();
        window.click();
        let sent = window.sent();
        assert_eq!(saves(&sent), [(source.as_path(), "Notes.pdf")]);
        assert!(matches!(
            window.app.desktop_saves.get(ADA, "doc"),
            Some(State::Saving)
        ));
    }

    #[test]
    fn a_document_not_downloaded_downloads_and_then_saves() {
        let mut window = Window::new(None);
        window.click();
        let sent = window.sent();
        assert!(
            matches!(
                sent.as_slice(),
                [Command::Download {
                    manual: true,
                    card: None,
                    ..
                }]
            ),
            "{sent:?}"
        );
        let path = window.file("cached");
        window.downloaded(Ok(path.clone()));
        let sent = window.sent();
        assert_eq!(saves(&sent), [(path.as_path(), "Notes.pdf")]);

        let copy = window.file("Notes.pdf");
        window.answered(path, Ok(copy.clone()));
        assert_eq!(
            window.app.desktop_saves.saved(ADA, "doc"),
            Some(copy.as_path())
        );
        assert_eq!(window.toasts(), ["Saved to the Desktop: Notes.pdf"]);
    }

    #[test]
    fn a_download_nobody_asked_to_save_is_not_saved() {
        let mut window = Window::new(None);
        window.app.apply(
            Action::Download {
                manual: false,
                card: None,
                chat: ADA.into(),
                message: "doc".into(),
            },
            &window.ctx.clone(),
        );
        let path = window.file("cached");
        window.downloaded(Ok(path));
        assert!(saves(&window.sent()).is_empty());
        assert!(window.app.desktop_saves.get(ADA, "doc").is_none());
    }

    /// An automatic download already under way is waited for, not repeated.
    #[test]
    fn a_click_during_an_automatic_download_saves_when_it_ends() {
        let mut window = Window::new(None);
        window.app.apply(
            Action::Download {
                manual: false,
                card: None,
                chat: ADA.into(),
                message: "doc".into(),
            },
            &window.ctx.clone(),
        );
        window.sent();
        window.click();
        assert!(window.sent().is_empty(), "no second download");
        let path = window.file("cached");
        window.downloaded(Ok(path.clone()));
        assert_eq!(saves(&window.sent()), [(path.as_path(), "Notes.pdf")]);
    }

    #[test]
    fn a_failed_download_saves_nothing_later() {
        let mut window = Window::new(None);
        window.click();
        window.sent();
        window.downloaded(Err("offline".into()));
        assert!(window.app.desktop_saves.get(ADA, "doc").is_none());
        let path = window.file("cached");
        window.downloaded(Ok(path));
        assert!(saves(&window.sent()).is_empty());
    }

    #[test]
    fn a_failed_save_says_why_and_marks_nothing() {
        let mut window = Window::new(Some("cached"));
        let source = window.directory.path().join("cached");
        for (error, words) in [
            (SaveError::NoDesktop, "find your Desktop folder"),
            (SaveError::Denied, "no permission"),
            (SaveError::Full, "not enough free space"),
            (SaveError::Other("odd".into()), "Desktop: odd"),
        ] {
            window.click();
            window.answered(source.clone(), Err(error));
            assert!(window.app.desktop_saves.get(ADA, "doc").is_none());
            let said = window.toasts().pop().unwrap();
            assert!(said.contains(words), "{said}");
        }
    }

    #[test]
    fn a_file_gone_from_the_computer_asks_to_download_it_again() {
        let mut window = Window::new(Some("cached"));
        let source = window.directory.path().join("cached");
        window.app.open_chat = Some(ADA.into());
        window.click();
        window.sent();
        std::fs::remove_file(&source).unwrap();
        window.answered(source.clone(), Err(SaveError::SourceMissing));
        assert!(matches!(
            window.sent().as_slice(),
            [Command::AttachmentMissing { path, .. }] if *path == source
        ));
    }

    #[test]
    fn show_in_folder_points_at_the_copy_until_it_is_gone() {
        let mut window = Window::new(Some("cached"));
        let source = window.directory.path().join("cached");
        let copy = window.file("Notes (2).pdf");
        window.click();
        window.answered(source, Ok(copy.clone()));
        window.sent();
        let show = Action::ShowDesktopCopy {
            chat: ADA.into(),
            message: "doc".into(),
        };
        window.app.apply(show.clone(), &window.ctx.clone());
        assert!(matches!(
            window.sent().as_slice(),
            [Command::ShowFileInFolder { path, .. }] if *path == copy
        ));
        std::fs::remove_file(&copy).unwrap();
        assert_eq!(window.app.desktop_saves.saved(ADA, "doc"), None);
        window.app.apply(show, &window.ctx.clone());
        assert!(window.sent().is_empty(), "nothing is shown or opened");
        assert!(window.app.desktop_saves.get(ADA, "doc").is_none());
    }
}
