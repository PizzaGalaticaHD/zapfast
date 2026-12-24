//! The plus menu beside the message field: everything a chat can be sent,
//! each item with its icon in a colour of its own.

use egui::Color32;

use super::widgets;
use crate::app::App;
use crate::i18n::{Locale, gettext};
use crate::model::{Action, Chat, ChatKind, Dialog};
use crate::sharing::{AttachFilter, ShareAction};
use crate::theme::{Icon, Palette};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Document,
    Media,
    Camera,
    Audio,
    Contact,
    Poll,
    Pix,
    Event,
    Sticker,
    Location,
    Reminder,
}

impl Item {
    /// The menu's order, which follows WhatsApp's; the reminder, which only
    /// exists here, comes last.
    pub(crate) const ALL: [Self; 11] = [
        Self::Document,
        Self::Media,
        Self::Camera,
        Self::Audio,
        Self::Contact,
        Self::Poll,
        Self::Pix,
        Self::Event,
        Self::Sticker,
        Self::Location,
        Self::Reminder,
    ];

    pub(crate) fn label(self, locale: Locale) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Document => gettext(locale, "Document"),
            Self::Media => gettext(locale, "Photos and videos"),
            Self::Camera => gettext(locale, "Camera"),
            Self::Audio => gettext(locale, "Audio"),
            Self::Contact => gettext(locale, "Contact"),
            Self::Poll => gettext(locale, "Poll"),
            Self::Pix => "Pix".into(),
            Self::Event => gettext(locale, "Event"),
            Self::Sticker => gettext(locale, "New sticker"),
            Self::Location => gettext(locale, "Location"),
            Self::Reminder => gettext(locale, "Remind me to send"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Document => Icon::FileText,
            Self::Media => Icon::Image,
            Self::Camera => Icon::Camera,
            Self::Audio => Icon::Music,
            Self::Contact => Icon::Contact,
            Self::Poll => Icon::ListChecks,
            Self::Pix => Icon::Pix,
            Self::Event => Icon::Calendar,
            Self::Sticker => Icon::Sticker,
            Self::Location => Icon::MapPin,
            Self::Reminder => Icon::Clock,
        }
    }

    /// The icon's colour, picked per theme to stay readable on the menu: deep
    /// on a light one, soft on a dark one. The label says the same in words.
    pub(crate) fn colour(self, dark: bool) -> Color32 {
        let (light, soft) = match self {
            Self::Document => (0x6D4BC2, 0xB9A2F5),
            Self::Media => (0x1F6FC4, 0x7FB8F2),
            Self::Camera => (0xB83A74, 0xF29BC1),
            Self::Audio => (0xB4560F, 0xF0A874),
            Self::Contact => (0x0F7C93, 0x74CBDD),
            Self::Poll => (0x8A6A00, 0xE3C565),
            Self::Pix => (0x0B7F72, 0x6AD3C4),
            Self::Event => (0xB93B3B, 0xF29D9D),
            Self::Sticker => (0x2C7F3F, 0x8AD49A),
            Self::Location => (0x4A6B1A, 0xB4D37C),
            Self::Reminder => (0x4F5B93, 0xA9B4EC),
        };
        let rgb: u32 = if dark { soft } else { light };
        let [_, red, green, blue] = rgb.to_be_bytes();
        Color32::from_rgb(red, green, blue)
    }

    /// Why this chat cannot take the item, for one WhatsApp or its library
    /// refuses here: it is drawn unavailable instead of failing later.
    pub(crate) fn blocker(self, chat: &Chat, locale: Locale) -> Option<String> {
        if !matches!(self, Self::Poll | Self::Event) {
            return None;
        }
        if chat.kind == ChatKind::Broadcast
            || (self == Self::Event && crate::model::is_bot(&chat.id))
        {
            return Some(gettext(locale, "Not available in this chat").into_owned());
        }
        chat.ephemeral_expiration
            .is_some_and(|seconds| seconds > 0)
            .then(|| {
                gettext(
                    locale,
                    "Not available while messages disappear in this chat",
                )
                .into_owned()
            })
    }

    fn action(self, chat: &str) -> Action {
        let chat = chat.to_owned();
        match self {
            // Pictures picked here keep their own bytes instead of becoming
            // compressed photos.
            Self::Document => Action::Attach { documents: true },
            Self::Media => Action::Share(ShareAction::PickOnly(AttachFilter::Media)),
            // The camera opens over the window, its photo staged here.
            Self::Camera => Action::OpenCamera,
            Self::Audio => Action::Share(ShareAction::PickOnly(AttachFilter::Audio)),
            Self::Contact => Action::ShowDialog(Dialog::SendContact(chat)),
            Self::Poll => Action::ShowDialog(Dialog::CreatePoll(chat)),
            Self::Pix => Action::ShowDialog(Dialog::SendPix(chat)),
            Self::Event => Action::ShowDialog(Dialog::CreateEvent(chat)),
            // The maker opens once a picture or a video is picked for it.
            Self::Sticker => Action::PickStickerPicture,
            Self::Location => Action::ShowDialog(Dialog::SendLocation(chat)),
            // Keeps the text and warns later: a reminder never sends.
            Self::Reminder => Action::Reminder(crate::reminders::Act::New),
        }
    }
}

/// Where the id and place of each row drawn last are kept, for layout tests.
#[cfg(test)]
pub(crate) fn row_id(item: Item) -> egui::Id {
    egui::Id::unique(("attach-menu-row", item as usize))
}

fn menu_id(plus: &egui::Response) -> egui::Id {
    plus.id.with("composer-tools")
}

/// Draws the menu while it is open, and opens or closes it from `plus`.
pub(super) fn show(app: &mut App, chat: &Chat, plus: &egui::Response) {
    let ctx = plus.ctx.clone();
    let mut open = app.composer_tools_open;
    let picker_open = app.picker.is_some();
    let from_keys = plus.id.with("composer-tools-keys");
    if plus.clicked() {
        open = !open;
        if open && picker_open {
            app.actions.push(Action::ClosePicker);
        }
        // Opened from the keyboard, the first item takes the focus, as a
        // desktop menu's does.
        let keys = open && !ctx.input(|input| input.pointer.any_released());
        ctx.data_mut(|data| data.insert_temp(from_keys, keys));
    }
    let mut draw_open = open;
    if draw_open && !picker_open {
        draw(app, chat, plus, &mut draw_open, from_keys);
    }
    // `open_bool` leaves the menu out of egui's record of open popups, which
    // is what keeps Tab and typed letters inside a menu: without it Tab goes
    // on to the window's own stops.
    let id = menu_id(plus);
    if draw_open && !picker_open {
        egui::Popup::open_id(&ctx, id);
    } else {
        egui::Popup::close_id(&ctx, id);
    }
    // Escape hands the focus back to the button that opened the menu.
    if open && !draw_open && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        plus.request_focus();
    }
    if draw_open != app.composer_tools_open {
        app.actions.push(Action::SetComposerTools(draw_open));
    }
}

fn draw(app: &mut App, chat: &Chat, plus: &egui::Response, open: &mut bool, from_keys: egui::Id) {
    let palette = app.palette;
    let locale = app.locale;
    let labels = Item::ALL.map(|item| item.label(locale));
    let room = plus.rect.top() - plus.ctx.content_rect().top();
    egui::Popup::menu(plus)
        .id(menu_id(plus))
        .open_bool(open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .frame(widgets::menu_frame(&palette))
        .show(|ui| {
            let width =
                widgets::menu_width(ui, &labels.each_ref().map(|label| label.as_ref()), true)
                    .max(190.0);
            ui.set_width(width);
            // A window too short for every item scrolls them; the frame's
            // margins and a gap above the menu come off the room there is.
            let room = (room - 28.0).max(90.0);
            let pitch = widgets::MENU_ROW_HEIGHT + ui.spacing().item_spacing.y;
            let height = if room < pitch * Item::ALL.len() as f32 {
                // Half a row at the foot shows that there are more below.
                ((room / pitch - 0.5).floor() + 0.5) * pitch
            } else {
                room
            };
            egui::ScrollArea::vertical()
                .id_salt("attach-menu")
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| rows(app, ui, &palette, chat, from_keys));
        });
}

fn rows(app: &mut App, ui: &mut egui::Ui, palette: &Palette, chat: &Chat, from_keys: egui::Id) {
    let locale = app.locale;
    let mut first = None;
    for item in Item::ALL {
        let label = item.label(locale);
        let blocker = item.blocker(chat, locale);
        let accessible = match &blocker {
            Some(reason) => crate::a11y::fill(
                &gettext(locale, "{option}, unavailable: {reason}"),
                &[("option", &label), ("reason", reason)],
            ),
            None => label.to_string(),
        };
        let response = widgets::menu_item_tinted(
            ui,
            palette,
            item.icon(),
            item.colour(palette.dark),
            &label,
            &accessible,
            blocker.is_none(),
        );
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(row_id(item), (response.id, response.rect)));
        first.get_or_insert(response.id);
        match blocker {
            Some(reason) => {
                response.on_hover_text(reason);
            }
            None if response.clicked() => app.actions.push(item.action(&chat.id)),
            None => {}
        }
    }
    let waiting = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(from_keys))
        .unwrap_or(false);
    if waiting
        && !ui.is_sizing_pass()
        && let Some(first) = first
    {
        ui.memory_mut(|memory| memory.request_focus(first));
        ui.ctx().data_mut(|data| data.insert_temp(from_keys, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(colour: Color32) -> f32 {
        let channel = |value: u8| {
            let value = f32::from(value) / 255.0;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(colour.r()) + 0.7152 * channel(colour.g()) + 0.0722 * channel(colour.b())
    }

    #[test]
    fn every_icon_colour_is_readable_on_its_menu() {
        for palette in [Palette::light(), Palette::dark()] {
            for surface in [palette.overlay, palette.surface_hover] {
                for item in Item::ALL {
                    let (a, b) = (luminance(item.colour(palette.dark)), luminance(surface));
                    let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    // WCAG asks 3:1 of a graphic that carries meaning.
                    assert!(contrast >= 3.0, "{item:?} {contrast} dark={}", palette.dark);
                }
            }
        }
    }

    #[test]
    fn polls_and_events_are_unavailable_where_they_would_be_refused() {
        let mut chat = Chat::new("15550000001@s.whatsapp.net".into(), "Ana".into());
        let blocked = |chat: &Chat| {
            Item::ALL
                .into_iter()
                .filter(|item| item.blocker(chat, Locale::English).is_some())
                .collect::<Vec<_>>()
        };
        assert!(blocked(&chat).is_empty());
        chat.ephemeral_expiration = Some(86_400);
        assert_eq!(blocked(&chat), [Item::Poll, Item::Event]);
        let list = Chat::new("1234@broadcast".into(), "List".into());
        assert_eq!(blocked(&list), [Item::Poll, Item::Event]);
    }
}
