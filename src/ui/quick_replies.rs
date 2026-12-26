//! The quick replies offered above the composer, and their manager.

use egui::{Key, Sense, Stroke, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Dialog};
use crate::quick_replies::{self, QuickReply};
use crate::theme::{self, Icon, Palette};

use super::widgets;

/// Most replies listed at once; typing more narrows them.
const ROWS: usize = 6;
const ROW_HEIGHT: f32 = 36.0;

/// Where a listed reply or the manager's row was drawn, for tests.
#[cfg(test)]
fn row_id(index: usize) -> egui::Id {
    egui::Id::unique(("quick-reply-row", index))
}

/// Whether the composer's text calls the list up.
pub fn offered(app: &App) -> bool {
    !app.quick_dismissed && app.editing.is_none() && quick_replies::query(&app.composer).is_some()
}

/// The list above the composer, which keeps the focus: typing narrows it.
/// Enter and Tab are taken only while a reply is there to insert, so a
/// message that merely starts with a slash is sent as any other. `keys` says
/// the composer has the focus.
pub fn suggestions(app: &mut App, ui: &mut egui::Ui, keys: bool) {
    if quick_replies::query(&app.composer).is_none() {
        app.quick_dismissed = false;
    }
    if !offered(app) {
        return;
    }
    let query = quick_replies::query(&app.composer).unwrap_or_default();
    // Without a match only the bare slash still offers the manager.
    let bare = query.is_empty();
    let mut found = quick_replies::matching(&app.settings.quick_replies, query);
    found.truncate(ROWS);
    if found.is_empty() && !bare {
        return;
    }
    let mut picked = None;
    if keys && !found.is_empty() {
        if super::conversation::take_plain_key(ui, Key::ArrowDown) {
            app.quick_selected = (app.quick_selected + 1) % found.len();
        }
        if super::conversation::take_plain_key(ui, Key::ArrowUp) {
            app.quick_selected = (app.quick_selected + found.len() - 1) % found.len();
        }
        app.quick_selected = app.quick_selected.min(found.len() - 1);
        if super::conversation::take_plain_key(ui, Key::Enter)
            || super::conversation::take_plain_key(ui, Key::Tab)
        {
            picked = Some(found[app.quick_selected]);
        }
    }
    app.quick_selected = app.quick_selected.min(found.len().saturating_sub(1));
    let palette = app.palette;
    let frame = super::conversation::suggestion_frame(&palette);
    widgets::raised(ui, &palette, frame, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (row, &index) in found.iter().enumerate() {
            let reply = &app.settings.quick_replies[index];
            let text = reply.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let shortcut = format!("/{}", reply.shortcut);
            let chosen = row == app.quick_selected;
            if list_row(ui, &palette, &shortcut, &text, chosen, row) {
                picked = Some(index);
            }
        }
        let manage = gettext(app.locale, "Manage quick replies…");
        if list_row(ui, &palette, &manage, "", false, ROWS) {
            app.actions.push(Action::ShowDialog(Dialog::QuickReplies));
        }
    });
    super::conversation::strip_gap(ui);
    if let Some(index) = picked {
        app.actions.push(Action::InsertQuickReply(index));
    }
}

/// One row of the list; whether it was clicked.
fn list_row(
    ui: &mut egui::Ui,
    palette: &Palette,
    title: &str,
    detail: &str,
    chosen: bool,
    index: usize,
) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::CLICK);
    #[cfg(test)]
    ui.data_mut(|data| data.insert_temp(row_id(index), rect));
    #[cfg(not(test))]
    let _ = index;
    if chosen {
        ui.painter()
            .rect_filled(rect, 8.0, palette.accent.gamma_multiply(0.18));
        ui.painter().rect_stroke(
            rect,
            8.0,
            Stroke::new(1.0, palette.accent),
            egui::StrokeKind::Inside,
        );
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 8.0, palette.surface_hover);
    }
    let left = rect.left() + 10.0;
    let share = if detail.is_empty() { 1.0 } else { 0.4 };
    let name = widgets::line(
        ui,
        title,
        theme::medium(13.0),
        palette.text,
        (rect.width() * share - 20.0).max(60.0),
        1,
    );
    name.paint(
        ui,
        pos2(left, rect.center().y - name.size().y / 2.0),
        palette.text,
    );
    if !detail.is_empty() {
        let at = left + name.size().x + 12.0;
        let detail = widgets::line(
            ui,
            detail,
            theme::regular(12.5),
            palette.secondary,
            (rect.right() - at - 8.0).max(0.0),
            1,
        );
        detail.paint(
            ui,
            pos2(at, rect.center().y - detail.size().y / 2.0),
            palette.secondary,
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// The manager: write, change and delete quick replies.
pub fn manager(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let locale = app.locale;
    ui.horizontal(|ui| {
        theme::text(
            ui,
            gettext(locale, "Quick replies"),
            theme::bold(18.0),
            palette.text,
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close = gettext(locale, "Close");
            if theme::icon_button(ui, Icon::X, 16.0, palette.secondary, palette.text, &close)
                .clicked()
            {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
    theme::paragraph(
        ui,
        gettext(
            locale,
            "Type / in the message box to pick one. {nome} becomes the person's first name, and {saudação} good morning, afternoon or evening.",
        ),
        theme::regular(12.5),
        palette.dim,
    );
    ui.add_space(12.0);

    let full = app.settings.quick_replies.len() >= quick_replies::LIMIT;
    if full && app.quick_editing.is_none() {
        theme::paragraph(
            ui,
            gettext(
                locale,
                "You have {limit} quick replies, the most ZapFast keeps.",
            )
            .replace("{limit}", &quick_replies::LIMIT.to_string()),
            theme::regular(12.5),
            palette.warning,
        );
    } else {
        ui.add(
            egui::TextEdit::singleline(&mut app.quick_shortcut)
                .id(egui::Id::unique("quick-reply-shortcut"))
                .hint_text(gettext(locale, "Shortcut, such as address"))
                .char_limit(quick_replies::SHORTCUT_LIMIT)
                .desired_width(200.0)
                .font(theme::regular(14.0)),
        );
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("quick-reply-text")
            .max_height(130.0)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut app.quick_text)
                        .id(egui::Id::unique("quick-reply-text"))
                        .hint_text(gettext(locale, "{saudação}, {nome}! How can I help?"))
                        .char_limit(quick_replies::TEXT_LIMIT)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .font(theme::regular(14.0)),
                );
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let ready = QuickReply::typed(&app.quick_shortcut, &app.quick_text).is_some();
            let save = if app.quick_editing.is_some() {
                gettext(locale, "Save")
            } else {
                gettext(locale, "Create")
            };
            if ready && theme::soft_button(ui, palette, Some(Icon::Check), &save, false).clicked() {
                app.actions.push(Action::SaveQuickReply);
            }
            let cancel = gettext(locale, "Cancel");
            if app.quick_editing.is_some()
                && theme::soft_button(ui, palette, None, &cancel, false).clicked()
            {
                app.actions.push(Action::EditQuickReply(None));
            }
        });
    }

    ui.add_space(6.0);
    ui.separator();
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .id_salt("quick-reply-list")
        .max_height(240.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for index in 0..app.settings.quick_replies.len() {
                manager_row(app, ui, palette, index);
            }
        });
}

fn manager_row(app: &mut App, ui: &mut egui::Ui, palette: &Palette, index: usize) {
    let reply = app.settings.quick_replies[index].clone();
    ui.push_id(("quick-reply", index), |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(ROW_HEIGHT);
            let room = (ui.available_width() - 84.0).max(60.0);
            let (rect, _) = ui.allocate_exact_size(vec2(room, ROW_HEIGHT), Sense::hover());
            let shortcut = format!("/{}", reply.shortcut);
            let name = widgets::line(
                ui,
                &shortcut,
                theme::medium(13.5),
                palette.text,
                room * 0.4,
                1,
            );
            name.paint(
                ui,
                pos2(rect.left(), rect.center().y - name.size().y / 2.0),
                palette.text,
            );
            let at = rect.left() + name.size().x + 10.0;
            let text = reply.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let text = widgets::line(
                ui,
                &text,
                theme::regular(12.5),
                palette.secondary,
                (rect.right() - at).max(0.0),
                1,
            );
            text.paint(
                ui,
                pos2(at, rect.center().y - text.size().y / 2.0),
                palette.secondary,
            );
            let edit = gettext(app.locale, "Edit quick reply");
            if theme::icon_button(
                ui,
                Icon::Pencil,
                15.0,
                palette.secondary,
                palette.text,
                &edit,
            )
            .clicked()
            {
                app.actions.push(Action::EditQuickReply(Some(index)));
            }
            let delete = gettext(app.locale, "Delete quick reply");
            if theme::icon_button(
                ui,
                Icon::Trash,
                15.0,
                palette.secondary,
                palette.text,
                &delete,
            )
            .clicked()
            {
                app.actions.push(Action::DeleteQuickReply(index));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Chat;
    use crate::settings::Settings;

    fn app(directory: &std::path::Path) -> App {
        let (mut app, _events) =
            App::headless(crate::paths::AppDirs::under(directory), Settings::default());
        app.settings.quick_replies = vec![
            QuickReply {
                shortcut: "fim".into(),
                text: "Obrigado, {nome}!".into(),
            },
            QuickReply {
                shortcut: "end".into(),
                text: "Rua A".into(),
            },
        ];
        let mut chat = Chat::new("15550000001@s.whatsapp.net".into(), "Ada Lovelace".into());
        chat.last_activity = 1;
        app.open_chat = Some(chat.id.clone());
        app.chats = vec![chat];
        app
    }

    /// One frame with `key` pressed; whether the key was left for others.
    fn press(app: &mut App, ctx: &egui::Context, key: Key) -> bool {
        let mut left = false;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                suggestions(app, ui, true);
                left = ui.input(|input| input.key_pressed(key));
            },
        );
        output.textures_delta.clear();
        left
    }

    #[test]
    fn enter_inserts_the_chosen_quick_reply_without_sending() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = app(directory.path());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.composer = "/".into();
        assert!(!press(&mut app, &ctx, Key::ArrowDown));
        assert!(!press(&mut app, &ctx, Key::Enter), "Enter is not a send");
        let actions = std::mem::take(&mut app.actions);
        assert!(matches!(actions.as_slice(), [Action::InsertQuickReply(1)]));
        app.composer = "/fim".into();
        app.apply(Action::InsertQuickReply(0), &ctx);
        assert_eq!(app.composer, "Obrigado, Ada!");
        assert!(!offered(&app));
    }

    #[test]
    fn a_slash_that_finds_nothing_is_sent_as_typed() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = app(directory.path());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.composer = "/zzz".into();
        assert!(press(&mut app, &ctx, Key::Enter));
        app.composer = "/fim".into();
        app.apply(Action::CloseQuickReplies, &ctx);
        assert!(press(&mut app, &ctx, Key::Enter), "Escape closed the list");
        app.composer.clear();
        press(&mut app, &ctx, Key::Enter);
        app.composer = "/".into();
        assert!(offered(&app), "a new slash offers it again");
        assert!(app.actions.is_empty());
    }

    #[test]
    fn quick_replies_are_saved_changed_and_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = app(directory.path());
        let ctx = egui::Context::default();
        app.attach(&ctx);
        app.quick_shortcut = "FIM".into();
        app.quick_text = "Outro".into();
        app.apply(Action::SaveQuickReply, &ctx);
        assert_eq!(app.settings.quick_replies.len(), 2, "taken shortcut");
        assert_eq!(app.quick_text, "Outro", "what was typed stays");
        app.apply(Action::EditQuickReply(Some(1)), &ctx);
        assert_eq!(app.quick_text, "Rua A");
        app.quick_text = "Rua B".into();
        app.apply(Action::DeleteQuickReply(0), &ctx);
        app.apply(Action::SaveQuickReply, &ctx);
        assert_eq!(
            app.settings.quick_replies,
            [QuickReply {
                shortcut: "end".into(),
                text: "Rua B".into(),
            }]
        );
    }
}
