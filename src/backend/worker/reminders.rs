//! Keeps reminders in the archive for the interface, which watches the clock.
//! Nothing here reaches WhatsApp: no reminder is sent, synced or reported.

use super::{Event, Worker};
use crate::reminders::Request;

impl Worker {
    pub(super) fn handle_reminder(&mut self, request: Request) {
        let result = match &request {
            Request::Save(reminder) => {
                let mut reminder = reminder.clone();
                reminder.chat = self.canonical_str(&reminder.chat);
                self.archive.save_reminder(&reminder)
            }
            Request::Announced { id, at } => self.archive.reminder_announced(*id, *at),
            Request::Delete(id) => self.archive.delete_reminder(*id),
        };
        if result.is_err() {
            log::warn!("a reminder could not be stored");
            if let Request::Save(reminder) = request {
                self.emit(Event::ReminderNotSaved(reminder));
            }
        }
        self.emit_reminders();
    }

    pub(super) fn emit_reminders(&self) {
        match self.archive.reminders() {
            Ok(reminders) => self.emit(Event::Reminders(reminders)),
            Err(_) => log::warn!("could not list the reminders"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;
    use crate::backend::Command;
    use crate::reminders::Reminder;

    fn reminder(id: i64, text: &str, at: i64) -> Reminder {
        Reminder {
            id,
            chat: PEER.into(),
            text: text.into(),
            mentions: Vec::new(),
            at,
            offset: 0,
            announced: false,
        }
    }

    fn listed(events: &std::sync::mpsc::Receiver<Event>) -> Vec<Reminder> {
        let events: Vec<_> = events.try_iter().collect();
        match events.as_slice() {
            [Event::Reminders(reminders)] => reminders.clone(),
            other => panic!("only the list is told: {other:?}"),
        }
    }

    /// Everything about a reminder stays between the interface and the
    /// archive: no message is filed and no command follows.
    #[tokio::test]
    async fn a_reminder_is_stored_and_never_becomes_a_message() {
        let (mut worker, events, mut inbox, _wa) = worker();
        worker
            .handle_command(Command::Reminder(Request::Save(reminder(0, "Later", 10))))
            .await;
        let stored = listed(&events).remove(0);
        worker
            .handle_command(Command::Reminder(Request::Announced {
                id: stored.id,
                at: 10,
            }))
            .await;
        assert!(listed(&events)[0].announced);
        assert!(worker.archive.messages(PEER, None, 10).unwrap().is_empty());
        assert!(inbox.try_recv().is_err());
        worker
            .handle_command(Command::Reminder(Request::Delete(stored.id)))
            .await;
        assert!(listed(&events).is_empty());
    }

    /// Until the locks are known, a reminder may belong to a locked chat.
    #[tokio::test]
    async fn reminders_are_withheld_until_the_locks_are_known() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker
            .archive
            .save_reminder(&reminder(0, "Later", 10))
            .unwrap();
        worker.privacy_ready = false;
        worker.emit_reminders();
        assert!(events.try_iter().next().is_none());
        worker.privacy_ready = true;
        worker.emit_chats();
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::Reminders(list) if list.len() == 1))
        );
    }

    #[tokio::test]
    async fn a_reminder_that_cannot_be_stored_hands_its_text_back() {
        let (mut worker, events, _inbox, _wa) = worker();
        worker.archive.break_reminders_for_test();
        worker
            .handle_command(Command::Reminder(Request::Save(reminder(0, "Later", 10))))
            .await;
        assert!(
            events
                .try_iter()
                .any(|event| matches!(event, Event::ReminderNotSaved(row) if row.text == "Later"))
        );
    }
}
