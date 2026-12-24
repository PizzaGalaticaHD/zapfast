//! Reminders to send a message: the list, the one being written, and the
//! strip above the message field. They are never drawn among the messages,
//! and no button here sends: the furthest any goes is the message field.

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Sense, vec2};

use super::focus::{Stop, TabStop};
use super::widgets;
use crate::app::App;
use crate::app::reminders::Row;
use crate::i18n::gettext;
use crate::model::Action;
use crate::reminders::{Act, Editor, Place, Preset, Reminder, Standing, TEXT_LIMIT, View};
use crate::theme::{self, Icon};

/// How many lines of a reminder's text the list shows.
const LINES: usize = 3;
/// Room for the buttons under the scrolled part of the dialog.
const BUTTONS: f32 = 44.0;

pub fn show(app: &mut App, ui: &mut egui::Ui, view: &View) {
    match view {
        View::List(chat) => list(app, ui, chat.as_deref()),
        View::Editor => editor(app, ui),
        View::Conflict(id) => conflict(app, ui, *id),
    }
}

fn push(app: &mut App, act: Act) {
    app.actions.push(Action::Reminder(act));
}

fn header(app: &mut App, ui: &mut egui::Ui, title: &str) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        theme::icon(ui, Icon::Clock, 20.0, palette.accent);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let close = gettext(app.locale, "Close");
            if theme::icon_button(ui, Icon::X, 16.0, palette.secondary, palette.text, &close)
                .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                theme::text(ui, title, theme::bold(18.0), palette.text);
            });
        });
    });
}

/// A button whose spoken name says which reminder it is about, so a list of
/// them is not a list of equal names.
fn named_button(
    ui: &mut egui::Ui,
    app: &App,
    icon: Option<Icon>,
    label: &str,
    about: &str,
    selected: bool,
) -> bool {
    let response = theme::soft_button(ui, &app.palette, icon, label, selected);
    let spoken = if about.is_empty() {
        label.to_owned()
    } else {
        format!("{label}: {about}")
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, spoken.as_str())
    });
    response.clicked()
}

/// Up to [`LINES`] lines of a reminder's text.
fn preview(ui: &mut egui::Ui, text: &str, color: Color32) {
    let line = widgets::line(
        ui,
        text,
        theme::regular(13.5),
        color,
        ui.available_width().max(1.0),
        LINES,
    );
    let (rect, response) = ui.allocate_exact_size(line.size(), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        line.paint(ui, rect.min, color);
    }
}

/// When a reminder is due, with the offset from UTC that hour is in.
fn when(app: &App, reminder: &Reminder) -> String {
    let stamp = crate::util::coming_stamp(app.locale, reminder.at);
    match crate::util::utc_offset(reminder.at) {
        Some(offset) => format!("{stamp} ({})", crate::util::offset_label(offset)),
        None => stamp,
    }
}

/// What a reminder does and does not do, on every view that sets or lists.
fn notice(app: &App, ui: &mut egui::Ui) {
    let palette = app.palette;
    for text in [
        gettext(
            app.locale,
            "ZapFast never sends it for you: at the time it reminds you, and you press Enter.",
        ),
        gettext(
            app.locale,
            "Reminders exist only on this computer, not on your phone or in WhatsApp. ZapFast must be running then, in the window or in the tray. If it is not, the reminder shows as overdue when you come back.",
        ),
    ] {
        theme::paragraph(ui, text, theme::regular(12.5), palette.secondary);
    }
}

fn list(app: &mut App, ui: &mut egui::Ui, only: Option<&str>) {
    let palette = app.palette;
    let title = gettext(app.locale, "Reminders to send");
    header(app, ui, &title);
    let rows = app.reminder_rows(only);
    let height = widgets::dialog_scroll_height(ui);
    egui::ScrollArea::vertical()
        .id_salt("reminders")
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if rows.is_empty() {
                theme::paragraph(
                    ui,
                    gettext(
                        app.locale,
                        "No reminders. Write a text in a chat, open the + menu and choose Remind me to send.",
                    ),
                    theme::regular(14.0),
                    palette.text,
                );
            }
            for row in &rows {
                ui.push_id((row.account.as_str(), row.reminder.id), |ui| {
                    self::row(app, ui, row);
                });
            }
            ui.add_space(4.0);
            notice(app, ui);
        });
}

fn row(app: &mut App, ui: &mut egui::Ui, row: &Row) {
    let palette = app.palette;
    let locale = app.locale;
    let reminder = &row.reminder;
    let standing = reminder.standing(crate::util::now());
    let (state, color) = match standing {
        Standing::Waiting => (gettext(locale, "Pending, not sent"), palette.secondary),
        Standing::Due => (gettext(locale, "Due now, not sent"), palette.accent),
        Standing::Overdue => (gettext(locale, "Overdue, not sent"), palette.danger),
    };
    let private = row.title.is_none();
    let title = row
        .title
        .clone()
        .unwrap_or_else(|| gettext(locale, "Locked chat").into_owned());
    let when = when(app, reminder);
    let about = format!("{title}, {when}");
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            widgets::rich_text(ui, &title, theme::semibold(14.5), palette.text);
            if let Some(label) = &row.label {
                widgets::rich_text(ui, label, theme::regular(12.5), palette.secondary);
            }
            theme::paragraph(ui, when, theme::medium(13.0), palette.text);
            theme::text(ui, state, theme::semibold(12.5), color);
            if standing == Standing::Waiting
                && crate::util::utc_offset(reminder.at).is_some_and(|now| now != reminder.offset)
            {
                theme::paragraph(
                    ui,
                    gettext(
                        locale,
                        "The time zone changed since this was set. It is due at the same moment, shown in the time here.",
                    ),
                    theme::regular(12.5),
                    palette.secondary,
                );
            }
            if private {
                theme::paragraph(
                    ui,
                    gettext(locale, "Open the locked chats to see it."),
                    theme::regular(13.0),
                    palette.secondary,
                );
            } else {
                preview(ui, &reminder.text, palette.text);
            }
            ui.horizontal_wrapped(|ui| {
                let account = row.account.clone();
                let id = reminder.id;
                let open = if private {
                    gettext(locale, "Open")
                } else if row.placed {
                    gettext(locale, "Go to the text")
                } else {
                    gettext(locale, "Write it in the chat")
                };
                if named_button(ui, app, None, &open, &about, false) {
                    push(
                        app,
                        Act::Open {
                            account: account.clone(),
                            id,
                        },
                    );
                }
                if !private {
                    let edit = if standing == Standing::Waiting {
                        gettext(locale, "Edit")
                    } else {
                        gettext(locale, "Reschedule")
                    };
                    if named_button(ui, app, None, &edit, &about, false) {
                        push(
                            app,
                            Act::Edit {
                                account: account.clone(),
                                id,
                            },
                        );
                    }
                }
                let cancel = if standing == Standing::Waiting {
                    gettext(locale, "Cancel reminder")
                } else {
                    gettext(locale, "Dismiss")
                };
                if named_button(ui, app, None, &cancel, &about, false) {
                    push(app, Act::Dismiss { account, id });
                }
            });
        });
}

fn editor(app: &mut App, ui: &mut egui::Ui) {
    let Some((account, mut editor)) = app.reminder_editor.take() else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    if !app.may_show_reminder(&editor.chat) {
        app.actions.push(Action::CloseDialog);
        return;
    }
    let title = if editor.id == 0 {
        gettext(app.locale, "Remind me to send")
    } else {
        gettext(app.locale, "Change the reminder")
    };
    header(app, ui, &title);
    let now = crate::util::now();
    let checked = editor.check(now);
    let height = (widgets::dialog_scroll_height(ui) - BUTTONS).max(80.0);
    egui::ScrollArea::vertical()
        .id_salt("reminder-editor")
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| fields(app, ui, &mut editor, now));
    ui.horizontal(|ui| {
        let cancel = gettext(app.locale, "Cancel");
        if theme::soft_button(ui, &app.palette, None, &cancel, false).clicked() {
            match editor.back.clone() {
                Some(chat) => push(app, Act::Show(chat)),
                None => app.actions.push(Action::CloseDialog),
            }
        }
        let ready = checked.is_ok() && !editor.text.trim().is_empty();
        ui.add_enabled_ui(ready, |ui| {
            let save = gettext(app.locale, "Save reminder");
            if theme::pill_button(ui, &app.palette, &save, true).clicked() {
                push(app, Act::Save);
            }
        });
    });
    app.reminder_editor = Some((account, editor));
}

fn fields(app: &mut App, ui: &mut egui::Ui, editor: &mut Editor, now: i64) {
    let palette = app.palette;
    let locale = app.locale;
    widgets::rich_text(
        ui,
        &gettext(locale, "To: {name}").replace("{name}", &app.chat_title_of(&editor.chat)),
        theme::medium(13.5),
        palette.secondary,
    );
    let hint = gettext(locale, "Text to send");
    let text = ui.add(
        egui::TextEdit::multiline(&mut editor.text)
            .id_salt("reminder-text")
            .hint_text(hint.as_ref())
            .char_limit(TEXT_LIMIT)
            .font(theme::regular(14.0))
            .desired_rows(3)
            .desired_width(f32::INFINITY),
    );
    if std::mem::take(&mut editor.focus) {
        text.request_focus();
    }
    let note = |ui: &mut egui::Ui, said: std::borrow::Cow<'static, str>| {
        theme::paragraph(ui, said, theme::regular(12.5), palette.warning);
    };
    if editor.attachments {
        note(
            ui,
            gettext(
                locale,
                "A reminder keeps only text. The attached files stay in the message field.",
            ),
        );
    }
    if editor.reply {
        note(
            ui,
            gettext(
                locale,
                "A reminder keeps only text. The reply stays in the message field.",
            ),
        );
    }
    ui.add_space(4.0);
    theme::text(
        ui,
        gettext(locale, "When"),
        theme::semibold(14.0),
        palette.text,
    );
    let moment = editor.moment();
    ui.horizontal_wrapped(|ui| {
        for preset in Preset::ALL {
            let Some(at) = preset.at(now) else {
                continue;
            };
            let chosen = moment.is_some_and(|(chosen, _)| chosen == at);
            let label = preset.label(locale);
            let when = crate::util::coming_stamp(locale, at);
            if named_button(ui, app, None, &label, &when, chosen) {
                editor.choose(at);
            }
        }
    });
    theme::text(
        ui,
        gettext(locale, "Or a day and a time, up to 14 days ahead"),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.horizontal_wrapped(|ui| {
        for day in Editor::days() {
            let response = theme::soft_button(
                ui,
                &palette,
                None,
                &crate::util::day_choice(locale, day),
                editor.day == day,
            );
            let spoken = crate::util::long_date(locale, day);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    editor.day == day,
                    spoken.as_str(),
                )
            });
            if response.clicked() {
                editor.choose_day(day);
            }
        }
    });
    let moment = editor.moment();
    ui.horizontal(|ui| {
        let label = theme::text(
            ui,
            gettext(locale, "Time"),
            theme::regular(13.5),
            palette.text,
        );
        let time = ui
            .add(
                egui::TextEdit::singleline(&mut editor.time)
                    .id_salt("reminder-time")
                    .hint_text("18:30")
                    .char_limit(12)
                    .font(theme::regular(14.0))
                    .desired_width(84.0),
            )
            .labelled_by(label.id);
        if time.changed() {
            editor.time_typed();
        }
        let zone = crate::util::zone_label(moment.map_or(now, |(at, _)| at));
        theme::text(ui, zone, theme::regular(12.5), palette.secondary);
    });
    match editor.check(now) {
        Ok(at) => {
            theme::paragraph(
                ui,
                gettext(locale, "Reminds you: {when}")
                    .replace("{when}", &crate::util::coming_stamp(locale, at)),
                theme::semibold(13.5),
                palette.text,
            );
            if moment.is_some_and(|(_, exists)| !exists) {
                note(
                    ui,
                    gettext(
                        locale,
                        "The clocks go forward over that time, so it moves to the time above.",
                    ),
                );
            }
        }
        Err(problem) => {
            theme::paragraph(
                ui,
                problem.text(locale),
                theme::medium(13.0),
                palette.danger,
            );
        }
    }
    ui.add_space(2.0);
    notice(app, ui);
}

/// The message field already holds something: the person chooses.
fn conflict(app: &mut App, ui: &mut egui::Ui, id: i64) {
    let palette = app.palette;
    let locale = app.locale;
    let Some(reminder) = app
        .reminders
        .iter()
        .find(|reminder| reminder.id == id && app.may_show_reminder(&reminder.chat))
        .cloned()
    else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    let title = gettext(locale, "You already have a draft");
    header(app, ui, &title);
    let editing = app.editing.is_some();
    let files = !app.pending.is_empty();
    let said = if editing {
        gettext(
            locale,
            "You are editing a message to {name}. Choose what to do with the reminder's text.",
        )
    } else if files {
        gettext(
            locale,
            "There are files waiting to go to {name}. The reminder's text can join the caption you are writing.",
        )
    } else {
        gettext(
            locale,
            "The message field for {name} is not empty. Choose what to do with the reminder's text.",
        )
    };
    theme::paragraph(
        ui,
        said.replace("{name}", &app.chat_title_of(&reminder.chat)),
        theme::regular(14.0),
        palette.text,
    );
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            preview(ui, &reminder.text, palette.text);
        });
    theme::paragraph(
        ui,
        gettext(locale, "Nothing is sent until you press Enter."),
        theme::regular(12.5),
        palette.secondary,
    );
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    ui.horizontal_wrapped(|ui| {
        let keep = gettext(locale, "Keep my draft");
        if theme::pill_button(ui, &palette, &keep, true).clicked() {
            app.actions.push(Action::CloseDialog);
        }
        if !editing {
            let add = if files {
                gettext(locale, "Add to the caption")
            } else {
                gettext(locale, "Add below my draft")
            };
            if theme::soft_button(ui, &palette, None, &add, false).clicked() {
                push(
                    app,
                    Act::Place {
                        id,
                        how: Place::Append,
                    },
                );
            }
        }
        // Files are never thrown away for a text.
        if files && !editing {
            return;
        }
        let replace = if editing {
            gettext(locale, "Cancel the edit and use the reminder")
        } else {
            gettext(locale, "Replace my draft")
        };
        if theme::soft_button(ui, &palette, None, &replace, false).clicked() {
            push(
                app,
                Act::Place {
                    id,
                    how: Place::Replace,
                },
            );
        }
    });
}

/// The open chat's reminders above its message field: the first one due, or
/// else the next, with the way to the rest.
pub(super) fn strip(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let now = crate::util::now();
    let mut here = app
        .reminders
        .iter()
        .filter(|reminder| reminder.chat == chat);
    // The soonest first, so one that is due comes before one that waits.
    let Some(first) = here.next() else {
        return;
    };
    let more = here.count();
    let (id, at, standing) = (first.id, first.at, first.standing(now));
    let placed = app.reminders_placed.contains(&id);
    let palette = app.palette;
    let locale = app.locale;
    let stamp = crate::util::coming_stamp(locale, at);
    let (label, color) = if placed {
        (
            gettext(locale, "Reminder text ready. Press Enter to send it.").into_owned(),
            palette.accent,
        )
    } else {
        let (template, color) = match standing {
            Standing::Waiting => (gettext(locale, "Reminder to send: {when}"), palette.text),
            Standing::Due => (
                gettext(locale, "Reminder to send, due: {when}"),
                palette.accent,
            ),
            Standing::Overdue => (
                gettext(locale, "Reminder to send, overdue: {when}"),
                palette.danger,
            ),
        };
        (template.replace("{when}", &stamp), color)
    };
    let label = if more > 0 {
        format!("{label} (+{more})")
    } else {
        label
    };
    widgets::raised(
        ui,
        &palette,
        super::conversation::strip_frame(&palette),
        |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let list = gettext(locale, "See reminders");
                    if theme::icon_button(
                        ui,
                        Icon::Clock,
                        16.0,
                        palette.secondary,
                        palette.text,
                        &list,
                    )
                    .tab_stop(Stop::ReminderStrip(2))
                    .clicked()
                    {
                        push(app, Act::Show(Some(chat.to_owned())));
                    }
                    if standing != Standing::Waiting {
                        let later = gettext(locale, "Reschedule");
                        if theme::soft_button(ui, &palette, None, &later, false)
                            .tab_stop(Stop::ReminderStrip(1))
                            .clicked()
                        {
                            let account = app.account().id.clone();
                            // Text already in the field may have been changed.
                            push(
                                app,
                                if placed {
                                    Act::New
                                } else {
                                    Act::Edit { account, id }
                                },
                            );
                        }
                        if !placed {
                            let write = gettext(locale, "Write it");
                            if theme::soft_button(ui, &palette, None, &write, false)
                                .tab_stop(Stop::ReminderStrip(0))
                                .clicked()
                            {
                                let account = app.account().id.clone();
                                push(app, Act::Open { account, id });
                            }
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        theme::text(ui, label, theme::semibold(12.5), color);
                    });
                });
            });
        },
    );
    super::conversation::strip_gap(ui);
}
