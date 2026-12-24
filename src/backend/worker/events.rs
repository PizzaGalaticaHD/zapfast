//! Events: reading them, sending them, and the answers they get. Protocol
//! construction, sealing and opening belong to whatsapp-rust.

use super::*;
use crate::archive::EventAnswerRow;
use crate::event_card::{EventAnswer, EventCall, EventCard, EventGuest, EventPlan, EventState};
use crate::sharing::{SentEvent, ShareCommand, ShareEvent};
use whatsapp_rust::EventResponseType;

/// WhatsApp writes seconds; a client that wrote milliseconds would put the
/// event tens of thousands of years away.
fn seconds_of(time: Option<i64>) -> Option<i64> {
    time.filter(|&time| time > 0).map(|time| {
        if time > 100_000_000_000 {
            time / 1000
        } else {
            time
        }
    })
}

fn text_of(text: &Option<String>) -> Option<String> {
    text.as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

/// An event's card, from the event itself or from an invitation to one held
/// in another chat.
pub(super) fn content(base: &wa::Message) -> Option<Content> {
    let card = if let Some(event) = base.event_message.as_option() {
        let location = event.location.as_option();
        EventCard {
            name: text_of(&event.name).unwrap_or_else(|| "Event".into()),
            description: text_of(&event.description),
            place: location.and_then(|location| {
                let parts: Vec<_> = [&location.name, &location.address]
                    .into_iter()
                    .filter_map(text_of)
                    .collect();
                (!parts.is_empty()).then(|| parts.join(", "))
            }),
            spot: location.and_then(|location| {
                let spot = (location.degrees_latitude?, location.degrees_longitude?);
                // A place typed as a name has no coordinates, sent as zeros.
                (spot != (0.0, 0.0) && spot.0.is_finite() && spot.1.is_finite()).then_some(spot)
            }),
            link: text_of(&event.join_link),
            start: seconds_of(event.start_time),
            end: seconds_of(event.end_time),
            canceled: event.is_canceled.unwrap_or(false),
            extra_guests: event.extra_guests_allowed,
            state: EventState::default(),
        }
    } else {
        let invite = base.event_invite_message.as_option()?;
        EventCard {
            name: text_of(&invite.event_title).unwrap_or_else(|| "Event".into()),
            description: text_of(&invite.caption),
            place: text_of(&invite.location_name),
            link: text_of(&invite.call_link),
            start: seconds_of(invite.start_time),
            end: seconds_of(invite.end_time),
            canceled: invite.is_canceled.unwrap_or(false),
            ..Default::default()
        }
    };
    Some(Content::Event {
        event: Box::new(card),
    })
}

fn secret(message: &wa::Message) -> Option<&[u8]> {
    message
        .message_context_info
        .as_option()
        .or(message.base_message().message_context_info.as_option())
        .and_then(|context| context.message_secret.as_deref())
        .filter(|secret| secret.len() == 32)
}

fn answer_of(response: Option<EventResponseType>) -> Option<EventAnswer> {
    match response? {
        EventResponseType::Going => Some(EventAnswer::Going),
        EventResponseType::Maybe => Some(EventAnswer::Maybe),
        EventResponseType::NotGoing => Some(EventAnswer::Declined),
        _ => None,
    }
}

fn wire(answer: EventAnswer) -> EventResponseType {
    match answer {
        EventAnswer::Going => EventResponseType::Going,
        EventAnswer::Maybe => EventResponseType::Maybe,
        EventAnswer::Declined => EventResponseType::NotGoing,
    }
}

/// The body of an event to send. The library adds its key and envelope.
fn proto(plan: &EventPlan, link: Option<String>) -> wa::message::EventMessage {
    let mut event = wa::message::EventMessage::default();
    event.name = Some(plan.name.clone());
    event.description = plan.description.clone();
    event.start_time = Some(plan.start);
    event.end_time = plan.end;
    event.join_link = link;
    if let Some(place) = &plan.place {
        let mut location = wa::message::LocationMessage::default();
        location.name = Some(place.clone());
        event.location = MessageField::some(location);
    }
    event
}

/// The event as it stands, called off. WhatsApp replaces the whole event with
/// an edit's, so every field goes again.
fn called_off(raw: &wa::Message, card: &EventCard) -> Option<wa::Message> {
    let mut event = raw.base_message().event_message.as_option()?.clone();
    // The archived message may be older than an edit the card already shows.
    event.name = Some(card.name.clone());
    event.description = card.description.clone();
    event.start_time = card.start;
    event.end_time = card.end;
    event.join_link = card.link.clone();
    event.context_info = Default::default();
    event.is_canceled = Some(true);
    let mut message = wa::Message::default();
    message.event_message = MessageField::some(event);
    Some(message)
}

impl Worker {
    /// Reads events archived as unsupported by earlier versions. Their raw
    /// protobufs are kept, so nothing is asked of the phone.
    pub(super) fn backfill_events(&mut self) {
        const KEY: &str = "event_messages";
        if self.archive.meta(KEY).ok().flatten().as_deref() == Some("1") {
            return;
        }
        let result = (|| -> anyhow::Result<usize> {
            let mut updated = 0;
            for (chat, id, raw) in self.archive.unread_events_with_raw()? {
                let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                    continue;
                };
                let base = message.base_message();
                let Some(content) = content(base) else {
                    continue;
                };
                self.archive.set_derived(
                    &chat,
                    &id,
                    &content,
                    &self.mentions_of(&recorded_mention_ids(base)),
                    thumbnail_of(base).as_deref(),
                    forwarded_of(base),
                )?;
                updated += 1;
            }
            self.archive.set_meta(KEY, "1")?;
            Ok(updated)
        })();
        match result {
            Ok(updated) if updated > 0 => {
                log::info!("read {updated} archived events");
                self.emit_chats();
            }
            Err(_) => log::warn!("could not read archived events; will retry at next startup"),
            _ => {}
        }
    }

    /// Keeps what an event's answers are sealed with. `creator` is the
    /// identity the event was sent under, which takes part in the sealing.
    pub(super) fn remember_event(
        &self,
        row: &Message,
        message: &wa::Message,
        creator: &str,
        history_secret: Option<&[u8]>,
    ) {
        if !matches!(row.content, Content::Event { .. })
            || !message.base_message().event_message.is_set()
        {
            return;
        }
        if let Some(secret) = history_secret
            .filter(|secret| secret.len() == 32)
            .or_else(|| secret(message))
            && let Err(error) = self.archive.save_event(&row.chat, &row.id, creator, secret)
        {
            log::warn!("could not save an event's key: {error}");
        }
    }

    /// Files a sealed answer. It opens when its event is next loaded, which
    /// may only arrive later.
    pub(super) fn ingest_event_answer(
        &self,
        chat: &str,
        update_id: &str,
        sender: &str,
        from_me: bool,
        at: i64,
        answer: &wa::message::EncEventResponseMessage,
    ) {
        let Some(event) = answer
            .event_creation_message_key
            .as_option()
            .and_then(|key| key.id.clone())
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let (Some(payload), Some(iv)) = (answer.enc_payload.clone(), answer.enc_iv.clone()) else {
            return;
        };
        self.file_event_answer(&EventAnswerRow {
            chat: chat.into(),
            event: event.clone(),
            responder: self.responder(sender, from_me),
            sender: sender.into(),
            update_id: update_id.into(),
            at,
            from_me,
            answer: None,
            guests: 0,
            payload: Some(payload),
            iv: Some(iv),
        });
        self.emit_message(chat, &event);
    }

    fn responder(&self, sender: &str, from_me: bool) -> String {
        if from_me {
            self.me()
        } else {
            self.canonical_str(sender)
        }
    }

    fn file_event_answer(&self, row: &EventAnswerRow) {
        if let Err(error) = self.archive.save_event_answer(row) {
            log::warn!("could not store an event answer: {error}");
        }
    }

    /// Answers the phone attaches, already opened, to an event in history.
    pub(super) fn history_event_answers(&self, row: &Message, answers: &[wa::EventResponse]) {
        if !matches!(row.content, Content::Event { .. }) {
            return;
        }
        for answer in answers {
            let (Some(key), Some(value)) = (
                answer.event_response_message_key.as_option(),
                answer.event_response_message.as_option(),
            ) else {
                continue;
            };
            let (Some(update_id), Some(said)) = (key.id.clone(), answer_of(value.response)) else {
                continue;
            };
            let from_me = key.from_me.unwrap_or(false);
            let sender = if from_me {
                self.me()
            } else if let Some(sender) = key
                .participant
                .clone()
                .filter(|sender| !sender.is_empty())
                .or_else(|| {
                    (ChatKind::from_id(&row.chat) == ChatKind::Direct).then(|| row.chat.clone())
                })
            {
                sender
            } else {
                continue;
            };
            self.file_event_answer(&EventAnswerRow {
                chat: row.chat.clone(),
                event: row.id.clone(),
                responder: self.responder(&sender, from_me),
                sender,
                update_id,
                at: answer
                    .timestamp_ms
                    .or(value.timestamp_ms)
                    .unwrap_or_default(),
                from_me,
                answer: Some(said.key().into()),
                guests: value.extra_guest_count.unwrap_or(0).max(0) as u32,
                payload: None,
                iv: None,
            });
        }
    }

    /// Opens a sealed answer. WhatsApp seals it under the names both people
    /// had on the wire, a number or a privacy id, so each is tried.
    fn open_event_answer(
        &self,
        row: &EventAnswerRow,
        creator: &str,
        secret: &[u8],
    ) -> Option<EventAnswerRow> {
        let (payload, iv) = (row.payload.as_deref()?, row.iv.as_deref()?);
        let names = |id: &str| {
            let mut names = vec![id.to_owned()];
            if let Some(other) = Self::jid_of(id).and_then(|jid| self.alt_jid(&jid)) {
                names.push(other.to_non_ad_string());
            }
            if self.is_me(id) {
                names.extend(self.me_pn.clone());
                names.extend(self.me_lid.clone());
            }
            names
        };
        let responders = names(&row.sender);
        names(creator).iter().find_map(|creator| {
            responders.iter().find_map(|responder| {
                let opened = whatsapp_rust::wacore::event::decrypt_event_response_with_secret(
                    payload, iv, secret, &row.event, creator, responder,
                )
                .ok()?;
                Some(EventAnswerRow {
                    answer: Some(answer_of(opened.response)?.key().into()),
                    guests: opened.extra_guest_count.unwrap_or(0).max(0) as u32,
                    payload: None,
                    iv: None,
                    ..row.clone()
                })
            })
        })
    }

    /// Fills an event with its answers, opening those still sealed.
    pub(super) fn polish_event(&self, row: &mut Message) {
        if !matches!(row.content, Content::Event { .. }) {
            return;
        }
        let mut key = self.archive.event_key(&row.chat, &row.id).ok().flatten();
        if key.is_none()
            && let Some(raw) = self
                .archive
                .raw(&row.chat, &row.id)
                .ok()
                .flatten()
                .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
        {
            self.remember_event(row, &raw, &row.sender, None);
            key = self.archive.event_key(&row.chat, &row.id).ok().flatten();
        }
        let mut latest: HashMap<String, EventAnswerRow> = HashMap::new();
        for mut answer in self
            .archive
            .event_answers(&row.chat, &row.id)
            .unwrap_or_default()
        {
            if answer.answer.is_none()
                && let Some((creator, secret)) = &key
                && let Some(opened) = self.open_event_answer(&answer, creator, secret)
            {
                self.file_event_answer(&opened);
                answer = opened;
            }
            // Oldest first: one person under two names keeps the last answer.
            let responder = self.responder(&answer.responder, answer.from_me);
            latest.insert(responder, answer);
        }
        let mut guests: Vec<_> = latest
            .into_iter()
            .filter_map(|(id, row)| {
                let from_me = row.from_me || self.is_me(&id);
                let name = if from_me {
                    String::new()
                } else {
                    self.name_for(&id)
                        .unwrap_or_else(|| crate::util::phone(id.split('@').next().unwrap_or(&id)))
                };
                Some(EventGuest {
                    answer: EventAnswer::from_key(row.answer.as_deref()?)?,
                    name,
                    from_me,
                    extra: row.guests,
                    timestamp: row.at / 1000,
                    id,
                })
            })
            .collect();
        guests.sort_by(|a, b| (a.timestamp, &a.id).cmp(&(b.timestamp, &b.id)));
        if let Content::Event { event } = &mut row.content {
            event.state = EventState {
                can_answer: key.is_some(),
                guests,
            };
        }
    }

    pub(super) fn create_event(&mut self, chat: ChatId, plan: EventPlan) {
        let locale = self.locale;
        let refuse = |worker: &Self, chat: ChatId, error: String| {
            worker.emit(Event::Share(ShareEvent::EventCreated {
                chat,
                error: Some(error),
            }));
        };
        // The library offers no way to carry a chat's timer on an event, and
        // refuses channels and broadcast lists.
        if ChatKind::from_id(&chat) == ChatKind::Broadcast || crate::model::is_bot(&chat) {
            let error = crate::i18n::gettext(locale, "Events cannot be sent to this chat.");
            refuse(self, chat, error.into_owned());
            return;
        }
        if self.ephemeral_expiration(&chat).is_some() {
            let error = crate::i18n::gettext(
                locale,
                "Not available while messages disappear in this chat",
            );
            refuse(self, chat, error.into_owned());
            return;
        }
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            let error = crate::i18n::gettext(locale, "Not connected to WhatsApp");
            refuse(self, chat, error.into_owned());
            return;
        };
        let commands = self.commands.clone();
        let session = self.account_session;
        tokio::spawn(async move {
            let result = async {
                let recipients = if jid.is_group() {
                    client
                        .groups()
                        .routing_info(&jid)
                        .await
                        .map_err(|_| {
                            crate::i18n::gettext(locale, "Could not load the group recipients")
                                .into_owned()
                        })?
                        .participants
                        .iter()
                        .map(Jid::to_non_ad_string)
                        .collect()
                } else {
                    Vec::new()
                };
                // The link comes first: without it nothing is sent.
                use whatsapp_rust::types::group_call::CallLinkMedia;
                let media = match plan.call {
                    EventCall::None => None,
                    EventCall::Voice => Some(CallLinkMedia::Audio),
                    EventCall::Video => Some(CallLinkMedia::Video),
                };
                let link = match media {
                    None => None,
                    Some(media) => Some(
                        client
                            .voip()
                            .create_call_link(media)
                            .await
                            .map_err(|_| {
                                crate::i18n::gettext(
                                    locale,
                                    "WhatsApp did not create the call link. The event was not sent.",
                                )
                                .into_owned()
                            })?
                            .url()
                            .to_string(),
                    ),
                };
                let event = proto(&plan, link.clone());
                let params = whatsapp_rust::EventCreationParams::builder()
                    .name(plan.name.clone())
                    .maybe_description(event.description)
                    .maybe_start_time(event.start_time)
                    .maybe_end_time(event.end_time)
                    .maybe_join_link(event.join_link)
                    .maybe_location(event.location.into_option())
                    .maybe_is_scheduled_call(link.is_some().then_some(true))
                    .build();
                let created = client.events().create(jid, params).await.map_err(|_| {
                    crate::i18n::gettext(locale, "Could not send the event. Please try again.")
                        .into_owned()
                })?;
                Ok(SentEvent {
                    id: created.send_result().message_id.to_string(),
                    creator: created.creator().to_non_ad_string(),
                    secret: created.secret().as_bytes().to_vec(),
                    link,
                    recipients,
                })
            }
            .await;
            let _ = commands.send(Command::Share(ShareCommand::EventSent {
                chat,
                plan,
                session,
                result,
            }));
        });
    }

    pub(super) fn event_sent(
        &mut self,
        chat: ChatId,
        plan: EventPlan,
        session: u64,
        result: Result<SentEvent, String>,
    ) {
        // An answer for an account unlinked meanwhile is nobody's.
        if session != self.account_session {
            return;
        }
        let sent = match result {
            Ok(sent) => sent,
            Err(error) => {
                self.emit(Event::Share(ShareEvent::EventCreated {
                    chat,
                    error: Some(error),
                }));
                return;
            }
        };
        let mut raw = wa::Message::default();
        let mut context = wa::MessageContextInfo::default();
        context.message_secret = Some(sent.secret.clone());
        raw.message_context_info = MessageField::some(context);
        raw.event_message = MessageField::some(proto(&plan, sent.link));
        let Some(content) = content(&raw) else {
            return;
        };
        let row = Message {
            id: sent.id.clone(),
            chat: chat.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content,
            status: Delivery::Sent,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.remember_event(&row, &raw, &sent.creator, None);
        self.store_message(row, Some(raw.encode_to_vec()), None);
        if ChatKind::from_id(&chat) == ChatKind::Group {
            self.save_group_recipients(&chat, &sent.id, &sent.recipients);
        }
        self.emit(Event::Share(ShareEvent::EventCreated { chat, error: None }));
    }

    fn settle_event(&self, chat: ChatId, message: String, error: Option<String>) {
        self.emit(Event::Share(ShareEvent::EventSettled {
            chat,
            message,
            error,
        }));
    }

    /// The archived event with its answers, still on, and its key.
    fn live_event(&self, chat: &str, id: &str) -> Option<(Message, EventCard, String, Vec<u8>)> {
        let mut row = self.archive.message(chat, id).ok()??;
        self.polish_event(&mut row);
        let Content::Event { event } = &row.content else {
            return None;
        };
        if event.canceled {
            return None;
        }
        let card = (**event).clone();
        let (creator, secret) = self.archive.event_key(chat, id).ok()??;
        Some((row, card, creator, secret))
    }

    pub(super) fn answer_event(&mut self, chat: ChatId, id: String, answer: EventAnswer) {
        let prepared = (|| {
            let client = self.connected_client()?;
            let jid = Self::jid_of(&chat)?;
            let (_, _, creator, secret) = self.live_event(&chat, &id)?;
            Some((client, jid, Self::jid_of(&creator)?, secret))
        })();
        let locale = self.locale;
        let Some((client, jid, creator, secret)) = prepared else {
            let error = crate::i18n::gettext(
                locale,
                "This event is not ready for answers. Reconnect and try again.",
            )
            .into_owned();
            self.settle_event(chat, id, Some(error));
            return;
        };
        let commands = self.commands.clone();
        let session = self.account_session;
        tokio::spawn(async move {
            let result = client
                .events()
                .respond_raw(jid, &id, &creator, &secret, wire(answer), None)
                .await
                .map(|sent| sent.message_id.to_string())
                .map_err(|_| {
                    crate::i18n::gettext(locale, "Could not send your answer. Please try again.")
                        .into_owned()
                });
            let _ = commands.send(Command::Share(ShareCommand::EventAnswered {
                chat,
                message: id,
                answer,
                session,
                result,
            }));
        });
    }

    pub(super) fn event_answered(
        &mut self,
        chat: ChatId,
        id: String,
        answer: EventAnswer,
        session: u64,
        result: Result<String, String>,
    ) {
        if session != self.account_session {
            return;
        }
        let error = match result {
            Ok(update_id) => {
                // The chat may have moved to its phone number meanwhile.
                let filed = self.canonical_str(&chat);
                self.file_event_answer(&EventAnswerRow {
                    chat: filed.clone(),
                    event: id.clone(),
                    responder: self.me(),
                    sender: self.me(),
                    update_id,
                    at: jiff::Timestamp::now().as_millisecond(),
                    from_me: true,
                    answer: Some(answer.key().into()),
                    guests: 0,
                    payload: None,
                    iv: None,
                });
                self.emit_message(&filed, &id);
                None
            }
            Err(error) => Some(error),
        };
        self.settle_event(chat, id, error);
    }

    pub(super) fn cancel_event(&mut self, chat: ChatId, id: String) {
        let prepared = (|| {
            let client = self.connected_client()?;
            let jid = Self::jid_of(&chat)?;
            let (row, card, creator, secret) = self.live_event(&chat, &id)?;
            let raw = self.archive.raw(&chat, &id).ok()??;
            let raw = wa::Message::decode_from_slice(&raw).ok()?;
            let message = row.from_me.then(|| called_off(&raw, &card))??;
            let secret = whatsapp_rust::MessageSecret::try_from(secret.as_slice()).ok()?;
            Some((client, jid, Self::jid_of(&creator)?, secret, message))
        })();
        let locale = self.locale;
        let failed = move || {
            crate::i18n::gettext(locale, "Could not cancel the event. Please try again.")
                .into_owned()
        };
        let Some((client, jid, creator, secret, message)) = prepared else {
            self.settle_event(chat, id, Some(failed()));
            return;
        };
        let commands = self.commands.clone();
        let session = self.account_session;
        tokio::spawn(async move {
            let result = async {
                let target = whatsapp_rust::MessageRef::new(
                    &jid,
                    whatsapp_rust::MessageId::new(&id).map_err(|_| failed())?,
                    Some(&creator),
                    true,
                )
                .map_err(|_| failed())?;
                client
                    .edit_message(
                        whatsapp_rust::EditRequest::new(target, message)
                            .with_secret(&creator, &secret),
                    )
                    .await
                    .map(|sent| sent.message_id.to_string())
                    .map_err(|_| failed())
            }
            .await;
            let _ = commands.send(Command::Share(ShareCommand::EventCanceled {
                chat,
                message: id,
                session,
                result,
            }));
        });
    }

    pub(super) fn event_canceled(
        &mut self,
        chat: ChatId,
        id: String,
        session: u64,
        result: Result<String, String>,
    ) {
        if session != self.account_session {
            return;
        }
        let error = match result {
            Ok(edit) => {
                let filed = self.canonical_str(&chat);
                self.record_edit_id(&filed, &edit, &id);
                if let Ok(Some(row)) = self.archive.message(&filed, &id)
                    && let Content::Event { mut event } = row.content
                {
                    event.canceled = true;
                    let content = Content::Event { event };
                    if let Err(error) =
                        self.archive
                            .set_edited_content(&filed, &id, &content, &row.mentions)
                    {
                        log::warn!("could not file a canceled event: {error}");
                    }
                }
                self.emit_message(&filed, &id);
                self.emit_chats();
                None
            }
            Err(error) => Some(error),
        };
        self.settle_event(chat, id, error);
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;
    use whatsapp_rust::wacore::event::encrypt_event_response_with_secret;

    const SECRET: [u8; 32] = [7; 32];

    fn plan() -> EventPlan {
        EventPlan {
            name: "Team lunch".into(),
            description: Some("Bring a dish".into()),
            place: Some("Central Park".into()),
            start: 4_000_000_000,
            end: Some(4_000_003_600),
            call: EventCall::None,
        }
    }

    fn creation() -> wa::Message {
        let mut message = wa::Message::default();
        let mut context = wa::MessageContextInfo::default();
        context.message_secret = Some(SECRET.to_vec());
        message.message_context_info = MessageField::some(context);
        message.event_message = MessageField::some(proto(&plan(), None));
        message
    }

    fn info(id: &str, sender: &str, at: i64) -> MessageInfo {
        MessageInfo {
            id: id.into(),
            source: MessageSource {
                chat: PEER.parse().unwrap(),
                sender: sender.parse().unwrap(),
                ..Default::default()
            },
            timestamp: whatsapp_rust::wacore::time::from_secs(at).unwrap(),
            ..Default::default()
        }
    }

    fn sealed(answer: EventResponseType, creator: &str, responder: &str) -> wa::Message {
        let mut body = wa::message::EventResponseMessage::default();
        body.response = Some(answer);
        body.timestamp_ms = Some(1);
        let (payload, iv) =
            encrypt_event_response_with_secret(&body, &SECRET, "event", creator, responder)
                .unwrap();
        let mut key = wa::MessageKey::default();
        key.id = Some("event".into());
        let mut sealed = wa::message::EncEventResponseMessage::default();
        sealed.event_creation_message_key = MessageField::some(key);
        sealed.enc_payload = Some(payload);
        sealed.enc_iv = Some(iv.to_vec());
        let mut message = wa::Message::default();
        message.enc_event_response_message = MessageField::some(sealed);
        message
    }

    fn card(worker: &Worker) -> EventCard {
        let mut row = worker.archive.message(PEER, "event").unwrap().unwrap();
        worker.polish_event(&mut row);
        match row.content {
            Content::Event { event } => *event,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_received_event_is_read_whole_and_can_be_answered() {
        let (mut worker, _events, _commands, _wa) = worker();
        worker.ingest(&Arc::new(creation()), &info("event", PEER, 100));
        let card = card(&worker);
        assert_eq!(card.name, "Team lunch");
        assert_eq!(card.description.as_deref(), Some("Bring a dish"));
        assert_eq!(card.place.as_deref(), Some("Central Park"));
        assert_eq!(card.spot, None);
        assert_eq!(
            (card.start, card.end),
            (Some(4_000_000_000), Some(4_000_003_600))
        );
        assert!(card.state.can_answer && !card.canceled);
    }

    #[test]
    fn sealed_answers_open_in_either_order_and_the_last_one_counts() {
        let (mut worker, _events, _commands, _wa) = worker();
        // The first answer arrives before its event.
        worker.ingest(
            &Arc::new(sealed(EventResponseType::Going, PEER, PEER)),
            &info("a1", PEER, 110),
        );
        worker.ingest(&Arc::new(creation()), &info("event", PEER, 100));
        assert_eq!(card(&worker).state.count(EventAnswer::Going), 1);
        worker.ingest(
            &Arc::new(sealed(EventResponseType::NotGoing, PEER, PEER)),
            &info("a2", PEER, 120),
        );
        let state = card(&worker).state;
        assert_eq!(state.count(EventAnswer::Going), 0);
        assert_eq!(state.count(EventAnswer::Declined), 1);
        // A replay of the first one changes nothing.
        worker.ingest(
            &Arc::new(sealed(EventResponseType::Going, PEER, PEER)),
            &info("a1", PEER, 110),
        );
        assert_eq!(card(&worker).state.count(EventAnswer::Declined), 1);
    }

    #[test]
    fn an_answer_under_another_key_is_not_counted() {
        let (mut worker, _events, _commands, _wa) = worker();
        worker.ingest(&Arc::new(creation()), &info("event", PEER, 100));
        worker.ingest(
            &Arc::new(sealed(
                EventResponseType::Going,
                "15550000009@s.whatsapp.net",
                PEER,
            )),
            &info("a1", PEER, 110),
        );
        assert!(card(&worker).state.guests.is_empty());
    }

    #[test]
    fn our_answer_is_kept_and_a_failed_one_is_not() {
        let (mut worker, events, _commands, _wa) = worker();
        worker.ingest(&Arc::new(creation()), &info("event", PEER, 100));
        let session = worker.account_session;
        worker.event_answered(
            PEER.into(),
            "event".into(),
            EventAnswer::Maybe,
            session,
            Err("no".into()),
        );
        assert_eq!(card(&worker).state.mine(), None);
        worker.event_answered(
            PEER.into(),
            "event".into(),
            EventAnswer::Maybe,
            session,
            Ok("mine".into()),
        );
        assert_eq!(card(&worker).state.mine(), Some(EventAnswer::Maybe));
        let settled = events
            .try_iter()
            .filter(|event| matches!(event, Event::Share(ShareEvent::EventSettled { .. })))
            .count();
        assert_eq!(settled, 2);
    }

    #[test]
    fn a_sent_event_is_filed_and_a_refused_one_is_not() {
        let (mut worker, events, _commands, _wa) = worker();
        let session = worker.account_session;
        worker.event_sent(PEER.into(), plan(), session, Err("no".into()));
        assert!(worker.archive.messages(PEER, None, 10).unwrap().is_empty());
        let me = worker.me();
        worker.event_sent(
            PEER.into(),
            plan(),
            session,
            Ok(SentEvent {
                id: "event".into(),
                creator: me,
                secret: SECRET.to_vec(),
                link: Some("https://call.whatsapp.com/voice/synthetic".into()),
                recipients: Vec::new(),
            }),
        );
        let card = card(&worker);
        assert!(card.state.can_answer);
        assert!(card.link.is_some());
        assert_eq!(
            events
                .try_iter()
                .filter(|event| matches!(event, Event::Share(ShareEvent::EventCreated { .. })))
                .count(),
            2
        );
    }

    #[test]
    fn calling_an_event_off_repeats_all_of_it() {
        let Some(Content::Event { event }) = content(&creation()) else {
            panic!("event");
        };
        let message = called_off(&creation(), &event).unwrap();
        let Some(Content::Event { event: after }) = content(&message) else {
            panic!("event");
        };
        assert!(after.canceled);
        assert_eq!(
            EventCard {
                canceled: false,
                ..*after
            },
            *event
        );
    }

    #[test]
    fn a_canceled_event_takes_no_answer() {
        let (mut worker, _events, _commands, _wa) = worker();
        worker.ingest(&Arc::new(creation()), &info("event", PEER, 100));
        assert!(worker.live_event(PEER, "event").is_some());
        let session = worker.account_session;
        worker.event_canceled(PEER.into(), "event".into(), session, Ok("edit".into()));
        assert!(card(&worker).canceled);
        assert!(worker.live_event(PEER, "event").is_none());
    }

    #[test]
    fn events_go_to_people_and_groups_only() {
        let (mut worker, events, _commands, _wa) = worker();
        for chat in ["123@newsletter", "123@broadcast"] {
            worker.create_event(chat.into(), plan());
            assert!(events.try_iter().any(|event| matches!(
                event,
                Event::Share(ShareEvent::EventCreated { error: Some(_), .. })
            )));
        }
    }

    #[test]
    fn an_event_filed_as_unsupported_is_read_again() {
        let (mut worker, _events, _commands, _wa) = worker();
        worker.archive.ensure_chat(PEER, "Demo").unwrap();
        let mut row = crate::archive::tests::message(PEER, "event", 100, false);
        row.sender = PEER.into();
        row.content = Content::Unsupported {
            what: "event".into(),
        };
        worker
            .archive
            .insert_message(&row, Some(&creation().encode_to_vec()))
            .unwrap();
        worker.archive.set_meta("event_messages", "0").unwrap();
        worker.backfill_events();
        let card = card(&worker);
        assert_eq!(card.name, "Team lunch");
        assert!(card.state.can_answer);
    }
}
