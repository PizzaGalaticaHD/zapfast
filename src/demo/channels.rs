//! Samples of a channel seen by its admin and by a follower, and the tests
//! that read them off the screen.

use super::*;
use crate::model::ChannelRole;

const FOLLOWED: &str = "120363055566677788@newsletter";

/// Shows one of this module's pages. False for a page it does not have.
pub(super) fn show(app: &mut App, page: &str) -> bool {
    let role = match page {
        "channel-admin" => ChannelRole::Admin,
        "channel-follower" => ChannelRole::Follower,
        _ => return false,
    };
    app.page = Page::Chats;
    if let Some(chat) = app.chat_mut(FOLLOWED) {
        chat.channel_role = Some(role);
    }
    let now = crate::util::now();
    let posts: &[(&str, i64, &str, Delivery)] = if role.publishes() {
        &[
            ("post-sent", 1_200, "Meetup notes are up.", Delivery::Sent),
            (
                "post-waiting",
                20,
                "Next issue on Friday.",
                Delivery::Pending,
            ),
        ]
    } else {
        &[]
    };
    if let Some(conversation) = app.conversations.get_mut(FOLLOWED) {
        for (id, ago, text, status) in posts {
            let mut post = message(FOLLOWED, id, true, now - ago, Content::text(*text));
            post.status = *status;
            conversation.messages.push(post);
        }
    }
    app.open_chat = Some(FOLLOWED.into());
    app.scroll_to_bottom = true;
    true
}

#[cfg(test)]
mod tests {
    use super::super::tests::{accessible_nodes, app, press_key, render};
    use super::*;
    use crate::backend::Command;
    use crate::model::{Action, PickerTab};

    fn open(page: &str) -> (App, egui::Context) {
        let mut app = app();
        app.backend.record_demo_commands();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.attach(&ctx);
        apply_flags(&mut app, Some(page));
        for _ in 0..4 {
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

    #[test]
    fn a_channels_admin_gets_a_field_for_text_only() {
        let (mut app, ctx) = open("channel-admin");
        let shown = labels(&mut app, &ctx);
        let says = |part: &str| shown.iter().any(|label| label.contains(part));
        assert!(shown.iter().any(|label| label == "Message"), "{shown:?}");
        assert!(says("ZapFast posts only text in channels"), "{shown:?}");
        for hidden in ["Attach", "Record a voice message", "GIFs, and stickers"] {
            assert!(!says(hidden), "{hidden} is offered: {shown:?}");
        }
        let post = |id: &str| {
            app.conversations[FOLLOWED]
                .messages
                .iter()
                .find(|post| post.id == id)
                .unwrap()
        };
        assert!(app.can_edit(post("post-sent")));
        assert!(!app.can_edit(post("post-waiting")), "nothing to edit yet");
    }

    #[test]
    fn a_follower_only_reads() {
        let (mut app, ctx) = open("channel-follower");
        let shown = labels(&mut app, &ctx);
        assert!(!shown.iter().any(|label| label == "Message"), "{shown:?}");
        assert!(
            shown
                .iter()
                .any(|label| label.contains("owner and admins can post here")),
            "{shown:?}"
        );
    }

    #[test]
    fn an_admins_text_goes_out_from_the_keyboard() {
        let (mut app, ctx) = open("channel-admin");
        app.composer = "Out now".into();
        app.focus_composer = true;
        render(&mut app, &ctx);
        render(&mut app, &ctx);
        press_key(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        render(&mut app, &ctx);
        let sent: Vec<_> = app
            .backend
            .take_demo_commands()
            .into_iter()
            .filter_map(|command| match command {
                Command::SendText { chat, text, .. } => Some((chat, text)),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [(FOLLOWED.to_owned(), "Out now".to_owned())]);
    }

    /// Whatever way a file, a picture or a sticker comes, a channel takes
    /// none, and says so.
    #[test]
    fn a_channel_takes_no_files() {
        for page in ["channel-admin", "channel-follower"] {
            let (mut app, ctx) = open(page);
            let toasts = app.toasts.len();
            app.actions.push(Action::PasteImage {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            });
            render(&mut app, &ctx);
            assert!(app.pending.is_empty(), "{page}");
            assert!(app.toasts.len() > toasts, "{page} says why");
            app.actions.push(Action::StartRecording);
            render(&mut app, &ctx);
            assert!(app.recording.is_none(), "{page}");
            app.actions.push(Action::TogglePicker(PickerTab::Stickers));
            render(&mut app, &ctx);
            assert!(app.picker.is_none(), "{page}");
        }
    }
}
