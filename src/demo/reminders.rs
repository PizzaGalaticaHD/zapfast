//! Samples of reminders to send, and the tests that read them off the screen.

use super::*;
use crate::reminders::{Editor, Reminder, View};

const ADA: &str = SAMPLES[0].id;
const GROUP: &str = SAMPLES[1].id;
const LOCKED: &str = SAMPLES[2].id;
const WISHES: &str = "Happy birthday, Ada! Cake at mine on Saturday?";
const SECRET: &str = "The surprise is on Friday";

fn sample(id: i64, chat: &str, text: &str, at: i64) -> Reminder {
    Reminder {
        id,
        chat: chat.into(),
        text: text.into(),
        mentions: Vec::new(),
        at,
        offset: crate::util::utc_offset(at).unwrap_or_default(),
        // A sample is for looking at, not for notifying.
        announced: at <= crate::util::now(),
    }
}

/// Opens Ada's chat with `composer` in the message field.
fn at_ada(app: &mut App, composer: &str) {
    app.page = Page::Chats;
    app.open_chat = Some(ADA.into());
    app.scroll_to_bottom = true;
    app.composer = composer.into();
}

/// Shows one of this module's pages. False for a page it does not have.
pub(super) fn show(app: &mut App, page: &str) -> bool {
    let now = crate::util::now();
    match page {
        "reminder-new" => {
            at_ada(app, WISHES);
            let mut editor = Editor::new(ADA.into(), WISHES.into(), Vec::new(), now);
            editor.source = Some(WISHES.into());
            app.reminder_editor = Some((app.account().id.clone(), editor));
            app.dialog = Some(Dialog::Reminders(View::Editor));
        }
        "reminder-list" => {
            at_ada(app, "");
            if let Some(chat) = app.chat_mut(LOCKED) {
                chat.locked = true;
            }
            let mut moved = sample(3, GROUP, "Slides for the meetup", now + 2 * 86_400);
            moved.offset += 3_600;
            app.reminders = vec![
                sample(1, ADA, WISHES, now - 5_400),
                sample(2, LOCKED, SECRET, now + 3_600),
                moved,
            ];
            app.dialog = Some(Dialog::Reminders(View::List(None)));
        }
        "reminder-pending" => {
            at_ada(app, "");
            app.reminders = vec![
                sample(1, ADA, WISHES, now + 7_200),
                sample(2, ADA, "And the photos", now + 86_400),
            ];
        }
        "reminder-due" => {
            at_ada(app, "");
            app.reminders = vec![sample(1, ADA, WISHES, now - 5_400)];
        }
        "reminder-conflict" => {
            at_ada(app, "Did you get the tickets");
            app.reminders = vec![sample(1, ADA, WISHES, now)];
            app.dialog = Some(Dialog::Reminders(View::Conflict(1)));
        }
        // With files staged, the text can only join a caption.
        "reminder-caption" => {
            at_ada(app, "The engine at last");
            let dir = app.dirs.media_cache_dir();
            for photo in [stock::ENGINE, stock::DUSK] {
                app.stage(crate::app::Pending::File(stock::save_photo(&dir, photo)));
            }
            app.reminders = vec![sample(1, ADA, WISHES, now)];
            app.dialog = Some(Dialog::Reminders(View::Conflict(1)));
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        accessible_nodes, app, focused_label, press_key, press_labelled, render,
    };
    use super::*;
    use crate::backend::Command;
    use crate::reminders::Request;
    use egui::accesskit::Role;

    fn open(page: &str) -> (App, egui::Context) {
        let mut app = app();
        app.backend.record_demo_commands();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        apply_flags(&mut app, Some(page));
        // Let a dialog's opening animation finish.
        for _ in 0..8 {
            render(&mut app, &ctx);
        }
        app.backend.take_demo_commands();
        (app, ctx)
    }

    fn labels(app: &mut App, ctx: &egui::Context) -> Vec<String> {
        accessible_nodes(app, ctx, Vec::new())
            .into_iter()
            .map(|(label, ..)| label)
            .collect()
    }

    fn says(labels: &[String], part: &str) -> bool {
        labels.iter().any(|label| label.contains(part))
    }

    /// Goes with Tab, as a person without a pointer does.
    fn tab_to(app: &mut App, ctx: &egui::Context, label: &str) {
        let mut met = Vec::new();
        for _ in 0..80 {
            press_key(app, ctx, egui::Key::Tab, egui::Modifiers::NONE);
            let focused = focused_label(app, ctx);
            if focused
                .as_deref()
                .is_some_and(|focused| focused.starts_with(label))
            {
                return;
            }
            met.extend(focused);
        }
        panic!("Tab never reached {label:?}, only {met:?}");
    }

    fn requests(app: &App) -> Vec<Request> {
        app.backend
            .take_demo_commands()
            .into_iter()
            .filter_map(|command| {
                assert!(!matches!(command, Command::SendText { .. }));
                match command {
                    Command::Reminder(request) => Some(request),
                    _ => None,
                }
            })
            .collect()
    }

    /// Everything a reminder is not, said where one is set and listed.
    #[test]
    fn the_dialogs_say_what_a_reminder_does_not_do() {
        for page in ["reminder-new", "reminder-list"] {
            let (mut app, ctx) = open(page);
            let labels = labels(&mut app, &ctx);
            for part in [
                "never sends it for you",
                "only on this computer",
                "or in the tray",
                "shows as overdue",
            ] {
                assert!(says(&labels, part), "{page}: {part}");
            }
        }
    }

    #[test]
    fn the_editor_says_the_time_and_the_zone() {
        let (mut app, ctx) = open("reminder-new");
        let labels = labels(&mut app, &ctx);
        assert!(says(&labels, "Reminds you: "));
        assert!(says(&labels, "UTC"));
        assert!(says(&labels, "To: Ada Lovelace"));
        assert!(!says(&labels, "attached files stay"));

        let editor = &mut app.reminder_editor.as_mut().unwrap().1;
        editor.attachments = true;
        editor.time = "half past".into();
        editor.time_typed();
        render(&mut app, &ctx);
        let labels = self::labels(&mut app, &ctx);
        assert!(says(&labels, "attached files stay"));
        assert!(says(&labels, "Type a time such as 18:30."));
        press_labelled(&mut app, &ctx, "Save reminder", Role::Button);
        assert_eq!(requests(&app), [], "a time that is none is not saved");
    }

    /// From the message field to a stored reminder and through the list, on
    /// the keyboard alone.
    #[test]
    fn a_reminder_is_set_and_canceled_from_the_keyboard() {
        let (mut app, ctx) = open("chat");
        at_ada(&mut app, WISHES);
        render(&mut app, &ctx);
        let shortcut = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        press_key(&mut app, &ctx, egui::Key::R, shortcut);
        assert_eq!(app.dialog, Some(Dialog::Reminders(View::Editor)));
        render(&mut app, &ctx);
        tab_to(&mut app, &ctx, "Tomorrow morning");
        press_key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        tab_to(&mut app, &ctx, "Save reminder");
        press_key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        render(&mut app, &ctx);
        let asked = requests(&app);
        let [Request::Save(saved)] = asked.as_slice() else {
            panic!("{asked:?}");
        };
        assert_eq!(saved.text, WISHES);
        assert_eq!(app.composer, "");
        assert_eq!(app.dialog, None);

        let mut stored = saved.clone();
        stored.id = 1;
        app.reminders = vec![stored];
        press_key(&mut app, &ctx, egui::Key::R, shortcut);
        assert_eq!(app.dialog, Some(Dialog::Reminders(View::List(None))));
        render(&mut app, &ctx);
        tab_to(&mut app, &ctx, "Cancel reminder");
        press_key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        render(&mut app, &ctx);
        assert_eq!(requests(&app), [Request::Delete(1)]);
        assert!(app.reminders.is_empty());
    }

    /// The list says none was sent, and a locked chat's shows neither its
    /// name nor its text, drawn or spoken.
    #[test]
    fn the_list_tells_states_apart_and_hides_a_locked_chat() {
        let (mut app, ctx) = open("reminder-list");
        let labels = labels(&mut app, &ctx);
        assert!(says(&labels, "Overdue, not sent"));
        assert!(says(&labels, "Pending, not sent"));
        assert!(says(&labels, "The time zone changed"));
        assert!(says(&labels, "Locked chat"));
        assert!(!says(&labels, SECRET));
        assert!(!says(&labels, SAMPLES[2].name));
        let (_, painted) = super::super::tests::painted_texts("reminder-list");
        assert!(!painted.iter().any(|(text, _)| text.contains(SECRET)));
    }

    /// A reminder is above the message field, never among the messages.
    #[test]
    fn the_strip_writes_the_text_and_the_history_stays_as_it_was() {
        let (mut app, ctx) = open("reminder-due");
        let messages = app.conversations[ADA].messages.len();
        let spoken = labels(&mut app, &ctx);
        assert!(says(&spoken, "Reminder to send, overdue"));
        assert!(!says(&spoken, WISHES));
        press_labelled(&mut app, &ctx, "Write it", Role::Button);
        assert_eq!(app.composer, WISHES);
        assert!(says(&labels(&mut app, &ctx), "Press Enter to send it"));
        assert_eq!(app.conversations[ADA].messages.len(), messages);
        assert_eq!(requests(&app), []);

        // The person's Enter sends it, and the reminder is done.
        app.focus_composer = true;
        render(&mut app, &ctx);
        press_key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        render(&mut app, &ctx);
        let commands = app.backend.take_demo_commands();
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, Command::SendText { text, .. } if text == WISHES))
        );
        assert!(app.reminders.is_empty());
    }

    #[test]
    fn the_conflict_dialog_keeps_adds_or_replaces() {
        for (button, expected) in [
            ("Keep my draft", "Did you get the tickets".to_owned()),
            (
                "Add below my draft",
                format!("Did you get the tickets\n{WISHES}"),
            ),
            ("Replace my draft", WISHES.to_owned()),
        ] {
            let (mut app, ctx) = open("reminder-conflict");
            press_labelled(&mut app, &ctx, button, Role::Button);
            assert_eq!(app.composer, expected, "{button}");
            assert_eq!(app.dialog, None);
        }
    }

    #[test]
    fn staged_files_only_offer_their_caption() {
        let (mut app, ctx) = open("reminder-caption");
        assert!(!says(&labels(&mut app, &ctx), "Replace my draft"));
        press_labelled(&mut app, &ctx, "Add to the caption", Role::Button);
        assert_eq!(app.composer, format!("The engine at last\n{WISHES}"));
        assert_eq!(app.pending.len(), 2);
        assert_eq!(requests(&app), []);
    }

    /// The rail offers the list only while there is a reminder.
    #[test]
    fn the_rail_leads_to_the_list_while_there_are_reminders() {
        let (mut app, ctx) = open("chat");
        assert!(!says(&labels(&mut app, &ctx), "Reminders to send"));
        let (mut app, ctx) = open("reminder-due");
        press_labelled(&mut app, &ctx, "Reminders to send, 1", Role::Button);
        assert_eq!(app.dialog, Some(Dialog::Reminders(View::List(None))));
        assert!(says(&labels(&mut app, &ctx), "Overdue, not sent"));
    }
}
