//! What the plus menu beside the message field sends beyond text and files:
//! contact cards, events and the reader's Pix key, with the state of their
//! dialogs. `app::sharing` applies the actions, `backend::worker::sharing` and
//! `backend::worker::events` do the work.

use std::collections::HashSet;

use crate::event_card::{EventAnswer, EventDraft, EventPlan};
use crate::model::ChatId;
use crate::pix::{PixDraft, PixKey};

/// The most contacts one message carries.
pub const CONTACT_LIMIT: usize = 20;

/// What a filtered file picker offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachFilter {
    /// Photos and videos that go as such, never as documents.
    Media,
    /// Music and recordings that play inside the chat.
    Audio,
}

impl AttachFilter {
    /// The extensions WhatsApp takes as this kind. Any other file would go as
    /// a document, which is another item of the menu.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Media => &["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "mp4"],
            Self::Audio => &["mp3", "m4a", "aac", "amr", "ogg"],
        }
    }

    pub fn takes(self, path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                self.extensions()
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(extension))
            })
    }
}

/// One person on a contact card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContactCard {
    /// The contact's id, a phone-number address.
    pub contact: ChatId,
    /// The name the card shows: how the contact is named here.
    pub name: String,
}

/// What a dialog or a bubble asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum ShareAction {
    /// Opens the file picker for one kind of file.
    PickOnly(AttachFilter),
    SendContacts {
        chat: ChatId,
        contacts: Vec<ContactCard>,
    },
    CreateEvent {
        chat: ChatId,
        plan: EventPlan,
    },
    AnswerEvent {
        chat: ChatId,
        message: String,
        answer: EventAnswer,
    },
    /// Tells everyone an event of ours is off. Confirmed in a dialog first.
    CancelEvent {
        chat: ChatId,
        message: String,
    },
    SavePix(PixKey),
    DeletePix,
    /// Sends the saved key as text.
    SendPix {
        chat: ChatId,
    },
}

impl ShareAction {
    /// The chat something is sent to, checked against the blocked contacts.
    pub fn destination(&self) -> Option<&str> {
        match self {
            Self::SendContacts { chat, .. }
            | Self::CreateEvent { chat, .. }
            | Self::AnswerEvent { chat, .. }
            | Self::CancelEvent { chat, .. }
            | Self::SendPix { chat } => Some(chat),
            Self::PickOnly(_) | Self::SavePix(_) | Self::DeletePix => None,
        }
    }
}

/// An event WhatsApp accepted, with what later answers are opened with.
pub struct SentEvent {
    pub id: String,
    pub creator: String,
    pub secret: Vec<u8>,
    pub link: Option<String>,
    pub recipients: Vec<String>,
}

/// The secret stays out of debug prints.
impl std::fmt::Debug for SentEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SentEvent").finish_non_exhaustive()
    }
}

/// What the window asks of its account's worker, and what the worker's own
/// tasks answer with.
#[derive(Debug)]
pub enum ShareCommand {
    PickOnly {
        chat: ChatId,
        filter: AttachFilter,
    },
    SendContacts {
        chat: ChatId,
        contacts: Vec<ContactCard>,
    },
    CreateEvent {
        chat: ChatId,
        plan: EventPlan,
    },
    /// Internal: how sending an event ended.
    EventSent {
        chat: ChatId,
        plan: EventPlan,
        session: u64,
        result: Result<SentEvent, String>,
    },
    AnswerEvent {
        chat: ChatId,
        message: String,
        answer: EventAnswer,
    },
    /// Internal: how sending an answer ended, with the answer's own id.
    EventAnswered {
        chat: ChatId,
        message: String,
        answer: EventAnswer,
        session: u64,
        result: Result<String, String>,
    },
    CancelEvent {
        chat: ChatId,
        message: String,
    },
    /// Internal: how sending a cancellation ended, with the edit's own id.
    EventCanceled {
        chat: ChatId,
        message: String,
        session: u64,
        result: Result<String, String>,
    },
    LoadPix,
    SavePix(PixKey),
    DeletePix,
}

impl ShareCommand {
    /// The chat a new message goes to, which must take messages.
    pub fn destination(&self) -> Option<&ChatId> {
        match self {
            Self::SendContacts { chat, .. }
            | Self::CreateEvent { chat, .. }
            | Self::CancelEvent { chat, .. } => Some(chat),
            _ => None,
        }
    }
}

/// What the worker tells the window.
#[derive(Debug)]
pub enum ShareEvent {
    /// Sending an event ended, with why when it was refused.
    EventCreated { chat: ChatId, error: Option<String> },
    /// An answer or a cancellation ended.
    EventSettled {
        chat: ChatId,
        message: String,
        error: Option<String>,
    },
    /// The saved key, or that there is none.
    Pix(Option<PixKey>),
}

/// The state of these dialogs, one per account like the chats they send to.
#[derive(Default)]
pub struct ShareState {
    /// What the reader typed to find a contact to send.
    pub contact_search: String,
    /// The people picked for the card, in the order picked.
    pub contacts: Vec<ContactCard>,
    /// The picked people are shown for a last look before sending.
    pub contacts_ready: bool,
    pub event: EventDraft,
    pub event_sending: bool,
    /// Events whose answer or cancellation is on its way.
    pub event_busy: HashSet<(ChatId, String)>,
    /// `None` until the archive answers; then the key it holds, if any.
    pub pix: Option<Option<PixKey>>,
    /// The key's form, while one is written or changed.
    pub pix_draft: Option<PixDraft>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filtered_picker_takes_only_its_kind() {
        let takes = |filter: AttachFilter, name: &str| filter.takes(std::path::Path::new(name));
        assert!(takes(AttachFilter::Media, "photo.JPG"));
        assert!(takes(AttachFilter::Media, "clip.mp4"));
        assert!(!takes(AttachFilter::Media, "clip.mkv"));
        assert!(!takes(AttachFilter::Media, "song.mp3"));
        assert!(takes(AttachFilter::Audio, "song.MP3"));
        assert!(!takes(AttachFilter::Audio, "song.flac"));
        assert!(!takes(AttachFilter::Audio, "report"));
    }
}
