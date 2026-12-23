//! Reminders to send a message, from the window's side: when one is due, the
//! desktop hears of it once, and the person who opens it finds its text in
//! the message field. What it draws is in `ui::reminders`.
//!
//! A reminder never sends its text. It ends in the message field, where the
//! person presses Enter or does not, and a test checks that no code here names
//! a way to send.

use super::*;
use crate::i18n::{gettext, ngettext, pgettext};
use crate::reminders::{
    Act, Editor, LIST_TARGET, Place, Reminder, Request, Standing, View, target,
};

/// The longest wait between two looks at the clock while a reminder waits: a
/// clock set forward, or a computer that slept, is noticed within it.
const LOOK_AGAIN: i64 = 30;
/// How much of the text a notification carries.
const NOTIFIED_TEXT: usize = 300;

/// A reminder as the list shows it.
pub(crate) struct Row {
    pub account: AccountId,
    /// The account's name, with several linked.
    pub label: Option<String>,
    /// The chat's title, or `None` for one that must not be named: locked
    /// with its folder closed, or not known here.
    pub title: Option<String>,
    pub reminder: Reminder,
    /// Whether its text is in the message field already.
    pub placed: bool,
}

impl App {
    /// Looks at the clock: announces what came due, and asks for the next
    /// look. It only ever announces.
    pub(super) fn tick_reminders(&mut self, ctx: &egui::Context) {
        self.forget_emptied_reminders();
        if self
            .accounts
            .iter()
            .all(|account| account.reminders.is_empty())
        {
            return;
        }
        let now = crate::util::now();
        // Nobody sees a notification on a display that is off: it comes once
        // the display is back.
        if !self.power.conditions().display_off {
            let (active, hidden) = (self.active, self.events_hidden);
            for index in 0..self.accounts.len() {
                if self.accounts[index]
                    .reminders
                    .iter()
                    .any(|reminder| reminder.unannounced(now))
                {
                    self.active = index;
                    self.events_hidden = index != active;
                    self.announce_reminders(now);
                }
            }
            self.active = active;
            self.events_hidden = hidden;
        }
        let next = self
            .accounts
            .iter()
            .flat_map(|account| &account.reminders)
            .filter_map(|reminder| reminder.next_change(now))
            .min();
        if let Some(next) = next {
            let wait = (next - now).clamp(1, LOOK_AGAIN);
            ctx.request_repaint_after(Duration::from_secs(wait as u64));
        }
    }

    /// Tells the person, once, about the account's reminders that came due.
    /// Several at once, as after a night with ZapFast closed, share one
    /// notification.
    fn announce_reminders(&mut self, now: i64) {
        let mut due = Vec::new();
        let account = self.account_mut();
        for reminder in &mut account.reminders {
            if reminder.unannounced(now) {
                reminder.announced = true;
                account
                    .reminders_announced
                    .insert((reminder.id, reminder.at));
                account.backend.send(Command::Reminder(Request::Announced {
                    id: reminder.id,
                    at: reminder.at,
                }));
                due.push(reminder.clone());
            }
        }
        let Some(first) = due.first() else {
            return;
        };
        // A muted account notifies of nothing: the list, the strip in the
        // chat and the rail's count still say it is due.
        if !self.account().settings.notifications {
            return;
        }
        let private = self.app_lock.is_locked()
            || !self.settings.notification_content
            || due
                .iter()
                .any(|reminder| self.chat(&reminder.chat).is_none_or(|chat| chat.locked));
        let one = due.len() == 1;
        let (title, body) = if private {
            (
                "ZapFast".to_owned(),
                // Translators: the body of a notification that hides who the
                // reminder is for and what it says.
                pgettext(self.locale, "notification", "You have a reminder").into_owned(),
            )
        } else {
            let label = self
                .has_several_accounts()
                .then(|| self.account().display_label(self.locale));
            let (title, body) = if one {
                let title = if first.standing(now) == Standing::Overdue {
                    gettext(self.locale, "Overdue reminder to send: {name}")
                } else {
                    gettext(self.locale, "Reminder to send: {name}")
                };
                (
                    title.replace("{name}", &self.chat_title_of(&first.chat)),
                    first.text.chars().take(NOTIFIED_TEXT).collect(),
                )
            } else {
                let count = due.len() as u32;
                (
                    gettext(self.locale, "Reminders to send").into_owned(),
                    ngettext(
                        self.locale,
                        "{} reminder is due",
                        "{} reminders are due",
                        count,
                    )
                    .replace("{}", &count.to_string()),
                )
            };
            crate::notify::lines(self.locale, &title, false, "", &body, label.as_deref())
        };
        let picture = (one && !private)
            .then(|| self.cached_avatar(&first.chat))
            .flatten();
        let (chat, id) = if one {
            (first.chat.clone(), first.id)
        } else {
            (String::new(), LIST_TARGET)
        };
        let sound = notification_sound(&self.settings, None, false, false);
        let waker = self.waker.clone();
        self.notifications.show(
            self.locale,
            title,
            body,
            picture,
            sound,
            crate::notify::NotificationTarget {
                account: self.account().id.clone(),
                chat,
                message: Some(target(id)),
            },
            std::sync::Arc::clone(&self.notification_opens),
            move || waker.wake(),
            false,
        );
    }

    /// The archive's list. What was announced, canceled or finished here in
    /// the meantime stays so, whatever an answer already on its way says.
    pub(super) fn reminders_loaded(&mut self, list: Vec<Reminder>) {
        let account = self.account_mut();
        account
            .reminders_gone
            .retain(|id| list.iter().any(|reminder| reminder.id == *id));
        account.reminders = list
            .into_iter()
            .filter(|reminder| !account.reminders_gone.contains(&reminder.id))
            .map(|mut reminder| {
                reminder.announced |= account
                    .reminders_announced
                    .contains(&(reminder.id, reminder.at));
                reminder
            })
            .collect();
    }

    /// Gives a new reminder's text back when it could not be stored.
    pub(super) fn reminder_not_saved(&mut self, reminder: Reminder) {
        if reminder.id == 0 {
            let chat = reminder.chat;
            let join = |kept: &str| {
                if kept.trim().is_empty() {
                    reminder.text.clone()
                } else {
                    format!("{}\n{}", kept.trim_end(), reminder.text)
                }
            };
            if !self.events_hidden && self.open_chat.as_deref() == Some(chat.as_str()) {
                if self.editing.is_some() {
                    // The field holds another message: back to the dialog.
                    let editor =
                        Editor::new(chat, reminder.text, reminder.mentions, crate::util::now());
                    self.reminder_editor = Some((self.account().id.clone(), editor));
                    self.dialog = Some(Dialog::Reminders(View::Editor));
                } else {
                    self.composer = join(&self.composer);
                    self.keep_field(&chat);
                }
            } else {
                let text = join(self.drafts.get(&chat).map_or("", String::as_str));
                self.store_draft(&chat, &text);
                self.drafts.insert(chat, text);
            }
            self.toast_error(gettext(
                self.locale,
                "The reminder could not be saved. Its text is back in the chat.",
            ));
        } else {
            self.toast_error(gettext(self.locale, "The reminder could not be changed."));
        }
    }

    /// Stores what the open chat's message field holds, as leaving the chat
    /// would: with files staged, the field is one file's caption, and the
    /// first file's is the draft.
    fn keep_field(&mut self, chat: &str) {
        self.stash_caption();
        let text = self
            .pending
            .first()
            .map_or(&self.composer, |staged| &staged.caption);
        self.store_draft(chat, text);
    }

    /// The person sent `text` to `chat`: the reminders it came from are done.
    /// One due counts by its text too, since after a restart the message
    /// field holds it as an ordinary draft.
    pub(super) fn finish_reminders(&mut self, chat: &str, text: &str) {
        let now = crate::util::now();
        let done: Vec<i64> = self
            .reminders
            .iter()
            .filter(|reminder| {
                reminder.chat == chat
                    && (self.reminders_placed.contains(&reminder.id)
                        || (reminder.standing(now) != Standing::Waiting
                            && reminder.text.trim() == text.trim()))
            })
            .map(|reminder| reminder.id)
            .collect();
        for id in done {
            self.drop_reminder(id);
        }
    }

    /// Takes a reminder of the current account off the list for good.
    fn drop_reminder(&mut self, id: i64) {
        let account = self.account_mut();
        let Some(index) = account
            .reminders
            .iter()
            .position(|reminder| reminder.id == id)
        else {
            return;
        };
        let reminder = account.reminders.remove(index);
        account.reminders_placed.remove(&id);
        account.reminders_gone.insert(id);
        account.backend.send(Command::Reminder(Request::Delete(id)));
        let account = account.id.clone();
        self.notifications.clear_reminder(&account, &reminder.chat);
    }

    /// A message field emptied without a send no longer holds the reminder's
    /// text: what is written there next is something else.
    fn forget_emptied_reminders(&mut self) {
        let (active, editing) = (self.active, self.editing.is_some());
        let captioned =
            |staged: &[Staged]| staged.iter().any(|file| !file.caption.trim().is_empty());
        let written = !self.composer.trim().is_empty() || captioned(&self.pending);
        for (index, account) in self.accounts.iter_mut().enumerate() {
            if account.reminders_placed.is_empty() {
                continue;
            }
            let Account {
                reminders,
                reminders_placed,
                drafts,
                attachment_drafts,
                open_chat,
                ..
            } = account;
            reminders_placed.retain(|id| {
                reminders
                    .iter()
                    .find(|reminder| reminder.id == *id)
                    .is_some_and(|reminder| {
                        if index == active && open_chat.as_ref() == Some(&reminder.chat) {
                            // An edit borrows the field for a while.
                            written || editing
                        } else {
                            drafts
                                .get(&reminder.chat)
                                .is_some_and(|text| !text.trim().is_empty())
                                || attachment_drafts
                                    .get(&reminder.chat)
                                    .is_some_and(|draft| captioned(&draft.pending))
                        }
                    })
            });
        }
    }

    /// Forgets every reminder of an account that was unlinked. The worker
    /// empties its archive.
    pub(super) fn forget_reminders(&mut self) {
        let account = self.account_mut();
        account.reminders.clear();
        account.reminders_placed.clear();
        account.reminders_announced.clear();
        account.reminders_gone.clear();
        if !self.events_hidden {
            self.reminder_editor = None;
            self.reminder_after_unlock = None;
            if matches!(self.dialog, Some(Dialog::Reminders(_))) {
                self.dialog = None;
            }
        }
    }

    /// Takes a chat's reminders off the screen when it is locked or deleted.
    pub(super) fn leave_reminders(&mut self, chat: &str) {
        let account = self.account().id.clone();
        self.notifications.clear_reminder(&account, chat);
        if self.events_hidden {
            return;
        }
        let edited = self
            .reminder_editor
            .as_ref()
            .is_some_and(|(owner, editor)| *owner == account && editor.chat == chat);
        if edited {
            self.reminder_editor = None;
        }
        let shown = match &self.dialog {
            Some(Dialog::Reminders(View::Editor)) => edited,
            Some(Dialog::Reminders(View::Conflict(id))) => self
                .reminders
                .iter()
                .any(|reminder| reminder.id == *id && reminder.chat == chat),
            Some(Dialog::Reminders(View::List(Some(listed)))) => listed == chat,
            _ => false,
        };
        if shown {
            self.dialog = None;
        }
    }

    /// Whether a chat's reminders must not say who they are for or what they
    /// hold: it is locked and its folder is closed, or it is not known here.
    fn reminder_private(&self, account: &Account, chat: &str) -> bool {
        let folder_open = account.id == self.account().id && self.locked_folder_open();
        account
            .chats
            .iter()
            .find(|known| known.id == chat)
            .is_none_or(|known| known.locked && !folder_open)
    }

    /// Whether the account on screen may show what `chat`'s reminders hold:
    /// a dialog left open when its folder closes must not.
    pub(crate) fn may_show_reminder(&self, chat: &str) -> bool {
        !self.reminder_private(self.account(), chat)
    }

    /// The reminders to list, soonest first: one chat's of the account on
    /// screen, or every account's.
    pub(crate) fn reminder_rows(&mut self, only: Option<&str>) -> Vec<Row> {
        let several = self.has_several_accounts();
        let active = self.active;
        let mut rows = Vec::new();
        for index in 0..self.accounts.len() {
            if only.is_some() && index != active {
                continue;
            }
            let account = &self.accounts[index];
            let listed: Vec<(bool, Reminder)> = account
                .reminders
                .iter()
                .filter(|reminder| only.is_none_or(|chat| reminder.chat == chat))
                .map(|reminder| {
                    (
                        self.reminder_private(account, &reminder.chat),
                        reminder.clone(),
                    )
                })
                .collect();
            // Names are read through the account they belong to.
            self.active = index;
            for (private, reminder) in listed {
                rows.push(Row {
                    account: self.account().id.clone(),
                    label: several.then(|| self.account().display_label(self.locale)),
                    title: (!private).then(|| self.chat_title_of(&reminder.chat)),
                    placed: self.reminders_placed.contains(&reminder.id),
                    reminder,
                });
            }
        }
        self.active = active;
        rows.sort_by_key(|row| row.reminder.at);
        rows
    }

    /// Whether any account has a reminder, which the rail then offers.
    pub(crate) fn has_reminders(&self) -> bool {
        self.accounts
            .iter()
            .any(|account| !account.reminders.is_empty())
    }

    /// How many reminders are due, in every account: a muted one shows them
    /// here and nowhere else.
    pub(crate) fn due_reminders(&self) -> u32 {
        let now = crate::util::now();
        self.accounts
            .iter()
            .flat_map(|account| &account.reminders)
            .filter(|reminder| reminder.standing(now) != Standing::Waiting)
            .count() as u32
    }

    pub(super) fn apply_reminder(&mut self, act: Act, ctx: &egui::Context) {
        match act {
            Act::New => self.new_reminder(),
            Act::Shortcut => {
                let written = !self.composer.trim().is_empty() && self.editing.is_none();
                if written && self.open_chat.is_some() && self.chat_view() {
                    self.new_reminder();
                } else {
                    self.show_reminders(None);
                }
            }
            Act::Show(chat) => self.show_reminders(chat),
            Act::Edit { account, id } => self.edit_reminder(&account, id),
            Act::Save => self.save_reminder(),
            Act::Open { account, id } => self.open_reminder(&account, id, ctx),
            Act::Place { id, how } => self.place_reminder(id, how, ctx),
            Act::Dismiss { account, id } => {
                let Some(index) = self.accounts.iter().position(|known| known.id == account) else {
                    return;
                };
                let active = std::mem::replace(&mut self.active, index);
                self.drop_reminder(id);
                self.active = active;
            }
        }
    }

    fn show_reminders(&mut self, chat: Option<ChatId>) {
        // The list answers the notifications that led to it.
        for account in &self.accounts {
            self.notifications.clear_reminder(&account.id, "");
        }
        self.reminder_editor = None;
        self.dialog = Some(Dialog::Reminders(View::List(chat)));
    }

    /// Whether the open account can write in `chat` now.
    fn can_write_in(&self, chat: &str) -> bool {
        self.chat(chat).is_some_and(Chat::can_send) && !self.blocklist.contains(chat)
    }

    /// Starts a reminder from what the open chat's message field holds.
    fn new_reminder(&mut self) {
        let Some(chat) = self.open_chat.clone() else {
            return;
        };
        if !self.can_write_in(&chat) {
            self.toast_error(gettext(self.locale, "You cannot write in this chat."));
            return;
        }
        if self.editing.is_some() {
            self.toast_error(gettext(
                self.locale,
                "Finish or cancel the edit before setting a reminder.",
            ));
            return;
        }
        let now = crate::util::now();
        let text = self.composer.trim().to_owned();
        let mentions = self
            .composer_mentions
            .iter()
            .map(|mention| (mention.id.clone(), mention.name.clone()))
            .collect();
        // Text a reminder brought is that reminder, put off once more.
        let placed = self.reminders.iter().find(|reminder| {
            reminder.chat == chat
                    && self.reminders_placed.contains(&reminder.id)
                    // With files staged, it may be another file's caption.
                    && (self.pending.is_empty()
                        || self.composer.contains(reminder.text.trim()))
        });
        let mut editor = match placed {
            Some(reminder) => {
                let mut editor = Editor::change(reminder, now);
                editor.text = text;
                editor.mentions = mentions;
                editor
            }
            None => Editor::new(chat, text, mentions, now),
        };
        editor.source = Some(self.composer.clone());
        editor.attachments = !self.pending.is_empty();
        editor.reply = self.reply_to.is_some();
        self.picker = None;
        self.composer_tools_open = false;
        self.reminder_editor = Some((self.account().id.clone(), editor));
        self.dialog = Some(Dialog::Reminders(View::Editor));
    }

    fn edit_reminder(&mut self, account: &AccountId, id: i64) {
        let back = match &self.dialog {
            Some(Dialog::Reminders(View::List(chat))) => Some(chat.clone()),
            _ => None,
        };
        self.switch_account(account);
        let Some(reminder) = self.reminders.iter().find(|reminder| reminder.id == id) else {
            return;
        };
        if self.reminder_private(self.account(), &reminder.chat) {
            return;
        }
        let mut editor = Editor::change(reminder, crate::util::now());
        editor.back = back;
        self.reminder_editor = Some((account.clone(), editor));
        self.dialog = Some(Dialog::Reminders(View::Editor));
    }

    fn save_reminder(&mut self) {
        let Some((account, editor)) = self.reminder_editor.clone() else {
            return;
        };
        let text = editor.text.trim();
        // The view says what is wrong with a time that cannot be kept.
        let Ok(at) = editor.check(crate::util::now()) else {
            return;
        };
        if account != self.account().id || text.is_empty() || self.chat(&editor.chat).is_none() {
            return;
        }
        // One finished or dismissed while it was being changed is set anew.
        let known = self.reminders.iter().any(|known| known.id == editor.id);
        let reminder = Reminder {
            id: if known { editor.id } else { 0 },
            chat: editor.chat.clone(),
            text: text.to_owned(),
            mentions: editor
                .mentions
                .iter()
                .filter(|(_, name)| text.contains(&format!("@{name}")))
                .cloned()
                .collect(),
            at,
            offset: crate::util::utc_offset(at).unwrap_or_default(),
            announced: false,
        };
        self.reminders_announced
            .retain(|(id, _)| *id != reminder.id);
        self.reminders_placed.remove(&reminder.id);
        self.notifications.clear_reminder(&account, &reminder.chat);
        if let Some(shown) = self
            .reminders
            .iter_mut()
            .find(|known| known.id == reminder.id)
        {
            *shown = reminder.clone();
        }
        self.backend
            .send(Command::Reminder(Request::Save(reminder)));
        // The text moved from the message field to the reminder.
        if let Some(source) = editor.source.filter(|source| !source.trim().is_empty())
            && self.open_chat.as_deref() == Some(editor.chat.as_str())
            && self.editing.is_none()
            && self.composer == source
        {
            self.composer.clear();
            self.composer_mentions.clear();
            self.prefilled = None;
            self.emoji_start = None;
            self.mention_start = None;
            self.stop_composing(&editor.chat);
            // Nor does it come back when the files staged beside it go.
            if self.before_attaching.0 == source {
                self.before_attaching = Default::default();
            }
            self.keep_field(&editor.chat);
        }
        self.reminder_editor = None;
        self.dialog = editor.back.map(|chat| Dialog::Reminders(View::List(chat)));
        self.focus_composer = self.dialog.is_none();
        self.toast(
            gettext(self.locale, "Reminder set: {when}")
                .replace("{when}", &crate::util::coming_stamp(self.locale, at)),
        );
    }

    /// Opens a reminder's chat with its text in the message field, from the
    /// list or a clicked notification. A draft already there is never
    /// touched: the person is asked what to do with it.
    pub(super) fn open_reminder(&mut self, account: &AccountId, id: i64, ctx: &egui::Context) {
        if !self.accounts.iter().any(|known| known.id == *account) {
            return;
        }
        if id == LIST_TARGET {
            self.show_reminders(None);
            return;
        }
        self.switch_account(account);
        let Some(reminder) = self
            .reminders
            .iter()
            .find(|reminder| reminder.id == id)
            .cloned()
        else {
            self.toast(gettext(
                self.locale,
                "This reminder is no longer on the list.",
            ));
            return;
        };
        let chat = reminder.chat.clone();
        if self.chat(&chat).is_some_and(|chat| chat.locked) && !self.locked_folder_open() {
            // Its folder's password first, then the reminder.
            self.reminder_after_unlock = Some((account.clone(), id));
            self.apply(Action::OpenLockedFolder, ctx);
            return;
        }
        if !self.can_write_in(&chat) {
            self.show_reminders(None);
            self.toast_error(gettext(self.locale, "You cannot write in this chat."));
            return;
        }
        if self.dialog.is_some() {
            self.apply(Action::CloseDialog, ctx);
        }
        self.reminder_editor = None;
        if self.page != Page::Chats {
            self.page = Page::Chats;
        }
        self.show_all_unread = false;
        self.open_chat(chat.clone());
        if self.open_chat.as_deref() != Some(chat.as_str()) {
            return;
        }
        self.selection = None;
        self.forget_emptied_reminders();
        let bare = self.editing.is_none() && self.pending.is_empty() && self.reply_to.is_none();
        if self.editing.is_none()
            && (self.reminders_placed.contains(&id) || self.composer.trim() == reminder.text.trim())
        {
            // It is there already, from an earlier click or session.
            self.reminders_placed.insert(id);
            self.notifications.clear_reminder(account, &chat);
            self.focus_composer = true;
        } else if bare && self.composer.trim().is_empty() {
            self.place_reminder(id, Place::Replace, ctx);
        } else {
            self.dialog = Some(Dialog::Reminders(View::Conflict(id)));
        }
    }

    /// Puts a reminder's text in the open chat's message field and stops
    /// there: sending it is the person's Enter.
    fn place_reminder(&mut self, id: i64, how: Place, ctx: &egui::Context) {
        let Some(reminder) = self
            .reminders
            .iter()
            .find(|reminder| reminder.id == id)
            .cloned()
        else {
            self.dialog = None;
            return;
        };
        if self.open_chat.as_deref() != Some(reminder.chat.as_str()) {
            return;
        }
        // An edit is of another message: the text never joins it. With files
        // staged, the caption it hid comes back.
        if self.editing.take().is_some() {
            self.composer.clear();
            self.composer_mentions.clear();
            self.reload_caption();
        }
        // Staged files and their captions are never thrown away: the text
        // joins the caption being written.
        if how == Place::Replace && self.pending.is_empty() {
            self.composer.clear();
            self.composer_mentions.clear();
            self.reply_to = None;
        }
        self.composer = if self.composer.trim().is_empty() {
            reminder.text.clone()
        } else {
            format!("{}\n{}", self.composer.trim_end(), reminder.text)
        };
        self.composer_mentions
            .extend(reminder.mentions.iter().map(|(id, name)| ComposerMention {
                id: id.clone(),
                name: name.clone(),
            }));
        self.prefilled = None;
        self.emoji_start = None;
        self.mention_start = None;
        self.set_composer_cursor(ctx, self.composer.chars().count());
        self.focus_composer = true;
        self.dialog = None;
        self.keep_field(&reminder.chat);
        self.reminders_placed.insert(id);
        let account = self.account().id.clone();
        self.notifications.clear_reminder(&account, &reminder.chat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::fixed_clock::{Clock, Guard as ClockGuard, set};
    use tokio::sync::mpsc::UnboundedReceiver;

    /// Nine on a Wednesday morning, 23 December 2026, in Brazil.
    const NOW: i64 = 1_798_027_200;
    const ADA: &str = "15550001111@s.whatsapp.net";
    const BEN: &str = "15550002222@s.whatsapp.net";
    const TEXT: &str = "Synthetic birthday wishes";

    fn clock(now: i64) -> ClockGuard {
        set(Clock {
            now,
            zone: jiff::tz::TimeZone::posix("<-03>3").unwrap(),
            twelve_hour: false,
        })
    }

    fn reminder(id: i64, chat: &str, at: i64) -> Reminder {
        Reminder {
            id,
            chat: chat.into(),
            text: TEXT.into(),
            mentions: Vec::new(),
            at,
            offset: -10_800,
            announced: false,
        }
    }

    struct Fixture {
        app: App,
        ctx: egui::Context,
        first: UnboundedReceiver<Command>,
        second: UnboundedReceiver<Command>,
        _root: tempfile::TempDir,
    }

    /// Two linked accounts, each knowing Ada and Ben, the first on screen.
    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(root.path());
        let mut app = App::headless(dirs.clone(), Settings::default()).0;
        let second = Account::detached(
            &dirs,
            AccountId::parse("2").unwrap(),
            crate::settings::AccountSettings::default(),
        )
        .unwrap()
        .0;
        app.accounts.push(second);
        app.active = 0;
        let mut inboxes = Vec::new();
        for account in &mut app.accounts {
            let (backend, commands) = Backend::recording();
            account.backend = backend;
            account.link = LinkStatus::Connected;
            account.chats.push(Chat::new(ADA.into(), "Ada".into()));
            account.chats.push(Chat::new(BEN.into(), "Ben".into()));
            inboxes.push(commands);
        }
        let second = inboxes.pop().unwrap();
        let first = inboxes.pop().unwrap();
        Fixture {
            app,
            ctx: egui::Context::default(),
            first,
            second,
            _root: root,
        }
    }

    impl Fixture {
        fn tick(&mut self) {
            self.app.background_frame(&self.ctx);
        }

        fn act(&mut self, act: Act) {
            self.app.apply(Action::Reminder(act), &self.ctx);
        }

        fn click(&mut self, account: &str, chat: &str, id: i64) {
            self.app.notification_opens.lock().unwrap().push(
                crate::notify::NotificationTarget {
                    account: AccountId::parse(account).unwrap(),
                    chat: chat.into(),
                    message: Some(target(id)),
                }
                .into(),
            );
            self.tick();
        }

        fn first_account(&self) -> AccountId {
            self.app.accounts[0].id.clone()
        }

        /// What the first account's worker was asked about reminders. Fails
        /// on any command that sends something.
        fn requests(&mut self) -> Vec<Request> {
            [&mut self.first, &mut self.second]
                .into_iter()
                .flat_map(|inbox| std::iter::from_fn(|| inbox.try_recv().ok()))
                .filter_map(|command| {
                    assert!(!sends(&command), "a reminder sent something");
                    match command {
                        Command::Reminder(request) => Some(request),
                        _ => None,
                    }
                })
                .collect()
        }
    }

    fn sends(command: &Command) -> bool {
        matches!(
            command,
            Command::SendText { .. }
                | Command::SendFiles { .. }
                | Command::SendImage { .. }
                | Command::SendVoice { .. }
                | Command::SendSticker { .. }
                | Command::SendGif { .. }
                | Command::SendLocation { .. }
                | Command::EditText { .. }
                | Command::Forward { .. }
        )
    }

    /// Due, overdue, opened, put off and dismissed: nothing goes out, and the
    /// window is not brought up. Only the person's own send does.
    #[test]
    fn a_reminder_announces_once_and_never_sends() {
        let mut fixture = fixture();
        {
            let _clock = clock(NOW);
            fixture.app.reminders = vec![reminder(1, ADA, NOW + 600)];
            fixture.tick();
            assert!(fixture.app.notifications.shown.is_empty());
            assert_eq!(fixture.app.due_reminders(), 0);
        }
        let _clock = clock(NOW + 600);
        fixture.tick();
        fixture.tick();
        let [shown] = fixture.app.notifications.shown.as_slice() else {
            panic!("announced once");
        };
        assert!(shown.title.starts_with("Reminder to send: Ada"));
        assert_eq!(shown.body, TEXT);
        assert!(!fixture.app.wants_show, "the window stays where it is");
        assert_eq!(fixture.app.open_chat, None);
        assert_eq!(fixture.app.composer, "");
        assert_eq!(
            fixture.requests(),
            [Request::Announced {
                id: 1,
                at: NOW + 600
            }]
        );
        assert_eq!(fixture.app.due_reminders(), 1);

        // An answer that left the archive before it heard changes nothing.
        fixture
            .app
            .reminders_loaded(vec![reminder(1, ADA, NOW + 600)]);
        fixture.tick();
        assert_eq!(fixture.app.notifications.shown.len(), 1);

        fixture.click("1", ADA, 1);
        assert_eq!(fixture.app.open_chat.as_deref(), Some(ADA));
        assert_eq!(fixture.app.composer, TEXT);
        assert_eq!(fixture.app.dialog, None);
        fixture.tick();
        assert_eq!(fixture.requests(), []);
        assert_eq!(fixture.app.reminders.len(), 1, "it waits for the send");

        // The person presses Enter.
        fixture.app.composer.clear();
        fixture.app.apply(
            Action::SendText {
                chat: ADA.into(),
                text: TEXT.into(),
                quoting: None,
            },
            &fixture.ctx,
        );
        let commands: Vec<_> = std::iter::from_fn(|| fixture.first.try_recv().ok()).collect();
        assert_eq!(commands.iter().filter(|command| sends(command)).count(), 1);
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, Command::Reminder(Request::Delete(1))))
        );
        assert!(fixture.app.reminders.is_empty());
        // Nor does a late answer bring it back.
        fixture
            .app
            .reminders_loaded(vec![reminder(1, ADA, NOW + 600)]);
        assert!(fixture.app.reminders.is_empty());
    }

    /// ZapFast was closed, or the computer slept, over the time: it is told
    /// once as overdue, and a restart after that says nothing more.
    #[test]
    fn a_missed_reminder_is_told_once_as_overdue() {
        let _clock = clock(NOW);
        let mut missed = fixture();
        missed.app.reminders = vec![reminder(1, ADA, NOW - 7_200)];
        missed.tick();
        missed.tick();
        let [shown] = missed.app.notifications.shown.as_slice() else {
            panic!("announced once");
        };
        assert!(shown.title.starts_with("Overdue reminder to send: Ada"));

        let mut told = reminder(1, ADA, NOW - 7_200);
        told.announced = true;
        let mut restarted = fixture();
        restarted.app.reminders_loaded(vec![told]);
        restarted.tick();
        assert!(restarted.app.notifications.shown.is_empty());
        assert_eq!(restarted.app.due_reminders(), 1, "still on the list");
        assert_eq!(restarted.requests(), []);
    }

    #[test]
    fn several_missed_reminders_share_a_notification() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 60), reminder(2, BEN, NOW - 30)];
        fixture.tick();
        let [shown] = fixture.app.notifications.shown.as_slice() else {
            panic!("one for both");
        };
        assert_eq!(shown.body, "2 reminders are due");
        fixture.click("1", "", LIST_TARGET);
        assert_eq!(
            fixture.app.dialog,
            Some(Dialog::Reminders(View::List(None)))
        );
        assert_eq!(fixture.app.composer, "");
    }

    /// A clock set forward makes a reminder due; one set back does not
    /// announce it again.
    #[test]
    fn a_changed_clock_neither_loses_nor_repeats_a_reminder() {
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW + 86_400)];
        for (now, shown) in [(NOW, 0), (NOW + 90_000, 1), (NOW, 1), (NOW + 90_000, 1)] {
            let _clock = clock(now);
            fixture.tick();
            assert_eq!(fixture.app.notifications.shown.len(), shown);
        }
    }

    #[test]
    fn a_reminder_waits_for_the_display_to_come_back() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
        fixture
            .app
            .power
            .set_conditions(fastframe_power::Conditions {
                display_off: true,
                ..Default::default()
            });
        fixture.tick();
        assert!(fixture.app.notifications.shown.is_empty());
        fixture.app.power.set_conditions(Default::default());
        fixture.tick();
        assert_eq!(fixture.app.notifications.shown.len(), 1);
    }

    /// The person chooses between their draft and the reminder; until they
    /// do, the draft is as they left it.
    #[test]
    fn a_draft_is_never_overwritten_without_asking() {
        let _clock = clock(NOW);
        for (how, expected) in [
            (None, "My own draft".to_owned()),
            (Some(Place::Append), format!("My own draft\n{TEXT}")),
            (Some(Place::Replace), TEXT.to_owned()),
        ] {
            let mut fixture = fixture();
            fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
            fixture.app.drafts.insert(ADA.into(), "My own draft".into());
            fixture.click("1", ADA, 1);
            assert_eq!(fixture.app.composer, "My own draft");
            assert_eq!(
                fixture.app.dialog,
                Some(Dialog::Reminders(View::Conflict(1)))
            );
            match how {
                Some(how) => fixture.act(Act::Place { id: 1, how }),
                None => fixture.app.apply(Action::CloseDialog, &fixture.ctx),
            }
            assert_eq!(fixture.app.composer, expected);
            assert_eq!(fixture.app.dialog, None);
            assert_eq!(fixture.app.reminders.len(), 1);
            fixture.requests();
        }
    }

    /// A reply being written, and an edit, count as something in the field.
    #[test]
    fn a_reply_or_an_edit_asks_too_and_text_never_joins_an_edit() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
        fixture.app.open_chat(ADA.into());
        fixture.app.reply_to = Some(crate::model::ReplyTarget {
            id: "m1".into(),
            chat: None,
        });
        let account = fixture.first_account();
        let open = Act::Open {
            account: account.clone(),
            id: 1,
        };
        fixture.act(open.clone());
        assert_eq!(
            fixture.app.dialog,
            Some(Dialog::Reminders(View::Conflict(1)))
        );
        fixture.app.apply(Action::CloseDialog, &fixture.ctx);
        fixture.app.reply_to = None;
        fixture.app.editing = Some("m2".into());
        fixture.app.composer = "An older message".into();
        fixture.act(open);
        assert_eq!(fixture.app.composer, "An older message");
        fixture.act(Act::Place {
            id: 1,
            how: Place::Append,
        });
        assert_eq!(fixture.app.editing, None);
        assert_eq!(fixture.app.composer, TEXT);
    }

    /// Files staged with a caption each: opening a reminder touches none, the
    /// text joins only the caption the person chose, and sending the files
    /// finishes it.
    #[test]
    fn staged_files_keep_their_captions() {
        let _clock = clock(NOW);
        for how in [Place::Append, Place::Replace] {
            let mut fixture = fixture();
            fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
            fixture.app.open_chat(ADA.into());
            fixture.app.composer = "First caption".into();
            fixture.app.stage(Pending::File("one.png".into()));
            let second = fixture.app.stage(Pending::File("two.png".into()));
            fixture.app.select_attachment(&fixture.ctx, second);
            fixture.app.composer = "Second caption".into();
            // From another chat, as a click on the notification may come.
            fixture.app.open_chat(BEN.into());
            fixture.click("1", ADA, 1);
            assert_eq!(
                fixture.app.dialog,
                Some(Dialog::Reminders(View::Conflict(1)))
            );
            assert_eq!(fixture.app.composer, "Second caption");
            assert_eq!(fixture.app.pending[0].caption, "First caption");

            fixture.act(Act::Place { id: 1, how });
            assert_eq!(fixture.app.pending.len(), 2);
            assert_eq!(fixture.app.pending[0].caption, "First caption");
            assert_eq!(fixture.app.composer, format!("Second caption\n{TEXT}"));

            // On the other file's caption it is still there, and opening it
            // again adds nothing.
            let first = fixture.app.pending[0].id;
            fixture.app.select_attachment(&fixture.ctx, first);
            fixture.app.composer.clear();
            fixture.tick();
            fixture.click("1", ADA, 1);
            assert_eq!(fixture.app.composer, "");
            assert_eq!(fixture.app.dialog, None);
            assert_eq!(
                fixture.app.pending[1].caption,
                format!("Second caption\n{TEXT}")
            );
            assert_eq!(fixture.app.reminders.len(), 1);
            fixture.requests();

            let account = fixture.first_account();
            fixture.app.apply(
                Action::SendPending {
                    account,
                    chat: ADA.into(),
                    caption: String::new(),
                    mentions: Vec::new(),
                },
                &fixture.ctx,
            );
            assert!(fixture.app.pending.is_empty());
            assert!(fixture.app.reminders.is_empty());
        }
    }

    /// A caption put off as a reminder leaves the files, and the other
    /// captions, where they are.
    #[test]
    fn saving_a_caption_as_a_reminder_keeps_the_files() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.open_chat(ADA.into());
        fixture.app.composer = TEXT.into();
        fixture.app.stage(Pending::File("one.png".into()));
        fixture.app.stage(Pending::File("two.png".into()));
        fixture.app.pending[1].caption = "Second caption".into();
        fixture.act(Act::New);
        assert!(fixture.app.reminder_editor.as_ref().unwrap().1.attachments);
        fixture.act(Act::Save);
        assert_eq!(fixture.app.composer, "");
        assert_eq!(fixture.app.pending.len(), 2);
        assert_eq!(fixture.app.pending[0].caption, "");
        assert_eq!(fixture.app.pending[1].caption, "Second caption");
        // Removing the files does not bring the text back as a draft.
        for _ in 0..2 {
            fixture.app.remove_pending(&fixture.ctx, 0);
        }
        assert_eq!(fixture.app.composer, "");
    }

    /// Hidden content, the app lock and a locked chat: the desktop learns
    /// neither the name nor the text, and the click goes through the lock.
    #[test]
    fn a_private_reminder_reveals_nothing() {
        let _clock = clock(NOW);
        for case in ["content off", "app lock", "locked chat", "unknown chat"] {
            let mut fixture = fixture();
            fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
            match case {
                "content off" => fixture.app.settings.notification_content = false,
                "app lock" => {
                    fixture.app.settings.app_lock_hash = Some(crate::app_lock::verifier("fixture"));
                    fixture.app.app_lock = crate::app_lock::AppLock::new(true);
                }
                "locked chat" => fixture.app.chat_mut(ADA).unwrap().locked = true,
                _ => fixture.app.chats.clear(),
            }
            fixture.tick();
            let [shown] = fixture.app.notifications.shown.as_slice() else {
                panic!("{case}: announced");
            };
            assert_eq!(
                (shown.title.as_str(), shown.body.as_str()),
                ("ZapFast", "You have a reminder"),
                "{case}"
            );
            assert_eq!(shown.picture, None);
        }
    }

    #[test]
    fn a_click_behind_the_app_lock_opens_after_the_unlock() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.accounts[1].reminders = vec![reminder(4, BEN, NOW - 10)];
        fixture.app.settings.app_lock_hash = Some(crate::app_lock::verifier("fixture"));
        fixture.app.app_lock = crate::app_lock::AppLock::new(true);
        fixture.click("2", BEN, 4);
        assert_eq!(fixture.app.active, 0);
        assert_eq!(fixture.app.composer, "");
        assert_eq!(fixture.app.open_chat, None);
        let held = std::mem::take(&mut fixture.app.app_lock.deferred);
        assert_eq!(held.len(), 1);
        fixture.app.settings.app_lock_hash = None;
        fixture.app.app_lock = crate::app_lock::AppLock::new(false);
        let here = fixture.first_account();
        for request in held {
            fixture.app.replay_deferred(request, &here);
        }
        fixture.app.apply_actions(&fixture.ctx);
        assert_eq!(fixture.app.active, 1);
        assert_eq!(fixture.app.open_chat.as_deref(), Some(BEN));
        assert_eq!(fixture.app.composer, TEXT);
    }

    #[test]
    fn a_locked_chats_reminder_opens_after_its_folder() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture
            .app
            .settings
            .set_chat_lock_code(Some("fixture-code"));
        fixture.app.chat_mut(ADA).unwrap().locked = true;
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
        let row = fixture.app.reminder_rows(None).remove(0);
        assert_eq!(row.title, None, "the list does not name it");
        // Nor can it be read through the editor.
        let account = fixture.first_account();
        fixture.act(Act::Edit { account, id: 1 });
        assert!(fixture.app.reminder_editor.is_none());

        fixture.click("1", ADA, 1);
        assert_eq!(fixture.app.dialog, Some(Dialog::UnlockLockedChats));
        assert_eq!(fixture.app.composer, "");
        fixture
            .app
            .actions
            .push(Action::UnlockLockedFolder("fixture-code".into()));
        fixture.app.apply_actions(&fixture.ctx);
        assert_eq!(fixture.app.open_chat.as_deref(), Some(ADA));
        assert_eq!(fixture.app.composer, TEXT);
        let row = fixture.app.reminder_rows(None).remove(0);
        assert_eq!(row.title.as_deref(), Some("Ada"));
        assert!(fixture.app.may_show_reminder(ADA));
        fixture.app.close_locked_folder();
        assert!(!fixture.app.may_show_reminder(ADA));
    }

    /// The bell off: no notification, and the reminder is due in the app.
    #[test]
    fn a_muted_account_shows_its_reminder_only_in_the_app() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.account_mut().settings.notifications = false;
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 600)];
        fixture.tick();
        assert!(fixture.app.notifications.shown.is_empty());
        assert_eq!(fixture.app.due_reminders(), 1);
        assert_eq!(
            fixture.app.reminder_rows(None)[0].reminder.standing(NOW),
            Standing::Overdue
        );
        // Its bell on again does not announce the past.
        fixture.app.account_mut().settings.notifications = true;
        fixture.tick();
        assert!(fixture.app.notifications.shown.is_empty());
    }

    /// The same chat and the same id exist in both accounts.
    #[test]
    fn a_click_opens_the_reminders_own_account() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW + 9_000)];
        let mut other = reminder(1, ADA, NOW - 10);
        other.text = "From the second number".into();
        fixture.app.accounts[1].reminders = vec![other];
        fixture.tick();
        assert_eq!(fixture.app.active, 0, "announcing switches nothing");
        assert_eq!(fixture.app.notifications.shown.len(), 1);
        fixture.click("2", ADA, 1);
        assert_eq!(fixture.app.active, 1);
        assert_eq!(fixture.app.composer, "From the second number");
        assert!(!fixture.app.accounts[0].reminders[0].announced);
    }

    #[test]
    fn saving_moves_the_text_from_the_field_to_the_reminder() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.open_chat(ADA.into());
        fixture.app.composer = format!("{TEXT} @Ben");
        fixture.app.composer_mentions = vec![
            ComposerMention {
                id: BEN.into(),
                name: "Ben".into(),
            },
            ComposerMention {
                id: "gone".into(),
                name: "Someone deleted from the text".into(),
            },
        ];
        fixture.act(Act::Shortcut);
        assert_eq!(fixture.app.dialog, Some(Dialog::Reminders(View::Editor)));
        fixture.requests();
        let editor = &mut fixture.app.reminder_editor.as_mut().unwrap().1;
        // Too soon: refused, and nothing is lost.
        editor.choose(NOW + 60);
        fixture.act(Act::Save);
        assert_eq!(fixture.requests(), []);
        assert_eq!(fixture.app.composer, format!("{TEXT} @Ben"));

        fixture
            .app
            .reminder_editor
            .as_mut()
            .unwrap()
            .1
            .choose(NOW + 3_600);
        fixture.act(Act::Save);
        let requests = fixture.requests();
        let [Request::Save(saved)] = requests.as_slice() else {
            panic!("{requests:?}");
        };
        assert_eq!((saved.id, saved.at), (0, NOW + 3_600));
        assert_eq!(saved.offset, -10_800);
        assert_eq!(saved.mentions, [(BEN.to_owned(), "Ben".to_owned())]);
        assert_eq!(fixture.app.composer, "");
        assert_eq!(fixture.app.dialog, None);

        // The archive refused it: the text comes back, after what was typed.
        fixture.app.composer = "Typed since".into();
        fixture.app.reminder_not_saved(saved.clone());
        assert_eq!(fixture.app.composer, format!("Typed since\n{TEXT} @Ben"));
    }

    #[test]
    fn a_due_reminder_can_be_put_off_and_comes_due_again() {
        let mut fixture = fixture();
        {
            let _clock = clock(NOW);
            fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
            fixture.tick();
            fixture.requests();
            let account = fixture.first_account();
            fixture.act(Act::Edit { account, id: 1 });
            fixture.act(Act::Save);
            let requests = fixture.requests();
            assert!(matches!(requests.as_slice(), [Request::Save(saved)]
                    if saved.id == 1 && saved.at == NOW + 3_600 && !saved.announced));
            assert_eq!(fixture.app.due_reminders(), 0);
        }
        let _clock = clock(NOW + 3_600);
        fixture.tick();
        assert_eq!(fixture.app.notifications.shown.len(), 2);
    }

    /// Text a reminder brought and the person puts off again stays one
    /// reminder.
    #[test]
    fn putting_off_the_text_in_the_field_changes_the_same_reminder() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
        let account = fixture.first_account();
        fixture.act(Act::Open { account, id: 1 });
        fixture.app.composer.push_str(", rewritten");
        fixture.act(Act::New);
        fixture.act(Act::Save);
        let requests = fixture.requests();
        assert!(matches!(requests.as_slice(), [Request::Save(saved)]
            if saved.id == 1 && saved.text == format!("{TEXT}, rewritten")));
        assert_eq!(fixture.app.composer, "");
    }

    #[test]
    fn only_its_own_text_finishes_a_reminder() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 10), reminder(2, ADA, NOW + 9_000)];
        fixture.app.finish_reminders(ADA, "Something else");
        fixture.app.finish_reminders(BEN, TEXT);
        assert_eq!(fixture.app.reminders.len(), 2);

        // Placed, then the field emptied: what is written next is not it.
        let account = fixture.first_account();
        fixture.act(Act::Open { account, id: 1 });
        assert!(fixture.app.reminders_placed.contains(&1));
        fixture.app.composer.clear();
        fixture.tick();
        assert!(fixture.app.reminders_placed.is_empty());

        // After a restart the text is an ordinary draft, and still counts.
        // The one that waits is another reminder, whatever it says.
        fixture.app.finish_reminders(ADA, &format!(" {TEXT}\n"));
        assert_eq!(fixture.app.reminders.len(), 1);
        assert_eq!(fixture.app.reminders[0].id, 2);
    }

    #[test]
    fn dismissing_deleting_and_unlinking_take_reminders_away() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![
            reminder(1, ADA, NOW - 10),
            reminder(2, BEN, NOW + 900),
            reminder(3, BEN, NOW + 900),
        ];
        let account = fixture.first_account();
        fixture.act(Act::Dismiss { account, id: 1 });
        assert_eq!(fixture.requests(), [Request::Delete(1)]);
        assert_eq!(fixture.app.reminders.len(), 2);

        let account = fixture.first_account();
        fixture.act(Act::Edit { account, id: 2 });
        assert!(fixture.app.reminder_editor.is_some());
        fixture.app.forget_chat(BEN);
        assert!(fixture.app.reminders.is_empty());
        assert!(fixture.app.reminder_editor.is_none());
        assert_eq!(fixture.app.dialog, None);

        fixture.app.reminders = vec![reminder(4, ADA, NOW + 900)];
        fixture.app.handle_link(LinkStatus::LoggedOut, true);
        assert!(!fixture.app.has_reminders());
    }

    #[test]
    fn a_chat_that_takes_no_messages_keeps_the_reminder_on_the_list() {
        let _clock = clock(NOW);
        let mut fixture = fixture();
        fixture.app.reminders = vec![reminder(1, ADA, NOW - 10)];
        fixture.app.chat_mut(ADA).unwrap().read_only = true;
        fixture.click("1", ADA, 1);
        assert_eq!(fixture.app.composer, "");
        assert_eq!(
            fixture.app.dialog,
            Some(Dialog::Reminders(View::List(None)))
        );
        assert_eq!(fixture.app.reminders.len(), 1);
    }
}
