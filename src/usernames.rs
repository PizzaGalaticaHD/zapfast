//! WhatsApp usernames, and the numbers people chose to hide behind them.
//!
//! Someone with a username can keep their number from people who do not have
//! it yet. The phone and the groups we share say who has a username and whose
//! number is ours to see; the worker files that per person as an
//! [`Identity`], and every place that would print a number asks here first.
//! A number stays out of sight when its owner has a username, or hid it
//! outright, and nothing says it was disclosed to us.

use std::collections::HashMap;

use crate::app::App;
use crate::backend::Command;
use crate::model::{Action, ChatId, Dialog};

/// The shortest and longest username WhatsApp accepts.
const LENGTH: std::ops::RangeInclusive<usize> = 3..=35;

/// Whether a person's number is ours to see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disclosure {
    /// WhatsApp named the number to us, or the reader typed it.
    Shown,
    /// Its owner keeps it from us.
    Hidden,
}

/// What is known about how one person wants to be named.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    /// The username, without the `@`.
    pub username: Option<String>,
    /// `None` until something says either way.
    pub number: Option<Disclosure>,
}

/// Every known identity of one account, by chat id.
pub type Identities = HashMap<ChatId, Identity>;

impl Identity {
    /// Joins what was filed under a person's privacy id (`self`) with what
    /// was filed under their number, once both are known to be one person.
    pub fn joined(self, other: Self) -> Self {
        let number = match (self.number, other.number) {
            (Some(Disclosure::Hidden), _) | (_, Some(Disclosure::Hidden)) => {
                Some(Disclosure::Hidden)
            }
            (known, None) => known,
            (_, known) => known,
        };
        Self {
            username: self.username.or(other.username),
            number,
        }
    }

    /// Whether the number stays out of sight for someone who is not saved.
    pub fn withholds_number(&self) -> bool {
        match self.number {
            Some(Disclosure::Shown) => false,
            Some(Disclosure::Hidden) => true,
            None => self.username.is_some(),
        }
    }
}

/// One thing learned about a person. `None` leaves what is known alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// `Some(None)` says the username was removed.
    pub username: Option<Option<String>>,
    pub number: Option<Disclosure>,
}

/// A username as WhatsApp sent it, without the `@`; `None` when it is empty
/// or holds anything a username cannot, such as a control character that
/// would disguise it.
pub fn clean(name: &str) -> Option<String> {
    let name = name.trim();
    let name = name.strip_prefix('@').unwrap_or(name);
    (!name.is_empty()
        && name.len() <= *LENGTH.end()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_')))
    .then(|| name.to_owned())
}

/// The username in a search that starts with `@`, once it could be one.
pub fn typed(search: &str) -> Option<String> {
    let name = search.trim().strip_prefix('@')?;
    clean(name).filter(|name| LENGTH.contains(&name.len()))
}

/// The number key someone may protect their username with. It is a secret the
/// other person shared, so it never reaches a log through `Debug`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Key(pub String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(hidden)")
    }
}

/// What WhatsApp said about a username.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Found(ChatId),
    NotFound,
    /// The person protects their username with a key: none, or a wrong one,
    /// was sent.
    KeyRequired,
    /// The question did not get through, or WhatsApp refused it.
    Failed,
}

/// Where a lookup stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Searching,
    NotFound,
    /// `wrong` once a key was tried.
    KeyRequired {
        wrong: bool,
    },
    Failed,
}

/// The username being looked up in the New chat dialog.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub request: u64,
    pub username: String,
    /// The key being typed, once WhatsApp asks for one.
    pub key: Key,
    /// Whether the question out now carries the key.
    pub sent_key: bool,
    pub state: State,
}

impl App {
    /// `id`'s username as it is shown, with the `@`.
    pub fn username(&self, id: &str) -> Option<String> {
        self.identities
            .get(id)?
            .username
            .as_ref()
            .map(|name| format!("@{name}"))
    }

    /// Whether `id`'s number must not be shown, searched, or copied.
    pub fn number_withheld(&self, id: &str) -> bool {
        self.identities
            .get(id)
            .is_some_and(Identity::withholds_number)
            && !self.is_saved_contact(id)
            && self.me.as_deref() != Some(id)
    }

    /// The digits of `id`'s number, when they are ours to see.
    pub fn visible_digits<'a>(&self, id: &'a str) -> Option<&'a str> {
        crate::model::phone_of(id).filter(|_| !self.number_withheld(id))
    }

    /// `id`'s number as it is shown, when it is ours to see.
    pub fn visible_phone(&self, id: &str) -> Option<String> {
        self.visible_digits(id).map(crate::util::phone)
    }

    /// The line under a person shown as `name`: their username unless it is
    /// that name already, else their number.
    pub fn identity_detail(&self, id: &str, name: &str) -> Option<String> {
        self.username(id)
            .filter(|username| username != name)
            .or_else(|| self.visible_phone(id))
    }

    /// Whether `needle`, a `search_key`, is part of `id`'s username or of the
    /// number we may see.
    pub fn identity_matches(&self, id: &str, needle: &str) -> bool {
        let name = needle.trim_start_matches('@');
        (!name.is_empty()
            && self
                .identities
                .get(id)
                .and_then(|identity| identity.username.as_deref())
                .is_some_and(|username| crate::util::search_key(username).contains(name)))
            || (!needle.is_empty()
                && self
                    .visible_digits(id)
                    .is_some_and(|digits| digits.contains(needle)))
    }

    /// The username beside a group sender's name, for someone not saved whose
    /// name is their profile's: the profile name alone could be anyone's.
    pub fn sender_detail(&self, id: &str, name: &str) -> Option<String> {
        self.username(id).filter(|username| {
            username != name && !self.is_saved_contact(id) && self.me.as_deref() != Some(id)
        })
    }
}

impl App {
    pub(crate) fn find_username(&mut self, username: String, key: Option<Key>) {
        let key = key.filter(|key| !key.0.is_empty());
        self.username_sequence = self.username_sequence.wrapping_add(1);
        let request = self.username_sequence;
        self.username_lookup = Some(Lookup {
            request,
            username: username.clone(),
            key: key.clone().unwrap_or_default(),
            sent_key: key.is_some(),
            state: State::Searching,
        });
        self.backend.send(Command::FindUsername {
            request,
            username,
            key,
        });
    }

    /// Opens the person found, while the dialog that asked is still open.
    pub(crate) fn username_answered(&mut self, request: u64, answer: Answer, live: bool) {
        let Some(lookup) = self
            .username_lookup
            .as_mut()
            .filter(|lookup| lookup.request == request)
        else {
            return;
        };
        lookup.state = match answer {
            Answer::NotFound => State::NotFound,
            Answer::Failed => State::Failed,
            Answer::KeyRequired => {
                lookup.key = Key::default();
                State::KeyRequired {
                    wrong: lookup.sent_key,
                }
            }
            Answer::Found(id) => {
                let asked = typed(&self.new_chat_search);
                let current = self
                    .username_lookup
                    .take()
                    .is_some_and(|lookup| asked.as_ref() == Some(&lookup.username));
                if live && current && self.dialog == Some(Dialog::NewChat) {
                    let name = self.display_name(&id);
                    self.actions.push(Action::StartChat {
                        id,
                        name,
                        dismiss_dialog: true,
                    });
                }
                return;
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_lose_the_sign_and_disguises_are_refused() {
        assert_eq!(clean("@ana.lima").as_deref(), Some("ana.lima"));
        assert_eq!(clean(" ana_9 ").as_deref(), Some("ana_9"));
        for refused in ["", "@", "ana lima", "ana\u{202e}amil", "аna", "@@ana"] {
            assert_eq!(clean(refused), None, "{refused:?}");
        }
        assert_eq!(clean(&"a".repeat(36)), None);
    }

    #[test]
    fn only_a_search_that_starts_with_the_sign_is_a_username() {
        assert_eq!(typed("@ana").as_deref(), Some("ana"));
        for text in ["ana", "@an", "@", "@ana lima"] {
            assert_eq!(typed(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_username_withholds_the_number_until_it_is_disclosed() {
        let named = |number| Identity {
            username: Some("ana".into()),
            number,
        };
        assert!(named(None).withholds_number());
        assert!(!named(Some(Disclosure::Shown)).withholds_number());
        assert!(named(Some(Disclosure::Hidden)).withholds_number());
        assert!(!Identity::default().withholds_number());
        // Hidden on either side stays hidden once both are one person.
        let joined = named(Some(Disclosure::Hidden)).joined(Identity {
            username: None,
            number: Some(Disclosure::Shown),
        });
        assert_eq!(joined.username.as_deref(), Some("ana"));
        assert!(joined.withholds_number());
    }

    #[test]
    fn a_key_never_reaches_a_log() {
        assert!(!format!("{:?}", Key("4821".into())).contains("4821"));
    }

    const ANA: &str = "15550100077@s.whatsapp.net";
    const DIGITS: &str = "15550100077";

    fn app() -> App {
        let root = std::env::temp_dir().join(format!("zapfast-usernames-{}", std::process::id()));
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(&root),
            crate::settings::Settings::default(),
        );
        app.me = Some("15550001111@s.whatsapp.net".into());
        app
    }

    fn know(app: &mut App, username: Option<&str>, number: Option<Disclosure>) {
        app.identities.insert(
            ANA.into(),
            Identity {
                username: username.map(str::to_owned),
                number,
            },
        );
    }

    #[test]
    fn a_contact_card_never_gives_away_a_hidden_number() {
        let mut app = app();
        app.chats = vec![crate::model::Chat::new(ANA.into(), "Ana".into())];
        let offered = |app: &App| {
            crate::ui::dialogs::shareable_contacts(app, "")
                .iter()
                .any(|contact| contact.id == ANA)
        };
        assert!(offered(&app));
        know(&mut app, Some("ana.lima"), Some(Disclosure::Hidden));
        assert!(!offered(&app));
        know(&mut app, Some("ana.lima"), Some(Disclosure::Shown));
        assert!(offered(&app));
    }

    #[test]
    fn a_username_stands_where_the_number_would() {
        let mut app = app();
        know(&mut app, Some("ana.lima"), None);
        // The name the chat was filed under is the number, grouped.
        let chat = crate::model::Chat::new(ANA.into(), crate::util::phone(DIGITS));
        assert_eq!(app.chat_title(&chat), "@ana.lima");
        // An old quote carries the number it was filed with.
        let hint = crate::util::phone(DIGITS);
        assert_eq!(app.display_name_or(ANA, Some(&hint)), "@ana.lima");
        assert_eq!(app.display_name_or(ANA, Some("@ana.lima")), "@ana.lima");
        // A profile name keeps its tilde, with the username beside it.
        assert_eq!(app.display_name_or(ANA, Some("Ana")), "~Ana");
        assert_eq!(app.sender_detail(ANA, "~Ana").as_deref(), Some("@ana.lima"));
        assert_eq!(app.sender_detail(ANA, "@ana.lima"), None);
    }

    #[test]
    fn a_withheld_number_is_neither_shown_nor_searched() {
        let mut app = app();
        for username in [Some("ana.lima"), None] {
            know(&mut app, username, Some(Disclosure::Hidden));
            assert_eq!(app.visible_digits(ANA), None);
            assert_eq!(app.visible_phone(ANA), None);
            assert!(!app.identity_matches(ANA, "5550100"));
            let shown = [
                app.display_name(ANA),
                app.mention_name(ANA),
                app.resolve_mention_tokens(&format!("@{DIGITS} oi")),
                app.identity_detail(ANA, "~Ana").unwrap_or_default(),
            ];
            for text in shown {
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                assert!(!digits.contains("5550100"), "{text}");
            }
        }
        know(&mut app, Some("ana.lima"), None);
        assert!(app.identity_matches(ANA, "@ana"));
        assert!(app.identity_matches(ANA, "lima"));
    }

    #[test]
    fn a_saved_or_disclosed_number_stays_in_view() {
        let mut app = app();
        know(&mut app, Some("ana.lima"), Some(Disclosure::Shown));
        assert_eq!(app.visible_digits(ANA), Some(DIGITS));
        know(&mut app, Some("ana.lima"), None);
        assert_eq!(app.visible_digits(ANA), None);
        app.contacts.insert(
            ANA.into(),
            crate::model::Contact {
                id: ANA.into(),
                full_name: Some("Ana Lima".into()),
                ..Default::default()
            },
        );
        assert_eq!(app.visible_digits(ANA), Some(DIGITS));
        assert_eq!(app.display_name(ANA), "Ana Lima");
    }

    #[test]
    fn a_mention_of_a_username_has_one_sign() {
        let mut app = app();
        know(&mut app, Some("ana.lima"), None);
        assert_eq!(app.mention_name(ANA), "ana.lima");
        assert_eq!(
            app.resolve_mention_tokens(&format!("@{DIGITS} oi")),
            "@ana.lima oi"
        );
    }

    #[test]
    fn a_profile_name_cannot_pass_for_a_username() {
        let mut app = app();
        app.contacts.insert(
            ANA.into(),
            crate::model::Contact {
                id: ANA.into(),
                push_name: Some("@banco".into()),
                ..Default::default()
            },
        );
        assert_eq!(app.display_name(ANA), "~@banco");
    }

    #[test]
    fn a_lookup_opens_the_person_only_while_its_dialog_waits() {
        let mut app = app();
        app.dialog = Some(Dialog::NewChat);
        app.new_chat_search = "@ana.lima".into();
        app.find_username("ana.lima".into(), None);
        let request = app.username_lookup.as_ref().unwrap().request;
        app.username_answered(request, Answer::KeyRequired, true);
        let state = |app: &App| app.username_lookup.as_ref().map(|lookup| lookup.state);
        assert_eq!(state(&app), Some(State::KeyRequired { wrong: false }));

        app.find_username("ana.lima".into(), Some(Key("1234".into())));
        // The first question's late answer changes nothing.
        app.username_answered(request, Answer::NotFound, true);
        assert_eq!(state(&app), Some(State::Searching));
        app.username_answered(request + 1, Answer::KeyRequired, true);
        assert_eq!(state(&app), Some(State::KeyRequired { wrong: true }));

        app.find_username("ana.lima".into(), Some(Key("4821".into())));
        app.username_answered(request + 2, Answer::Found(ANA.into()), true);
        assert!(app.username_lookup.is_none());
        assert!(matches!(
            app.actions.last(),
            Some(Action::StartChat { id, .. }) if id == ANA
        ));

        app.actions.clear();
        app.find_username("ana.lima".into(), None);
        app.dialog = None;
        app.username_answered(request + 3, Answer::Found(ANA.into()), true);
        assert!(app.actions.is_empty(), "nothing opens behind the reader");
    }
}
