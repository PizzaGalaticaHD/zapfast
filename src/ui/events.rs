//! Events: the form that makes one, its bubble, and who answered what.

use egui::{Align, Layout, Sense, Stroke, pos2, vec2};

use super::{dialogs, widgets};
use crate::app::App;
use crate::event_card::{
    DESCRIPTION_LIMIT, EventAnswer, EventCall, EventCard, EventDraft, NAME_LIMIT, PLACE_LIMIT,
};
use crate::i18n::{Locale, gettext, ngettext};
use crate::model::{Action, Content, Dialog, Message};
use crate::sharing::ShareAction;
use crate::theme::{self, Icon, Palette};

fn heading(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    theme::text(ui, text, theme::medium(13.5), palette.secondary);
}

/// A one-line field of `width`.
fn field(ui: &mut egui::Ui, id: &str, text: &mut String, hint: &str, limit: usize, width: f32) {
    ui.add(
        egui::TextEdit::singleline(text)
            .id_salt(id)
            .hint_text(hint)
            .char_limit(limit)
            .font(theme::regular(14.0))
            .desired_width(width),
    );
}

fn moment_row(
    ui: &mut egui::Ui,
    locale: Locale,
    id: &str,
    (date, time): (&mut String, &mut String),
) {
    ui.horizontal(|ui| {
        let day = gettext(locale, "day/month/year");
        let hour = gettext(locale, "hour:minute");
        let width = (ui.available_width() - 130.0).clamp(80.0, 170.0);
        field(ui, &format!("{id}-date"), date, &day, 10, width);
        field(ui, &format!("{id}-time"), time, &hour, 8, 90.0);
    });
}

pub(super) fn create(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let palette = app.palette;
    let locale = app.locale;
    dialogs::title(ui, app, &gettext(locale, "New event"));
    let sending = app.share.event_sending;
    let height = (ui.ctx().content_rect().height() - 190.0).clamp(80.0, 560.0);
    let draft = &mut app.share.event;
    egui::ScrollArea::vertical()
        .id_salt("event-form")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add_enabled_ui(!sending, |ui| form(ui, &palette, locale, draft));
        });
    let plan = app.share.event.validated(crate::util::now());
    if let Err(refusal) = &plan {
        theme::paragraph(ui, refusal.said(locale), theme::regular(12.0), palette.dim);
    }
    ui.horizontal_wrapped(|ui| {
        if theme::soft_button(ui, &palette, None, &gettext(locale, "Cancel"), false).clicked() {
            app.actions.push(Action::CloseDialog);
        }
        // Not a nested `add_enabled_ui`, which would not wrap when narrow.
        if plan.is_err() || sending || !app.link.is_connected() {
            ui.disable();
        }
        let label = if sending {
            gettext(locale, "Sending…")
        } else {
            gettext(locale, "Send event")
        };
        if theme::pill_button(ui, &palette, &label, true).clicked()
            && let Ok(plan) = plan
        {
            app.actions.push(Action::Share(ShareAction::CreateEvent {
                chat: chat.to_owned(),
                plan,
            }));
        }
    });
}

fn form(ui: &mut egui::Ui, palette: &Palette, locale: Locale, draft: &mut EventDraft) {
    let full = f32::INFINITY;
    heading(ui, palette, &gettext(locale, "Event name"));
    field(ui, "event-name", &mut draft.name, "", NAME_LIMIT, full);
    heading(ui, palette, &gettext(locale, "Starts"));
    moment_row(
        ui,
        locale,
        "event-start",
        (&mut draft.start_date, &mut draft.start_time),
    );
    ui.horizontal(|ui| {
        widgets::switch(ui, &mut draft.ends);
        theme::text(
            ui,
            gettext(locale, "Set an end"),
            theme::regular(13.5),
            palette.text,
        );
    });
    if draft.ends {
        moment_row(
            ui,
            locale,
            "event-end",
            (&mut draft.end_date, &mut draft.end_time),
        );
    }
    // The typed numbers read back with the month's name, so a day and a month
    // the wrong way round show here and not in someone's calendar.
    let seen = EventCard {
        start: draft.start(),
        end: draft.end().filter(|_| draft.ends),
        ..Default::default()
    };
    if let Some(when) = seen.when(locale) {
        theme::paragraph(ui, when, theme::regular(12.5), palette.text);
    }
    heading(ui, palette, &gettext(locale, "Place (optional)"));
    field(ui, "event-place", &mut draft.place, "", PLACE_LIMIT, full);
    heading(ui, palette, &gettext(locale, "Description (optional)"));
    ui.add(
        egui::TextEdit::multiline(&mut draft.description)
            .id_salt("event-description")
            .char_limit(DESCRIPTION_LIMIT)
            .desired_rows(2)
            .font(theme::regular(14.0))
            .desired_width(full),
    );
    heading(ui, palette, &gettext(locale, "WhatsApp call link"));
    ui.horizontal_wrapped(|ui| {
        for (call, label) in [
            (EventCall::None, gettext(locale, "No link")),
            (EventCall::Voice, gettext(locale, "Voice call")),
            (EventCall::Video, gettext(locale, "Video call")),
        ] {
            if theme::soft_button(ui, palette, None, &label, draft.call == call).clicked() {
                draft.call = call;
            }
        }
    });
}

/// Text that wraps inside a bubble, with its emoji.
fn wrapped(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) {
    let line = widgets::line(ui, text, font, color, width, usize::MAX);
    let (rect, _) = ui.allocate_exact_size(line.size(), Sense::hover());
    if ui.is_rect_visible(rect) {
        line.paint(ui, rect.min, color);
    }
}

/// Whether an answer can still be given: the event is on and not over, and
/// this computer holds its key.
fn open_for_answers(card: &EventCard) -> bool {
    card.state.can_answer && !card.canceled && card.end.is_none_or(|end| end > crate::util::now())
}

/// Whether we can call off this event.
fn cancelable(message: &Message, card: &EventCard) -> bool {
    message.from_me && open_for_answers(card)
}

fn answers_action(message: &Message) -> Action {
    Action::ShowDialog(Dialog::EventAnswers {
        chat: message.chat.clone(),
        message: message.id.clone(),
    })
}

fn cancel_action(message: &Message) -> Action {
    Action::ShowDialog(Dialog::ConfirmCancelEvent {
        chat: message.chat.clone(),
        message: message.id.clone(),
    })
}

fn map_action(card: &EventCard) -> Option<Action> {
    let (latitude, longitude) = card.spot?;
    Some(Action::OpenUrl(crate::geo::map_url(crate::geo::Spot {
        latitude,
        longitude,
    })))
}

/// What the message menu offers for an event, so every control of its bubble
/// is within the keyboard's reach.
pub(super) fn entries(
    locale: Locale,
    message: &Message,
    connected: bool,
) -> Vec<(String, Icon, Action, bool)> {
    let Content::Event { event } = &message.content else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    if open_for_answers(event) {
        for answer in EventAnswer::ALL {
            entries.push((
                gettext(locale, "Answer: {answer}").replace("{answer}", &answer.label(locale)),
                match answer {
                    EventAnswer::Going => Icon::Check,
                    EventAnswer::Maybe => Icon::CircleDashed,
                    EventAnswer::Declined => Icon::X,
                },
                Action::Share(ShareAction::AnswerEvent {
                    chat: message.chat.clone(),
                    message: message.id.clone(),
                    answer,
                }),
                connected && event.state.mine() != Some(answer),
            ));
        }
    }
    if !event.state.guests.is_empty() {
        entries.push((
            gettext(locale, "Show answers").into_owned(),
            Icon::Users,
            answers_action(message),
            true,
        ));
    }
    if let Some(link) = &event.link
        && !event.canceled
    {
        entries.push((
            gettext(locale, "Open call link").into_owned(),
            Icon::Link,
            Action::OpenUrl(link.clone()),
            true,
        ));
    }
    if let Some(open) = map_action(event) {
        entries.push((
            gettext(locale, "Open in a map").into_owned(),
            Icon::MapPin,
            open,
            true,
        ));
    }
    if cancelable(message, event) {
        entries.push((
            gettext(locale, "Cancel event").into_owned(),
            Icon::Ban,
            cancel_action(message),
            connected,
        ));
    }
    entries
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bubble(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    message: &Message,
    width: f32,
    connected: bool,
    busy: bool,
    actions: &mut Vec<Action>,
) {
    let Content::Event { event } = &message.content else {
        return;
    };
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::left_to_right(Align::Min), |ui| {
            theme::icon(ui, Icon::Calendar, 18.0, palette.accent);
            let room = ui.available_width().max(1.0);
            wrapped(ui, &event.name, theme::semibold(14.5), palette.text, room);
        });
        if event.canceled {
            theme::text(
                ui,
                gettext(locale, "Event canceled"),
                theme::medium(13.0),
                palette.danger,
            );
        }
        if let Some(when) = event.when(locale) {
            wrapped(ui, &when, theme::regular(13.0), palette.text, width);
        }
        if let Some(place) = &event.place {
            wrapped(ui, place, theme::regular(13.0), palette.secondary, width);
        }
        if let Some(open) = map_action(event)
            && theme::link(
                ui,
                gettext(locale, "Open in a map"),
                theme::regular(12.5),
                palette.link,
            )
            .clicked()
        {
            actions.push(open);
        }
        if let Some(description) = &event.description {
            wrapped(ui, description, theme::regular(13.0), palette.text, width);
        }
        // The whole address shows, so where it leads is no surprise.
        if let Some(link) = &event.link
            && !event.canceled
            && theme::link(ui, link.as_str(), theme::regular(12.5), palette.link).clicked()
        {
            actions.push(Action::OpenUrl(link.clone()));
        }
        ui.add_space(2.0);
        answers(
            ui,
            palette,
            locale,
            message,
            event,
            width,
            connected && !busy,
            actions,
        );
        if busy {
            theme::text(
                ui,
                gettext(locale, "Sending…"),
                theme::regular(11.5),
                palette.dim,
            );
        } else if !event.state.can_answer && !event.canceled {
            theme::paragraph(
                ui,
                gettext(locale, "Answer this event on your phone."),
                theme::regular(11.5),
                palette.dim,
            );
        } else if !connected && open_for_answers(event) {
            theme::text(
                ui,
                gettext(locale, "Reconnect to answer"),
                theme::regular(11.5),
                palette.dim,
            );
        }
        ui.allocate_ui_with_layout(
            vec2(width, 0.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                if !event.state.guests.is_empty()
                    && theme::link(
                        ui,
                        gettext(locale, "Show answers"),
                        theme::regular(12.5),
                        palette.link,
                    )
                    .clicked()
                {
                    actions.push(answers_action(message));
                }
                if cancelable(message, event)
                    && connected
                    && !busy
                    && theme::link(
                        ui,
                        gettext(locale, "Cancel event"),
                        theme::regular(12.5),
                        palette.danger,
                    )
                    .clicked()
                {
                    actions.push(cancel_action(message));
                }
            },
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn answers(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    message: &Message,
    event: &EventCard,
    width: f32,
    ready: bool,
    actions: &mut Vec<Action>,
) {
    let mine = event.state.mine();
    let active = ready && open_for_answers(event);
    for answer in EventAnswer::ALL {
        let selected = mine == Some(answer);
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, 26.0),
            if active {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let label = answer.label(locale);
        let count = event.state.count(answer);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::RadioButton,
                active,
                selected,
                format!("{label}, {count}"),
            )
        });
        if ui.is_rect_visible(rect) {
            if active && response.hovered() {
                ui.painter().rect_filled(rect, 5.0, palette.surface_hover);
            }
            let center = pos2(rect.left() + 10.0, rect.center().y);
            if selected {
                ui.painter().circle_filled(center, 7.0, palette.accent);
                theme::paint_icon(
                    ui,
                    Icon::Check,
                    egui::Rect::from_center_size(center, vec2(11.0, 11.0)),
                    11.0,
                    palette.window,
                );
            } else {
                ui.painter()
                    .circle_stroke(center, 7.0, Stroke::new(1.5, palette.secondary));
            }
            ui.painter().text(
                pos2(rect.left() + 26.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                &label,
                theme::regular(13.5),
                palette.text,
            );
            ui.painter().text(
                pos2(rect.right() - 6.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                count.to_string(),
                theme::regular(12.5),
                palette.secondary,
            );
        }
        theme::reveal_focus(&response);
        #[cfg(any(test, feature = "demo"))]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                super::conversation::bubble_id(&message.chat, &message.id)
                    .with(("event-answer", answer)),
                rect,
            )
        });
        if active
            && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            && !selected
        {
            actions.push(Action::Share(ShareAction::AnswerEvent {
                chat: message.chat.clone(),
                message: message.id.clone(),
                answer,
            }));
        }
    }
}

/// The event a dialog is about, while its message is loaded.
fn event_of(app: &App, chat: &str, id: &str) -> Option<EventCard> {
    match &app.conversations.get(chat)?.message(id)?.content {
        Content::Event { event } => Some((**event).clone()),
        _ => None,
    }
}

/// Everyone who answered, by answer.
pub(super) fn guests(app: &mut App, ui: &mut egui::Ui, chat: &str, id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    dialogs::title(ui, app, &gettext(locale, "Event answers"));
    let Some(event) = event_of(app, chat, id) else {
        theme::paragraph(
            ui,
            gettext(locale, "This event is no longer available."),
            theme::regular(14.0),
            palette.secondary,
        );
        return;
    };
    widgets::rich_text(ui, &event.name, theme::semibold(15.0), palette.text);
    let height = widgets::dialog_scroll_height(ui);
    egui::ScrollArea::vertical()
        .id_salt(("event-answers", chat, id))
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for answer in EventAnswer::ALL {
                let guests: Vec<_> = event
                    .state
                    .guests
                    .iter()
                    .filter(|guest| guest.answer == answer)
                    .collect();
                if guests.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                theme::text(
                    ui,
                    format!("{} · {}", answer.label(locale), event.state.count(answer)),
                    theme::semibold(13.5),
                    palette.secondary,
                );
                for guest in guests {
                    ui.horizontal(|ui| {
                        let picture = app.avatar(&guest.id);
                        let name = if guest.from_me {
                            gettext(locale, "You").into_owned()
                        } else {
                            // A number its owner hides gives way to the username.
                            app.display_name_or(&guest.id, Some(&guest.name))
                        };
                        widgets::avatar(ui, &palette, &name, &guest.id, 32.0, picture.as_deref());
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            widgets::rich_text(ui, &name, theme::regular(14.0), palette.text);
                            let mut detail = crate::util::moment_stamp(locale, guest.timestamp);
                            if guest.extra > 0 {
                                let extra =
                                    ngettext(locale, "+{} guest", "+{} guests", guest.extra)
                                        .replace("{}", &guest.extra.to_string());
                                detail = format!("{extra} · {detail}");
                            }
                            theme::text(ui, detail, theme::regular(12.0), palette.secondary);
                        });
                    });
                }
            }
        });
}

pub(super) fn confirm_cancel(app: &mut App, ui: &mut egui::Ui, chat: &str, id: &str) {
    let locale = app.locale;
    let name = event_of(app, chat, id)
        .map(|event| event.name)
        .unwrap_or_default();
    dialogs::confirm_destructive(
        app,
        ui,
        &gettext(locale, "Cancel this event?"),
        &[
            &name,
            &gettext(
                locale,
                "Everyone in the chat sees it as canceled. This cannot be undone.",
            ),
        ],
        &gettext(locale, "Yes, cancel event"),
        [Action::Share(ShareAction::CancelEvent {
            chat: chat.to_owned(),
            message: id.to_owned(),
        })],
    );
}
