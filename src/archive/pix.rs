//! The account's own Pix key: at most one, in the encrypted archive only.

use super::{Archive, Result};
use crate::pix::{PixKey, PixKind};
use rusqlite::{OptionalExtension, params};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS pix_key (
    slot INTEGER PRIMARY KEY CHECK (slot = 1),
    kind TEXT NOT NULL, key TEXT NOT NULL, name TEXT NOT NULL
);
";

impl Archive {
    pub fn pix_key(&self) -> Result<Option<PixKey>> {
        let row: Option<(String, String, String)> = self
            .connection
            .query_row("SELECT kind, key, name FROM pix_key", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        // A kind a later version wrote reads as no key rather than a wrong one.
        Ok(row.and_then(|(kind, key, name)| {
            Some(PixKey {
                kind: PixKind::from_code(&kind)?,
                key,
                name,
            })
        }))
    }

    pub fn save_pix_key(&self, key: &PixKey) -> Result<()> {
        self.connection.execute(
            "INSERT OR REPLACE INTO pix_key (slot, kind, key, name) VALUES (1, ?1, ?2, ?3)",
            params![key.kind.code(), key.key, key.name],
        )?;
        Ok(())
    }

    pub fn delete_pix_key(&self) -> Result<()> {
        self.connection.execute("DELETE FROM pix_key", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> PixKey {
        PixKey {
            kind: PixKind::Random,
            key: "123e4567-e89b-12d3-a456-426614174000".into(),
            name: name.into(),
        }
    }

    #[test]
    fn one_key_is_kept_replaced_deleted_and_forgotten_on_unlinking() {
        let archive = Archive::in_memory().unwrap();
        assert_eq!(archive.pix_key().unwrap(), None);
        archive.save_pix_key(&key("Ana")).unwrap();
        archive.save_pix_key(&key("Bia")).unwrap();
        assert_eq!(archive.pix_key().unwrap(), Some(key("Bia")));
        archive.delete_pix_key().unwrap();
        assert_eq!(archive.pix_key().unwrap(), None);
        archive.save_pix_key(&key("Ana")).unwrap();
        archive.clear().unwrap();
        assert_eq!(archive.pix_key().unwrap(), None);
    }
}
