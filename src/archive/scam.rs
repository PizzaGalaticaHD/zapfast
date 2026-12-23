//! What a scam warning needs from the archive: whether the reader ever
//! answered, and the conversations whose warning they dismissed.

use rusqlite::Connection;

use super::{Archive, Result, params};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS scam_dismissed (
    chat TEXT PRIMARY KEY
);
";

impl Archive {
    /// Whether anything in `chat` came from us, which makes the person no
    /// stranger. A disappearing-timer notice is not an answer.
    pub fn has_answered(&self, chat: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM messages
                 WHERE chat = ?1 AND from_me = 1 AND id NOT LIKE 'zapfast-timer-%')",
            params![chat],
            |row| row.get(0),
        )
    }

    pub fn dismiss_scam_warning(&self, chat: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR IGNORE INTO scam_dismissed (chat) VALUES (?1)",
            params![chat],
        )?;
        Ok(())
    }

    pub fn scam_warning_dismissed(&self, chat: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM scam_dismissed WHERE chat = ?1)",
            params![chat],
            |row| row.get(0),
        )
    }

    /// Follows a privacy id to the number it belongs to.
    pub(super) fn move_scam_dismissal(connection: &Connection, from: &str, to: &str) -> Result<()> {
        connection.execute(
            "INSERT OR IGNORE INTO scam_dismissed (chat)
                 SELECT ?2 FROM scam_dismissed WHERE chat = ?1",
            params![from, to],
        )?;
        connection.execute("DELETE FROM scam_dismissed WHERE chat = ?1", params![from])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dismissal_follows_the_person_to_their_number() {
        let archive = Archive::in_memory().unwrap();
        archive.dismiss_scam_warning("77@lid").unwrap();
        archive.put_lid("77", "15550100077").unwrap();
        assert!(!archive.scam_warning_dismissed("77@lid").unwrap());
        assert!(
            archive
                .scam_warning_dismissed("15550100077@s.whatsapp.net")
                .unwrap()
        );
        archive.clear().unwrap();
        assert!(
            !archive
                .scam_warning_dismissed("15550100077@s.whatsapp.net")
                .unwrap()
        );
    }
}
