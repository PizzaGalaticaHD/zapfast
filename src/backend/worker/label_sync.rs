//! Reads the phone's labels and sends the ones changed here
//! (see `archive::label_sync`).

use super::*;
use crate::archive::{LabelChange, PhoneLabel, PhoneLabelChat, PhoneLabels};
use whatsapp_rust::{ChatLabel, ChatLabelChange, ChatLabelsView, LabelWriteOutcome};

/// Lets a burst of changes from the phone, or the first sync, settle.
const SETTLE: Duration = Duration::from_secs(4);
/// Wait before looking again when the phone's copy did not catch up at once.
const CATCH_UP: Duration = Duration::from_secs(60);
/// Most chat changes in one request.
const BATCH: usize = 50;

/// One read or send at a time.
#[derive(Default)]
pub(super) struct LabelSync {
    busy: bool,
    due: Option<Instant>,
    failures: u32,
    /// The phone's copy as last read, for the details a change must keep.
    view: Option<ChatLabelsView>,
}

impl LabelSync {
    fn look_in(&mut self, wait: Duration) {
        let at = Instant::now() + wait;
        self.due = Some(self.due.map_or(at, |due| due.min(at)));
    }

    fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
        let seconds = (30 * (1_u64 << (self.failures - 1).min(5))).min(15 * 60);
        self.due = Some(Instant::now() + Duration::from_secs(seconds));
        log::debug!("label sync paused; retrying in {seconds} seconds");
    }
}

/// The phone's own lists, in the archive's terms.
fn phone_labels(view: &ChatLabelsView, chat_of: impl Fn(&Jid) -> String) -> PhoneLabels {
    let numbers = view.labels.iter().map(|label| &label.id);
    let numbers = numbers.chain(view.memberships.iter().map(|entry| &entry.label_id));
    PhoneLabels {
        highest_id: numbers.filter_map(|id| id.parse().ok()).max().unwrap_or(0),
        labels: view
            .labels
            .iter()
            .filter(|label| label.is_custom())
            .map(|label| PhoneLabel {
                id: label.id.clone(),
                name: label.name.clone(),
                color: label.color,
            })
            .collect(),
        chats: view
            .memberships
            .iter()
            .map(|entry| PhoneLabelChat {
                label: entry.label_id.clone(),
                chat: chat_of(&entry.chat_jid),
                jid: entry.chat_jid.to_string(),
            })
            .collect(),
    }
}

/// The definition to write, keeping what the phone set besides name and colour.
fn definition(view: Option<&ChatLabelsView>, id: &str, name: &str, color: i32) -> ChatLabel {
    let mut label = view
        .and_then(|view| view.label(id).cloned())
        .unwrap_or_else(|| ChatLabel::custom(id, name));
    label.name = name.to_owned();
    label.color = Some(color);
    label
}

/// Sends `changes` in order, returning those the server took and whether the
/// phone's copy here already shows them.
async fn send(
    client: &Client,
    view: Option<ChatLabelsView>,
    changes: Vec<LabelChange>,
) -> (Vec<LabelChange>, bool, bool) {
    let mut taken = Vec::new();
    let mut current = true;
    let guard = match client.labels().guard() {
        Ok(guard) => guard,
        Err(_) => return (taken, false, false),
    };
    let mut chats = Vec::new();
    for change in changes {
        let result = match &change {
            LabelChange::Write {
                phone, name, color, ..
            } => {
                let label = definition(view.as_ref(), phone, name, *color);
                guard.write_label(&label).await
            }
            LabelChange::Delete { phone } => guard.delete_label(phone).await,
            LabelChange::Chat { .. } => {
                chats.push(change);
                continue;
            }
        };
        match result {
            Ok(outcome) => {
                current &= outcome == LabelWriteOutcome::Synced;
                taken.push(change);
            }
            Err(error) => {
                log::debug!("label not synced: {error}");
                return (taken, current, false);
            }
        }
    }
    for batch in chats.chunks(BATCH) {
        let mut targets: Vec<(&str, Jid, bool)> = Vec::new();
        for change in batch {
            let LabelChange::Chat {
                phone,
                chat,
                jids,
                add,
                ..
            } = change
            else {
                continue;
            };
            if *add {
                targets.extend(Worker::jid_of(chat).map(|jid| (phone.as_str(), jid, true)));
            } else {
                let jids = jids.iter().filter_map(|jid| jid.parse().ok());
                targets.extend(jids.map(|jid| (phone.as_str(), jid, false)));
            }
        }
        if !targets.is_empty() {
            let wire: Vec<ChatLabelChange<'_>> = targets
                .iter()
                .map(|(label_id, chat_jid, add)| {
                    if *add {
                        ChatLabelChange::Add { label_id, chat_jid }
                    } else {
                        ChatLabelChange::Remove { label_id, chat_jid }
                    }
                })
                .collect();
            match guard.apply_chat_labels(&wire).await {
                Ok(outcome) => current &= outcome == LabelWriteOutcome::Synced,
                Err(error) => {
                    log::debug!("chat labels not synced: {error}");
                    return (taken, current, false);
                }
            }
        }
        taken.extend(batch.iter().cloned());
    }
    (taken, current, true)
}

impl Worker {
    /// The phone's labels changed, or a connection started.
    pub(super) fn phone_labels_changed(&mut self) {
        self.label_sync.look_in(SETTLE);
    }

    /// A label changed here.
    pub(super) fn labels_changed_here(&mut self) {
        self.label_sync.look_in(Duration::from_secs(1));
    }

    /// Reads the phone's labels when something asked for it.
    pub(super) fn pump_label_sync(&mut self) {
        let due = self.label_sync.due.is_some_and(|due| Instant::now() >= due);
        if !due || self.label_sync.busy || !matches!(self.status, LinkStatus::Connected) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.label_sync.busy = true;
        self.label_sync.due = None;
        let sender = self.wa_sender.clone();
        let session = self.account_session;
        tokio::spawn(async move {
            let read = async {
                let guard = client.labels().guard()?;
                let view = guard.view_all().await?;
                if view.is_synced() {
                    return Ok(view);
                }
                // An account linked before labels were kept has no copy yet.
                guard.rebuild_if_uninitialized().await?;
                guard.view_all().await
            };
            let result: Result<ChatLabelsView, whatsapp_rust::AppStateError> = read.await;
            let view = match result {
                Ok(view) => Some(view).filter(ChatLabelsView::is_synced),
                Err(error) => {
                    log::debug!("could not read the phone's labels: {error}");
                    None
                }
            };
            let _ = sender.send(RuntimeEvent::LabelsRead {
                session,
                view: view.map(Box::new),
            });
        });
    }

    pub(super) fn labels_read(&mut self, session: u64, view: Option<Box<ChatLabelsView>>) {
        if session != self.account_session {
            return;
        }
        self.label_sync.busy = false;
        let Some(view) = view else {
            self.label_sync.failed();
            return;
        };
        self.label_sync.failures = 0;
        let changes = self.take_phone_labels(&view);
        self.label_sync.view = Some(*view);
        let Some(client) = self.client.clone().filter(|_| !changes.is_empty()) else {
            return;
        };
        self.label_sync.busy = true;
        let sender = self.wa_sender.clone();
        let view = self.label_sync.view.clone();
        tokio::spawn(async move {
            let (taken, current, complete) = send(&client, view, changes).await;
            let _ = sender.send(RuntimeEvent::LabelsSent {
                session,
                taken,
                current,
                complete,
            });
        });
    }

    /// Merges the phone's labels into the archive; returns what to send.
    fn take_phone_labels(&mut self, view: &ChatLabelsView) -> Vec<LabelChange> {
        let phone = phone_labels(view, |jid| self.canonical(jid));
        match self.archive.merge_phone_labels(&phone, crate::util::now()) {
            Ok(merged) => {
                if merged.labels_changed {
                    self.emit_labels();
                }
                for chat in merged.chats {
                    self.emit_chat(&chat);
                }
                merged.send
            }
            Err(error) => {
                log::warn!("could not apply the phone's labels: {error}");
                Vec::new()
            }
        }
    }

    pub(super) fn labels_sent(
        &mut self,
        session: u64,
        taken: &[LabelChange],
        current: bool,
        complete: bool,
    ) {
        if session != self.account_session {
            return;
        }
        self.label_sync.busy = false;
        if let Err(error) = self.archive.label_changes_sent(taken) {
            log::warn!("could not record the label sync: {error}");
        }
        if !complete {
            self.label_sync.failed();
        } else if current {
            self.label_sync.look_in(Duration::from_secs(1));
        } else {
            self.label_sync.look_in(CATCH_UP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, worker};
    use super::*;
    use whatsapp_rust::{ChatLabelMembership, ChatLabelsSyncState};

    fn view(labels: Vec<ChatLabel>, chats: &[(&str, &str)]) -> ChatLabelsView {
        ChatLabelsView::new(
            ChatLabelsSyncState::Synced { version: 3 },
            labels,
            chats
                .iter()
                .map(|(label, chat)| ChatLabelMembership::new(*label, chat.parse().unwrap()))
                .collect(),
        )
    }

    #[tokio::test]
    async fn phone_lists_arrive_under_phone_numbers_without_system_ones() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.learn_lid("167650256810092", "4917663430455");
        worker.archive.ensure_chat(PEER, "Ada").unwrap();
        let mut unread = ChatLabel::new("30", "Unread");
        unread.list_type = Some(1);
        let read = view(
            vec![ChatLabel::custom("4", "Clientes"), unread],
            &[("4", "167650256810092@lid")],
        );
        worker.labels_read(worker.account_session, Some(Box::new(read.clone())));
        let labels = worker.archive.labels().unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(
            worker.archive.chat_labels(PEER).unwrap(),
            [labels[0].id.clone()]
        );

        // Taken off here: the phone's own name for the chat goes back to it,
        // and a new label steps over the system list's number.
        worker.archive.set_chat_labels(PEER, &[]).unwrap();
        worker.archive.create_label("Nova", "#f74848", 9).unwrap();
        let send = worker.take_phone_labels(&read);
        assert!(send.iter().any(|change| matches!(
            change,
            LabelChange::Chat { jids, add: false, .. } if jids == &["167650256810092@lid"]
        )));
        assert!(send.iter().any(|change| matches!(
            change,
            LabelChange::Write { phone, .. } if phone == "31"
        )));
    }

    #[tokio::test]
    async fn an_unread_copy_or_another_account_changes_nothing() {
        let (mut worker, _events, _inbox, _wa) = worker();
        worker.archive.create_label("Minha", "#f74848", 1).unwrap();
        worker.labels_read(worker.account_session, None);
        assert_eq!(worker.archive.labels().unwrap().len(), 1);
        assert!(worker.label_sync.due.is_some(), "tried again later");
        let read = view(vec![ChatLabel::custom("4", "Clientes")], &[]);
        worker.labels_read(worker.account_session.wrapping_add(1), Some(Box::new(read)));
        assert_eq!(worker.archive.labels().unwrap().len(), 1);
    }

    #[test]
    fn a_rename_keeps_what_the_phone_set() {
        let mut theirs = ChatLabel::custom("4", "Clientes");
        theirs.order_index = Some(7);
        let read = view(vec![theirs], &[]);
        let label = definition(Some(&read), "4", "VIP", 13);
        assert_eq!((label.name.as_str(), label.color), ("VIP", Some(13)));
        assert_eq!(label.order_index, Some(7));
        assert!(definition(Some(&read), "5", "Nova", 1).is_custom());
    }
}
