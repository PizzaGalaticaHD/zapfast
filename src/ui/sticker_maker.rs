//! The sticker maker: a square over a picture or video, one sound, and
//! WhatsApp's limits in sight before anything is made.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Sense, Stroke, pos2, vec2};

use super::widgets;
use crate::app::App;
use crate::i18n::{Locale, gettext};
use crate::model::Action;
use crate::sticker_draft::{Clip, Fit, JobKind, Opening, SoundSource, StickerDraft};
use crate::theme::{self, Icon, Palette};

/// Height of the picture area where the window has room for it.
const VIEW: f32 = 260.0;
/// What the dialog needs around its scrolling part: margins, title, buttons.
const CHROME: f32 = 190.0;
/// The most characters of a sound file's name on its button.
const NAME: usize = 20;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    super::dialogs::title(ui, app, &gettext(locale, "Make a sticker"));
    // Taken for the frame, so its views can push actions while they change it.
    let Some(mut draft) = app.sticker_draft.take() else {
        opening(app, ui);
        return;
    };
    let recording = app.sticker_recording.is_some();
    let busy = recording
        || draft
            .job
            .as_ref()
            .is_some_and(|job| job.kind != JobKind::Frame);
    let window = ui.ctx().content_rect().height();
    // A short window scrolls; its bar then gets room beside the controls.
    let scrolls = egui::Id::unique("sticker-maker-scrolls");
    let bar = if ui.data(|data| data.get_temp(scrolls)).unwrap_or(false) {
        14.0
    } else {
        0.0
    };
    let scrolled = egui::ScrollArea::vertical()
        .id_salt("sticker-maker")
        .max_height((window - CHROME).max(120.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.set_width(ui.available_width() - bar);
            sound_row(app, ui, &mut draft, busy);
            if recording {
                recording_row(app, ui, &draft);
            } else if draft.choosing_sound {
                ui.add_enabled_ui(!busy, |ui| sound_choices(app, ui, &mut draft));
            }
            if draft.sound_unreadable && draft.sound.is_none() {
                note(
                    ui,
                    &palette,
                    &gettext(
                        locale,
                        "This video's own sound could not be read. You can add another one.",
                    ),
                );
            }
            if let Some(sound) = &mut draft.sound
                && sound.source != SoundSource::Video
            {
                ui.add_enabled_ui(!busy, |ui| {
                    fit_choice(ui, locale, &palette, &mut sound.clip, false)
                });
            }
            ui.add_space(6.0);
            let height = (window * 0.3).clamp(120.0, VIEW);
            if draft.previewing && draft.current().is_some() {
                made_view(app, ui, &draft, height);
            } else {
                ui.add_enabled_ui(!busy, |ui| crop_view(ui, &palette, &mut draft, height));
            }
            note(ui, &palette, &limits(locale, draft.video.is_some()));
            ui.add_enabled_ui(!busy, |ui| {
                if let Some(video) = &mut draft.video
                    && fit_choice(ui, locale, &palette, video, true)
                {
                    app.actions.push(Action::ShowStickerFrame);
                }
                options(ui, locale, &palette, &mut draft);
            });
        });
    let overflows = scrolled.content_size.y > scrolled.inner_rect.height() + 0.5;
    if overflows != (bar > 0.0) {
        ui.data_mut(|data| data.insert_temp(scrolls, overflows));
        ui.ctx().request_repaint();
    }
    status(app, ui, &draft);
    buttons(app, ui, &draft, busy);
    app.sticker_draft = Some(draft);
}

/// The chosen file while it is read, or why it cannot be used.
fn opening(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    ui.add_space(8.0);
    let failed = match &app.sticker_opening {
        Some(Opening::Failed(reason)) => {
            theme::paragraph(ui, reason, theme::regular(13.5), palette.danger);
            true
        }
        _ => {
            ui.horizontal(|ui| {
                theme::spinner(ui, 16.0, palette.accent);
                theme::text(
                    ui,
                    gettext(locale, "Reading the file…"),
                    theme::regular(13.5),
                    palette.secondary,
                );
            });
            false
        }
    };
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if failed
                && theme::pill_button(ui, &palette, &gettext(locale, "Choose another file"), true)
                    .clicked()
            {
                app.actions.push(Action::PickStickerPicture);
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                app.actions.push(Action::CancelStickerJob);
            }
        });
    });
}

fn note(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    theme::paragraph(ui, text, theme::regular(12.5), palette.secondary);
}

fn limits(locale: Locale, video: bool) -> String {
    if video {
        gettext(
            locale,
            "An animated sticker, and its sound, can last up to 5 seconds.",
        )
    } else {
        gettext(
            locale,
            "The sound of a still sticker can last up to 10 seconds.",
        )
    }
    .into_owned()
}

/// Seconds with one decimal, as the language writes them.
fn seconds(locale: Locale, seconds: f64) -> String {
    decimal(locale, format!("{seconds:.1}"))
}

fn decimal(locale: Locale, number: String) -> String {
    match locale {
        Locale::English | Locale::ChineseSimplified | Locale::ChineseTraditional => number,
        _ => number.replace('.', ","),
    }
}

/// A file name short enough for the sound button.
fn short_name(name: &str) -> String {
    if name.chars().count() <= NAME {
        return name.to_owned();
    }
    let kept: String = name.chars().take(NAME - 1).collect();
    format!("{}…", kept.trim_end())
}

/// The sound button, which opens the choices, with a way to hear the sound
/// and the switch between the square and the made sticker.
fn sound_row(app: &mut App, ui: &mut egui::Ui, draft: &mut StickerDraft, busy: bool) {
    let palette = app.palette;
    let locale = app.locale;
    ui.horizontal(|ui| {
        let (icon, label) = match draft.sound.as_ref().map(|sound| &sound.source) {
            None => (Icon::VolumeX, gettext(locale, "No sound").into_owned()),
            Some(SoundSource::Video) => {
                (Icon::Volume2, gettext(locale, "Video's sound").into_owned())
            }
            Some(SoundSource::Recording) => (Icon::Mic, gettext(locale, "Recording").into_owned()),
            Some(SoundSource::File(name)) => (Icon::Music, short_name(name)),
        };
        ui.add_enabled_ui(!busy, |ui| {
            let button = theme::soft_button(ui, &palette, Some(icon), &label, draft.choosing_sound)
                .on_hover_text(gettext(locale, "Choose the sticker's sound"));
            if button.clicked() {
                draft.choosing_sound = !draft.choosing_sound;
            }
            if let Some(window) = draft.sound_window() {
                let playing = app.sticker_sound_playing();
                let (icon, tip) = if playing {
                    (Icon::Pause, gettext(locale, "Stop the sound"))
                } else {
                    (Icon::Play, gettext(locale, "Play the sound"))
                };
                if theme::icon_button(ui, icon, 16.0, palette.secondary, palette.text, &tip)
                    .clicked()
                {
                    app.actions.push(Action::PlayStickerSound);
                }
                theme::text(
                    ui,
                    format!("{} s", seconds(locale, window.length())),
                    theme::regular(12.5),
                    palette.secondary,
                );
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let shown = draft.previewing && draft.current().is_some();
            let ready = !busy && draft.recipe().is_some();
            let preview = ui
                .add_enabled_ui(ready, |ui| {
                    theme::soft_button(
                        ui,
                        &palette,
                        Some(Icon::Eye),
                        &gettext(locale, "Preview"),
                        shown,
                    )
                })
                .inner;
            if preview.clicked() {
                if shown {
                    draft.previewing = false;
                } else {
                    app.actions.push(Action::RenderSticker);
                }
            }
        });
    });
}

fn sound_choices(app: &mut App, ui: &mut egui::Ui, draft: &mut StickerDraft) {
    let palette = app.palette;
    let locale = app.locale;
    ui.horizontal_wrapped(|ui| {
        let current = draft.sound.as_ref().map(|sound| sound.source.clone());
        let mut changed = false;
        if draft.video_sound.is_some()
            && theme::soft_button(
                ui,
                &palette,
                Some(Icon::Video),
                &gettext(locale, "Video's sound"),
                current == Some(SoundSource::Video),
            )
            .clicked()
        {
            draft.use_video_sound();
            changed = true;
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Music),
            &gettext(locale, "Choose a file…"),
            matches!(current, Some(SoundSource::File(_))),
        )
        .clicked()
        {
            app.actions.push(Action::PickStickerSound);
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Mic),
            &gettext(locale, "Record"),
            current == Some(SoundSource::Recording),
        )
        .clicked()
        {
            app.actions.push(Action::RecordStickerSound);
        }
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::VolumeX),
            &gettext(locale, "No sound"),
            current.is_none(),
        )
        .clicked()
        {
            draft.sound = None;
            changed = true;
        }
        if changed {
            draft.choosing_sound = false;
            if app.sticker_sound_playing() {
                app.actions.push(Action::PlayStickerSound);
            }
        }
    });
}

fn recording_row(app: &mut App, ui: &mut egui::Ui, draft: &StickerDraft) {
    let palette = app.palette;
    let locale = app.locale;
    let limit = draft.sound_limit();
    let elapsed = app
        .sticker_recording
        .as_ref()
        .map_or(0.0, |recorder| recorder.elapsed().as_secs_f64().min(limit));
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(12.0, 20.0), Sense::hover());
        ui.painter()
            .circle_filled(dot.center(), 4.5, palette.danger);
        theme::text(
            ui,
            gettext(locale, "Recording: {elapsed} of {limit} s")
                .replace("{elapsed}", &seconds(locale, elapsed))
                .replace("{limit}", &format!("{limit:.0}")),
            theme::regular(13.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::soft_button(
                ui,
                &palette,
                Some(Icon::Check),
                &gettext(locale, "Use it"),
                true,
            )
            .clicked()
            {
                app.actions.push(Action::StopStickerSound);
            }
            if theme::icon_button(
                ui,
                Icon::Trash,
                16.0,
                palette.secondary,
                palette.danger,
                &gettext(locale, "Discard the recording"),
            )
            .clicked()
            {
                app.actions.push(Action::CancelStickerJob);
            }
        });
    });
}

/// Asks how a clip over its limit should fit: a part of it, or all of it
/// faster. Returns whether the first frame shown should change.
fn fit_choice(
    ui: &mut egui::Ui,
    locale: Locale,
    palette: &Palette,
    clip: &mut Clip,
    video: bool,
) -> bool {
    if !clip.too_long() {
        return false;
    }
    let mut moved = false;
    let text = if video {
        gettext(
            locale,
            "This video lasts {length} s, over the limit of {limit} s. Choose how to make it fit:",
        )
    } else {
        gettext(
            locale,
            "This sound lasts {length} s, over the limit of {limit} s. Choose how to make it fit:",
        )
    };
    let text = text
        .replace("{length}", &seconds(locale, clip.seconds))
        .replace("{limit}", &format!("{:.0}", clip.limit));
    theme::paragraph(ui, text, theme::medium(13.0), palette.text);
    ui.horizontal_wrapped(|ui| {
        let trimmed = matches!(clip.fit, Some(Fit::Trim { .. }));
        if theme::soft_button(
            ui,
            palette,
            None,
            &gettext(locale, "Choose a part"),
            trimmed,
        )
        .clicked()
            && !trimmed
        {
            clip.fit = Some(Fit::Trim { start: 0.0 });
            moved = true;
        }
        if clip.can_speed_up() {
            let sped_up = clip.fit == Some(Fit::SpeedUp);
            let label = gettext(locale, "Speed up {speed}×")
                .replace("{speed}", &decimal(locale, format!("{:.2}", clip.speed())));
            if theme::soft_button(ui, palette, None, &label, sped_up).clicked() && !sped_up {
                clip.fit = Some(Fit::SpeedUp);
                moved = true;
            }
        }
    });
    if !clip.can_speed_up() {
        note(
            ui,
            palette,
            &gettext(locale, "It is too long to be sped up."),
        );
    }
    let (length, limit, last) = (clip.seconds, clip.limit, clip.last_start());
    if let Some(Fit::Trim { start }) = &mut clip.fit {
        let range = gettext(locale, "From {start} s to {end} s")
            .replace("{start}", &seconds(locale, *start))
            .replace("{end}", &seconds(locale, (*start + limit).min(length)));
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(150.0, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(150.0);
                    theme::text(ui, range, theme::regular(13.0), palette.secondary);
                },
            );
            ui.spacing_mut().slider_width = ui.available_width() - 8.0;
            let slider = ui.add(egui::Slider::new(start, 0.0..=last).show_value(false));
            // A frame is read once the slider rests, not at every step.
            moved |= slider.drag_stopped() || slider.changed() && !slider.dragged();
        });
    }
    ui.add_space(4.0);
    moved
}

/// The picture with its square: drag it to move it.
fn crop_view(ui: &mut egui::Ui, palette: &Palette, draft: &mut StickerDraft, height: f32) {
    let (area, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::drag());
    let scale = (area.width() / draft.width as f32).min(area.height() / draft.height as f32);
    let picture = egui::Rect::from_center_size(
        area.center(),
        vec2(draft.width as f32 * scale, draft.height as f32 * scale),
    );
    if response.dragged() && scale > 0.0 {
        let delta = response.drag_delta() / scale;
        draft.crop = draft.crop.moved(
            delta.x.round() as i64,
            delta.y.round() as i64,
            draft.width,
            draft.height,
        );
    }
    if ui.is_rect_visible(area) {
        ui.painter()
            .rect_filled(area, CornerRadius::same(theme::RADIUS), palette.surface);
        widgets::file_image(ui, &draft.picture)
            .fit_to_exact_size(picture.size())
            .paint_at(ui, picture);
        let crop = egui::Rect::from_min_size(
            picture.min + vec2(draft.crop.x as f32, draft.crop.y as f32) * scale,
            egui::Vec2::splat(draft.crop.side as f32 * scale),
        );
        // Dim what the sticker leaves out.
        let shade = palette.shadow.gamma_multiply(1.6);
        for outside in [
            egui::Rect::from_min_max(picture.min, pos2(picture.max.x, crop.min.y)),
            egui::Rect::from_min_max(pos2(picture.min.x, crop.max.y), picture.max),
            egui::Rect::from_min_max(
                pos2(picture.min.x, crop.min.y),
                pos2(crop.min.x, crop.max.y),
            ),
            egui::Rect::from_min_max(
                pos2(crop.max.x, crop.min.y),
                pos2(picture.max.x, crop.max.y),
            ),
        ] {
            if outside.is_positive() {
                ui.painter().rect_filled(outside, 0.0, shade);
            }
        }
        ui.painter().rect_stroke(
            crop,
            0.0,
            Stroke::new(2.0, egui::Color32::WHITE),
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::Grab);
}

/// The made sticker, moving as it will in the chat. Its sound plays only from
/// the button.
fn made_view(app: &App, ui: &mut egui::Ui, draft: &StickerDraft, height: f32) {
    let Some(made) = draft.current() else {
        return;
    };
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    if !ui.is_rect_visible(area) {
        return;
    }
    ui.painter()
        .rect_filled(area, CornerRadius::same(theme::RADIUS), app.palette.surface);
    let sticker = egui::Rect::from_center_size(
        area.center(),
        egui::Vec2::splat((height - 24.0).min(area.width())),
    );
    if draft.video.is_some()
        && let crate::animation::Frame::Ready(texture) =
            crate::animation::frame(ui, &made.path, sticker, app.window_focused)
    {
        ui.painter().image(
            texture.id(),
            sticker,
            egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        return;
    }
    widgets::file_image(ui, &made.path)
        .fit_to_exact_size(sticker.size())
        .paint_at(ui, sticker);
}

/// The square's size, a see-through background, and the emojis.
fn options(ui: &mut egui::Ui, locale: Locale, palette: &Palette, draft: &mut StickerDraft) {
    let largest = draft.width.min(draft.height).max(1);
    let smallest = (largest / 8).max(1);
    let mut side = draft.crop.side;
    ui.horizontal(|ui| {
        theme::text(
            ui,
            gettext(locale, "Size"),
            theme::regular(13.0),
            palette.secondary,
        );
        ui.spacing_mut().slider_width = ui.available_width() - 8.0;
        ui.add(egui::Slider::new(&mut side, smallest..=largest).show_value(false));
    });
    if side != draft.crop.side {
        draft.crop = draft.crop.resized(side, draft.width, draft.height);
    }
    if draft.transparent {
        ui.horizontal(|ui| {
            widgets::switch(ui, &mut draft.keep_transparent);
            theme::text(
                ui,
                gettext(locale, "Keep the transparent background"),
                theme::regular(13.0),
                palette.text,
            );
        });
    }
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut draft.emojis)
                    .id(egui::Id::unique("sticker-maker-emojis"))
                    .hint_text(
                        egui::RichText::new(gettext(
                            locale,
                            "Emojis that describe it, like 😂 or ❤️",
                        ))
                        .color(palette.dim)
                        .font(theme::regular(13.0)),
                    )
                    .font(theme::regular(13.0))
                    .text_color(palette.text)
                    .frame(Frame::NONE)
                    .desired_width(f32::INFINITY),
            );
        });
}

/// What the maker is waiting for, with a way to stop it, or what went wrong.
fn status(app: &mut App, ui: &mut egui::Ui, draft: &StickerDraft) {
    let palette = app.palette;
    let locale = app.locale;
    if let Some(job) = &draft.job {
        let label = match job.kind {
            JobKind::Frame => return,
            JobKind::Open | JobKind::Sound => gettext(locale, "Reading the file…"),
            JobKind::Preview | JobKind::Send | JobKind::Save => {
                gettext(locale, "Making the sticker…")
            }
        };
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            theme::spinner(ui, 16.0, palette.accent);
            theme::text(ui, label, theme::regular(13.0), palette.secondary);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if theme::soft_button(ui, &palette, Some(Icon::X), &gettext(locale, "Stop"), false)
                    .clicked()
                {
                    app.actions.push(Action::CancelStickerJob);
                }
            });
        });
    } else if let Some(error) = &draft.error {
        ui.add_space(6.0);
        theme::paragraph(ui, error, theme::regular(13.0), palette.danger);
    }
}

fn buttons(app: &mut App, ui: &mut egui::Ui, draft: &StickerDraft, busy: bool) {
    let palette = app.palette;
    let locale = app.locale;
    let can_send = app.open_chat.is_some();
    let ready = !busy && draft.recipe().is_some();
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = |ui: &mut egui::Ui, label: &str, primary: bool| {
                ui.add_enabled_ui(ready, |ui| theme::pill_button(ui, &palette, label, primary))
                    .inner
                    .clicked()
            };
            if can_send && button(ui, &gettext(locale, "Send"), true) {
                app.actions.push(Action::MakeSticker { send: true });
            }
            if button(ui, &gettext(locale, "Add to favorites"), !can_send) {
                app.actions.push(Action::MakeSticker { send: false });
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_file_name_fits_the_sound_button() {
        assert_eq!(short_name("laugh.mp3"), "laugh.mp3");
        let long = short_name("a very long name of a sound file.mp3");
        assert!(long.chars().count() <= NAME && long.ends_with('…'));
    }

    #[test]
    fn lengths_use_the_languages_decimal_separator() {
        assert_eq!(seconds(Locale::English, 7.7), "7.7");
        assert_eq!(seconds(Locale::PortugueseBrazil, 7.7), "7,7");
    }
}
