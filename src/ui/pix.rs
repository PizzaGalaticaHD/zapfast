//! The reader's own Pix key: writing it down, and sending it as text.

use super::{dialogs, widgets};
use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::pix::{PixDraft, PixKind};
use crate::sharing::ShareAction;
use crate::theme::{self, Icon};

pub(super) fn show(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let locale = app.locale;
    let saved = app.share.pix.clone();
    if app.share.pix_draft.is_some() {
        form(app, ui, matches!(saved, Some(Some(_))));
        return;
    }
    match saved {
        // The archive answers within a frame or two.
        None => {
            dialogs::title(ui, app, &gettext(locale, "Send Pix key"));
            ui.spinner();
        }
        Some(None) => app.share.pix_draft = Some(PixDraft::default()),
        Some(Some(key)) => preview(app, ui, chat, &key),
    }
}

fn form(app: &mut App, ui: &mut egui::Ui, saved: bool) {
    let palette = app.palette;
    let locale = app.locale;
    dialogs::title(ui, app, &gettext(locale, "Your Pix key"));
    let Some(mut draft) = app.share.pix_draft.take() else {
        return;
    };
    let height = (ui.ctx().content_rect().height() - 200.0).clamp(80.0, 420.0);
    egui::ScrollArea::vertical()
        .id_salt("pix-form")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for kind in PixKind::ALL {
                    if theme::soft_button(
                        ui,
                        &palette,
                        None,
                        &kind.label(locale),
                        draft.kind == kind,
                    )
                    .clicked()
                    {
                        draft.kind = kind;
                    }
                }
            });
            let hint = match draft.kind {
                PixKind::Cpf => "000.000.000-00".into(),
                PixKind::Cnpj => "00.000.000/0000-00".into(),
                PixKind::Phone => "(00) 00000-0000".into(),
                PixKind::Email => gettext(locale, "name@example.com"),
                PixKind::Random => "00000000-0000-0000-0000-000000000000".into(),
            };
            theme::text(
                ui,
                gettext(locale, "Key"),
                theme::medium(13.5),
                palette.secondary,
            );
            ui.add(
                egui::TextEdit::singleline(&mut draft.key)
                    .id_salt("pix-key")
                    .hint_text(hint)
                    .char_limit(100)
                    .font(theme::regular(14.0))
                    .desired_width(f32::INFINITY),
            );
            theme::text(
                ui,
                gettext(locale, "Holder's name"),
                theme::medium(13.5),
                palette.secondary,
            );
            ui.add(
                egui::TextEdit::singleline(&mut draft.name)
                    .id_salt("pix-name")
                    .char_limit(crate::pix::NAME_LIMIT)
                    .font(theme::regular(14.0))
                    .desired_width(f32::INFINITY),
            );
            theme::paragraph(
                ui,
                gettext(
                    locale,
                    "Kept only in this account's encrypted file on this computer. ZapFast does not move or request money.",
                ),
                theme::regular(12.0),
                palette.dim,
            );
        });
    let checked = draft.validated();
    // An untouched form is not wrong yet.
    if let Err(refusal) = &checked
        && !draft.key.trim().is_empty()
    {
        theme::paragraph(
            ui,
            refusal.said(locale),
            theme::regular(12.0),
            palette.danger,
        );
    }
    app.share.pix_draft = Some(draft);
    ui.horizontal_wrapped(|ui| {
        if theme::soft_button(ui, &palette, None, &gettext(locale, "Cancel"), false).clicked() {
            if saved {
                app.share.pix_draft = None;
            } else {
                app.actions.push(Action::CloseDialog);
            }
        }
        // Not a nested `add_enabled_ui`, which would not wrap when narrow.
        if checked.is_err() {
            ui.disable();
        }
        if theme::pill_button(ui, &palette, &gettext(locale, "Save key"), true).clicked()
            && let Ok(key) = checked
        {
            app.actions.push(Action::Share(ShareAction::SavePix(key)));
        }
    });
}

fn preview(app: &mut App, ui: &mut egui::Ui, chat: &str, key: &crate::pix::PixKey) {
    let palette = app.palette;
    let locale = app.locale;
    dialogs::title(ui, app, &gettext(locale, "Send Pix key"));
    let to = gettext(locale, "To: {name}").replace("{name}", &app.display_name(chat));
    widgets::rich_text(ui, &to, theme::regular(13.0), palette.secondary);
    let height = (ui.ctx().content_rect().height() - 220.0).clamp(70.0, 360.0);
    egui::ScrollArea::vertical()
        .id_salt("pix-preview")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Frame::new()
                .fill(palette.surface)
                .corner_radius(10)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::paragraph(ui, key.text(locale), theme::regular(14.0), palette.text);
                });
            ui.horizontal(|ui| {
                if theme::soft_button(
                    ui,
                    &palette,
                    Some(Icon::Pencil),
                    &gettext(locale, "Edit"),
                    false,
                )
                .clicked()
                {
                    app.share.pix_draft = Some(key.into());
                }
                if theme::soft_button(
                    ui,
                    &palette,
                    Some(Icon::Trash),
                    &gettext(locale, "Delete"),
                    false,
                )
                .clicked()
                {
                    app.actions.push(Action::Share(ShareAction::DeletePix));
                }
            });
            theme::paragraph(
                ui,
                gettext(
                    locale,
                    "It goes as a text message, since WhatsApp's own Pix card is not reliably accepted from a linked computer. The key can still be copied.",
                ),
                theme::regular(12.0),
                palette.dim,
            );
        });
    ui.horizontal_wrapped(|ui| {
        if theme::soft_button(ui, &palette, None, &gettext(locale, "Cancel"), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
        // Not a nested `add_enabled_ui`, which would not wrap when narrow.
        if !app.link.is_connected() {
            ui.disable();
        }
        if theme::pill_button(ui, &palette, &gettext(locale, "Send key"), true).clicked() {
            app.actions.push(Action::Share(ShareAction::SendPix {
                chat: chat.to_owned(),
            }));
        }
    });
}
