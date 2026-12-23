//! Samples for usernames, the scam warning and location requests, and the
//! tests that read them off the screen.

use super::*;
use crate::model::{InteractiveAction, InteractiveButton, InteractiveCard};
use crate::usernames::{Disclosure, Identity, Lookup, State};

/// Someone who wrote first, with a username and a number they hide.
pub(super) const HIDDEN: &str = "15550100142@s.whatsapp.net";
/// Someone who wrote first and shows only a number.
pub(super) const STRANGER: &str = "15550100177@s.whatsapp.net";

/// Adds a chat nobody saved, on top of the list and open.
fn meet(app: &mut App, id: &str, profile: Option<&str>, lines: &[&str]) {
    let now = crate::util::now();
    if let Some(profile) = profile {
        app.contacts.insert(
            id.into(),
            Contact {
                id: id.into(),
                push_name: Some(profile.into()),
                ..Contact::default()
            },
        );
    }
    let count = lines.len() as i64;
    let messages: Vec<Message> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            message(
                id,
                &format!("{id}-{index}"),
                false,
                now - (count - index as i64) * 60,
                Content::text(*line),
            )
        })
        .collect();
    let mut chat = Chat::new(id.into(), String::new());
    chat.last_activity = now;
    chat.last = messages.last().map(|last| crate::model::LastMessage {
        labelled: false,
        from_me: false,
        sender: id.into(),
        sender_name: None,
        summary: last.summary(),
        full: last.content.full_summary(),
        status: Delivery::None,
    });
    app.chats.insert(0, chat);
    app.conversations.insert(
        id.into(),
        Conversation {
            messages,
            complete: true,
            requested: true,
            phone_exhausted: true,
            ..Default::default()
        },
    );
    app.page = Page::Chats;
    app.open_chat = Some(id.into());
    app.scroll_to_bottom = true;
}

fn someone_with_a_username(app: &mut App) {
    app.identities.insert(
        HIDDEN.into(),
        Identity {
            username: Some("ana.costa".into()),
            number: Some(Disclosure::Hidden),
        },
    );
    meet(
        app,
        HIDDEN,
        None,
        &["Hi! We met at the Rust meetup.", "This is my username."],
    );
}

fn suspicious(app: &mut App) {
    let lines = [
        "Hello, this is WhatsApp support.",
        "Please send me the 6-digit code you just got by SMS",
        "or confirm at https://whatsapp-support.example/confirm",
    ];
    meet(app, STRANGER, Some("Support"), &lines);
    let contents = lines.map(Content::text);
    app.scam_warnings
        .insert(STRANGER.into(), crate::scam::assess(&contents));
}

fn asks_for_location(app: &mut App) {
    let chat = SAMPLES[0].id;
    let request = message(
        chat,
        "location-request",
        false,
        crate::util::now(),
        Content::Interactive {
            text: "Location request".into(),
            card: Some(Box::new(InteractiveCard {
                buttons: vec![InteractiveButton {
                    label: "Send location".into(),
                    url: None,
                    action: InteractiveAction::ShareLocation,
                }],
                ..Default::default()
            })),
        },
    );
    if let Some(conversation) = app.conversations.get_mut(chat) {
        conversation.messages.push(request);
    }
    app.page = Page::Chats;
    app.open_chat = Some(chat.into());
    app.scroll_to_bottom = true;
}

/// Shows one of this module's pages. False for a page it does not have.
pub(super) fn show(app: &mut App, page: &str) -> bool {
    match page {
        "usernames" => someone_with_a_username(app),
        "username-info" => {
            someone_with_a_username(app);
            info_sample(app, HIDDEN, InfoView::Overview);
        }
        "username-find" | "username-key" => {
            app.dialog = Some(Dialog::NewChat);
            app.new_chat_search = "@ana.costa".into();
            if page == "username-key" {
                app.username_lookup = Some(Lookup {
                    request: 0,
                    username: "ana.costa".into(),
                    key: Default::default(),
                    sent_key: false,
                    state: State::KeyRequired { wrong: false },
                });
            }
        }
        "scam-warning" => suspicious(app),
        "scam-report" => {
            suspicious(app);
            app.dialog = Some(Dialog::ConfirmReport(STRANGER.into()));
        }
        "location-request" => asks_for_location(app),
        "location-share" => {
            asks_for_location(app);
            app.dialog = Some(Dialog::SendLocation(SAMPLES[0].id.into()));
            app.location_request = Some("location-request".into());
            app.location_draft = "52.5219, 13.4132".into();
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::tests::{accessible_nodes, app, painted_texts, press_labelled, render};
    use super::*;
    use crate::backend::Command;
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

    /// Neither the painted text nor what a screen reader hears has the digits
    /// of a number its owner hides, in any grouping.
    #[test]
    fn a_hidden_number_is_nowhere_on_screen() {
        let digits = |text: &str| -> String { text.chars().filter(char::is_ascii_digit).collect() };
        for page in ["usernames", "username-info"] {
            let (_, drawn) = painted_texts(page);
            assert!(
                drawn.iter().any(|(text, _)| text.contains("@ana.costa")),
                "{page}: the username stands in for the number"
            );
            let (mut app, ctx) = open(page);
            let spoken = labels(&mut app, &ctx);
            for text in drawn.iter().map(|(text, _)| text).chain(&spoken) {
                assert!(!digits(text).contains("0100142"), "{page}: {text:?}");
            }
        }
    }

    /// The same person shows their number once they chose to.
    #[test]
    fn a_shown_number_sits_beside_the_username() {
        let (mut app, ctx) = open("username-info");
        app.identities.get_mut(HIDDEN).unwrap().number = Some(Disclosure::Shown);
        render(&mut app, &ctx);
        assert_eq!(app.username(HIDDEN).as_deref(), Some("@ana.costa"));
        assert!(app.visible_phone(HIDDEN).is_some());
    }

    #[test]
    fn a_username_is_looked_up_only_when_asked() {
        let (mut app, ctx) = open("username-find");
        assert!(app.backend.take_demo_commands().is_empty());
        press_labelled(&mut app, &ctx, "Find @ana.costa on WhatsApp", Role::Button);
        assert!(app.backend.take_demo_commands().iter().any(|command| {
            matches!(command, Command::FindUsername { username, key: None, .. }
                if username == "ana.costa")
        }));
    }

    #[test]
    fn a_warning_says_why_and_only_asks_before_acting() {
        let (mut app, ctx) = open("scam-warning");
        let (_, drawn) = painted_texts("scam-warning");
        for words in [
            "This may be a scam",
            "Asks for a verification code",
            "imitates another site",
        ] {
            assert!(
                drawn.iter().any(|(text, _)| text.contains(words)),
                "{words}"
            );
        }
        press_labelled(&mut app, &ctx, "Report", Role::Button);
        assert_eq!(app.dialog, Some(Dialog::ConfirmReport(STRANGER.into())));
        press_labelled(&mut app, &ctx, "Cancel", Role::Button);
        assert_eq!(app.dialog, None);
        press_labelled(&mut app, &ctx, "Block contact", Role::Button);
        assert!(matches!(
            &app.dialog,
            Some(Dialog::ConfirmBlock { chat, blocked: true, .. }) if chat == STRANGER
        ));
        press_labelled(&mut app, &ctx, "Cancel", Role::Button);
        assert!(
            !app.backend.take_demo_commands().iter().any(|command| {
                matches!(
                    command,
                    Command::SetBlocked { .. } | Command::ReportSender(_)
                )
            }),
            "nothing was blocked or reported"
        );

        press_labelled(&mut app, &ctx, "Dismiss", Role::Button);
        assert!(app.scam_warning(STRANGER).is_none());
        assert!(app.backend.take_demo_commands().iter().any(
            |command| matches!(command, Command::DismissScamWarning(chat) if chat == STRANGER)
        ));
    }

    #[test]
    fn a_confirmed_report_goes_out_once() {
        let (mut app, ctx) = open("scam-report");
        let said = labels(&mut app, &ctx);
        assert!(
            said.iter().any(|text| text.contains("is not sent")),
            "{said:?}"
        );
        // The dialog's button lies below the banner's of the same name.
        let place = accessible_nodes(&mut app, &ctx, Vec::new())
            .into_iter()
            .filter(|(label, role, _)| label == "Report" && *role == Role::Button)
            .map(|(.., place)| place)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();
        super::super::tests::press_at(&mut app, &ctx, place);
        let reports = app
            .backend
            .take_demo_commands()
            .into_iter()
            .filter(|command| matches!(command, Command::ReportSender(chat) if chat == STRANGER))
            .count();
        assert_eq!(reports, 1);
        assert_eq!(app.dialog, None);
    }

    #[test]
    fn a_warning_leaves_with_an_answer_or_a_saved_contact() {
        let (mut app, _) = open("scam-warning");
        assert!(app.scam_warning(STRANGER).is_some());
        app.contacts.get_mut(STRANGER).unwrap().full_name = Some("Sam".into());
        assert!(app.scam_warning(STRANGER).is_none());
        app.contacts.get_mut(STRANGER).unwrap().full_name = None;
        assert!(app.scam_warning(STRANGER).is_some());
        app.conversations
            .get_mut(STRANGER)
            .unwrap()
            .messages
            .push(message(
                STRANGER,
                "answer",
                true,
                crate::util::now(),
                Content::text("Who is this?"),
            ));
        assert!(app.scam_warning(STRANGER).is_none());
    }

    /// The request's button opens the dialog; only Send there shares anything,
    /// as an answer to the request.
    #[test]
    fn a_location_is_shared_only_from_the_preview() {
        let (mut app, ctx) = open("location-request");
        let chat = SAMPLES[0].id;
        press_labelled(&mut app, &ctx, "Send location", Role::Button);
        assert_eq!(app.dialog, Some(Dialog::SendLocation(chat.into())));
        assert_eq!(app.location_request.as_deref(), Some("location-request"));
        let sent = |app: &mut App| -> Vec<Command> {
            app.backend
                .take_demo_commands()
                .into_iter()
                .filter(|command| matches!(command, Command::SendLocation { .. }))
                .collect()
        };
        assert!(sent(&mut app).is_empty(), "opening shares nothing");

        app.location_draft = "52.5219, 13.4132".into();
        for _ in 0..8 {
            render(&mut app, &ctx);
        }
        let said = labels(&mut app, &ctx);
        assert!(
            said.iter()
                .any(|text| text.contains("gets this point once")),
            "{said:?}"
        );
        press_labelled(&mut app, &ctx, "Cancel", Role::Button);
        assert_eq!(app.dialog, None);
        assert_eq!(app.location_request, None);
        assert!(app.reply_to.is_none(), "no stray reply is left");
        assert!(sent(&mut app).is_empty(), "cancelling shares nothing");

        let (mut app, ctx) = open("location-share");
        let place = accessible_nodes(&mut app, &ctx, Vec::new())
            .into_iter()
            .filter(|(label, role, _)| label == "Send" && *role == Role::Button)
            .map(|(.., place)| place)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();
        super::super::tests::press_at(&mut app, &ctx, place);
        assert!(matches!(
            sent(&mut app).as_slice(),
            [Command::SendLocation { chat: to, quoting: Some(quote), .. }]
                if to == chat && quote.id == "location-request"
        ));
    }
}
