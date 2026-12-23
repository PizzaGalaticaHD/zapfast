//! The "Save to Desktop" button under a document's card.

use egui::{CornerRadius, Rect, Sense, Vec2, pos2, vec2};

use super::{focus, widgets};
use crate::desktop_save::{Saves, State};
use crate::model::{Action, Media, MediaState, Message};
use crate::theme::{self, Icon, Palette};

/// The button's height when its label fits on one line.
pub(crate) const BUTTON_HEIGHT: f32 = 32.0;
/// What the button adds to a document's row: itself and the gap above it.
pub(crate) const ROW_HEIGHT: f32 = BUTTON_HEIGHT + 6.0;

/// The button's id, also where a test finds its rect.
pub(crate) fn button_id(chat: &str, message: &str) -> egui::Id {
    egui::Id::unique(("desktop-save", chat, message))
}

/// What the button offers, from the message's media and what is remembered.
#[derive(Debug, PartialEq, Eq)]
enum Offer {
    Save,
    Downloading,
    Saving,
    Show,
}

fn offer(saves: &Saves, chat: &str, message: &str, media: &Media) -> Offer {
    if saves.saved(chat, message).is_some() {
        return Offer::Show;
    }
    match saves.get(chat, message) {
        Some(State::Saving) => Offer::Saving,
        // Asked for: the button waits with the download. A download that
        // ended without a file leaves it asking again.
        Some(State::Waiting(_)) if matches!(media.state, MediaState::Downloading) => {
            Offer::Downloading
        }
        _ => Offer::Save,
    }
}

/// Everything the button needs from the conversation view.
pub(crate) struct Row<'a> {
    pub palette: &'a Palette,
    pub locale: crate::i18n::Locale,
    pub saves: &'a Saves,
    pub message: &'a Message,
    pub media: &'a Media,
    pub chat: &'a str,
    pub file_name: &'a str,
    /// How far the download has got, from 0 to 100.
    pub percent: Option<u8>,
}

/// Draws the button `width` wide and pushes what a click on it asks for.
pub(crate) fn button(ui: &mut egui::Ui, row: Row<'_>, width: f32, actions: &mut Vec<Action>) {
    use crate::i18n::gettext;
    let Row {
        palette,
        locale,
        saves,
        message,
        media,
        chat,
        file_name,
        percent,
    } = row;
    let offer = offer(saves, chat, &message.id, media);
    let (label, icon) = match offer {
        Offer::Save => (
            gettext(locale, "Save to Desktop").into_owned(),
            Icon::Download,
        ),
        Offer::Downloading => (
            match percent {
                Some(percent) => gettext(locale, "Downloading… {percent}%")
                    .replace("{percent}", &percent.to_string()),
                None => gettext(locale, "Downloading…").into_owned(),
            },
            Icon::Download,
        ),
        Offer::Saving => (gettext(locale, "Saving…").into_owned(), Icon::Download),
        Offer::Show => (gettext(locale, "Show in folder").into_owned(), Icon::Check),
    };
    let enabled = matches!(offer, Offer::Save | Offer::Show);
    let color = if !enabled {
        palette.secondary
    } else if message.from_me {
        // Link colours are chosen for incoming surfaces; the tinted bubble
        // needs the main foreground, as interactive buttons do.
        palette.text
    } else {
        palette.link
    };
    let line = widgets::line(
        ui,
        &label,
        theme::medium(13.5),
        color,
        (width - 44.0).max(1.0),
        2,
    );
    let (rect, _) = ui.allocate_exact_size(
        vec2(width, (line.size().y + 14.0).max(BUTTON_HEIGHT)),
        Sense::hover(),
    );
    let response = ui.interact(
        rect,
        button_id(chat, &message.id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    // Several documents have the same button; the name tells them apart.
    let spoken = if file_name.trim().is_empty() {
        label.clone()
    } else {
        format!("{label}: {file_name}")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &spoken));
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, rect, 8.0);
    ui.ctx()
        .data_mut(|data| data.insert_temp(button_id(chat, &message.id), rect));
    if ui.is_rect_visible(rect) {
        let strength = if !enabled {
            0.2
        } else if response.is_pointer_button_down_on() {
            0.7
        } else if response.hovered() || response.has_focus() {
            0.55
        } else {
            0.35
        };
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(8),
            palette.window.gamma_multiply(strength),
        );
        let content = line.size().x + 22.0;
        let left = rect.center().x - content / 2.0;
        theme::paint_icon(
            ui,
            icon,
            Rect::from_center_size(pos2(left + 7.0, rect.center().y), Vec2::splat(14.0)),
            14.0,
            color,
        );
        line.paint(
            ui,
            pos2(left + 22.0, rect.center().y - line.size().y / 2.0),
            color,
        );
    }
    if !enabled {
        return;
    }
    // Tab reaches the buttons on screen; one scrolled out of sight is left
    // out, so moving the focus never scrolls the conversation.
    let response = if ui.clip_rect().contains_rect(rect) {
        focus::document_button(response)
    } else {
        response
    };
    if response.clicked() {
        let chat = chat.to_owned();
        let message = message.id.clone();
        actions.push(match offer {
            Offer::Show => Action::ShowDesktopCopy { chat, message },
            _ => Action::SaveToDesktop { chat, message },
        });
    }
}
