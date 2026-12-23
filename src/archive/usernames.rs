//! Usernames and whether a person's number is ours to see, by chat id.

use rusqlite::Connection;

use super::{Archive, OptionalExtension, Result, params};
use crate::usernames::{Disclosure, Identities, Identity};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS identities (
    id TEXT PRIMARY KEY,
    username TEXT,
    number_shown INTEGER
);
";

fn write(connection: &Connection, id: &str, identity: &Identity) -> Result<()> {
    if *identity == Identity::default() {
        connection.execute("DELETE FROM identities WHERE id = ?1", params![id])?;
        return Ok(());
    }
    connection.execute(
        "INSERT INTO identities (id, username, number_shown) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                username = excluded.username, number_shown = excluded.number_shown",
        params![
            id,
            identity.username,
            identity.number.map(|number| number == Disclosure::Shown)
        ],
    )?;
    Ok(())
}

fn read(row: &rusqlite::Row<'_>) -> Result<(String, Identity)> {
    Ok((
        row.get(0)?,
        Identity {
            username: row.get(1)?,
            number: row.get::<_, Option<bool>>(2)?.map(|shown| {
                if shown {
                    Disclosure::Shown
                } else {
                    Disclosure::Hidden
                }
            }),
        },
    ))
}

impl Archive {
    pub fn identities(&self) -> Result<Identities> {
        self.connection
            .prepare("SELECT id, username, number_shown FROM identities")?
            .query_map([], read)?
            .collect()
    }

    /// Files `identity` for `id`; one that says nothing is forgotten.
    pub fn put_identity(&self, id: &str, identity: &Identity) -> Result<()> {
        write(&self.connection, id, identity)
    }

    /// Moves what was filed under a privacy id to the number it belongs to.
    pub(super) fn move_identity(connection: &Connection, from: &str, to: &str) -> Result<()> {
        let one = |id: &str| {
            connection
                .query_row(
                    "SELECT id, username, number_shown FROM identities WHERE id = ?1",
                    params![id],
                    read,
                )
                .optional()
        };
        let Some((_, moved)) = one(from)? else {
            return Ok(());
        };
        let known = one(to)?.map(|(_, identity)| identity).unwrap_or_default();
        write(connection, to, &moved.joined(known))?;
        write(connection, from, &Identity::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_are_kept_and_follow_a_privacy_id_to_its_number() {
        let archive = Archive::in_memory().unwrap();
        let ana = Identity {
            username: Some("ana".into()),
            number: Some(Disclosure::Hidden),
        };
        archive.put_identity("77@lid", &ana).unwrap();
        archive.put_lid("77", "15550100077").unwrap();
        let filed = archive.identities().unwrap();
        assert_eq!(filed.get("15550100077@s.whatsapp.net"), Some(&ana));
        assert_eq!(filed.len(), 1);

        archive
            .put_identity("15550100077@s.whatsapp.net", &Identity::default())
            .unwrap();
        assert!(archive.identities().unwrap().is_empty());
    }

    #[test]
    fn unlinking_forgets_identities() {
        let archive = Archive::in_memory().unwrap();
        let ana = Identity {
            username: Some("ana".into()),
            number: None,
        };
        archive.put_identity("77@lid", &ana).unwrap();
        archive.clear().unwrap();
        assert!(archive.identities().unwrap().is_empty());
    }
}
