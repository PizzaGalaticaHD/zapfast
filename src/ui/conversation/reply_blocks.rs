//! Draws an assistant's reply part by part, in the order it was sent.

use egui::{Align, Layout, Rect, Sense, pos2, vec2};

use super::{InnerEntry, View, bubble_id, carousel_picture, rich_body};
use crate::i18n::gettext;
use crate::model::{Action, Content, InteractiveCard, Message, ReplyBlock};
use crate::theme::{self, Icon};

/// Room between two parts.
const GAP: f32 = 8.0;
/// A table's widest column before its text wraps, and the room in a cell.
const COLUMN: f32 = 190.0;
/// The least a column is narrowed to when that spares scrolling sideways, and
/// the strip under a table that scrolls, for its bar.
const NARROW: f32 = 90.0;
const BAR: f32 = 12.0;
const CELL: egui::Vec2 = vec2(8.0, 5.0);
const CELL_SIZE: f32 = 13.5;

/// A part's text as a message of its own, so each keeps its own selection.
/// The `first` one carries the quote, which copied text names once.
fn part(message: &Message, index: usize, text: &str, first: bool) -> Message {
    Message {
        id: format!("{}-part-{index}", message.id),
        chat: message.chat.clone(),
        sender: message.sender.clone(),
        sender_name: message.sender_name.clone(),
        from_me: message.from_me,
        timestamp: message.timestamp,
        history_order: message.history_order,
        content: Content::Interactive {
            text: text.to_owned(),
            card: None,
        },
        status: message.status,
        delivered_at: None,
        read_at: None,
        quoted: message.quoted.clone().filter(|_| first),
        reactions: Vec::new(),
        edited: message.edited,
        mentions: message.mentions.clone(),
        forwarded: false,
        thumbnail: None,
    }
}

/// One clickable thing in a reply: what it says and what a click does.
struct Row<'a> {
    icon: Icon,
    title: std::borrow::Cow<'a, str>,
    detail: Option<std::borrow::Cow<'a, str>>,
    hover: Option<String>,
    action: Option<Action>,
}

/// The rows a block draws, which the message menu offers to the keys too.
fn rows<'a>(view: &View<'_>, block: &'a ReplyBlock) -> Vec<Row<'a>> {
    let web = |url: &str| Action::OpenUrl(url.to_owned());
    let file = |icon, title, url: &'a Option<String>| Row {
        icon,
        title,
        detail: Some(match url {
            Some(_) => gettext(view.locale, "Opens in your browser"),
            None => gettext(
                view.locale,
                "WhatsApp sent no way to download it here. Open it on your phone.",
            ),
        }),
        hover: url.clone(),
        action: url.as_deref().map(web),
    };
    match block {
        ReplyBlock::Image {
            caption,
            url,
            card: None,
        } => vec![file(
            Icon::Image,
            match caption {
                Some(caption) => caption.as_str().into(),
                None => gettext(view.locale, "Image"),
            },
            url,
        )],
        ReplyBlock::File { name, url } => vec![file(Icon::FileText, name.as_str().into(), url)],
        ReplyBlock::Links { sources, links } => links
            .iter()
            .enumerate()
            .map(|(index, link)| Row {
                icon: Icon::ExternalLink,
                title: if *sources {
                    format!("[{}] {}", index + 1, link.title).into()
                } else {
                    link.title.as_str().into()
                },
                detail: None,
                hover: Some(link.url.clone()),
                action: Some(web(&link.url)),
            })
            .collect(),
        ReplyBlock::Options { options } => options
            .iter()
            .map(|option| Row {
                icon: Icon::Reply,
                title: option.as_str().into(),
                detail: None,
                hover: Some(gettext(view.locale, "Write this in the message box").into_owned()),
                // Written, never sent: the person reads it over and sends it.
                action: view.chat.can_send().then(|| Action::PrefillComposer {
                    chat: view.chat.id.clone(),
                    text: option.clone(),
                }),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The message menu's entries for a reply's links and suggestions.
pub(super) fn entries(view: &View<'_>, card: &InteractiveCard, entries: &mut Vec<InnerEntry>) {
    for row in card.reply.iter().flat_map(|block| rows(view, block)) {
        if row.action.is_some() {
            entries.push(InnerEntry {
                label: row.title.into_owned(),
                icon: row.icon,
                action: row.action,
                enabled: true,
                hint: None,
            });
        }
    }
}

pub(super) fn draw(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    card: &InteractiveCard,
    width: f32,
    actions: &mut Vec<Action>,
) {
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut worded = false;
        for (index, block) in card.reply.iter().enumerate() {
            if index > 0 {
                ui.add_space(GAP);
            }
            match block {
                ReplyBlock::Text { text } => {
                    let part = part(message, index, text, !worded);
                    rich_body(ui, view, &part, text, width, None, Some(width), actions);
                    // Copying across parts names the sender once.
                    if std::mem::replace(&mut worded, true)
                        && let Some(copied) = view.copy_rows
                        && let Some(row) =
                            copied.lock().unwrap_or_else(|p| p.into_inner()).last_mut()
                    {
                        row.header.clear();
                    }
                }
                ReplyBlock::Table {
                    title,
                    header,
                    rows,
                } => table(ui, view, message, index, title.as_deref(), *header, rows),
                ReplyBlock::Image {
                    caption,
                    card: Some(at),
                    ..
                } => {
                    if let Some(child) = card.carousel.get(*at) {
                        carousel_picture(ui, view, message, *at, child, width, actions);
                    }
                    if let Some(caption) = caption {
                        ui.add_space(3.0);
                        note(ui, view, caption);
                    }
                }
                ReplyBlock::Unavailable => iconed(
                    ui,
                    view,
                    Icon::Smartphone,
                    &gettext(view.locale, "This part can only be seen on your phone."),
                ),
                ReplyBlock::Outdated => iconed(
                    ui,
                    view,
                    Icon::Info,
                    &gettext(
                        view.locale,
                        "This reply was edited, and this may be an earlier version of it.",
                    ),
                ),
                _ => {
                    match block {
                        ReplyBlock::Links { sources: true, .. } => {
                            heading(ui, view, &gettext(view.locale, "Sources"));
                        }
                        ReplyBlock::Options { .. } => {
                            heading(ui, view, &gettext(view.locale, "Suggestions"));
                        }
                        _ => {}
                    }
                    for (place, row) in rows(view, block).into_iter().enumerate() {
                        if place > 0 {
                            ui.add_space(4.0);
                        }
                        let id = bubble_id(&message.chat, &message.id).with((
                            "reply-block",
                            index,
                            place,
                        ));
                        clickable(ui, view, id, width, row, actions);
                    }
                }
            }
        }
    });
}

fn heading(ui: &mut egui::Ui, view: &View<'_>, text: &str) {
    theme::text(ui, text, theme::medium(12.5), view.palette.secondary);
    ui.add_space(4.0);
}

fn note(ui: &mut egui::Ui, view: &View<'_>, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(theme::regular(12.5))
                .color(view.palette.secondary),
        )
        .wrap()
        .selectable(false),
    );
}

fn iconed(ui: &mut egui::Ui, view: &View<'_>, icon: Icon, text: &str) {
    ui.horizontal(|ui| {
        theme::icon(ui, icon, 14.0, view.palette.dim);
        note(ui, view, text);
    });
}

fn clickable(
    ui: &mut egui::Ui,
    view: &View<'_>,
    id: egui::Id,
    width: f32,
    row: Row<'_>,
    actions: &mut Vec<Action>,
) {
    let palette = view.palette;
    let room = (width - 40.0).max(40.0);
    let lay = |text: &str, size, color| {
        ui.painter()
            .layout(text.to_owned(), theme::regular(size), color, room)
    };
    let enabled = row.action.is_some();
    let title = lay(
        &row.title,
        13.5,
        if enabled {
            palette.text
        } else {
            palette.secondary
        },
    );
    let detail = row
        .detail
        .as_deref()
        .map(|detail| lay(detail, 12.0, palette.secondary));
    let text = title.size().y + detail.as_ref().map_or(0.0, |detail| detail.size().y + 1.0);
    let (_, rect) = ui.allocate_space(vec2(width, text + 14.0));
    let response = ui.interact(
        rect,
        id,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, row.title.as_ref()));
    theme::reveal_focus(&response);
    ui.ctx().data_mut(|data| data.insert_temp(id, rect));
    if ui.is_rect_visible(rect) {
        let lit = enabled && (response.hovered() || response.has_focus());
        ui.painter().rect_filled(
            rect,
            8.0,
            palette.text.gamma_multiply(if lit { 0.1 } else { 0.05 }),
        );
        theme::paint_icon(
            ui,
            row.icon,
            Rect::from_center_size(
                pos2(rect.left() + 16.0, rect.center().y),
                egui::Vec2::splat(16.0),
            ),
            16.0,
            if enabled { palette.link } else { palette.dim },
        );
        let at = pos2(rect.left() + 32.0, rect.top() + 7.0);
        let below = title.size().y + 1.0;
        ui.painter().galley(at, title, palette.text);
        if let Some(detail) = detail {
            ui.painter()
                .galley(at + vec2(0.0, below), detail, palette.secondary);
        }
        theme::focus_outline(ui, id, rect, 8.0);
    }
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    let clicked = response.clicked();
    if let Some(hover) = row.hover {
        response.on_hover_text(hover);
    }
    if clicked && let Some(action) = row.action {
        actions.push(action);
    }
}

/// Narrows the widest columns until all fit in `room`. When that would take
/// one under [`NARROW`], they stay as they are and the table scrolls.
fn fitted(natural: &[f32], room: f32) -> Vec<f32> {
    let mut widths = natural.to_vec();
    let mut over = widths.iter().sum::<f32>() - room;
    while over > 0.0 {
        let Some(widest) = widths
            .iter_mut()
            .max_by(|a, b| a.total_cmp(b))
            .filter(|width| **width > NARROW)
        else {
            return natural.to_vec();
        };
        // A little at a time, so equally wide columns stay alike.
        let cut = over.min(*widest - NARROW).min(4.0);
        *widest -= cut;
        over -= cut;
    }
    widths
}

/// A table with its columns lined up. One wider than the bubble scrolls
/// sideways.
fn table(
    ui: &mut egui::Ui,
    view: &View<'_>,
    message: &Message,
    index: usize,
    title: Option<&str>,
    header: bool,
    rows: &[Vec<String>],
) {
    let palette = view.palette;
    if let Some(title) = title {
        ui.add(
            egui::Label::new(
                egui::RichText::new(title)
                    .font(theme::medium(14.0))
                    .color(palette.text),
            )
            .wrap()
            .selectable(false),
        );
        ui.add_space(4.0);
    }
    // Each cell wrapped to its column's width, or to the widest without one.
    let lay = |widths: &[f32]| -> Vec<Vec<_>> {
        rows.iter()
            .enumerate()
            .map(|(at, row)| {
                let font = if header && at == 0 {
                    theme::medium(CELL_SIZE)
                } else {
                    theme::regular(CELL_SIZE)
                };
                row.iter()
                    .enumerate()
                    .map(|(column, cell)| {
                        let wrap = widths
                            .get(column)
                            .map_or(COLUMN, |width| width - 2.0 * CELL.x);
                        ui.painter()
                            .layout(cell.clone(), font.clone(), palette.text, wrap)
                    })
                    .collect()
            })
            .collect()
    };
    let mut galleys = lay(&[]);
    let count = galleys.iter().map(Vec::len).max().unwrap_or_default();
    let natural: Vec<f32> = (0..count)
        .map(|column| {
            galleys
                .iter()
                .filter_map(|row| row.get(column))
                .map(|cell| cell.size().x)
                .fold(24.0, f32::max)
                + 2.0 * CELL.x
        })
        .collect();
    let room = ui.available_width();
    let widths = fitted(&natural, room);
    if widths != natural {
        galleys = lay(&widths);
    }
    let heights: Vec<f32> = galleys
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| cell.size().y)
                .fold(CELL_SIZE, f32::max)
                + 2.0 * CELL.y
        })
        .collect();
    let size = vec2(widths.iter().sum(), heights.iter().sum());
    egui::ScrollArea::horizontal()
        .id_salt(("reply-table", &message.chat, &message.id, index))
        .max_width(room)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let (_, rect) = ui.allocate_space(size);
            if size.x > room + 0.5 {
                ui.add_space(BAR);
            }
            if !ui.is_rect_visible(rect) {
                return;
            }
            let line = egui::Stroke::new(1.0, palette.secondary.gamma_multiply(0.35));
            let painter = ui.painter();
            let mut top = rect.top();
            for (at, (row, height)) in galleys.into_iter().zip(&heights).enumerate() {
                if header && at == 0 {
                    painter.rect_filled(
                        Rect::from_min_size(pos2(rect.left(), top), vec2(size.x, *height)),
                        0.0,
                        palette.text.gamma_multiply(0.06),
                    );
                }
                let mut left = rect.left();
                for (cell, width) in row.into_iter().zip(&widths) {
                    painter.galley(pos2(left, top) + CELL, cell, palette.text);
                    left += width;
                }
                top += height;
                painter.hline(rect.x_range(), top, line);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_narrows_its_widest_column_before_it_scrolls() {
        assert_eq!(fitted(&[60.0, 100.0], 200.0), [60.0, 100.0]);
        let widths = fitted(&[60.0, 200.0], 180.0);
        assert_eq!(widths[0], 60.0);
        assert!((widths[1] - 120.0).abs() < 0.1, "{widths:?}");
        // No room for every column: none is squeezed, and it scrolls.
        assert_eq!(fitted(&[100.0; 5], 300.0), [100.0; 5]);
    }
}
