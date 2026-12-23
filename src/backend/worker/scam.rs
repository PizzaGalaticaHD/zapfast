//! Whose messages are checked for signs of a scam, and reporting a sender.
//!
//! Only a person who wrote to us first is checked: not a saved contact, not
//! someone we ever answered, and not once the reader dismissed the warning.
//! The check reads the archive on this computer (see `crate::scam`). Nothing
//! is blocked or reported here unless the reader confirmed it.

use super::*;
use whatsapp_rust::{SpamFlow, SpamReportRequest};

/// How many of a stranger's newest messages are looked at.
const REVIEWED: usize = 50;
/// How long WhatsApp has to take a report.
const REPORT_PATIENCE: Duration = Duration::from_secs(30);

impl Worker {
    /// Tells the window when `chat` deserves a warning.
    pub(super) fn review_sender(&self, chat: &str) {
        if ChatKind::from_id(chat) != ChatKind::Direct || chat == self.me() || self.is_me(chat) {
            return;
        }
        if !self.is_stranger(chat) {
            return;
        }
        let messages = self
            .archive
            .messages(chat, None, REVIEWED)
            .unwrap_or_default();
        let reasons = crate::scam::assess(messages.iter().map(|message| &message.content));
        // The window drops a warning itself once the person is saved or
        // answered (`App::scam_warning`).
        if !reasons.is_empty() {
            self.emit(Event::ScamWarning {
                chat: chat.to_owned(),
                reasons,
            });
        }
    }

    fn is_stranger(&self, chat: &str) -> bool {
        let saved = self
            .contacts
            .get(chat)
            .and_then(|contact| contact.full_name.as_deref())
            .is_some_and(|name| !name.is_empty());
        // An archive that cannot be read says nothing about the person.
        !saved
            && self.archive.has_answered(chat).is_ok_and(|yes| !yes)
            && self
                .archive
                .scam_warning_dismissed(chat)
                .is_ok_and(|yes| !yes)
    }

    pub(super) fn dismiss_scam_warning(&self, chat: &str) {
        if self.archive.dismiss_scam_warning(chat).is_err() {
            log::warn!("could not remember a dismissed warning");
        }
        self.emit(Event::ScamWarning {
            chat: chat.to_owned(),
            reasons: Vec::new(),
        });
    }

    /// The report for `chat`: who sent the newest message, its id and its
    /// time. The message itself stays here; the library would send it only
    /// if it were filled in.
    fn sender_report(&self, chat: &str) -> Option<SpamReportRequest> {
        if ChatKind::from_id(chat) != ChatKind::Direct {
            return None;
        }
        let message = self
            .archive
            .messages(chat, None, REVIEWED)
            .ok()?
            .into_iter()
            .rfind(|message| !message.from_me)?;
        Some(SpamReportRequest {
            message_id: message.id,
            message_timestamp: u64::try_from(message.timestamp).ok()?,
            from_jid: Some(Self::jid_of(chat)?),
            spam_flow: SpamFlow::MessageMenu,
            ..Default::default()
        })
    }

    /// Reports the sender to WhatsApp, once the reader confirmed it.
    pub(super) fn report_sender(&self, chat: &str) {
        let locale = self.locale;
        let failed = move || {
            Event::Error(crate::i18n::gettext(locale, "Could not send the report").into_owned())
        };
        let (Some(client), Some(request)) = (self.connected_client(), self.sender_report(chat))
        else {
            self.emit(failed());
            return;
        };
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let answer =
                tokio::time::timeout(REPORT_PATIENCE, client.send_spam_report(request)).await;
            let event = if matches!(answer, Ok(Ok(_))) {
                Event::Info(crate::i18n::gettext(locale, "Report sent to WhatsApp").into_owned())
            } else {
                log::warn!("WhatsApp did not take a report");
                failed()
            };
            let _ = events.send(event);
            waker.wake();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scam::Reason;

    const STRANGER: &str = "15550100077@s.whatsapp.net";

    fn say(worker: &Worker, chat: &str, id: &str, from_me: bool, at: i64, text: &str) {
        let message = Message {
            id: id.into(),
            chat: chat.into(),
            sender: if from_me { worker.me() } else { chat.into() },
            sender_name: None,
            from_me,
            timestamp: at,
            content: Content::text(text),
            status: Delivery::None,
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
        worker.archive.ensure_chat(chat, "").unwrap();
        worker.archive.insert_message(&message, None).unwrap();
    }

    fn warned(worker: &Worker, events: &std::sync::mpsc::Receiver<Event>, chat: &str) -> bool {
        while events.try_recv().is_ok() {}
        worker.review_sender(chat);
        events.try_iter().any(|event| {
            matches!(event, Event::ScamWarning { reasons, .. } if reasons == [Reason::AsksForCode])
        })
    }

    #[test]
    fn only_a_stranger_who_was_never_answered_is_warned_about() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        let ask = "Me manda o código de verificação";
        say(&worker, STRANGER, "ask", false, 100, ask);
        assert!(warned(&worker, &events, STRANGER));

        worker.contacts.insert(
            STRANGER.into(),
            Contact {
                id: STRANGER.into(),
                full_name: Some("Ana".into()),
                ..Contact::default()
            },
        );
        assert!(!warned(&worker, &events, STRANGER), "a saved contact");
        worker.contacts.clear();
        assert!(warned(&worker, &events, STRANGER));

        say(&worker, STRANGER, "answer", true, 50, "Quem é?");
        assert!(!warned(&worker, &events, STRANGER), "answered before");

        let group = "120363000000001@g.us";
        say(&worker, group, "ask", false, 100, ask);
        assert!(!warned(&worker, &events, group), "a group");
    }

    #[test]
    fn a_dismissed_warning_stays_away() {
        let (worker, events, _, _) = super::super::receipt_tests::worker();
        say(
            &worker,
            STRANGER,
            "ask",
            false,
            100,
            "Me manda o código de verificação",
        );
        assert!(warned(&worker, &events, STRANGER));
        worker.dismiss_scam_warning(STRANGER);
        assert!(!warned(&worker, &events, STRANGER));
    }

    #[test]
    fn a_report_names_the_newest_message_and_leaves_its_text_out() {
        let (worker, events, _, _) = super::super::receipt_tests::worker();
        say(&worker, STRANGER, "first", false, 100, "segredo um");
        say(&worker, STRANGER, "newest", false, 200, "segredo dois");
        let report = worker.sender_report(STRANGER).unwrap();
        assert_eq!(report.message_id, "newest");
        assert_eq!(report.message_timestamp, 200);
        assert!(report.raw_message.is_none());
        assert!(!format!("{report:?}").contains("segredo"));
        // Offline it says so instead of pretending.
        worker.report_sender(STRANGER);
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Error(_)))
        );
    }
}
