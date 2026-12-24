//! The plus menu's filtered pickers, contact cards and the saved Pix key.

use super::*;
use crate::sharing::{AttachFilter, ContactCard, ShareCommand, ShareEvent};

/// One card, or several under a title that counts them, as a phone sends them.
fn cards(contacts: &[(String, String)]) -> (wa::Message, String) {
    if let [(name, vcard)] = contacts {
        return (outgoing_contact(name, vcard), name.clone());
    }
    let title = format!("{} contacts", contacts.len());
    let mut list = wa::message::ContactsArrayMessage::default();
    list.display_name = Some(title.clone());
    list.contacts = contacts
        .iter()
        .map(|(name, vcard)| {
            let mut contact = wa::message::ContactMessage::default();
            contact.display_name = Some(name.clone());
            contact.vcard = Some(vcard.clone());
            contact
        })
        .collect();
    let mut message = wa::Message::default();
    message.contacts_array_message = MessageField::some(list);
    (message, title)
}

impl Worker {
    pub(super) fn handle_share(&mut self, command: ShareCommand) {
        match command {
            ShareCommand::PickOnly { chat, filter } => self.pick_only(chat, filter),
            ShareCommand::SendContacts { chat, contacts } => self.send_contacts(chat, contacts),
            ShareCommand::CreateEvent { chat, plan } => self.create_event(chat, plan),
            ShareCommand::EventSent {
                chat,
                plan,
                session,
                result,
            } => self.event_sent(chat, plan, session, result),
            ShareCommand::AnswerEvent {
                chat,
                message,
                answer,
            } => self.answer_event(chat, message, answer),
            ShareCommand::EventAnswered {
                chat,
                message,
                answer,
                session,
                result,
            } => self.event_answered(chat, message, answer, session, result),
            ShareCommand::CancelEvent { chat, message } => self.cancel_event(chat, message),
            ShareCommand::EventCanceled {
                chat,
                message,
                session,
                result,
            } => self.event_canceled(chat, message, session, result),
            ShareCommand::LoadPix => self.emit_pix(),
            ShareCommand::SavePix(key) => {
                // The error is not logged: it could quote what was written.
                if self.archive.save_pix_key(&key).is_err() {
                    self.emit(Event::Error(
                        crate::i18n::gettext(self.locale, "Could not save the Pix key")
                            .into_owned(),
                    ));
                    return;
                }
                self.emit_pix();
            }
            ShareCommand::DeletePix => {
                if self.archive.delete_pix_key().is_err() {
                    self.emit(Event::Error(
                        crate::i18n::gettext(self.locale, "Could not delete the Pix key")
                            .into_owned(),
                    ));
                }
                self.emit_pix();
            }
        }
    }

    /// Refuses a share whose chat takes no messages, so the window stops
    /// waiting for it.
    pub(super) fn refuse_share(&self, command: ShareCommand, error: String) {
        let event = match command {
            ShareCommand::CreateEvent { chat, .. } => ShareEvent::EventCreated {
                chat,
                error: Some(error),
            },
            ShareCommand::AnswerEvent { chat, message, .. }
            | ShareCommand::CancelEvent { chat, message } => ShareEvent::EventSettled {
                chat,
                message,
                error: Some(error),
            },
            _ => {
                self.emit(Event::Error(error));
                return;
            }
        };
        self.emit(Event::Share(event));
    }

    fn emit_pix(&self) {
        match self.archive.pix_key() {
            Ok(key) => self.emit(Event::Share(ShareEvent::Pix(key))),
            // Not "no key": writing one down would replace the saved one.
            Err(_) => self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Could not read the Pix key").into_owned(),
            )),
        }
    }

    /// The system's picker with one kind of file. What it returns is staged
    /// in the composer like any other file: nothing is sent from here.
    fn pick_only(&self, chat: ChatId, filter: AttachFilter) {
        let commands = self.commands.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        let locale = self.locale;
        tokio::task::spawn_blocking(move || {
            let name = match filter {
                AttachFilter::Media => crate::i18n::gettext(locale, "Photos and videos"),
                AttachFilter::Audio => crate::i18n::gettext(locale, "Audio"),
            };
            let picked = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(locale, "Send to WhatsApp"))
                .add_filter(name, filter.extensions())
                .pick_files()
                .unwrap_or_default();
            // Some pickers take a typed name past their filter.
            let (paths, others): (Vec<_>, Vec<_>) =
                picked.into_iter().partition(|path| filter.takes(path));
            if !others.is_empty() {
                let _ = events.send(Event::Error(
                    crate::i18n::gettext(locale, "Send this kind of file as a document")
                        .into_owned(),
                ));
                waker.wake();
            }
            if !paths.is_empty() {
                let _ = commands.send(Command::Picked {
                    chat,
                    paths,
                    documents: false,
                });
            }
        });
    }

    /// Sends contact cards. Each carries the name as it is shown here and the
    /// number, which is all WhatsApp needs to let the receiver save the
    /// contact or message them.
    pub(super) fn send_contacts(&mut self, chat: ChatId, contacts: Vec<ContactCard>) {
        let cards_of: Option<Vec<_>> = contacts
            .iter()
            .map(|card| {
                let phone = crate::model::phone_of(&card.contact)?;
                let name = card_line(&card.name);
                let vcard = contact_vcard(&name, phone);
                Some((name, vcard))
            })
            .collect();
        let Some(contacts) = cards_of.filter(|cards| !cards.is_empty()) else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "This contact has no phone number").into_owned(),
            ));
            return;
        };
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            self.emit(Event::Error(
                crate::i18n::gettext(self.locale, "Connect to WhatsApp to send this contact")
                    .into_owned(),
            ));
            return;
        };
        let (mut message, display_name) = cards(&contacts);
        let expiration = self.apply_ephemeral(&chat, &mut message);
        let id = client.generate_message_id().into_string();
        let row = Message {
            id: id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::Contact {
                display_name,
                vcard: contacts
                    .into_iter()
                    .map(|(_, vcard)| vcard)
                    .collect::<Vec<_>>()
                    .join("\n"),
            },
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.store_message(row, Some(message.encode_to_vec()), None);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            chat,
            jid,
            id,
            message,
            expiration,
            None,
            None,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;
    use crate::pix::{PixDraft, PixKind};

    #[test]
    fn several_contacts_go_as_one_list_and_read_back_whole() {
        let list = ["Ana", "Bia"]
            .iter()
            .zip(["15550000001", "15550000002"])
            .map(|(name, phone)| (name.to_string(), contact_vcard(name, phone)))
            .collect::<Vec<_>>();
        let (message, title) = cards(&list);
        assert_eq!(title, "2 contacts");
        let Some(Content::Contact {
            display_name,
            vcard,
        }) = classify(&message)
        else {
            panic!("contacts");
        };
        assert_eq!(display_name, title);
        assert_eq!(vcard, format!("{}\n{}", list[0].1, list[1].1));
        let (message, title) = cards(&list[..1]);
        assert_eq!(title, "Ana");
        assert!(message.contact_message.is_set());
        assert!(!message.contacts_array_message.is_set());
    }

    #[test]
    fn every_audio_extension_offered_goes_as_audio() {
        for extension in AttachFilter::Audio.extensions() {
            let mime = mime_guess2::from_ext(extension)
                .first_or_octet_stream()
                .to_string();
            assert!(whatsapp_audio_mime(&mime).is_some(), "{extension}: {mime}");
        }
    }

    #[test]
    fn a_pix_key_lives_in_the_archive_and_in_no_debug_print() {
        let (mut worker, events, mut commands, _wa) = worker();
        let secret = "123e4567-e89b-12d3-a456-426614174000";
        let key = PixDraft {
            kind: PixKind::Random,
            key: secret.into(),
            name: "Ana Exemplo".into(),
        }
        .validated()
        .unwrap();
        let command = Command::Share(ShareCommand::SavePix(key.clone()));
        let printed = format!("{command:?}");
        assert!(!printed.contains(secret) && !printed.contains("Ana"));
        worker.handle_share(ShareCommand::SavePix(key.clone()));
        assert_eq!(worker.archive.pix_key().unwrap(), Some(key.clone()));
        let heard: Vec<_> = events.try_iter().collect();
        assert!(heard.iter().any(
            |event| matches!(event, Event::Share(ShareEvent::Pix(Some(saved))) if *saved == key)
        ));
        let printed = format!("{heard:?}");
        assert!(!printed.contains(secret) && !printed.contains("Ana"));
        worker.handle_share(ShareCommand::DeletePix);
        assert_eq!(worker.archive.pix_key().unwrap(), None);
        assert!(commands.try_recv().is_err(), "nothing was sent");
    }

    #[test]
    fn a_card_without_a_number_or_a_connection_is_not_filed() {
        let (mut worker, events, _commands, _wa) = worker();
        for contact in ["99@lid", "15550000001@s.whatsapp.net"] {
            worker.send_contacts(
                PEER.into(),
                vec![ContactCard {
                    contact: contact.into(),
                    name: "Ana".into(),
                }],
            );
            assert!(
                events
                    .try_iter()
                    .any(|event| matches!(event, Event::Error(_)))
            );
        }
        assert!(worker.archive.messages(PEER, None, 10).unwrap().is_empty());
    }
}
