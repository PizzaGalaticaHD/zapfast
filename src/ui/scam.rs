//! The warning over a stranger's conversation that looks like a scam.

use egui::{Frame, Margin};

use super::focus::{Stop, TabStop};
use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};

/// Says why under the chat's header, with Block, Report and Dismiss. Block
/// and Report ask before they do anything.
pub(super) fn banner(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let Some(reasons) = app.scam_warning(chat).map(<[_]>::to_vec) else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    Frame::new()
        .fill(theme::blend(palette.panel, palette.danger, 0.10))
        .inner_margin(Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::CircleAlert, 16.0, palette.danger);
                theme::text(
                    ui,
                    gettext(locale, "This may be a scam"),
                    theme::semibold(14.0),
                    palette.text,
                );
            });
            for reason in reasons {
                theme::paragraph(
                    ui,
                    format!("• {}", reason.text(locale)),
                    theme::regular(13.0),
                    palette.text,
                );
            }
            ui.horizontal_wrapped(|ui| {
                super::blocking::button(app, ui, chat, Stop::ScamBlock);
                let report = gettext(locale, "Report");
                if ui
                    .add_enabled_ui(app.is_connected(), |ui| {
                        theme::soft_button(ui, &palette, Some(Icon::Shield), &report, false)
                    })
                    .inner
                    .tab_stop(Stop::ScamReport)
                    .clicked()
                {
                    app.actions
                        .push(Action::ShowDialog(Dialog::ConfirmReport(chat.to_owned())));
                }
                let dismiss = gettext(locale, "Dismiss");
                if theme::soft_button(ui, &palette, Some(Icon::X), &dismiss, false)
                    .tab_stop(Stop::ScamDismiss)
                    .clicked()
                {
                    app.actions
                        .push(Action::DismissScamWarning(chat.to_owned()));
                }
            });
        });
}

/// Says what a report carries before it is sent.
pub(super) fn confirm_report(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let locale = app.locale;
    let title = gettext(locale, "Report to WhatsApp?");
    let body = gettext(
        locale,
        "WhatsApp gets who sent the last message of {name}, its id and its time. The text of your messages is not sent.",
    )
    .replace("{name}", &app.chat_title_of(chat));
    let more = gettext(
        locale,
        "Reporting does not block the contact. You can block them too.",
    );
    super::dialogs::confirm_destructive(
        app,
        ui,
        &title,
        &[&body, &more],
        &gettext(locale, "Report"),
        [Action::ReportSender(chat.to_owned())],
    );
}
