//! The keys of archived events and the latest answer of each guest.

use super::{Archive, Result};
use rusqlite::{OptionalExtension, params};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
    chat TEXT NOT NULL, id TEXT NOT NULL, creator TEXT NOT NULL, secret BLOB NOT NULL,
    PRIMARY KEY (chat, id)
);
CREATE TABLE IF NOT EXISTS event_answers (
    chat TEXT NOT NULL, event TEXT NOT NULL, responder TEXT NOT NULL, sender TEXT NOT NULL,
    update_id TEXT NOT NULL, at INTEGER NOT NULL, from_me INTEGER NOT NULL,
    answer TEXT, guests INTEGER NOT NULL DEFAULT 0, payload BLOB, iv BLOB,
    PRIMARY KEY (chat, event, responder)
);
CREATE TRIGGER IF NOT EXISTS delete_events AFTER DELETE ON messages BEGIN
    DELETE FROM events WHERE chat = OLD.chat AND id = OLD.id;
    DELETE FROM event_answers WHERE chat = OLD.chat AND event = OLD.id;
END;
";

/// One person's answer. It stays sealed (`answer` empty, `payload` and `iv`
/// kept) until the event's key is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventAnswerRow {
    pub chat: String,
    pub event: String,
    pub responder: String,
    /// The identity on the wire, which seals the answer.
    pub sender: String,
    pub update_id: String,
    /// Unix milliseconds.
    pub at: i64,
    pub from_me: bool,
    pub answer: Option<String>,
    pub guests: u32,
    pub payload: Option<Vec<u8>>,
    pub iv: Option<Vec<u8>>,
}

const COLUMNS: &str =
    "chat, event, responder, sender, update_id, at, from_me, answer, guests, payload, iv";

/// A replay or a delayed older answer never undoes a later one, and an opened
/// copy of the same answer replaces its sealed one.
const NEWEST_WINS: &str = "ON CONFLICT(chat, event, responder) DO UPDATE SET
    sender = excluded.sender, update_id = excluded.update_id, at = excluded.at,
    from_me = excluded.from_me, answer = excluded.answer, guests = excluded.guests,
    payload = excluded.payload, iv = excluded.iv
 WHERE (excluded.update_id = event_answers.update_id
        AND event_answers.answer IS NULL AND excluded.answer IS NOT NULL)
    OR (excluded.update_id <> event_answers.update_id
        AND (excluded.at, excluded.update_id) > (event_answers.at, event_answers.update_id))";

impl Archive {
    pub fn save_event(&self, chat: &str, id: &str, creator: &str, secret: &[u8]) -> Result<()> {
        self.connection.execute(
            "INSERT INTO events (chat, id, creator, secret) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(chat, id) DO NOTHING",
            params![chat, id, creator, secret],
        )?;
        Ok(())
    }

    /// The creator as the event named it, and the key its answers are sealed
    /// with.
    pub fn event_key(&self, chat: &str, id: &str) -> Result<Option<(String, Vec<u8>)>> {
        self.connection
            .query_row(
                "SELECT creator, secret FROM events WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    }

    /// Files an answer unless a newer one is held. Tells whether it was kept.
    pub fn save_event_answer(&self, row: &EventAnswerRow) -> Result<bool> {
        self.connection
            .execute(
                &format!(
                    "INSERT INTO event_answers ({COLUMNS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) {NEWEST_WINS}"
                ),
                params![
                    row.chat,
                    row.event,
                    row.responder,
                    row.sender,
                    row.update_id,
                    row.at,
                    row.from_me,
                    row.answer,
                    row.guests,
                    row.payload,
                    row.iv
                ],
            )
            .map(|changed| changed > 0)
    }

    pub fn event_answers(&self, chat: &str, event: &str) -> Result<Vec<EventAnswerRow>> {
        self.connection
            .prepare(&format!(
                "SELECT {COLUMNS} FROM event_answers WHERE chat = ?1 AND event = ?2
                 ORDER BY at, update_id"
            ))?
            .query_map(params![chat, event], |row| {
                Ok(EventAnswerRow {
                    chat: row.get(0)?,
                    event: row.get(1)?,
                    responder: row.get(2)?,
                    sender: row.get(3)?,
                    update_id: row.get(4)?,
                    at: row.get(5)?,
                    from_me: row.get(6)?,
                    answer: row.get(7)?,
                    guests: row.get(8)?,
                    payload: row.get(9)?,
                    iv: row.get(10)?,
                })
            })?
            .collect()
    }

    /// Events filed before they were read, with their raw protobuf.
    pub fn unread_events_with_raw(&self) -> Result<Vec<(String, String, Vec<u8>)>> {
        self.connection
            .prepare(
                "SELECT chat, id, raw FROM messages WHERE raw IS NOT NULL AND edited = 0
                 AND json_valid(content) AND json_extract(content, '$.kind') = 'unsupported'",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect()
    }

    /// Moves a chat's events when its privacy id turns out to be `to`.
    pub(super) fn move_events(&self, from: &str, to: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO events (chat, id, creator, secret)
             SELECT ?2, id, creator, secret FROM events WHERE chat = ?1",
            params![from, to],
        )?;
        self.connection.execute(
            &format!(
                "INSERT INTO event_answers ({COLUMNS})
                 SELECT ?2, event, responder, sender, update_id, at, from_me, answer, guests,
                        payload, iv
                 FROM event_answers WHERE chat = ?1 {NEWEST_WINS}"
            ),
            params![from, to],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(update: &str, at: i64, answer: Option<&str>) -> EventAnswerRow {
        EventAnswerRow {
            chat: "chat".into(),
            event: "event".into(),
            responder: "guest".into(),
            sender: "guest".into(),
            update_id: update.into(),
            at,
            from_me: false,
            answer: answer.map(Into::into),
            guests: 0,
            payload: answer.is_none().then(|| vec![1]),
            iv: answer.is_none().then(|| vec![2]),
        }
    }

    #[test]
    fn the_newest_answer_wins_and_an_opened_one_replaces_its_sealed_copy() {
        let archive = Archive::in_memory().unwrap();
        let held = || {
            let rows = archive.event_answers("chat", "event").unwrap();
            assert_eq!(rows.len(), 1);
            (rows[0].update_id.clone(), rows[0].answer.clone())
        };
        assert!(archive.save_event_answer(&answer("b", 20, None)).unwrap());
        assert!(
            !archive
                .save_event_answer(&answer("a", 10, Some("going")))
                .unwrap()
        );
        assert_eq!(held(), ("b".into(), None));
        assert!(
            archive
                .save_event_answer(&answer("b", 20, Some("maybe")))
                .unwrap()
        );
        // The sealed copy replayed does not close it again.
        assert!(!archive.save_event_answer(&answer("b", 21, None)).unwrap());
        assert_eq!(held(), ("b".into(), Some("maybe".into())));
        assert!(
            archive
                .save_event_answer(&answer("c", 30, Some("declined")))
                .unwrap()
        );
        assert_eq!(held(), ("c".into(), Some("declined".into())));
    }

    #[test]
    fn an_archive_without_these_tables_gains_them_and_keeps_its_messages() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("archive.db");
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            let archive = Archive::prepare(connection).unwrap();
            archive.ensure_chat("chat", "Demo").unwrap();
            archive
                .insert_message(
                    &crate::archive::tests::message("chat", "m1", 1, false),
                    None,
                )
                .unwrap();
            // As an earlier version left it.
            archive
                .connection
                .execute_batch(
                    "DROP TRIGGER delete_events; DROP TABLE events; DROP TABLE event_answers;
                     DROP TABLE pix_key; DROP TABLE identities; DROP TABLE scam_dismissed;",
                )
                .unwrap();
        }
        let archive = Archive::prepare(rusqlite::Connection::open(&path).unwrap()).unwrap();
        assert!(archive.message("chat", "m1").unwrap().is_some());
        archive.save_event("chat", "m1", "guest", &[7; 32]).unwrap();
        assert!(archive.event_key("chat", "m1").unwrap().is_some());
        assert_eq!(archive.pix_key().unwrap(), None);
        for table in ["identities", "scam_dismissed"] {
            let rows: i64 = archive
                .connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(rows, 0, "{table}");
        }
    }
}
