//! Who has a username, whose number is ours to see, and looking one up.
//!
//! Three sources say so: the accounts and conversations of a history chunk,
//! the members of a group's metadata, and the phone's address book. A
//! participant without a number there says nothing by itself; a username
//! without a disclosed number is what keeps the number out of sight (see
//! `crate::usernames::Identity`). The one exception is a person whose chat was
//! already filed under their number when their username is first heard of:
//! that number was ours before the username was.

use super::*;
use crate::usernames::{Answer, Disclosure, Identity, Key, News, clean};
use whatsapp_rust::{GroupParticipant, UsernameLookup};

/// How long WhatsApp has to answer a lookup.
const LOOKUP_PATIENCE: Duration = Duration::from_secs(30);

/// What a group's metadata says about its members' usernames and numbers.
pub(super) fn member_news(participants: &[GroupParticipant]) -> Vec<(String, News)> {
    participants
        .iter()
        .filter_map(|participant| {
            let disclosed = participant.phone_number.is_some() || participant.jid.is_pn();
            let news = News {
                username: participant.username.as_deref().and_then(clean).map(Some),
                number: disclosed.then_some(Disclosure::Shown),
            };
            (news != News::default()).then(|| (participant.jid.to_non_ad_string(), news))
        })
        .collect()
}

/// What the phone's account list says. It is the only place that says a
/// number is hidden outright, or that a username was given up.
pub(super) fn account_news(accounts: &[wa::Account]) -> Vec<(String, News)> {
    use wa::account::PnLearnState;
    accounts
        .iter()
        .filter_map(|account| {
            let lid = account.lid.as_deref().filter(|lid| !lid.is_empty())?;
            let id = if lid.contains('@') {
                lid.to_owned()
            } else {
                format!("{lid}@lid")
            };
            let username = if account.is_username_deleted == Some(true) {
                Some(None)
            } else {
                account.username.as_deref().and_then(clean).map(Some)
            };
            let number = match account.pn_learn_state {
                Some(PnLearnState::SHARED) => Some(Disclosure::Shown),
                Some(PnLearnState::HIDDEN) => Some(Disclosure::Hidden),
                _ => None,
            };
            let news = News { username, number };
            (news != News::default()).then_some((id, news))
        })
        .collect()
}

impl Worker {
    /// Files what was learned and tells the window about what changed.
    pub(super) fn learn_identities(&mut self, news: Vec<(String, News)>) {
        let mut changed = Vec::new();
        for (id, news) in news {
            let id = self.canonical_str(&id);
            if self.is_me(&id) || id == self.me() {
                continue;
            }
            let before = self.identities.get(&id).cloned().unwrap_or_default();
            let first = before == Identity::default();
            // Most members have no username, and a number nobody hides needs
            // no record.
            if first && news.number != Some(Disclosure::Hidden) && news.username.is_none() {
                continue;
            }
            let mut now = before.clone();
            if let Some(username) = news.username {
                now.username = username;
            }
            if news.number.is_some() {
                now.number = news.number;
            }
            if first
                && now.number.is_none()
                && crate::model::phone_of(&id).is_some()
                && self
                    .archive
                    .messages(&id, None, 1)
                    .is_ok_and(|rows| !rows.is_empty())
            {
                now.number = Some(Disclosure::Shown);
            }
            if now == before {
                continue;
            }
            if self.archive.put_identity(&id, &now).is_err() {
                log::warn!("could not file a username");
            }
            self.identities.insert(id.clone(), now.clone());
            changed.push((id, now));
        }
        if changed.is_empty() {
            return;
        }
        let ids: Vec<ChatId> = changed.iter().map(|(id, _)| id.clone()).collect();
        self.emit(Event::Identities(changed));
        for id in ids {
            self.refresh_chat_name(&id);
        }
    }

    /// Follows the archive once a privacy id is known to be a number, before
    /// anything is shown under that number.
    pub(super) fn rekey_identity(&mut self, lid_chat: &str, phone_chat: &str) {
        if let Some(moved) = self.identities.remove(lid_chat) {
            let known = self.identities.remove(phone_chat).unwrap_or_default();
            let identity = moved.joined(known);
            self.identities
                .insert(phone_chat.to_owned(), identity.clone());
            self.emit(Event::Identities(vec![(phone_chat.to_owned(), identity)]));
        }
    }

    /// What stands in for a name nobody gave: the username, else the number,
    /// masked as WhatsApp masks it when its owner keeps it from us.
    pub(super) fn address_label(&self, id: &str) -> Option<String> {
        let identity = self.identities.get(id);
        if let Some(username) = identity.and_then(|identity| identity.username.as_ref()) {
            return Some(format!("@{username}"));
        }
        let digits = crate::model::phone_of(id)?;
        if identity.is_some_and(Identity::withholds_number) {
            return crate::util::masked_phone(digits);
        }
        Some(crate::util::phone(digits))
    }

    /// Asks WhatsApp who has `username`. The key goes along only when the
    /// reader typed one after WhatsApp asked for it.
    pub(super) fn find_username(&mut self, request: u64, username: String, key: Option<Key>) {
        let Some(client) = self.connected_client() else {
            self.emit(Event::UsernameLookup {
                request,
                answer: Answer::Failed,
            });
            return;
        };
        let commands = self.commands.clone();
        let generation = self.contact_generation;
        tokio::spawn(async move {
            let contacts = client.contacts();
            let asked = contacts.find_by_username(&username, key.as_ref().map(|key| &*key.0));
            let found = match tokio::time::timeout(LOOKUP_PATIENCE, asked).await {
                Ok(Ok(found)) => Some(found),
                // The error can quote the username, so only its kind is told.
                Ok(Err(_)) => {
                    log::warn!("WhatsApp refused a username lookup");
                    None
                }
                Err(_) => {
                    log::warn!("a username lookup went unanswered");
                    None
                }
            };
            let _ = commands.send(Command::UsernameFound {
                generation,
                request,
                username,
                found: found.map(Box::new),
            });
        });
    }

    pub(super) fn username_found(
        &mut self,
        generation: u64,
        request: u64,
        username: String,
        found: Option<UsernameLookup>,
    ) {
        if generation != self.contact_generation {
            return;
        }
        let answer = match found {
            Some(UsernameLookup::Found(user)) => {
                if let Some(pn) = &user.pn_jid {
                    self.learn_pair(&user.jid, pn);
                }
                let id = self.canonical(&user.jid);
                self.learn_identities(vec![(
                    id.clone(),
                    News {
                        username: user
                            .username
                            .as_deref()
                            .and_then(clean)
                            .or_else(|| clean(&username))
                            .map(Some),
                        number: user.pn_jid.is_some().then_some(Disclosure::Shown),
                    },
                )]);
                Answer::Found(id)
            }
            Some(UsernameLookup::NotFound) => Answer::NotFound,
            Some(UsernameLookup::KeyRequired { .. }) => Answer::KeyRequired,
            _ => Answer::Failed,
        };
        self.emit(Event::UsernameLookup { request, answer });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: &str = "15550100077@s.whatsapp.net";
    const LID: &str = "770000000000077@lid";

    fn account(username: Option<&str>, state: Option<wa::account::PnLearnState>) -> wa::Account {
        wa::Account {
            lid: Some(LID.into()),
            username: username.map(str::to_owned),
            pn_learn_state: state,
            ..Default::default()
        }
    }

    fn known(events: &std::sync::mpsc::Receiver<Event>) -> Vec<(String, Identity)> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Identities(changed) => Some(changed),
                _ => None,
            })
            .flatten()
            .collect()
    }

    #[test]
    fn a_hidden_number_stays_hidden_once_its_privacy_id_is_mapped() {
        use wa::account::PnLearnState;
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.learn_identities(account_news(&[account(
            Some("ana"),
            Some(PnLearnState::HIDDEN),
        )]));
        assert_eq!(known(&events)[0].0, LID);
        worker.learn_lid("770000000000077", "15550100077");
        let told = known(&events);
        assert_eq!(told[0].0, PHONE);
        assert!(told[0].1.withholds_number());
        assert_eq!(worker.name_for(PHONE).as_deref(), Some("@ana"));
        assert_eq!(worker.chat_name(PHONE, None), "@ana");
        // The archive says the same after a restart.
        worker.identities.clear();
        worker.load_state();
        assert!(known(&events)[0].1.withholds_number());
    }

    #[test]
    fn a_hidden_number_without_a_username_is_masked() {
        use wa::account::PnLearnState;
        let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
        worker.learn_lid("770000000000077", "15550100077");
        worker.learn_identities(account_news(&[account(None, Some(PnLearnState::HIDDEN))]));
        let name = worker.name_for(PHONE).unwrap();
        assert!(name.contains('\u{2219}') && name.ends_with("77"), "{name}");
        assert!(!name.contains("555"), "{name}");
    }

    #[test]
    fn a_disclosed_number_is_shown_and_a_removed_username_forgotten() {
        use wa::account::PnLearnState;
        let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
        worker.learn_lid("770000000000077", "15550100077");
        worker.learn_identities(account_news(&[account(Some("ana"), None)]));
        assert!(worker.identities[PHONE].withholds_number());
        worker.learn_identities(account_news(&[account(None, Some(PnLearnState::SHARED))]));
        assert_eq!(worker.identities[PHONE].username.as_deref(), Some("ana"));
        assert!(!worker.identities[PHONE].withholds_number());
        let removed = wa::Account {
            is_username_deleted: Some(true),
            ..account(None, None)
        };
        worker.learn_identities(account_news(&[removed]));
        assert_eq!(worker.identities[PHONE].username, None);
    }

    #[test]
    fn members_without_a_username_are_not_filed() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.learn_identities(vec![(
            PHONE.into(),
            News {
                username: None,
                number: Some(Disclosure::Shown),
            },
        )]);
        assert!(known(&events).is_empty());
        assert!(worker.archive.identities().unwrap().is_empty());
    }

    #[test]
    fn a_lookup_asks_for_the_key_only_when_whatsapp_does() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        let generation = worker.contact_generation;
        for (found, expected) in [
            (Some(UsernameLookup::NotFound), Answer::NotFound),
            (
                Some(UsernameLookup::KeyRequired { username: None }),
                Answer::KeyRequired,
            ),
            (None, Answer::Failed),
        ] {
            worker.username_found(generation, 4, "ana".into(), found);
            let answer = events.try_iter().find_map(|event| match event {
                Event::UsernameLookup { request: 4, answer } => Some(answer),
                _ => None,
            });
            assert_eq!(answer, Some(expected));
        }
        // An answer for an account that was unlinked meanwhile is dropped.
        worker.username_found(
            generation.wrapping_add(1),
            4,
            "ana".into(),
            Some(UsernameLookup::NotFound),
        );
        assert!(events.try_iter().next().is_none());
    }

    #[test]
    fn a_lookup_offline_fails_instead_of_waiting() {
        let (mut worker, events, _, _) = super::super::receipt_tests::worker();
        worker.client = None;
        worker.find_username(1, "ana".into(), None);
        assert!(matches!(
            events.try_iter().next(),
            Some(Event::UsernameLookup {
                request: 1,
                answer: Answer::Failed
            })
        ));
    }
}
