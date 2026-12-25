//! Posting in our own channels (newsletters).
//!
//! WhatsApp's list of followed channels says what we are in each one; only its
//! owner and admins may post, and the role is asked for again right before
//! each change leaves. Channels are not end-to-end encrypted: text goes out as
//! a plain message through the library's channel facade. Their pictures and
//! videos would have to be uploaded unencrypted to a media route of their own,
//! which the library does not have (its uploads always encrypt), so those are
//! refused instead of being sent in a form followers could not open.
//!
//! The library reports a post as soon as it is written to the socket. Here it
//! counts as sent only once the server acks it. A refusal marks it failed, and
//! silence leaves it waiting, says so once and never sends it again: a late
//! ack, or the post itself coming back from the channel, still settles it.

use super::*;
use crate::backend::ChannelStep;
use crate::model::ChannelRole;
use whatsapp_rust::{ClientError, NewsletterError, NewsletterRole, SendError};

/// How long asking for our role may take before the change is given up.
const ROLE_PATIENCE: Duration = Duration::from_secs(15);
/// How long the server may take to ack a change once it was written.
const ACK_PATIENCE: Duration = Duration::from_secs(30);
/// How much longer an unconfirmed change waits for a late ack. Until then no
/// other change to the same post goes out: its ack would carry the same id.
const LATE_ACK_PATIENCE: Duration = Duration::from_secs(120);

/// A change to a channel the server has not answered yet, by its post's id.
pub(super) struct ChannelPost {
    chat: ChatId,
    deed: Deed,
    deadline: Instant,
    /// The person was already told that WhatsApp did not confirm it.
    reported: bool,
}

/// What the change is, with what settling it needs.
#[derive(Clone)]
enum Deed {
    Publish,
    Edit {
        generation: u64,
        content: Content,
    },
    Revoke {
        files: Vec<std::path::PathBuf>,
        restore: Option<(Content, bool)>,
    },
}

/// What a change puts on the wire.
enum Payload {
    Publish(wa::Message),
    Edit(wa::Message),
    Revoke,
}

impl ChannelRole {
    pub(super) fn of(role: &NewsletterRole) -> Option<Self> {
        match role {
            NewsletterRole::Owner => Some(Self::Owner),
            NewsletterRole::Admin => Some(Self::Admin),
            NewsletterRole::Subscriber | NewsletterRole::Guest => Some(Self::Follower),
            _ => None,
        }
    }
}

fn is_channel(chat: &str) -> bool {
    chat.ends_with("@newsletter")
}

/// Whether a failed send certainly never reached the socket. Any other
/// failure may have come after the bytes left.
fn never_left(error: &ClientError) -> bool {
    matches!(error, ClientError::NotConnected | ClientError::NotLoggedIn)
}

fn send_step(error: &SendError) -> ChannelStep {
    let kept = match error {
        SendError::MessageRef(_) | SendError::InvalidRequest(_) | SendError::NotLoggedIn => true,
        SendError::Client(error) => never_left(error),
        _ => false,
    };
    if kept {
        ChannelStep::NotSent
    } else {
        ChannelStep::Unknown
    }
}

fn facade_step(error: &NewsletterError) -> ChannelStep {
    let kept = match error {
        NewsletterError::MessageRef(_) | NewsletterError::InvalidRequest(_) => true,
        NewsletterError::Client(error) => never_left(error),
        _ => false,
    };
    if kept {
        ChannelStep::NotSent
    } else {
        ChannelStep::Unknown
    }
}

/// Asks WhatsApp what we are in the channel now, then writes the change.
async fn deliver(client: Arc<Client>, jid: Jid, id: String, payload: Payload) -> ChannelStep {
    let asked = tokio::time::timeout(ROLE_PATIENCE, client.newsletter().get_metadata(&jid)).await;
    let Ok(Ok(channel)) = asked else {
        return ChannelStep::RoleUnknown;
    };
    // An answer without a role says nothing new: the list we connected with
    // gave us one, and the server judges the post itself.
    if let Some(role) = channel.role.as_ref().and_then(ChannelRole::of)
        && !role.publishes()
    {
        return ChannelStep::NotAdmin(role);
    }
    let result = match payload {
        Payload::Publish(message) => {
            let Ok(message_id) = whatsapp_rust::MessageId::new(&id) else {
                return ChannelStep::NotSent;
            };
            let options = SendOptions::default().with_message_id(message_id);
            client
                .send(whatsapp_rust::SendRequest::new(&jid, message).with_options(options))
                .await
                .map(|_| ())
                .map_err(|error| send_step(&error))
        }
        Payload::Edit(message) => client
            .newsletter()
            .edit_message_raw(&jid, id, message)
            .await
            .map_err(|error| facade_step(&error)),
        Payload::Revoke => client
            .newsletter()
            .revoke_message_raw(&jid, id)
            .await
            .map_err(|error| facade_step(&error)),
    };
    match result {
        Ok(()) => ChannelStep::Written,
        Err(step) => step,
    }
}

impl Worker {
    /// Takes what a person writes in a channel; any other command goes on to
    /// the ordinary handling, which refuses channels.
    pub(super) fn channel_command(&mut self, command: Command) -> Option<Command> {
        match command {
            Command::SendText {
                chat,
                text,
                quoting,
                preview,
                ..
            } if is_channel(&chat) => self.publish_text(chat, text, quoting, preview),
            Command::EditText { chat, id, text, .. } if is_channel(&chat) => {
                self.edit_post(chat, id, text);
            }
            Command::Revoke { chat, id } if is_channel(&chat) => self.revoke_post(chat, id),
            Command::SendStickerPack { chat, .. } if is_channel(&chat) => {
                self.emit(Event::Error(self.read_only_said(&chat)));
            }
            command => return Some(command),
        }
        None
    }

    /// Why `chat` does not take what was sent to it.
    pub(super) fn read_only_said(&self, chat: &str) -> String {
        let ours = matches!(self.archive.chat(chat), Ok(Some(chat)) if chat.can_publish());
        if ours {
            crate::model::channel_text_only(self.locale)
        } else {
            crate::i18n::gettext(self.locale, "This conversation is read-only in ZapFast")
        }
        .into_owned()
    }

    /// Whether the archive says we may post in this channel now.
    fn may_publish(&self, chat: &str) -> bool {
        self.privacy_ready
            && matches!(self.archive.chat(chat), Ok(Some(chat)) if chat.can_publish())
    }

    fn publish_text(
        &mut self,
        chat: ChatId,
        text: String,
        quoting: Option<crate::model::ReplyTarget>,
        preview: Option<crate::model::ComposedPreview>,
    ) {
        let refusal = if !self.may_publish(&chat) {
            Some(Refusal::NotChannelAdmin)
        } else if quoting.is_some() {
            // Channels have no replies, and the quote is not dropped silently.
            Some(Refusal::QuoteUnavailable)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.refuse(chat, quoting, Unsent::Text(text), refusal);
            return;
        }
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            self.refuse(chat, quoting, Unsent::Text(text), Refusal::Offline);
            return;
        };
        let id = client.generate_message_id().into_string();
        let message = self.file_post(&chat, &id, text, preview);
        self.deliver_post(client, jid, id, Payload::Publish(message));
    }

    /// Files a post as waiting for the server, and returns what goes out.
    fn file_post(
        &mut self,
        chat: &ChatId,
        id: &str,
        text: String,
        preview: Option<crate::model::ComposedPreview>,
    ) -> wa::Message {
        let (message, content, thumbnail) = self.compose_text(text, None, &[], preview);
        self.await_post(chat, id, Deed::Publish);
        self.store_message(
            Message {
                id: id.to_owned(),
                chat: chat.clone(),
                sender: self.me(),
                sender_name: None,
                from_me: true,
                timestamp: crate::util::now(),
                content,
                status: Delivery::Pending,
                delivered_at: None,
                read_at: None,
                quoted: None,
                reactions: Vec::new(),
                history_order: None,
                edited: false,
                mentions: Vec::new(),
                forwarded: false,
                thumbnail,
            },
            Some(message.encode_to_vec()),
            None,
        );
        // Its ack is settled here, not only placed in time.
        self.awaiting_ack.remove(id);
        message
    }

    fn await_post(&mut self, chat: &ChatId, id: &str, deed: Deed) {
        self.channel_posts.insert(
            id.to_owned(),
            ChannelPost {
                chat: chat.clone(),
                deed,
                deadline: Instant::now() + ROLE_PATIENCE + ACK_PATIENCE,
                reported: false,
            },
        );
    }

    fn deliver_post(&self, client: Arc<Client>, jid: Jid, id: String, payload: Payload) {
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let step = deliver(client, jid, id.clone(), payload).await;
            let _ = commands.send(Command::ChannelStep { id, step });
        });
    }

    /// Why a post of ours cannot be changed now, if it cannot.
    fn post_blocker(&self, chat: &str, id: &str) -> Option<String> {
        if self.channel_posts.contains_key(id) {
            Some(
                crate::i18n::gettext(
                    self.locale,
                    "Still waiting for WhatsApp to confirm the last change to this post.",
                )
                .into_owned(),
            )
        } else if !self.may_publish(chat) {
            Some(self.not_admin_said())
        } else {
            None
        }
    }

    fn not_admin_said(&self) -> String {
        crate::model::channel_not_admin(self.locale).into_owned()
    }

    /// Puts the archived post back in the bubble, which already shows the
    /// change, and says why it did not go.
    fn refuse_post_change(&self, chat: &str, id: &str, channel_said: String) {
        self.emit_message(chat, id);
        self.emit(Event::Error(channel_said));
    }

    fn edit_post(&mut self, chat: ChatId, id: String, text: String) {
        if let Some(channel_said) = self.post_blocker(&chat, &id) {
            self.refuse_post_change(&chat, &id, channel_said);
            return;
        }
        let ours = matches!(
            self.archive.message(&chat, &id),
            Ok(Some(post)) if post.from_me && post.can_change_post() && matches!(post.content, Content::Text { .. })
        );
        if !ours {
            let channel_said =
                crate::i18n::gettext(self.locale, "Could not prepare the message edit");
            self.refuse_post_change(&chat, &id, channel_said.into_owned());
            return;
        }
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            let channel_said =
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned();
            self.refuse_post_change(&chat, &id, channel_said);
            return;
        };
        let message = self.start_edit(&chat, &id, text);
        self.deliver_post(client, jid, id, Payload::Edit(message));
    }

    fn start_edit(&mut self, chat: &ChatId, id: &str, text: String) -> wa::Message {
        let generation = self.begin_edit(chat, id);
        let content = Content::text(text.clone());
        self.await_post(
            chat,
            id,
            Deed::Edit {
                generation,
                content,
            },
        );
        outgoing_text(text, None, &[])
    }

    fn revoke_post(&mut self, chat: ChatId, id: String) {
        if let Some(channel_said) = self.post_blocker(&chat, &id) {
            self.refuse_post_change(&chat, &id, channel_said);
            return;
        }
        let ours = matches!(
            self.archive.message(&chat, &id),
            Ok(Some(post)) if post.from_me && post.can_change_post()
        );
        if !ours {
            // A post that never got out, or somebody else's.
            let channel_said = crate::i18n::gettext(self.locale, "Could not delete the message");
            self.refuse_post_change(&chat, &id, channel_said.into_owned());
            return;
        }
        let (Some(client), Some(jid)) = (self.connected_client(), Self::jid_of(&chat)) else {
            let channel_said =
                crate::i18n::gettext(self.locale, "Not connected to WhatsApp").into_owned();
            self.refuse_post_change(&chat, &id, channel_said);
            return;
        };
        self.start_post_revoke(&chat, &id);
        self.deliver_post(client, jid, id, Payload::Revoke);
    }

    fn start_post_revoke(&mut self, chat: &ChatId, id: &str) {
        let (files, restore) = self.start_revoke(chat, id);
        self.await_post(chat, id, Deed::Revoke { files, restore });
    }

    /// What became of handing a change to the socket.
    pub(super) fn channel_step(&mut self, id: String, step: ChannelStep) {
        let Some(post) = self.channel_posts.get_mut(&id) else {
            // The ack outran this report, or the connection ended.
            return;
        };
        let channel_said = match step {
            ChannelStep::Written => {
                if !post.reported {
                    post.deadline = Instant::now() + ACK_PATIENCE;
                }
                return;
            }
            ChannelStep::Unknown => {
                self.post_unconfirmed(&id);
                return;
            }
            ChannelStep::NotAdmin(role) => {
                let chat = post.chat.clone();
                self.set_channel_role(&chat, Some(role));
                self.not_admin_said()
            }
            ChannelStep::RoleUnknown => crate::i18n::gettext(
                self.locale,
                "Not sent: ZapFast could not check that you manage this channel. Try again.",
            )
            .into_owned(),
            ChannelStep::NotSent => crate::i18n::gettext(
                self.locale,
                "Not sent: ZapFast is not connected to WhatsApp.",
            )
            .into_owned(),
        };
        self.post_refused(&id, channel_said);
    }

    /// Settles a change the server answered. Whether `ack` was one.
    pub(super) fn settle_channel_ack(&mut self, ack: &wa_events::ServerAck) -> bool {
        if !self.channel_posts.contains_key(&ack.id) {
            return false;
        }
        if let Some(code) = &ack.error {
            log::warn!("WhatsApp refused a channel change ({code})");
            let channel_said = crate::i18n::gettext(
                self.locale,
                "WhatsApp refused this. Nothing changed in the channel.",
            );
            self.post_refused(&ack.id, channel_said.into_owned());
        } else {
            self.post_accepted(&ack.id, ack.timestamp.map(|at| at.as_secs()));
        }
        true
    }

    fn post_accepted(&mut self, id: &str, at: Option<i64>) {
        let Some(ChannelPost {
            chat,
            deed,
            reported,
            ..
        }) = self.channel_posts.remove(id)
        else {
            return;
        };
        match deed {
            Deed::Publish => {
                if let Some(at) = at
                    && let Err(error) = self.archive.restamp_sent(&chat, id, at)
                {
                    log::warn!("could not move a channel post to the server's time: {error}");
                }
                let _ = self
                    .archive
                    .set_status(&chat, id, Delivery::Sent, crate::util::now());
                self.emit_message(&chat, id);
                self.emit_chat(&chat);
            }
            Deed::Edit {
                generation,
                content,
            } => self.edit_settled(chat, id.to_owned(), generation, Ok((content, Vec::new()))),
            Deed::Revoke { files, .. } => {
                if reported {
                    // The post was put back when the wait ran out.
                    self.start_revoke(&chat, id);
                }
                self.revoke_accepted(&chat, id, files);
            }
        }
    }

    fn post_refused(&mut self, id: &str, channel_said: String) {
        let Some(ChannelPost {
            chat,
            deed,
            reported,
            ..
        }) = self.channel_posts.remove(id)
        else {
            return;
        };
        match deed {
            Deed::Publish => {
                let _ = self
                    .archive
                    .set_status(&chat, id, Delivery::Failed, crate::util::now());
                self.emit_message(&chat, id);
                self.emit_chat(&chat);
                self.emit(Event::Error(channel_said));
            }
            // Already undone and explained when the wait ran out.
            Deed::Edit { .. } | Deed::Revoke { .. } if reported => {}
            Deed::Edit { generation, .. } => {
                self.edit_settled(chat, id.to_owned(), generation, Err(channel_said));
            }
            Deed::Revoke { restore, .. } => self.revoke_failed(&chat, id, restore, channel_said),
        }
    }

    /// Says once that nobody knows whether a change arrived. A post keeps
    /// waiting; an edit or a deletion shows what the archive still has. The
    /// change is never sent again from here.
    fn post_unconfirmed(&mut self, id: &str) {
        let Some(post) = self.channel_posts.get_mut(id).filter(|post| !post.reported) else {
            return;
        };
        post.reported = true;
        post.deadline = Instant::now() + LATE_ACK_PATIENCE;
        let (chat, deed) = (post.chat.clone(), post.deed.clone());
        let channel_said = crate::i18n::gettext(
            self.locale,
            "WhatsApp did not confirm this. Check the channel on your phone before trying again.",
        )
        .into_owned();
        match deed {
            Deed::Publish => self.emit(Event::Error(channel_said)),
            Deed::Edit { generation, .. } => {
                self.edit_settled(chat, id.to_owned(), generation, Err(channel_said));
            }
            Deed::Revoke { restore, .. } => self.revoke_failed(&chat, id, restore, channel_said),
        }
    }

    /// Reports the changes the server left unanswered, and later lets go of
    /// them.
    pub(super) fn expire_channel_posts(&mut self) {
        let now = Instant::now();
        let due: Vec<(String, bool)> = self
            .channel_posts
            .iter()
            .filter(|(_, post)| post.deadline <= now)
            .map(|(id, post)| (id.clone(), post.reported))
            .collect();
        for (id, reported) in due {
            if reported {
                self.channel_posts.remove(&id);
            } else {
                self.post_unconfirmed(&id);
            }
        }
    }

    /// The connection is gone, and its acks with it.
    pub(super) fn abandon_channel_posts(&mut self) {
        let ids: Vec<String> = self.channel_posts.keys().cloned().collect();
        for id in ids {
            self.post_unconfirmed(&id);
        }
        self.channel_posts.clear();
    }

    /// A post made here also comes back from the channel, as anybody's would.
    /// It stays ours, and proves that it was published.
    pub(super) fn adopt_channel_echo(&mut self, existing: &Message, message: &mut Message) {
        if !is_channel(&message.chat) || !existing.from_me || message.from_me {
            return;
        }
        message.from_me = true;
        message.sender = existing.sender.clone();
        message.sender_name = None;
        message.status = Delivery::Sent;
        message.edited |= existing.edited;
        if matches!(existing.content, Content::Revoked) {
            message.content = Content::Revoked;
        }
        if matches!(
            self.channel_posts.get(&message.id),
            Some(ChannelPost {
                deed: Deed::Publish,
                ..
            })
        ) {
            self.channel_posts.remove(&message.id);
        }
    }

    /// Files what we are in each followed channel. One we may post in is
    /// listed even before its first post, unless it was deleted here; one
    /// that left the list loses its role.
    pub(super) fn channel_roles_listed(
        &mut self,
        generation: u64,
        roles: Vec<(ChatId, Option<ChannelRole>)>,
    ) {
        if generation != self.channel_list_generation {
            return;
        }
        for chat in self.archive.chats().unwrap_or_default() {
            if chat.channel_role.is_some() && !roles.iter().any(|(id, _)| *id == chat.id) {
                self.set_channel_role(&chat.id, None);
            }
        }
        for (chat, role) in roles {
            if role.is_some_and(ChannelRole::publishes)
                && matches!(self.archive.chat(&chat), Ok(None))
                && matches!(self.archive.removal_point(&chat), Ok(None))
            {
                self.ensure_chat(&chat, None);
            }
            self.set_channel_role(&chat, role);
        }
    }

    fn set_channel_role(&self, chat: &str, role: Option<ChannelRole>) {
        match self.archive.set_channel_role(chat, role) {
            Ok(true) => self.emit_chat(chat),
            Ok(false) => {}
            Err(error) => log::warn!("could not store a channel role: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::worker;
    use super::*;

    const CHANNEL: &str = "120363000000000001@newsletter";
    type Events = std::sync::mpsc::Receiver<Event>;

    fn channel(role: Option<ChannelRole>) -> (Worker, Events) {
        let (mut worker, events, _, _) = worker();
        worker.archive.ensure_chat(CHANNEL, "Fixture news").unwrap();
        worker.set_channel_role(CHANNEL, role);
        // An unsettled entry of an ordinary message must never be touched.
        worker
            .awaiting_ack
            .insert("other".into(), AwaitingAck::Message("1@lid".into()));
        let _ = drain(&events);
        (worker, events)
    }

    fn drain(events: &Events) -> Vec<Event> {
        events.try_iter().collect()
    }

    fn errors(events: &Events) -> usize {
        drain(events)
            .iter()
            .filter(|event| matches!(event, Event::Error(_)))
            .count()
    }

    fn post(worker: &Worker, id: &str) -> Message {
        worker.archive.message(CHANNEL, id).unwrap().unwrap()
    }

    fn text(worker: &Worker, id: &str) -> String {
        match post(worker, id).content {
            Content::Text { text, .. } => text,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn publish(worker: &mut Worker, id: &str) {
        worker.file_post(&CHANNEL.to_owned(), id, "Fixture".into(), None);
        worker.channel_step(id.into(), ChannelStep::Written);
    }

    fn published(worker: &mut Worker, id: &str) {
        publish(worker, id);
        answer(worker, id, None);
        assert_eq!(post(worker, id).status, Delivery::Sent);
    }

    fn answer(worker: &mut Worker, id: &str, error: Option<&str>) {
        let ack = wa_events::ServerAck::builder()
            .id(id.to_owned())
            .class("message".to_owned())
            .timestamp(whatsapp_rust::wacore::time::from_secs(140).unwrap())
            .maybe_error(error.map(str::to_owned))
            .build();
        worker.server_ack(&ack);
    }

    fn run_out(worker: &mut Worker, id: &str) {
        worker.channel_posts.get_mut(id).unwrap().deadline = Instant::now();
        worker.expire_channel_posts();
    }

    async fn write(worker: &mut Worker, text: &str) {
        worker
            .handle_command(Command::SendText {
                chat: CHANNEL.into(),
                text: text.into(),
                quoting: None,
                mentions: Vec::new(),
                preview: None,
            })
            .await;
    }

    fn refusal(events: &Events) -> Option<(Unsent, Refusal)> {
        drain(events).into_iter().find_map(|event| match event {
            Event::SendRefused { unsent, reason, .. } => Some((unsent, reason)),
            _ => None,
        })
    }

    #[test]
    fn the_servers_list_files_roles_and_takes_them_back() {
        let (mut worker, events) = channel(None);
        const OWNED: &str = "2@newsletter";
        const FOLLOWED: &str = "3@newsletter";
        let role = |worker: &Worker, id: &str| {
            worker
                .archive
                .chat(id)
                .unwrap()
                .and_then(|chat| chat.channel_role)
        };
        let generation = worker.channel_list_generation;
        worker.channel_roles_listed(
            generation,
            vec![
                (CHANNEL.into(), Some(ChannelRole::Admin)),
                (OWNED.into(), Some(ChannelRole::Owner)),
                (FOLLOWED.into(), Some(ChannelRole::Follower)),
            ],
        );
        assert_eq!(role(&worker, CHANNEL), Some(ChannelRole::Admin));
        assert_eq!(role(&worker, OWNED), Some(ChannelRole::Owner));
        assert!(
            worker.archive.chat(FOLLOWED).unwrap().is_none(),
            "a followed channel without posts files no chat"
        );
        assert!(drain(&events).iter().any(
            |event| matches!(event, Event::ChatUpdated(chat) if chat.id == CHANNEL && chat.can_publish())
        ));
        // An earlier connection's answer changes nothing.
        worker.channel_roles_listed(generation.wrapping_add(1), Vec::new());
        assert_eq!(role(&worker, CHANNEL), Some(ChannelRole::Admin));
        // Demoted in one, no longer following the other.
        worker.channel_roles_listed(
            generation,
            vec![(CHANNEL.into(), Some(ChannelRole::Follower))],
        );
        assert_eq!(role(&worker, CHANNEL), Some(ChannelRole::Follower));
        assert_eq!(role(&worker, OWNED), None);
    }

    #[test]
    fn library_roles_map_to_what_they_may_do() {
        for (theirs, publishes) in [
            (NewsletterRole::Owner, true),
            (NewsletterRole::Admin, true),
            (NewsletterRole::Subscriber, false),
            (NewsletterRole::Guest, false),
        ] {
            let role = ChannelRole::of(&theirs).unwrap();
            assert_eq!(role.publishes(), publishes, "{theirs:?}");
        }
    }

    #[tokio::test]
    async fn a_follower_cannot_post_edit_or_delete() {
        for role in [None, Some(ChannelRole::Follower)] {
            let (mut worker, events) = channel(role);
            write(&mut worker, "Fixture").await;
            assert_eq!(
                refusal(&events),
                Some((Unsent::Text("Fixture".into()), Refusal::NotChannelAdmin)),
                "{role:?}"
            );
            assert!(
                worker
                    .archive
                    .messages(CHANNEL, None, 9)
                    .unwrap()
                    .is_empty(),
                "nothing is filed as sent"
            );
        }
        // Demoted after posting: the earlier post stays as it is.
        let (mut worker, events) = channel(Some(ChannelRole::Admin));
        published(&mut worker, "p");
        worker.set_channel_role(CHANNEL, Some(ChannelRole::Follower));
        let _ = drain(&events);
        worker
            .handle_command(Command::EditText {
                chat: CHANNEL.into(),
                id: "p".into(),
                text: "Other".into(),
                mentions: Vec::new(),
            })
            .await;
        worker
            .handle_command(Command::Revoke {
                chat: CHANNEL.into(),
                id: "p".into(),
            })
            .await;
        assert_eq!(errors(&events), 2);
        assert_eq!(text(&worker, "p"), "Fixture");
        assert!(worker.channel_posts.is_empty());
    }

    #[tokio::test]
    async fn an_admins_text_waits_in_the_field_while_offline() {
        let (mut worker, events) = channel(Some(ChannelRole::Owner));
        write(&mut worker, "Fixture").await;
        assert_eq!(
            refusal(&events),
            Some((Unsent::Text("Fixture".into()), Refusal::Offline))
        );
    }

    #[tokio::test]
    async fn an_admin_is_told_that_only_text_goes() {
        let (mut worker, events) = channel(Some(ChannelRole::Admin));
        worker
            .handle_command(Command::SendLocation {
                chat: CHANNEL.into(),
                latitude: 1.0,
                longitude: 2.0,
                quoting: None,
            })
            .await;
        worker
            .handle_command(Command::SendStickerPack {
                chat: CHANNEL.into(),
                dir: "pack".into(),
            })
            .await;
        let said: Vec<String> = drain(&events)
            .into_iter()
            .filter_map(|event| match event {
                Event::Error(said) => Some(said),
                _ => None,
            })
            .collect();
        let expected = crate::model::channel_text_only(worker.locale);
        assert_eq!(said, [expected.as_ref(); 2]);
        assert!(
            worker
                .archive
                .messages(CHANNEL, None, 9)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_post_counts_as_sent_only_after_the_servers_ack() {
        let (mut worker, events) = channel(Some(ChannelRole::Admin));
        publish(&mut worker, "p");
        assert_eq!(post(&worker, "p").status, Delivery::Pending);
        answer(&mut worker, "p", None);
        let row = post(&worker, "p");
        assert_eq!((row.status, row.timestamp), (Delivery::Sent, 140));
        assert!(row.from_me);
        assert_eq!(errors(&events), 0);
        assert!(worker.channel_posts.is_empty());
        assert_eq!(worker.awaiting_ack.len(), 1, "only the other message");
        // A late report from the socket changes nothing.
        worker.channel_step("p".into(), ChannelStep::Unknown);
        assert_eq!(errors(&events), 0);
    }

    #[test]
    fn a_refused_post_is_marked_failed() {
        let (mut worker, events) = channel(Some(ChannelRole::Admin));
        publish(&mut worker, "p");
        answer(&mut worker, "p", Some("403"));
        assert_eq!(post(&worker, "p").status, Delivery::Failed);
        assert_eq!(errors(&events), 1);
        for (id, step) in [("q", ChannelStep::NotSent), ("r", ChannelStep::RoleUnknown)] {
            worker.file_post(&CHANNEL.to_owned(), id, "Fixture".into(), None);
            worker.channel_step(id.into(), step);
            assert_eq!(post(&worker, id).status, Delivery::Failed);
            assert_eq!(errors(&events), 1);
        }
        assert!(worker.channel_posts.is_empty());
    }

    #[test]
    fn a_role_lost_meanwhile_stops_the_post_and_closes_the_field() {
        let (mut worker, _events) = channel(Some(ChannelRole::Admin));
        worker.file_post(&CHANNEL.to_owned(), "p", "Fixture".into(), None);
        worker.channel_step("p".into(), ChannelStep::NotAdmin(ChannelRole::Follower));
        assert_eq!(post(&worker, "p").status, Delivery::Failed);
        assert!(!worker.archive.chat(CHANNEL).unwrap().unwrap().can_write());
    }

    #[test]
    fn an_unanswered_post_keeps_waiting_and_is_never_sent_again() {
        let (mut worker, events) = channel(Some(ChannelRole::Admin));
        publish(&mut worker, "p");
        run_out(&mut worker, "p");
        assert_eq!(errors(&events), 1);
        assert_eq!(post(&worker, "p").status, Delivery::Pending);
        worker.expire_channel_posts();
        worker.channel_step("p".into(), ChannelStep::Unknown);
        assert_eq!(errors(&events), 0, "said once");
        // The answer may still come.
        answer(&mut worker, "p", None);
        assert_eq!(post(&worker, "p").status, Delivery::Sent);

        // The connection ends first: unknown too, and nothing is left to send.
        publish(&mut worker, "q");
        let _ = drain(&events);
        worker.abandon_channel_posts();
        assert_eq!(errors(&events), 1);
        assert_eq!(post(&worker, "q").status, Delivery::Pending);
        assert!(worker.channel_posts.is_empty());

        // Even its second wait ends.
        publish(&mut worker, "r");
        run_out(&mut worker, "r");
        run_out(&mut worker, "r");
        assert!(worker.channel_posts.is_empty());
        assert_eq!(post(&worker, "r").status, Delivery::Pending);
    }

    #[test]
    fn a_post_that_comes_back_is_ours_and_confirmed() {
        let (mut worker, events) = channel(Some(ChannelRole::Admin));
        publish(&mut worker, "p");
        run_out(&mut worker, "p");
        let _ = drain(&events);
        let echo = Message {
            from_me: false,
            sender: CHANNEL.into(),
            sender_name: Some("Fixture news".into()),
            status: Delivery::None,
            ..post(&worker, "p")
        };
        worker.store_message(echo, None, Some("Fixture news"));
        let row = post(&worker, "p");
        assert!(row.from_me);
        assert_eq!(row.status, Delivery::Sent);
        assert!(worker.channel_posts.is_empty());
        assert_eq!(worker.archive.chat(CHANNEL).unwrap().unwrap().unread, 0);
        assert!(
            !drain(&events)
                .iter()
                .any(|event| matches!(event, Event::Incoming { .. })),
            "our own post does not notify"
        );
    }

    #[test]
    fn an_edit_lands_only_once_accepted() {
        let (mut worker, events) = channel(Some(ChannelRole::Owner));
        published(&mut worker, "p");
        let chat = CHANNEL.to_owned();
        worker.start_edit(&chat, "p", "Better".into());
        assert_eq!(text(&worker, "p"), "Fixture");
        assert!(
            worker.post_blocker(CHANNEL, "p").is_some(),
            "a second change would share the ack"
        );
        answer(&mut worker, "p", None);
        assert_eq!(text(&worker, "p"), "Better");
        assert!(post(&worker, "p").edited);

        let _ = drain(&events);
        worker.start_edit(&chat, "p", "Worse".into());
        answer(&mut worker, "p", Some("403"));
        assert_eq!(text(&worker, "p"), "Better");
        assert_eq!(errors(&events), 1);

        // Unknown, then accepted after all.
        worker.start_edit(&chat, "p", "Late".into());
        run_out(&mut worker, "p");
        assert_eq!(text(&worker, "p"), "Better");
        assert_eq!(errors(&events), 1);
        answer(&mut worker, "p", None);
        assert_eq!(text(&worker, "p"), "Late");
    }

    #[test]
    fn a_deletion_is_undone_unless_accepted() {
        let (mut worker, events) = channel(Some(ChannelRole::Owner));
        published(&mut worker, "p");
        let chat = CHANNEL.to_owned();
        let _ = drain(&events);
        worker.start_post_revoke(&chat, "p");
        answer(&mut worker, "p", Some("403"));
        assert_eq!(text(&worker, "p"), "Fixture");
        assert_eq!(errors(&events), 1);

        worker.start_post_revoke(&chat, "p");
        run_out(&mut worker, "p");
        assert_eq!(text(&worker, "p"), "Fixture", "unknown is not deleted");
        assert_eq!(errors(&events), 1);
        answer(&mut worker, "p", None);
        assert!(matches!(post(&worker, "p").content, Content::Revoked));
        assert_eq!(errors(&events), 0);
    }

    /// A post WhatsApp refused has nothing in the channel to delete.
    #[tokio::test]
    async fn only_a_confirmed_post_of_ours_is_deleted_there() {
        let (mut worker, events) = channel(Some(ChannelRole::Owner));
        published(&mut worker, "p");
        worker
            .archive
            .set_status(CHANNEL, "p", Delivery::Failed, 1)
            .unwrap();
        let _ = drain(&events);
        worker
            .handle_command(Command::Revoke {
                chat: CHANNEL.into(),
                id: "p".into(),
            })
            .await;
        assert!(drain(&events).iter().any(
            |event| matches!(event, Event::Error(why) if why == "Could not delete the message")
        ));
        assert_eq!(text(&worker, "p"), "Fixture");
    }
}
