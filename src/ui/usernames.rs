//! Looking someone up by username, in the New chat dialog.

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::theme::{self, Icon};
use crate::usernames::State;

/// The longest key the field takes. WhatsApp's have four digits.
const KEY_LIMIT: usize = 8;

/// The key field, for a scripted demo and the tests.
pub(super) fn key_field_id() -> egui::Id {
    egui::Id::unique("username-key")
}

/// Offers to find `username`, then says how the lookup went. The key field
/// shows only once WhatsApp asked for the key. `enter` is Enter in the search
/// field when no contact matches it.
pub(super) fn lookup(app: &mut App, ui: &mut egui::Ui, username: &str, enter: bool) {
    let palette = app.palette;
    let locale = app.locale;
    let state = app
        .username_lookup
        .as_ref()
        .filter(|lookup| lookup.username == username)
        .map(|lookup| lookup.state);
    let ask = |app: &mut App, key| {
        app.actions.push(Action::FindUsername {
            username: username.to_owned(),
            key,
        });
    };
    let note = |ui: &mut egui::Ui, text: &str, colour| {
        theme::paragraph(ui, text, theme::regular(13.0), colour);
    };
    match state {
        None | Some(State::NotFound | State::Failed) => {
            let label =
                gettext(locale, "Find @{username} on WhatsApp").replace("{username}", username);
            if super::chats::action_row(app, ui, Icon::Search, &label).clicked() || enter {
                ask(app, None);
            }
            match state {
                Some(State::NotFound) => note(
                    ui,
                    &gettext(locale, "Nobody on WhatsApp has this username"),
                    palette.secondary,
                ),
                Some(State::Failed) => note(
                    ui,
                    &gettext(locale, "Could not look up this username. Try again."),
                    palette.danger,
                ),
                _ => {}
            }
        }
        Some(State::Searching) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0).color(palette.secondary));
                theme::text(
                    ui,
                    gettext(locale, "Looking up @{username}…").replace("{username}", username),
                    theme::regular(13.5),
                    palette.secondary,
                );
            });
        }
        Some(State::KeyRequired { wrong }) => {
            note(
                ui,
                &gettext(
                    locale,
                    "@{username} asks for a username key. The person can tell you theirs.",
                )
                .replace("{username}", username),
                palette.text,
            );
            if wrong {
                note(
                    ui,
                    &gettext(locale, "That key did not match. Try again."),
                    palette.danger,
                );
            }
            let id = key_field_id();
            // The field gives up focus on Enter, so it is taken first.
            let mut submit = ui.memory(|memory| memory.has_focus(id))
                && ui.input_mut(|input| super::keys::take_plain(input, egui::Key::Enter));
            let hint = gettext(locale, "Username key");
            let find = gettext(locale, "Find");
            let mut key = String::new();
            ui.horizontal(|ui| {
                let Some(lookup) = app.username_lookup.as_mut() else {
                    return;
                };
                ui.add(
                    egui::TextEdit::singleline(&mut lookup.key.0)
                        .id(id)
                        .hint_text(hint)
                        .char_limit(KEY_LIMIT)
                        .desired_width(140.0),
                );
                lookup.key.0.retain(|c| c.is_ascii_digit());
                key.clone_from(&lookup.key.0);
                submit |= ui
                    .add_enabled_ui(!key.is_empty(), |ui| {
                        theme::pill_button(ui, &palette, &find, true)
                    })
                    .inner
                    .clicked();
            });
            if submit && !key.is_empty() {
                ask(app, Some(crate::usernames::Key(key)));
            }
        }
    }
    ui.add_space(6.0);
}
