//! Sending contact cards: picking the people, then a last look at the cards.

use super::{chats, dialogs, widgets};
use crate::app::App;
use crate::i18n::{gettext, ngettext};
use crate::model::Action;
use crate::sharing::{CONTACT_LIMIT, ContactCard, ShareAction};
use crate::theme::{self, Icon};

pub(super) fn show(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    if app.share.contacts_ready && !app.share.contacts.is_empty() {
        preview(app, ui, chat);
    } else {
        choose(app, ui, chat);
    }
}

/// A contact's number, which tells apart two people with one name.
fn number(contact: &str) -> Option<String> {
    crate::model::phone_of(contact).map(crate::util::phone)
}

fn choose(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let palette = app.palette;
    let locale = app.locale;
    dialogs::title(ui, app, &gettext(locale, "Send contact"));
    let width = ui.available_width();
    let hint = gettext(locale, "Search contacts");
    let field = egui::Id::unique("send-contact-search");
    let search = widgets::search_field(
        ui,
        locale,
        &palette,
        field,
        &mut app.share.contact_search,
        &hint,
        width,
    );
    if ui.memory(|memory| memory.focused().is_none()) {
        search.request_focus();
    }
    let needle = crate::util::search_key(app.share.contact_search.trim());
    let contacts: Vec<_> = dialogs::shareable_contacts(app, &needle)
        .into_iter()
        .filter(|contact| contact.id != chat)
        .collect();
    egui::ScrollArea::vertical()
        .id_salt("send-contact-list")
        .max_height((ui.ctx().content_rect().height() - 290.0).clamp(100.0, 420.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if contacts.is_empty() {
                theme::text(
                    ui,
                    gettext(locale, "No matching contacts"),
                    theme::regular(13.0),
                    palette.secondary,
                );
            }
            for contact in contacts {
                let name = app.display_name(&contact.id);
                let detail = number(&contact.id);
                let picked = app
                    .share
                    .contacts
                    .iter()
                    .position(|card| card.contact == contact.id);
                let clicked = ui
                    .push_id(&contact.id, |ui| {
                        let row = chats::person_row(
                            app,
                            ui,
                            &contact.id,
                            &name,
                            detail.as_deref(),
                            picked.is_some(),
                        );
                        if picked.is_some() && ui.is_rect_visible(row.rect) {
                            let mark = egui::Rect::from_center_size(
                                egui::pos2(row.rect.right() - 20.0, row.rect.center().y),
                                egui::vec2(18.0, 18.0),
                            );
                            theme::paint_icon(ui, Icon::Check, mark, 18.0, palette.accent);
                        }
                        row.widget_info(|| {
                            let label = match &detail {
                                Some(number) => format!("{name}, {number}"),
                                None => name.clone(),
                            };
                            egui::WidgetInfo::selected(
                                egui::Role::CheckBox,
                                true,
                                picked.is_some(),
                                label,
                            )
                        });
                        row.clicked()
                    })
                    .inner;
                if !clicked {
                    continue;
                }
                match picked {
                    Some(index) => {
                        app.share.contacts.remove(index);
                    }
                    None if app.share.contacts.len() < CONTACT_LIMIT => {
                        let name = app.card_name(&contact.id);
                        app.share.contacts.push(ContactCard {
                            contact: contact.id.clone(),
                            name,
                        });
                    }
                    None => {}
                }
            }
        });
    let picked = app.share.contacts.len();
    let said = if picked == 0 {
        gettext(
            locale,
            "Choose who to send. You see the cards before they go.",
        )
        .into_owned()
    } else {
        ngettext(
            locale,
            "{} contact chosen",
            "{} contacts chosen",
            picked as u32,
        )
        .replace("{}", &picked.to_string())
    };
    theme::paragraph(ui, said, theme::regular(12.5), palette.secondary);
    ui.horizontal_wrapped(|ui| {
        if theme::soft_button(ui, &palette, None, &gettext(locale, "Cancel"), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
        // Not a nested `add_enabled_ui`, which would not wrap when narrow.
        if picked == 0 {
            ui.disable();
        }
        if theme::pill_button(ui, &palette, &gettext(locale, "Next"), true).clicked() {
            app.share.contacts_ready = true;
        }
    });
}

/// The cards as the receiver gets them: a name and a number each.
fn preview(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let count = app.share.contacts.len();
    let heading = ngettext(
        locale,
        "Send {} contact?",
        "Send {} contacts?",
        count as u32,
    )
    .replace("{}", &count.to_string());
    dialogs::title(ui, app, &heading);
    let to = gettext(locale, "To: {name}").replace("{name}", &app.display_name(chat));
    widgets::rich_text(ui, &to, theme::regular(13.0), palette.secondary);
    let height = (ui.ctx().content_rect().height() - 260.0).clamp(80.0, 360.0);
    egui::ScrollArea::vertical()
        .id_salt("send-contact-preview")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for card in &app.share.contacts {
                ui.horizontal(|ui| {
                    theme::icon(ui, Icon::Contact, 18.0, palette.accent);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        widgets::rich_text(ui, &card.name, theme::medium(14.0), palette.text);
                        if let Some(number) = number(&card.contact) {
                            theme::text(ui, number, theme::regular(12.5), palette.secondary);
                        }
                    });
                });
            }
        });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if theme::soft_button(ui, &palette, None, &gettext(locale, "Back"), false).clicked() {
            app.share.contacts_ready = false;
        }
        // Not a nested `add_enabled_ui`, which would not wrap when narrow.
        if !app.link.is_connected() {
            ui.disable();
        }
        if theme::pill_button(ui, &palette, &gettext(locale, "Send"), true).clicked() {
            app.actions.push(Action::Share(ShareAction::SendContacts {
                chat: chat.to_owned(),
                contacts: app.share.contacts.clone(),
            }));
        }
    });
}
