//! The quality of the photos about to be sent, under the attachment preview:
//! the choice, what each one does, and what the selected file will upload.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use egui::{Frame, Margin};

use crate::app::{App, Pending};
use crate::i18n::{Locale, gettext};
use crate::model::Action;
use crate::outgoing_media::{self, MotionNote, PhotoQuality, Plan, Sends};

use super::focus::{Stop, TabStop};
use super::widgets;

/// A staged item the panel has something to say about.
#[derive(Clone)]
enum Source {
    Photo(PathBuf),
    Video(PathBuf),
    Pasted {
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
    },
}

/// The guessed type of a staged file, from its name, as sending reads it.
fn mime_of(path: &std::path::Path) -> String {
    mime_guess2::from_path(path)
        .first_or_octet_stream()
        .to_string()
}

fn source(item: &Pending) -> Option<Source> {
    match item {
        Pending::Picture {
            width,
            height,
            rgba,
            ..
        } => Some(Source::Pasted {
            width: *width as u32,
            height: *height as u32,
            rgba: rgba.clone(),
        }),
        Pending::File(path) => {
            let mime = mime_of(path);
            if outgoing_media::is_picture_mime(&mime) {
                Some(Source::Photo(path.clone()))
            } else {
                mime.starts_with("video/")
                    .then(|| Source::Video(path.clone()))
            }
        }
        Pending::Document(_) => None,
    }
}

/// Whether any staged item goes out in the chosen quality.
fn has_photos(app: &App) -> bool {
    app.pending.iter().any(|staged| {
        matches!(
            source(&staged.item),
            Some(Source::Photo(_) | Source::Pasted { .. })
        )
    })
}

/// What the choice does, in a sentence.
fn explanation(locale: Locale, quality: PhotoQuality) -> String {
    match quality {
        PhotoQuality::Smaller => gettext(
            locale,
            "Scaled to fit {} pixels and recompressed, for a lighter send.",
        )
        .replace("{}", &outgoing_media::SMALLER_SIDE.to_string()),
        PhotoQuality::Standard => gettext(
            locale,
            "A JPEG goes as it is; other pictures become a JPEG.",
        )
        .into_owned(),
        PhotoQuality::Original => gettext(
            locale,
            "The exact file. Pictures other than JPEG go as a document, without a photo preview.",
        )
        .into_owned(),
    }
}

/// The lines under the choice for the selected file.
fn notes(
    locale: Locale,
    plan: &Plan,
    video: bool,
    view_once: bool,
    quality: PhotoQuality,
) -> Vec<String> {
    let size = if plan.size == plan.original {
        gettext(locale, "Sends {}").replace("{}", &crate::util::bytes(plan.size))
    } else {
        gettext(locale, "Sends {size} (original: {original})")
            .replace("{size}", &crate::util::bytes(plan.size))
            .replace("{original}", &crate::util::bytes(plan.original))
    };
    let mut lines = vec![size];
    let note = match plan.sends {
        Sends::Video => Some(gettext(
            locale,
            "Videos are sent as they are, without recompression.",
        )),
        Sends::Document if video => Some(gettext(
            locale,
            "WhatsApp only plays MP4, so this video goes as a document.",
        )),
        Sends::Document => Some(gettext(
            locale,
            "Goes as a document, with all its details (such as where it was taken) and no photo preview.",
        )),
        Sends::Photo if view_once && quality == PhotoQuality::Original => {
            Some(gettext(locale, "View once always sends a photo."))
        }
        Sends::Photo | Sends::File => None,
    };
    lines.extend(note.map(|note| note.into_owned()));
    let motion = match plan.motion {
        MotionNote::None => None,
        MotionNote::Included => Some(gettext(locale, "The photo goes with its motion.")),
        MotionNote::Inside => Some(gettext(locale, "The motion stays inside the file.")),
        MotionNote::PictureOnly => Some(gettext(
            locale,
            "Only the picture goes: its motion cannot be sent.",
        )),
    };
    lines.extend(motion.map(|note| note.into_owned()));
    lines
}

/// The selected file's plan, worked out off the interface thread; only the
/// latest answer is kept.
#[derive(Clone)]
struct Estimate {
    key: egui::Id,
    plan: Arc<OnceLock<Option<Plan>>>,
}

fn estimate(
    ctx: &egui::Context,
    key: egui::Id,
    source: &Source,
    quality: PhotoQuality,
    view_once: bool,
) -> Option<Plan> {
    let store = egui::Id::unique("attachment-review-estimate");
    let current = ctx.data(|data| data.get_temp::<Estimate>(store));
    if let Some(current) = current.filter(|current| current.key == key) {
        return current.plan.get().copied().flatten();
    }
    let plan = Arc::new(OnceLock::new());
    ctx.data_mut(|data| {
        data.insert_temp(
            store,
            Estimate {
                key,
                plan: plan.clone(),
            },
        )
    });
    let source = source.clone();
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name("attachment-estimate".into())
        .spawn(move || {
            let _ = plan.set(work_out(source, quality, view_once));
            ctx.request_repaint();
        });
    None
}

fn work_out(source: Source, quality: PhotoQuality, view_once: bool) -> Option<Plan> {
    match source {
        Source::Photo(path) | Source::Video(path) => {
            outgoing_media::plan(&path, quality, view_once, false)
        }
        Source::Pasted {
            width,
            height,
            rgba,
        } => {
            let (bytes, document) =
                outgoing_media::encode_pasted(width, height, (*rgba).clone(), quality, view_once)
                    .ok()?;
            Some(Plan {
                sends: if document {
                    Sends::Document
                } else {
                    Sends::Photo
                },
                size: bytes.len() as u64,
                original: bytes.len() as u64,
                motion: MotionNote::None,
            })
        }
    }
}

/// Draws the panel at the bottom of the review, when the staged files have
/// something to choose or say.
pub fn panel(app: &mut App, ui: &mut egui::Ui, selected: usize) {
    let choosing = has_photos(app);
    let item = app
        .pending
        .get(selected)
        .and_then(|staged| Some((staged.id, source(&staged.item)?)));
    let video = matches!(item, Some((_, Source::Video(_))));
    if !choosing && !video {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let quality = app.pending_quality.unwrap_or(app.settings.photo_quality);
    let view_once = app.pending_view_once;
    let plan = item.and_then(|(id, source)| {
        // A crop or another file is a new question.
        let identity = match &source {
            Source::Photo(path) | Source::Video(path) => path.clone(),
            Source::Pasted { rgba, .. } => PathBuf::from((Arc::as_ptr(rgba) as usize).to_string()),
        };
        let key = egui::Id::unique((
            "attachment-estimate",
            id,
            identity,
            quality as u8,
            view_once,
        ));
        estimate(ui.ctx(), key, &source, quality, view_once)
    });
    let mut picked = None;
    egui::Panel::bottom("attachment-review-quality")
        .show_separator_line(false)
        .resizable(false)
        .frame(Frame::new().fill(palette.surface).inner_margin(Margin {
            left: 20,
            right: 20,
            top: 4,
            bottom: 8,
        }))
        .show(ui, |ui| {
            if choosing {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(gettext(locale, "Photo quality"))
                            .color(palette.secondary),
                    );
                    for (index, option) in (0_u8..).zip(PhotoQuality::ALL) {
                        let chip = widgets::filter_chip(
                            ui,
                            &palette,
                            &option.label(locale),
                            0,
                            option == quality,
                        )
                        .tab_stop(Stop::ReviewQuality(index));
                        if chip.clicked() {
                            picked = Some(option);
                        }
                    }
                });
                if !video {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(explanation(locale, quality))
                                .color(palette.secondary)
                                .size(12.0),
                        )
                        .wrap(),
                    );
                }
            }
            if let Some(plan) = plan {
                for line in notes(locale, &plan, video, view_once, quality) {
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).color(palette.text).size(12.0))
                            .wrap(),
                    );
                }
            }
        });
    if let Some(option) = picked {
        app.actions.push(Action::SetSendQuality(option));
    }
}
