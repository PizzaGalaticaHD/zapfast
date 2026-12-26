//! Labels shared with the phone.
//!
//! The phone's labels (WhatsApp Business) or lists (WhatsApp) live in one
//! collection the library keeps a verified copy of. A change made here marks
//! what it touched in `label_changes`; reading the phone's copy then takes the
//! phone's side for everything unmarked, and sends ours for what is marked
//! and still differs. A mark goes once the phone's copy agrees.

use rusqlite::params;

use super::labels::{DEFAULT_COLOR, clean_color};
use super::{Archive, Result};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS label_changes (
    kind TEXT NOT NULL,
    label TEXT NOT NULL,
    chat TEXT NOT NULL DEFAULT '',
    attempts INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (kind, label, chat)
);
";

/// A label's name or colour changed, by its id here.
const EDIT: &str = "edit";
/// A label was deleted, by the phone's id: the one here is gone.
const DELETE: &str = "delete";
/// A label was put on a chat or taken off, by its id here.
const CHAT: &str = "chat";

/// Times a change the server took is sent again while the phone's copy still
/// disagrees, before the phone's side is kept.
const ATTEMPTS: i64 = 3;
/// Longest name taken from the phone, in characters.
const PHONE_NAME_LIMIT: usize = 100;

/// WhatsApp's label colours, by the index the phone stores.
const PALETTE: [&str; 20] = [
    "#ff9485", "#64c4ff", "#ffd429", "#dfaef0", "#99b6c1", "#55ccb3", "#ff9dff", "#d3a91d",
    "#6d7cce", "#d7e752", "#00d0e2", "#ffc5c7", "#93ceac", "#f74848", "#00a0f2", "#83e422",
    "#ffaf04", "#b5ebff", "#9ba6ff", "#9485cf",
];
/// Colours newer phones keep for their own AI lists.
const RESERVED: [usize; 2] = [0, 10];

/// One of the phone's labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneLabel {
    pub id: String,
    pub name: String,
    pub color: Option<i32>,
}

/// A label on one of the phone's chats: `jid` as the phone names it, `chat`
/// as this archive does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneLabelChat {
    pub label: String,
    pub chat: String,
    pub jid: String,
}

/// The phone's labels as last read.
#[derive(Clone, Debug, Default)]
pub struct PhoneLabels {
    pub labels: Vec<PhoneLabel>,
    pub chats: Vec<PhoneLabelChat>,
    /// The highest number any label uses, hidden system lists included.
    pub highest_id: i64,
}

/// One change to send to the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LabelChange {
    Write {
        label: String,
        phone: String,
        name: String,
        color: i32,
    },
    Delete {
        phone: String,
    },
    Chat {
        label: String,
        phone: String,
        chat: String,
        /// The phone's names for the chat when taking the label off.
        jids: Vec<String>,
        add: bool,
    },
}

/// What reading the phone's labels changed here, and what is left to send.
#[derive(Debug, Default)]
pub struct LabelsMerged {
    pub labels_changed: bool,
    pub chats: Vec<String>,
    pub send: Vec<LabelChange>,
}

struct Row {
    id: String,
    name: String,
    color: String,
    phone: Option<String>,
    seen: bool,
}

fn channels(hex: &str) -> [i32; 3] {
    let hex = hex.trim_start_matches('#');
    [0, 2, 4].map(|at| {
        hex.get(at..at + 2)
            .and_then(|pair| i32::from_str_radix(pair, 16).ok())
            .unwrap_or(0)
    })
}

/// The phone's colour closest to `hex`.
fn nearest(hex: &str) -> i32 {
    let ours = channels(hex);
    (0..PALETTE.len())
        .filter(|index| !RESERVED.contains(index))
        .min_by_key(|index| {
            let theirs = channels(PALETTE[*index]);
            (0..3).map(|at| (ours[at] - theirs[at]).pow(2)).sum::<i32>()
        })
        .unwrap_or(1) as i32
}

fn hex_of(color: Option<i32>) -> &'static str {
    color
        .and_then(|color| usize::try_from(color).ok())
        .and_then(|color| PALETTE.get(color))
        .copied()
        .unwrap_or(DEFAULT_COLOR)
}

/// Whether the colour here already stands for the phone's: the phone has
/// fewer colours, so ours is kept while it is the closest to theirs.
fn same_color(hex: &str, color: Option<i32>) -> bool {
    color.is_none() || hex == hex_of(color) || Some(nearest(hex)) == color
}

fn same_name(ours: &str, theirs: &str) -> bool {
    ours.to_lowercase() == theirs.to_lowercase()
}

impl Archive {
    fn mark(&self, kind: &str, label: &str, chat: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR REPLACE INTO label_changes (kind, label, chat, attempts)
             VALUES (?1, ?2, ?3, 0)",
            params![kind, label, chat],
        )?;
        Ok(())
    }

    pub(super) fn mark_label_edited(&self, label: &str) -> Result<()> {
        self.mark(EDIT, label, "")
    }

    pub(super) fn mark_label_chat(&self, label: &str, chat: &str) -> Result<()> {
        self.mark(CHAT, label, chat)
    }

    /// Marks a label about to be deleted, when the phone has it.
    pub(super) fn mark_label_deleted(&self, label: &str) -> Result<()> {
        self.connection.execute(
            "INSERT OR REPLACE INTO label_changes (kind, label, chat, attempts)
             SELECT ?2, phone_id, '', 0 FROM local_labels
             WHERE id = ?1 AND phone_id IS NOT NULL",
            params![label, DELETE],
        )?;
        self.forget_label_changes(label)
    }

    fn forget_label_changes(&self, label: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM label_changes WHERE label = ?1 AND kind IN (?2, ?3)",
            params![label, EDIT, CHAT],
        )?;
        Ok(())
    }

    fn settle(&self, kind: &str, label: &str, chat: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM label_changes WHERE kind = ?1 AND label = ?2 AND chat = ?3",
            params![kind, label, chat],
        )?;
        Ok(())
    }

    fn marked(&self, kind: &str, label: &str, chat: &str) -> Result<bool> {
        self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM label_changes
             WHERE kind = ?1 AND label = ?2 AND chat = ?3)",
            params![kind, label, chat],
            |row| row.get(0),
        )
    }

    fn marks(&self, kind: &str) -> Result<Vec<(String, String)>> {
        self.connection
            .prepare("SELECT label, chat FROM label_changes WHERE kind = ?1 ORDER BY rowid")?
            .query_map(params![kind], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    fn label_rows(&self) -> Result<Vec<Row>> {
        self.connection
            .prepare(
                "SELECT id, name, color, phone_id, phone_seen FROM local_labels
                 ORDER BY created_at ASC, rowid ASC",
            )?
            .query_map([], |row| {
                Ok(Row {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    color: row.get(2)?,
                    phone: row.get(3)?,
                    seen: row.get(4)?,
                })
            })?
            .collect()
    }

    /// Takes the phone's labels in, keeping changes made here that the phone
    /// does not have yet, and lists those for sending.
    pub fn merge_phone_labels(&self, phone: &PhoneLabels, now: i64) -> Result<LabelsMerged> {
        let transaction = super::Batch::begin(&self.connection)?;
        let mut merged = LabelsMerged::default();
        // Labels made before they were shared carry no marks.
        self.connection.execute_batch(
            "INSERT OR IGNORE INTO label_changes (kind, label)
                 SELECT 'edit', id FROM local_labels WHERE phone_id IS NULL;
             INSERT OR IGNORE INTO label_changes (kind, label, chat)
                 SELECT 'chat', local_chat_labels.label, local_chat_labels.chat
                 FROM local_chat_labels JOIN local_labels
                     ON local_labels.id = local_chat_labels.label
                 WHERE phone_id IS NULL;",
        )?;
        self.connection.execute(
            "DELETE FROM label_changes WHERE attempts >= ?1",
            params![ATTEMPTS],
        )?;

        for (id, _) in self.marks(DELETE)? {
            if phone.labels.iter().any(|label| label.id == id) {
                merged.send.push(LabelChange::Delete { phone: id });
            } else {
                self.settle(DELETE, &id, "")?;
            }
        }
        let deleting = |id: &str| {
            merged_deletes(&merged.send)
                .iter()
                .any(|deleted| *deleted == id)
        };
        let listed: Vec<&PhoneLabel> = phone
            .labels
            .iter()
            .filter(|label| !label.name.trim().is_empty() && !deleting(&label.id))
            .collect();

        // Labels deleted on the phone. One it never showed is only unsent.
        for row in self.label_rows()? {
            let gone = row
                .phone
                .as_ref()
                .is_some_and(|id| !phone.labels.iter().any(|label| label.id == *id));
            if gone && row.seen {
                merged.chats.extend(self.label_chats(&row.id)?);
                self.connection.execute(
                    "DELETE FROM local_chat_labels WHERE label = ?1",
                    params![row.id],
                )?;
                self.connection
                    .execute("DELETE FROM local_labels WHERE id = ?1", params![row.id])?;
                self.forget_label_changes(&row.id)?;
                merged.labels_changed = true;
            }
        }

        for theirs in listed {
            let name: String = theirs.name.trim().chars().take(PHONE_NAME_LIMIT).collect();
            let mut rows = self.label_rows()?;
            let known = rows
                .iter()
                .position(|row| row.phone.as_deref() == Some(theirs.id.as_str()));
            let row = match known {
                Some(at) => rows.swap_remove(at),
                None => {
                    // The same name made on both sides is one label.
                    let twin = rows
                        .iter()
                        .find(|row| row.phone.is_none() && same_name(&row.name, &name));
                    let id = match twin {
                        Some(row) => row.id.clone(),
                        None => {
                            let id = format!("phone-{}", theirs.id);
                            self.connection.execute(
                                "INSERT OR IGNORE INTO local_labels (id, name, color, created_at)
                                 VALUES (?1, ?2, ?3, ?4)",
                                params![id, name, hex_of(theirs.color), now],
                            )?;
                            id
                        }
                    };
                    self.connection.execute(
                        "UPDATE local_labels SET phone_id = ?2, name = ?3 WHERE id = ?1",
                        params![id, theirs.id, name],
                    )?;
                    self.settle(EDIT, &id, "")?;
                    merged.labels_changed = true;
                    self.label_rows()?
                        .into_iter()
                        .find(|row| row.id == id)
                        .ok_or(rusqlite::Error::QueryReturnedNoRows)?
                }
            };
            self.connection.execute(
                "UPDATE local_labels SET phone_seen = 1 WHERE id = ?1",
                params![row.id],
            )?;
            if row.name == name && same_color(&row.color, theirs.color) {
                self.settle(EDIT, &row.id, "")?;
            } else if self.marked(EDIT, &row.id, "")? {
                merged.send.push(LabelChange::Write {
                    label: row.id.clone(),
                    phone: theirs.id.clone(),
                    name: row.name.clone(),
                    color: match theirs.color {
                        Some(color) if same_color(&row.color, theirs.color) => color,
                        _ => nearest(&row.color),
                    },
                });
            } else {
                let color = if same_color(&row.color, theirs.color) {
                    row.color.clone()
                } else {
                    clean_color(hex_of(theirs.color))
                };
                self.connection.execute(
                    "UPDATE local_labels SET name = ?2, color = ?3 WHERE id = ?1",
                    params![row.id, name, color],
                )?;
                merged.labels_changed = true;
            }
            self.merge_label_chats(&row.id, &theirs.id, phone, &mut merged)?;
        }

        // Labels the phone does not have yet.
        let mut next = phone.highest_id.max(0);
        for row in self.label_rows()? {
            let number = row.phone.and_then(|id| id.parse::<i64>().ok());
            next = next.max(number.unwrap_or(0));
        }
        for row in self.label_rows()? {
            if row.seen || !self.marked(EDIT, &row.id, "")? {
                continue;
            }
            let id = match row.phone {
                Some(id) => id,
                None => {
                    next += 1;
                    self.connection.execute(
                        "UPDATE local_labels SET phone_id = ?2 WHERE id = ?1",
                        params![row.id, next.to_string()],
                    )?;
                    next.to_string()
                }
            };
            merged.send.push(LabelChange::Write {
                label: row.id,
                phone: id,
                name: row.name,
                color: nearest(&row.color),
            });
        }
        transaction.commit()?;
        merged.chats.sort();
        merged.chats.dedup();
        Ok(merged)
    }

    fn label_chats(&self, label: &str) -> Result<Vec<String>> {
        self.connection
            .prepare("SELECT chat FROM local_chat_labels WHERE label = ?1")?
            .query_map(params![label], |row| row.get(0))?
            .collect()
    }

    fn merge_label_chats(
        &self,
        label: &str,
        phone_id: &str,
        phone: &PhoneLabels,
        merged: &mut LabelsMerged,
    ) -> Result<()> {
        let ours = self.label_chats(label)?;
        let theirs: Vec<&PhoneLabelChat> = phone
            .chats
            .iter()
            .filter(|entry| entry.label == phone_id)
            .collect();
        let mut chats: Vec<&str> = theirs.iter().map(|entry| entry.chat.as_str()).collect();
        chats.extend(ours.iter().map(String::as_str));
        let marks = self.marks(CHAT)?;
        let marked: Vec<&str> = marks
            .iter()
            .filter(|(marked, _)| marked == label)
            .map(|(_, chat)| chat.as_str())
            .collect();
        chats.extend(&marked);
        chats.sort_unstable();
        chats.dedup();
        for chat in chats {
            let here = ours.iter().any(|ours| ours == chat);
            let there = theirs.iter().any(|entry| entry.chat == chat);
            if here == there {
                self.settle(CHAT, label, chat)?;
            } else if marked.contains(&chat) {
                merged.send.push(LabelChange::Chat {
                    label: label.to_owned(),
                    phone: phone_id.to_owned(),
                    chat: chat.to_owned(),
                    jids: theirs
                        .iter()
                        .filter(|entry| entry.chat == chat)
                        .map(|entry| entry.jid.clone())
                        .collect(),
                    add: here,
                });
            } else {
                let sql = if there {
                    "INSERT OR IGNORE INTO local_chat_labels (label, chat) VALUES (?1, ?2)"
                } else {
                    "DELETE FROM local_chat_labels WHERE label = ?1 AND chat = ?2"
                };
                self.connection.execute(sql, params![label, chat])?;
                merged.chats.push(chat.to_owned());
            }
        }
        Ok(())
    }

    /// Counts changes the server took. Each keeps its mark until the phone's
    /// copy shows it.
    pub fn label_changes_sent(&self, changes: &[LabelChange]) -> Result<()> {
        for change in changes {
            let (kind, label, chat) = match change {
                LabelChange::Write { label, .. } => (EDIT, label, ""),
                LabelChange::Delete { phone } => (DELETE, phone, ""),
                LabelChange::Chat { label, chat, .. } => (CHAT, label, chat.as_str()),
            };
            self.connection.execute(
                "UPDATE label_changes SET attempts = attempts + 1
                 WHERE kind = ?1 AND label = ?2 AND chat = ?3",
                params![kind, label, chat],
            )?;
        }
        Ok(())
    }

    /// Moves unsent label changes with a chat whose phone number is learned.
    pub(super) fn move_label_changes(&self, from: &str, to: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE OR REPLACE label_changes SET chat = ?2 WHERE kind = ?3 AND chat = ?1",
            params![from, to, CHAT],
        )?;
        Ok(())
    }
}

fn merged_deletes(send: &[LabelChange]) -> Vec<&str> {
    send.iter()
        .filter_map(|change| match change {
            LabelChange::Delete { phone } => Some(phone.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: &str = "1@s.whatsapp.net";
    const BIA: &str = "2@s.whatsapp.net";

    fn phone(labels: &[(&str, &str, i32)], chats: &[(&str, &str)]) -> PhoneLabels {
        PhoneLabels {
            labels: labels
                .iter()
                .map(|(id, name, color)| PhoneLabel {
                    id: (*id).into(),
                    name: (*name).into(),
                    color: Some(*color),
                })
                .collect(),
            chats: chats
                .iter()
                .map(|(label, chat)| PhoneLabelChat {
                    label: (*label).into(),
                    chat: (*chat).into(),
                    jid: (*chat).into(),
                })
                .collect(),
            highest_id: labels
                .iter()
                .filter_map(|(id, ..)| id.parse().ok())
                .max()
                .unwrap_or(0),
        }
    }

    fn names(archive: &Archive) -> Vec<String> {
        let labels = archive.labels().unwrap();
        labels.into_iter().map(|label| label.name).collect()
    }

    fn merge(archive: &Archive, phone: &PhoneLabels) -> LabelsMerged {
        archive.merge_phone_labels(phone, 50).unwrap()
    }

    #[test]
    fn the_phone_labels_and_their_chats_arrive() {
        let archive = Archive::in_memory().unwrap();
        let read = phone(&[("4", "Clientes", 13)], &[("4", ANA)]);
        let merged = merge(&archive, &read);
        assert!(merged.labels_changed && merged.send.is_empty());
        assert_eq!(merged.chats, [ANA]);
        let label = archive.labels().unwrap().remove(0);
        assert_eq!(
            (label.name.as_str(), label.color_hex.as_str()),
            ("Clientes", "#f74848")
        );
        assert_eq!(archive.chat_labels(ANA).unwrap(), [label.id]);
        let again = merge(&archive, &read);
        assert!(!again.labels_changed && again.chats.is_empty() && again.send.is_empty());

        // Renamed, moved to another chat, then deleted on the phone.
        let merged = merge(&archive, &phone(&[("4", "VIP", 13)], &[("4", BIA)]));
        assert_eq!(merged.chats, [ANA, BIA]);
        assert_eq!(names(&archive), ["VIP"]);
        assert!(archive.chat_labels(ANA).unwrap().is_empty());
        let merged = merge(&archive, &phone(&[], &[]));
        assert!(merged.labels_changed && merged.send.is_empty());
        assert!(names(&archive).is_empty());
    }

    #[test]
    fn labels_made_here_go_to_the_phone_with_their_chats() {
        let archive = Archive::in_memory().unwrap();
        let ours = archive
            .create_label("Urgente", "#ef4444", 1)
            .unwrap()
            .unwrap();
        archive
            .set_chat_labels(ANA, std::slice::from_ref(&ours.id))
            .unwrap();
        let before = phone(&[("7", "Outra", 1)], &[]);
        let merged = merge(&archive, &before);
        assert_eq!(
            merged.send,
            [LabelChange::Write {
                label: ours.id.clone(),
                phone: "8".into(),
                name: "Urgente".into(),
                color: 13,
            }]
        );
        archive.label_changes_sent(&merged.send).unwrap();
        let merged = merge(
            &archive,
            &phone(&[("7", "Outra", 1), ("8", "Urgente", 13)], &[]),
        );
        assert_eq!(
            merged.send,
            [LabelChange::Chat {
                label: ours.id.clone(),
                phone: "8".into(),
                chat: ANA.into(),
                jids: Vec::new(),
                add: true,
            }]
        );
        assert_eq!(
            archive.chat_labels(ANA).unwrap(),
            [ours.id],
            "kept until sent"
        );
        let both = phone(&[("7", "Outra", 1), ("8", "Urgente", 13)], &[("8", ANA)]);
        assert!(merge(&archive, &both).send.is_empty());
        assert_eq!(
            archive.labels().unwrap()[0].color_hex,
            "#ef4444",
            "our shade stays"
        );
    }

    #[test]
    fn a_label_the_phone_never_shows_stays_here_and_stops_being_sent() {
        let archive = Archive::in_memory().unwrap();
        let ours = archive
            .create_label("Urgente", "#ef4444", 1)
            .unwrap()
            .unwrap();
        archive
            .set_chat_labels(ANA, std::slice::from_ref(&ours.id))
            .unwrap();
        for _ in 0..ATTEMPTS {
            let merged = merge(&archive, &phone(&[], &[]));
            assert_eq!(merged.send.len(), 1);
            archive.label_changes_sent(&merged.send).unwrap();
        }
        assert!(merge(&archive, &phone(&[], &[])).send.is_empty());
        assert_eq!(names(&archive), ["Urgente"]);
        assert_eq!(archive.chat_labels(ANA).unwrap(), [ours.id]);
    }

    #[test]
    fn the_same_name_on_both_sides_is_one_label_with_every_chat() {
        let archive = Archive::in_memory().unwrap();
        let ours = archive
            .create_label("clientes", "#22c55e", 1)
            .unwrap()
            .unwrap();
        archive
            .set_chat_labels(ANA, std::slice::from_ref(&ours.id))
            .unwrap();
        let merged = merge(&archive, &phone(&[("4", "Clientes", 13)], &[("4", BIA)]));
        assert_eq!(names(&archive), ["Clientes"]);
        assert_eq!(
            archive.chat_labels(BIA).unwrap(),
            std::slice::from_ref(&ours.id)
        );
        assert!(
            matches!(&merged.send[..], [LabelChange::Chat { chat, add: true, .. }] if chat == ANA)
        );
    }

    #[test]
    fn changes_made_here_outlive_an_older_copy_of_the_phone() {
        let archive = Archive::in_memory().unwrap();
        let read = phone(&[("4", "Clientes", 13), ("5", "Fim", 1)], &[("4", ANA)]);
        merge(&archive, &read);
        let labels = archive.labels().unwrap();
        archive
            .update_label(&labels[0].id, "VIP", "#f74848")
            .unwrap();
        archive.set_chat_labels(ANA, &[]).unwrap();
        archive.delete_label(&labels[1].id).unwrap();
        let merged = merge(&archive, &read);
        assert_eq!(names(&archive), ["VIP"]);
        assert!(archive.chat_labels(ANA).unwrap().is_empty());
        assert_eq!(
            merged.send,
            [
                LabelChange::Delete { phone: "5".into() },
                LabelChange::Write {
                    label: labels[0].id.clone(),
                    phone: "4".into(),
                    name: "VIP".into(),
                    color: 13,
                },
                LabelChange::Chat {
                    label: labels[0].id.clone(),
                    phone: "4".into(),
                    chat: ANA.into(),
                    jids: vec![ANA.into()],
                    add: false,
                },
            ]
        );
        assert!(
            merge(&archive, &phone(&[("4", "VIP", 13)], &[]))
                .send
                .is_empty()
        );
        // Settled: from here on the phone's side counts again.
        merge(&archive, &read);
        assert_eq!(names(&archive), ["Clientes", "Fim"]);
    }

    #[test]
    fn an_unsent_label_follows_the_chat_to_its_phone_number() {
        let archive = Archive::in_memory().unwrap();
        merge(&archive, &phone(&[("4", "Clientes", 13)], &[]));
        let label = archive.labels().unwrap().remove(0);
        archive.ensure_chat("9@lid", "Ana").unwrap();
        archive
            .set_chat_labels("9@lid", std::slice::from_ref(&label.id))
            .unwrap();
        assert!(archive.put_lid("9", "1").unwrap());
        let merged = merge(&archive, &phone(&[("4", "Clientes", 13)], &[]));
        assert_eq!(archive.chat_labels(ANA).unwrap(), [label.id]);
        assert!(
            matches!(&merged.send[..], [LabelChange::Chat { chat, add: true, .. }] if chat == ANA)
        );
    }

    #[test]
    fn colours_match_the_closest_one_the_phone_has() {
        assert_eq!(nearest("#f74848"), 13);
        assert!(!RESERVED.contains(&(nearest("#ff9485") as usize)));
        assert!(same_color("#ff9485", Some(0)));
        assert!(!same_color("#ff9485", Some(13)));
        assert_eq!(hex_of(Some(99)), DEFAULT_COLOR);
    }
}
