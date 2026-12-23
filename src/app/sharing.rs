//! The plus menu's contact cards, events and Pix key, from the window's side.
//! What they draw is in `ui::contact_share`, `ui::events` and `ui::pix`.

use super::*;
use crate::event_card::EventDraft;
use crate::sharing::{ShareAction, ShareCommand, ShareEvent};

/// The chat a dialog of the plus menu sends to.
fn dialog_chat(dialog: Option<&Dialog>) -> Option<&str> {
    match dialog? {
        Dialog::SendContact(chat) | Dialog::CreateEvent(chat) | Dialog::SendPix(chat) => Some(chat),
        _ => None,
    }
}

impl App {
    /// Whether a dialog of the plus menu is open for a chat `other` picks.
    /// Such a dialog sends to the chat it was opened from, so it does not stay
    /// once that chat is left or another one is on screen.
    pub(super) fn share_dialog_for(&self, other: impl Fn(&str) -> bool) -> bool {
        dialog_chat(self.dialog.as_ref()).is_some_and(other)
    }

    /// Starts a dialog of the plus menu afresh.
    pub(super) fn open_share_dialog(&mut self, dialog: &Dialog) {
        match dialog {
            Dialog::SendContact(_) => {
                self.share.contact_search.clear();
                self.share.contacts.clear();
                self.share.contacts_ready = false;
            }
            Dialog::CreateEvent(_) if !self.share.event_sending => {
                self.share.event = EventDraft::starting_after(crate::util::now());
            }
            Dialog::SendPix(_) => {
                self.share.pix_draft = None;
                self.backend.send(Command::Share(ShareCommand::LoadPix));
            }
            _ => {}
        }
    }

    pub(super) fn apply_share(&mut self, action: ShareAction) {
        let open = self.open_chat.clone();
        let on_screen = |chat: &str| open.as_deref() == Some(chat);
        match action {
            ShareAction::PickOnly(filter) => {
                if let Some(chat) = open {
                    self.share_command(ShareCommand::PickOnly { chat, filter });
                }
            }
            // These go only to the chat on screen, which may have closed
            // between the click and here.
            ShareAction::SendContacts { chat, contacts }
                if on_screen(&chat) && !contacts.is_empty() =>
            {
                self.share_command(ShareCommand::SendContacts { chat, contacts });
                self.dialog = None;
                self.share.contacts.clear();
                self.share.contacts_ready = false;
                self.follow_outgoing();
            }
            ShareAction::CreateEvent { chat, plan }
                if on_screen(&chat) && !self.share.event_sending =>
            {
                self.share.event_sending = true;
                self.share_command(ShareCommand::CreateEvent { chat, plan });
            }
            ShareAction::SendPix { chat } if on_screen(&chat) => {
                let Some(Some(key)) = &self.share.pix else {
                    return;
                };
                let text = key.text(self.locale);
                self.backend.send(Command::SendText {
                    chat,
                    text,
                    quoting: None,
                    mentions: Vec::new(),
                    preview: None,
                });
                self.dialog = None;
                self.follow_outgoing();
            }
            ShareAction::SendContacts { .. }
            | ShareAction::CreateEvent { .. }
            | ShareAction::SendPix { .. } => {}
            ShareAction::AnswerEvent {
                chat,
                message,
                answer,
            } => {
                if self
                    .share
                    .event_busy
                    .insert((chat.clone(), message.clone()))
                {
                    self.share_command(ShareCommand::AnswerEvent {
                        chat,
                        message,
                        answer,
                    });
                }
            }
            ShareAction::CancelEvent { chat, message } => {
                if self
                    .share
                    .event_busy
                    .insert((chat.clone(), message.clone()))
                {
                    self.share_command(ShareCommand::CancelEvent { chat, message });
                }
            }
            ShareAction::SavePix(key) => self.share_command(ShareCommand::SavePix(key)),
            ShareAction::DeletePix => self.share_command(ShareCommand::DeletePix),
        }
    }

    fn share_command(&mut self, command: ShareCommand) {
        self.backend.send(Command::Share(command));
    }

    pub(super) fn handle_share(&mut self, event: ShareEvent, live: bool) {
        match event {
            ShareEvent::EventCreated { chat, error } => {
                self.share.event_sending = false;
                if let Some(error) = error {
                    self.toast_error(crate::blocking::localize_error(self.locale, error));
                } else if live && self.dialog == Some(Dialog::CreateEvent(chat)) {
                    self.dialog = None;
                }
            }
            ShareEvent::EventSettled {
                chat,
                message,
                error,
            } => {
                self.share.event_busy.remove(&(chat, message));
                if let Some(error) = error {
                    self.toast_error(crate::blocking::localize_error(self.locale, error));
                }
            }
            ShareEvent::Pix(key) => {
                // A key written down or deleted leaves its form.
                self.share.pix_draft = None;
                self.share.pix = Some(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_card::{EventAnswer, EventCall, EventPlan};
    use crate::pix::{PixDraft, PixKey, PixKind};
    use crate::sharing::{AttachFilter, ContactCard};

    const CHAT: &str = "15550000003@s.whatsapp.net";

    struct Fixture {
        app: App,
        commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
        events: std::sync::mpsc::Sender<Event>,
        ctx: egui::Context,
    }

    impl Fixture {
        fn new() -> Self {
            let mut app = super::super::tests::app();
            let (backend, commands, events) = Backend::recording_with_events();
            app.backend = backend;
            app.chats = vec![Chat::new(CHAT.into(), "First".into())];
            app.open_chat(CHAT.into());
            let ctx = egui::Context::default();
            app.attach(&ctx);
            Self {
                app,
                commands,
                events,
                ctx,
            }
        }

        fn act(&mut self, action: ShareAction) -> Vec<Command> {
            while self.commands.try_recv().is_ok() {}
            self.app.apply(Action::Share(action), &self.ctx);
            std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
        }

        fn show(&mut self, dialog: Dialog) -> Vec<Command> {
            while self.commands.try_recv().is_ok() {}
            self.app.apply(Action::ShowDialog(dialog), &self.ctx);
            let app = &mut self.app;
            for _ in 0..3 {
                let mut output = self.ctx.run_ui(egui::RawInput::default(), |ui| {
                    crate::ui::dialogs::show(app, ui.ctx());
                });
                output.textures_delta.clear();
            }
            app.apply_actions(&self.ctx);
            std::iter::from_fn(|| self.commands.try_recv().ok()).collect()
        }

        fn hear(&mut self, event: ShareEvent) {
            self.events.send(Event::Share(event)).unwrap();
            self.app.handle_events();
        }
    }

    fn key() -> PixKey {
        PixDraft {
            kind: PixKind::Random,
            key: "123e4567-e89b-12d3-a456-426614174000".into(),
            name: "Ana Exemplo".into(),
        }
        .validated()
        .unwrap()
    }

    fn plan() -> EventPlan {
        EventPlan {
            name: "Lunch".into(),
            description: None,
            place: None,
            start: crate::util::now() + 7200,
            end: None,
            call: EventCall::None,
        }
    }

    /// Whether anything among `commands` reaches WhatsApp.
    fn sends(commands: &[Command]) -> bool {
        commands.iter().any(|command| {
            matches!(command, Command::SendText { .. })
                || matches!(command, Command::Share(share) if share.destination().is_some())
        })
    }

    #[test]
    fn opening_a_dialog_of_the_menu_sends_nothing() {
        let mut fixture = Fixture::new();
        for dialog in [
            Dialog::SendContact(CHAT.into()),
            Dialog::CreateEvent(CHAT.into()),
            Dialog::SendPix(CHAT.into()),
        ] {
            let commands = fixture.show(dialog.clone());
            assert!(!sends(&commands), "{dialog:?}");
            assert_eq!(fixture.app.dialog, Some(dialog));
        }
        // With a key already saved, the dialog previews it and waits.
        fixture.hear(ShareEvent::Pix(Some(key())));
        let commands = fixture.show(Dialog::SendPix(CHAT.into()));
        assert!(!sends(&commands));
    }

    #[test]
    fn the_filtered_pickers_ask_for_their_own_kind() {
        let mut fixture = Fixture::new();
        for filter in [AttachFilter::Media, AttachFilter::Audio] {
            assert!(matches!(
                fixture.act(ShareAction::PickOnly(filter)).as_slice(),
                [Command::Share(ShareCommand::PickOnly { filter: asked, .. })] if *asked == filter
            ));
        }
    }

    #[test]
    fn a_pix_key_goes_as_text_only_once_confirmed_and_never_to_another_chat() {
        let mut fixture = Fixture::new();
        let send = || ShareAction::SendPix { chat: CHAT.into() };
        assert!(!sends(&fixture.act(send())), "no key to send yet");
        fixture.hear(ShareEvent::Pix(Some(key())));
        fixture.app.composer = "a draft".into();
        let commands = fixture.act(send());
        let sent = commands.iter().find_map(|command| match command {
            Command::SendText { chat, text, .. } => Some((chat.as_str(), text.clone())),
            _ => None,
        });
        assert!(sent == Some((CHAT, key().text(fixture.app.locale))));
        assert_eq!(fixture.app.composer, "a draft");
        fixture.app.open_chat = Some("15550000001@s.whatsapp.net".into());
        assert!(!sends(&fixture.act(send())), "another chat is on screen");
    }

    #[test]
    fn a_pix_key_is_saved_and_deleted_through_the_archive_alone() {
        let mut fixture = Fixture::new();
        fixture.show(Dialog::SendPix(CHAT.into()));
        fixture.app.share.pix_draft = Some((&key()).into());
        assert!(matches!(
            fixture.act(ShareAction::SavePix(key())).as_slice(),
            [Command::Share(ShareCommand::SavePix(saved))] if *saved == key()
        ));
        assert!(fixture.app.share.pix_draft.is_some(), "not saved yet");
        fixture.hear(ShareEvent::Pix(Some(key())));
        assert_eq!(fixture.app.share.pix_draft, None);
        assert!(matches!(
            fixture.act(ShareAction::DeletePix).as_slice(),
            [Command::Share(ShareCommand::DeletePix)]
        ));
        fixture.hear(ShareEvent::Pix(None));
        assert_eq!(fixture.app.share.pix, Some(None));
    }

    #[test]
    fn an_event_goes_once_and_its_form_survives_a_refusal() {
        let mut fixture = Fixture::new();
        fixture.show(Dialog::CreateEvent(CHAT.into()));
        fixture.app.share.event.name = "Lunch".into();
        let create = || ShareAction::CreateEvent {
            chat: CHAT.into(),
            plan: plan(),
        };
        assert!(sends(&fixture.act(create())));
        assert!(!sends(&fixture.act(create())), "one is on its way");
        fixture.hear(ShareEvent::EventCreated {
            chat: CHAT.into(),
            error: Some("Could not send".into()),
        });
        assert_eq!(fixture.app.share.event.name, "Lunch");
        assert!(fixture.app.dialog.is_some());
        assert!(sends(&fixture.act(create())), "it can be tried again");
        fixture.hear(ShareEvent::EventCreated {
            chat: CHAT.into(),
            error: None,
        });
        assert_eq!(fixture.app.dialog, None);
    }

    #[test]
    fn an_answer_waits_for_the_one_before_it() {
        let mut fixture = Fixture::new();
        let answer = |answer| ShareAction::AnswerEvent {
            chat: CHAT.into(),
            message: "event".into(),
            answer,
        };
        assert_eq!(fixture.act(answer(EventAnswer::Going)).len(), 1);
        assert!(fixture.act(answer(EventAnswer::Maybe)).is_empty());
        fixture.hear(ShareEvent::EventSettled {
            chat: CHAT.into(),
            message: "event".into(),
            error: None,
        });
        assert_eq!(fixture.act(answer(EventAnswer::Maybe)).len(), 1);
    }

    #[test]
    fn contacts_picked_for_one_chat_start_over_in_the_next_dialog() {
        let mut fixture = Fixture::new();
        fixture.show(Dialog::SendContact(CHAT.into()));
        fixture.app.share.contacts = vec![ContactCard {
            contact: "15550000001@s.whatsapp.net".into(),
            name: "Ana".into(),
        }];
        fixture.app.share.contacts_ready = true;
        fixture.show(Dialog::SendContact(CHAT.into()));
        assert!(fixture.app.share.contacts.is_empty());
        assert!(!fixture.app.share.contacts_ready);
    }
}
