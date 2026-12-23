//! Reminders to send a message, beside the drafts they come from.
//!
//! They hold text the person wrote and did not send, so they live in the
//! encrypted archive and go with their chat. A due one stays until the person
//! sends its text or dismisses it. Nothing here is ever sent.

use super::{Archive, Result, params};
use crate::reminders::Reminder;

/// `AUTOINCREMENT` never gives an id twice, so a late notification click
/// cannot open another reminder.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS reminders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    chat TEXT NOT NULL,
    text TEXT NOT NULL,
    mentions TEXT NOT NULL DEFAULT '[]',
    at INTEGER NOT NULL,
    utc_offset INTEGER NOT NULL DEFAULT 0,
    announced INTEGER NOT NULL DEFAULT 0
);
";

impl Archive {
    /// Every reminder, soonest first.
    pub fn reminders(&self) -> Result<Vec<Reminder>> {
        let mut statement = self.connection.prepare(
            "SELECT id, chat, text, mentions, at, utc_offset, announced
             FROM reminders ORDER BY at, id",
        )?;
        let rows = statement.query_map([], |row| {
            let mentions: String = row.get(3)?;
            Ok(Reminder {
                id: row.get(0)?,
                chat: row.get(1)?,
                text: row.get(2)?,
                mentions: serde_json::from_str(&mentions).unwrap_or_default(),
                at: row.get(4)?,
                offset: row.get(5)?,
                announced: row.get(6)?,
            })
        })?;
        rows.collect()
    }

    /// Stores a new reminder (`id` zero) or changes the one with its id. One
    /// that went meanwhile is not brought back.
    pub fn save_reminder(&self, reminder: &Reminder) -> Result<()> {
        let mentions = serde_json::to_string(&reminder.mentions).unwrap_or_else(|_| "[]".into());
        if reminder.id == 0 {
            self.connection.execute(
                "INSERT INTO reminders (chat, text, mentions, at, utc_offset, announced)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0)",
                params![
                    reminder.chat,
                    reminder.text,
                    mentions,
                    reminder.at,
                    reminder.offset
                ],
            )?;
        } else {
            self.connection.execute(
                "UPDATE reminders SET text = ?2, mentions = ?3, at = ?4, utc_offset = ?5,
                    announced = ?6
                 WHERE id = ?1",
                params![
                    reminder.id,
                    reminder.text,
                    mentions,
                    reminder.at,
                    reminder.offset,
                    reminder.announced
                ],
            )?;
        }
        Ok(())
    }

    /// Remembers that the person was told, unless the reminder was moved to
    /// another time since.
    pub fn reminder_announced(&self, id: i64, at: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE reminders SET announced = 1 WHERE id = ?1 AND at = ?2",
            params![id, at],
        )?;
        Ok(())
    }

    pub fn delete_reminder(&self, id: i64) -> Result<()> {
        self.connection
            .execute("DELETE FROM reminders WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Drops a deleted chat's reminders. Clearing a chat keeps them: the
    /// chat stays, and they are not part of its history.
    pub(super) fn delete_chat_reminders(&self, chat: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM reminders WHERE chat = ?1", params![chat])?;
        Ok(())
    }

    /// Files the reminders of a chat known by its privacy id under its phone
    /// number, when the two are found to be one.
    pub(super) fn move_reminders(&self, from: &str, to: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE reminders SET chat = ?2 WHERE chat = ?1",
            params![from, to],
        )?;
        Ok(())
    }
}

#[cfg(test)]
impl Archive {
    /// Makes every use of the reminders fail, as a damaged archive would.
    pub(crate) fn break_reminders_for_test(&self) {
        self.connection
            .execute_batch("DROP TABLE reminders")
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "1@s.whatsapp.net";
    const TWO: &str = "2@s.whatsapp.net";

    fn reminder(chat: &str, text: &str, at: i64) -> Reminder {
        Reminder {
            id: 0,
            chat: chat.into(),
            text: text.into(),
            mentions: vec![("3@s.whatsapp.net".into(), "Ada".into())],
            at,
            offset: -10_800,
            announced: false,
        }
    }

    #[test]
    fn reminders_survive_a_restart_once_each_and_stay_announced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [19; 32];
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.save_reminder(&reminder(ONE, "later", 20)).unwrap();
            archive.save_reminder(&reminder(TWO, "sooner", 10)).unwrap();
            let sooner = archive.reminders().unwrap().remove(0);
            archive.reminder_announced(sooner.id, 10).unwrap();
        }
        // The text is not readable in the file or its journal.
        for suffix in ["", "-wal"] {
            let mut file = path.clone().into_os_string();
            file.push(suffix);
            if let Ok(bytes) = std::fs::read(file) {
                assert!(!bytes.windows(6).any(|part| part == b"sooner"));
            }
        }
        for _ in 0..2 {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            let stored = archive.reminders().unwrap();
            let seen: Vec<_> = stored
                .iter()
                .map(|row| (row.text.as_str(), row.at, row.announced))
                .collect();
            assert_eq!(seen, [("sooner", 10, true), ("later", 20, false)]);
            assert_eq!(stored[0].mentions, reminder(TWO, "", 0).mentions);
            assert_eq!(stored[0].offset, -10_800);
        }
    }

    /// An archive from before reminders gains the table and loses nothing.
    #[test]
    fn an_older_archive_gains_the_table() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fixture.db");
        let key = [23; 32];
        {
            let archive = Archive::open_with_key(&path, &key).unwrap();
            archive.ensure_chat(ONE, "A").unwrap();
            archive.set_draft(ONE, "kept", 1).unwrap();
            archive
                .connection
                .execute_batch("DROP TABLE reminders")
                .unwrap();
        }
        let archive = Archive::open_with_key(&path, &key).unwrap();
        assert!(archive.reminders().unwrap().is_empty());
        assert!(archive.chat(ONE).unwrap().is_some());
        assert_eq!(archive.drafts().unwrap(), [(ONE.into(), "kept".into())]);
    }

    #[test]
    fn a_change_lands_and_a_deleted_reminder_stays_gone() {
        let archive = Archive::in_memory().unwrap();
        archive.save_reminder(&reminder(ONE, "first", 10)).unwrap();
        let mut stored = archive.reminders().unwrap().remove(0);
        archive.reminder_announced(stored.id, 10).unwrap();
        stored.text = "second".into();
        stored.at = 30;
        archive.save_reminder(&stored).unwrap();
        // An answer about the old time does not silence the new one.
        archive.reminder_announced(stored.id, 10).unwrap();
        assert_eq!(archive.reminders().unwrap(), [stored.clone()]);

        archive.delete_reminder(stored.id).unwrap();
        archive.save_reminder(&stored).unwrap();
        assert!(archive.reminders().unwrap().is_empty());
        // Its id is not handed to the next one.
        archive.save_reminder(&reminder(ONE, "third", 40)).unwrap();
        assert!(archive.reminders().unwrap()[0].id > stored.id);
    }

    #[test]
    fn a_reminder_goes_with_its_chat_and_with_the_account() {
        let archive = Archive::in_memory().unwrap();
        for chat in [ONE, TWO] {
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive.save_reminder(&reminder(chat, "text", 10)).unwrap();
        }
        // Clearing keeps the chat, and the reminder with it.
        archive.clear_chat(ONE).unwrap();
        assert_eq!(archive.reminders().unwrap().len(), 2);
        archive.delete_chat(ONE).unwrap();
        let left = archive.reminders().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].chat, TWO);
        archive.clear().unwrap();
        assert!(archive.reminders().unwrap().is_empty());
    }
}
