//! The call surface: the screen of a live or ringing call in its own
//! window (or compact mini-PiP), and the strip a locked chat's call keeps at
//! the bottom of the main window.
//!
//! Nothing here decides what a call is doing. The phase, the point the
//! duration counts from, the mute state and the devices all come from
//! [`crate::calls::CallUpdate`], which the worker fills from the protocol's
//! own events. This module draws them and pushes [`Action`]s.

use std::time::{Duration, Instant};

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, TextureOptions, Vec2, vec2};

use crate::app::{App, CallLayout, CallPerson};
use crate::calls::{CallOutcome, CallPhase, CallUpdate, DeviceKind, PeerAudio, SilenceReason};
use crate::i18n::{Locale, gettext};
use crate::model::Action;
use crate::theme::{self, Icon, Palette};
use crate::ui::widgets;

/// The area's id, so the surface keeps its place in the layer order.
const SURFACE: &str = "zapfast-call-surface";
/// Padding between the window edge and everything the surface draws.
const PADDING: f32 = 24.0;
/// The round controls along the bottom.
const CONTROL: f32 = 46.0;
/// The gap between them.
const CONTROL_GAP: f32 = 14.0;
/// How much of the surface the corner preview of our own camera may take.
const PREVIEW_SHARE: f32 = 0.24;
/// The plate under words drawn over a video picture: dark in either theme,
/// because the picture is not themed.
const VIDEO_SCRIM: Color32 = Color32::from_black_alpha(150);
/// Default logical size of the separate full call window.
pub const CALL_WINDOW_DEFAULT: Vec2 = vec2(760.0, 560.0);
/// Minimum logical size of the separate full call window.
pub const CALL_WINDOW_MIN: Vec2 = vec2(420.0, 360.0);
/// Default logical size of the compact floating call window.
pub const FLOATING_DEFAULT: Vec2 = vec2(340.0, 220.0);
/// Minimum logical size of the compact floating call window.
pub const FLOATING_MIN: Vec2 = vec2(240.0, 160.0);
/// Logical size of the card a ringing call shows.
pub const CARD_SIZE: Vec2 = vec2(372.0, 176.0);
/// Logical size of the thin bar of a voice call answered from the card.
pub const BAR_SIZE: Vec2 = vec2(372.0, 56.0);
/// The bar with its list of microphones and speakers open above it.
pub const BAR_DEVICES_SIZE: Vec2 = vec2(372.0, 336.0);
/// The room the card and the bar keep from the work area's corner.
const CORNER_MARGIN: f32 = 16.0;
/// The room left for a panel or dock where the system does not say its work
/// area.
const PANEL_ROOM: f32 = 48.0;
const FLOATING_VIEWPORT: &str = "zapfast-call-floating";
/// Seconds of pointer inactivity after which compact mini-PiP controls hide.
const FLOATING_CONTROLS_IDLE: f64 = 2.5;

/// Viewport identifier for the secondary native call window.
pub fn floating_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of(FLOATING_VIEWPORT)
}

fn window_input_id() -> egui::Id {
    egui::Id::unique(FLOATING_VIEWPORT).with("user-input")
}

/// Returns and clears whether the secondary call window saw user input in
/// this frame, so idle app-lock counts activity in that window too.
pub(crate) fn take_window_input(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| data.remove_temp::<bool>(window_input_id()).unwrap_or(false))
}

fn call_close_action(call: &CallUpdate) -> Action {
    if call.phase == CallPhase::Incoming {
        Action::DeclineCall
    } else if call.phase.is_live() {
        Action::HangupCall
    } else {
        Action::DismissCallFarewell
    }
}

fn call_identity_id() -> egui::Id {
    egui::Id::unique(FLOATING_VIEWPORT).with("call-identity")
}

#[derive(Clone, Copy, Debug, Default)]
struct FloatingHover {
    last_active: f64,
    last_pos: Option<egui::Pos2>,
    was_inside: bool,
}

fn floating_controls_visible(now: f64, last_active: f64, always_show: bool) -> bool {
    always_show || (now - last_active) < FLOATING_CONTROLS_IDLE
}

fn floating_controls_interactive(overlay_alpha: f32) -> bool {
    overlay_alpha > 0.5
}

fn clear_floating_hover(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.remove_temp::<FloatingHover>(egui::Id::unique(FLOATING_VIEWPORT).with("hover-idle"));
    });
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CallViewportState {
    open_geom: Option<(Vec2, Option<egui::Pos2>)>,
    pub(crate) mode_applied: Option<(CallLayout, Vec2)>,
    pub(crate) pending_resize_from: Option<Vec2>,
    pub(crate) level_applied: Option<egui::viewport::WindowLevel>,
    pub(crate) fullscreen_applied: bool,
    pub(crate) titlebar_applied: Option<bool>,
    pub(crate) title_applied: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CallViewportTarget<'a> {
    pub(crate) layout: CallLayout,
    /// The work area in this window's points, where the card and the bar go.
    pub(crate) work_area: Option<Rect>,
    pub(crate) live_non_incoming: bool,
    pub(crate) call_fullscreen: bool,
    pub(crate) custom_bar: bool,
    pub(crate) title: &'a str,
    pub(crate) target_min: Vec2,
    pub(crate) target_size: Vec2,
    pub(crate) target_level: egui::viewport::WindowLevel,
    pub(crate) saved_pos: Option<egui::Pos2>,
    pub(crate) track_geometry: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CallViewportSync {
    pub(crate) leave_call_surface: bool,
    pub(crate) exit_fullscreen: bool,
    pub(crate) geometry: Option<(bool, Vec2, Option<egui::Pos2>)>,
}

/// The bottom-right corner of the work area, for a window of `size`.
fn corner_position(work: Rect, size: Vec2) -> egui::Pos2 {
    (work.max - size - Vec2::splat(CORNER_MARGIN)).max(work.min)
}

/// Where to move the call window when its shape changes, `None` to leave it.
/// The card and the bar sit at the bottom right of the work area, and keep
/// their own corner as they change size; the other shapes go back on screen
/// when they follow one of them.
fn placement(
    previous: Option<CallLayout>,
    layout: CallLayout,
    size: Vec2,
    work: Option<Rect>,
    outer: Option<Rect>,
) -> Option<egui::Pos2> {
    let work = work?;
    let was_small = matches!(previous, Some(CallLayout::Card | CallLayout::Bar));
    match layout {
        CallLayout::Card | CallLayout::Bar => match outer {
            Some(outer) if was_small => Some((outer.max - size).max(work.min)),
            _ => Some(corner_position(work, size)),
        },
        CallLayout::Mini if was_small => Some(corner_position(work, size)),
        CallLayout::Full if was_small => Some((work.center() - size / 2.0).max(work.min)),
        _ => None,
    }
}

/// The part of the screen no taskbar or dock covers, in this window's points:
/// the primary monitor's work area on Windows; elsewhere the monitor, leaving
/// room for a panel at the bottom. `None` where the desktop says nothing, as
/// on Wayland, which places windows itself.
pub(crate) fn work_area(ctx: &egui::Context) -> Option<Rect> {
    #[cfg(windows)]
    if let Some((min, max)) = windows_work_area() {
        let scale = ctx.pixels_per_point();
        return Some(Rect::from_min_max(
            egui::pos2(min.0 / scale, min.1 / scale),
            egui::pos2(max.0 / scale, max.1 / scale),
        ));
    }
    ctx.input(|input| input.viewport().monitor_size)
        .map(|size| {
            Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(size.x, (size.y - PANEL_ROOM).max(0.0)),
            )
        })
}

/// The primary monitor's work area in physical pixels, as its two corners.
#[cfg(windows)]
fn windows_work_area() -> Option<((f32, f32), (f32, f32))> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut rect = RECT::default();
    // SAFETY: SPI_GETWORKAREA writes one RECT to the pointer, which outlives
    // the call, and changes no system setting.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(std::ptr::from_mut(&mut rect).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.ok()?;
    (rect.right > rect.left && rect.bottom > rect.top).then_some((
        (rect.left as f32, rect.top as f32),
        (rect.right as f32, rect.bottom as f32),
    ))
}

/// Synchronises a native call viewport (either the immediate secondary viewport
/// or the standalone `WindowKind::Call` root window) with the desired compact
/// mode, titlebar, window level, fullscreen state, minimize-to-compact, and
/// remembered size/position.
pub(crate) fn sync_call_viewport(
    ctx: &egui::Context,
    state: &mut CallViewportState,
    target: CallViewportTarget<'_>,
) -> CallViewportSync {
    let mut out = CallViewportSync::default();
    let (minimized, maximized, native_fullscreen, inner_size, outer) = ctx.input(|input| {
        let vp = input.viewport();
        (
            vp.minimized,
            vp.maximized,
            vp.fullscreen,
            viewport_inner_size(input.content_rect(), vp),
            vp.outer_rect,
        )
    });
    let outer_pos = outer.map(|rect| rect.min);
    let compact = target.layout != CallLayout::Full;
    // The card and the bar have one size each, and nothing to remember.
    let fixed = matches!(target.layout, CallLayout::Card | CallLayout::Bar);
    let applied = (
        target.layout,
        if fixed {
            target.target_size
        } else {
            Vec2::ZERO
        },
    );
    if target.track_geometry && !compact && target.live_non_incoming && minimized == Some(true) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        out.leave_call_surface = true;
    }
    let mode_changed = state.mode_applied != Some(applied);
    if mode_changed || state.titlebar_applied != Some(target.custom_bar) {
        if mode_changed && state.mode_applied.is_some() {
            state.pending_resize_from =
                inner_size.filter(|size| (*size - target.target_size).length() > 0.5);
        }
        let previous = state.mode_applied.map(|(layout, _)| layout);
        state.mode_applied = Some(applied);
        state.titlebar_applied = Some(target.custom_bar);
        if compact && maximized == Some(true) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(
            !compact && !target.custom_bar,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(!fixed));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(target.target_min));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target.target_size));
        if mode_changed
            && let Some(at) = placement(
                previous,
                target.layout,
                target.target_size,
                target.work_area,
                outer,
            )
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at));
        }
        if compact && target.call_fullscreen {
            out.exit_fullscreen = true;
        }
    }
    if state.level_applied != Some(target.target_level) {
        state.level_applied = Some(target.target_level);
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(target.target_level));
    }
    if state.title_applied.as_deref() != Some(target.title) {
        state.title_applied = Some(target.title.to_owned());
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(target.title.to_owned()));
    }
    let fullscreen_changed = state.fullscreen_applied != target.call_fullscreen;
    if fullscreen_changed {
        if state.fullscreen_applied && !target.call_fullscreen {
            state.pending_resize_from =
                inner_size.filter(|size| (*size - target.target_size).length() > 0.5);
        }
        state.fullscreen_applied = target.call_fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(target.call_fullscreen));
    }
    if target.track_geometry
        && !fixed
        && !mode_changed
        && !fullscreen_changed
        && !out.leave_call_surface
        && minimized != Some(true)
        && maximized != Some(true)
        && native_fullscreen != Some(true)
    {
        let inner_ready = match (state.pending_resize_from, inner_size) {
            (Some(prev), Some(curr)) if (curr - prev).length() <= 0.5 => None,
            (Some(_), curr) => {
                state.pending_resize_from = None;
                curr
            }
            (None, curr) => curr,
        };
        let next_size = inner_ready.map(|s| s.max(target.target_min));
        let size_changed = next_size.is_some_and(|s| (s - target.target_size).length() > 0.5);
        let pos_changed = outer_pos.is_some_and(|p| {
            target
                .saved_pos
                .is_none_or(|prev| (p - prev).length() > 0.5)
        });
        if state.pending_resize_from.is_none()
            && (size_changed || (!target.call_fullscreen && pos_changed))
        {
            out.geometry = Some((compact, next_size.unwrap_or(target.target_size), outer_pos));
        }
    }
    out
}

/// Logical inner size of a call viewport, falling back to `content_rect`
/// when `vp.inner_rect` is unavailable (such as on Wayland).
pub(crate) fn viewport_inner_size(content_rect: Rect, vp: &egui::ViewportInfo) -> Option<Vec2> {
    vp.inner_rect.map(|rect| rect.size()).or_else(|| {
        let size = content_rect.size();
        (size.x > 0.0 && size.y > 0.0 && size.x.is_finite() && size.y.is_finite()).then_some(size)
    })
}

fn clear_floating_viewport_state(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.remove_temp::<CallViewportState>(egui::Id::unique(FLOATING_VIEWPORT).with("vp-state"));
        data.remove_temp::<Option<(crate::model::AccountId, u64)>>(call_identity_id());
    });
}

fn floating_resize(ui: &egui::Ui, area: Rect) -> bool {
    if cfg!(target_os = "macos") {
        return false;
    }
    const BORDER: f32 = 6.0;
    let Some(pos) = ui.input(|input| input.pointer.hover_pos()) else {
        return false;
    };
    if !area.contains(pos) {
        return false;
    }
    let left = pos.x <= area.left() + BORDER;
    let right = pos.x >= area.right() - BORDER;
    let top = pos.y <= area.top() + BORDER;
    let bottom = pos.y >= area.bottom() - BORDER;
    let (dir, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (
            egui::ResizeDirection::NorthWest,
            egui::CursorIcon::ResizeNorthWest,
        ),
        (_, true, true, _) => (
            egui::ResizeDirection::NorthEast,
            egui::CursorIcon::ResizeNorthEast,
        ),
        (true, _, _, true) => (
            egui::ResizeDirection::SouthWest,
            egui::CursorIcon::ResizeSouthWest,
        ),
        (_, true, _, true) => (
            egui::ResizeDirection::SouthEast,
            egui::CursorIcon::ResizeSouthEast,
        ),
        (true, _, _, _) => (egui::ResizeDirection::West, egui::CursorIcon::ResizeWest),
        (_, true, _, _) => (egui::ResizeDirection::East, egui::CursorIcon::ResizeEast),
        (_, _, true, _) => (egui::ResizeDirection::North, egui::CursorIcon::ResizeNorth),
        (_, _, _, true) => (egui::ResizeDirection::South, egui::CursorIcon::ResizeSouth),
        _ => return false,
    };
    ui.ctx().set_cursor_icon(cursor);
    if ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary)) {
        ui.ctx().stop_dragging();
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        return true;
    }
    false
}

/// Draws the call surface over the main window when embedded viewports are active
/// (headless tests and single-window demo captures). On native desktops,
/// [`window`] renders calls in their own OS window instead.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !ctx.embed_viewports() {
        return;
    }
    let Some(call) = app.call.clone() else {
        return;
    };
    if app.call_surface_hidden {
        return;
    }
    let screen = ctx.content_rect();
    let screen = screen.with_min_y(screen.top() + theme::titlebar_inset(ctx));
    egui::Area::new(egui::Id::unique(SURFACE))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            let backdrop = if call.video && call.remote_video && app.call_remote_frame.is_some() {
                Color32::BLACK
            } else {
                app.palette.window
            };
            ui.painter().rect_filled(screen, 0.0, backdrop);
            // Clicks and scrolling stop here rather than reaching the chat
            // drawn underneath.
            ui.interact(
                screen,
                egui::Id::unique(SURFACE).with("backdrop"),
                egui::Sense::click_and_drag(),
            );
            // Where ZapFast draws the title bar, the screen's top drags the
            // window, beneath the corner's buttons.
            super::caption_drag(
                ui,
                Rect::from_min_size(screen.min, vec2(screen.width(), theme::TOP_BAR_HEIGHT)),
            );
            full_contents(app, ui, screen, true);
        });
}

fn full_contents(app: &mut App, ui: &mut egui::Ui, screen: Rect, embedded: bool) {
    let Some(call) = app.call.clone() else {
        return;
    };
    let palette = app.palette;
    let peer = app.call_name();
    let picture = app.call_avatar();
    let people = app.call_people();
    let me = app.call_self();
    let caller = app.call_caller_name();
    let backdrop = if call.video && call.remote_video && app.call_remote_frame.is_some() {
        Color32::BLACK
    } else {
        palette.window
    };
    if !embedded {
        ui.painter().rect_filled(screen, 0.0, backdrop);
        super::caption_drag(
            ui,
            Rect::from_min_size(screen.min, vec2(screen.width(), theme::TOP_BAR_HEIGHT)),
        );
    }
    let inner = screen.shrink(PADDING);
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
        let picture = picture.as_deref();
        let who = Who {
            peer: &peer,
            picture,
            caller: caller.as_deref(),
            people: &people,
            me: me.as_ref(),
        };
        if call.phase == CallPhase::Incoming {
            ringing(ui, app, &call, &who, &palette, inner);
        } else if call.group.is_some() && !people.is_empty() {
            group_live(ui, app, &call, &who, &palette, inner);
        } else {
            live(ui, app, &call, &peer, picture, &palette, inner);
        }
    });
    if !embedded {
        super::window_chrome_over(app, ui, backdrop == Color32::BLACK);
    }
}

/// The strip a locked chat's call keeps at the bottom of the window while
/// its folder is closed: "Locked chat", how long it has been up, and the
/// unlock prompt. Normal calls use [`window`] instead.
pub fn strip(app: &mut App, ui: &mut egui::Ui) {
    let Some(call) = app.call.clone() else {
        return;
    };
    if !app.call_surface_hidden || !app.call_is_private() {
        return;
    }
    let palette = app.palette;
    let peer = app.call_name();
    let status = status(app.locale, &call);
    egui::Panel::bottom("call-strip")
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(palette.accent)
                .inner_margin(Margin::symmetric(14, 6)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let icon = if call.video { Icon::Video } else { Icon::Phone };
                theme::icon(ui, icon, 15.0, palette.on_accent);
                theme::text(ui, peer, theme::semibold(13.0), palette.on_accent);
                theme::text(ui, status, theme::medium(13.0), palette.on_accent);
                if !call.phase.is_live() {
                    return;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let locale = app.locale;
                    let hang_up = gettext(locale, "Hang up").into_owned();
                    if theme::icon_button(
                        ui,
                        Icon::PhoneOff,
                        16.0,
                        palette.on_accent,
                        palette.on_accent,
                        &hang_up,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::HangupCall);
                    }
                    let back = gettext(locale, "Return to the call").into_owned();
                    let response = ui.add(
                        egui::Button::new(
                            egui::RichText::new(&back)
                                .font(theme::semibold(13.0))
                                .color(palette.on_accent),
                        )
                        .frame(false),
                    );
                    if response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        app.actions.push(Action::ReturnToCall);
                    }
                });
            });
        });
}

/// A call that is up, coming up, or just over.
fn live(
    ui: &mut egui::Ui,
    app: &mut App,
    call: &CallUpdate,
    peer: &str,
    picture: Option<&std::path::Path>,
    palette: &Palette,
    area: Rect,
) {
    let locale = app.locale;
    let screen = area.expand(PADDING);
    // The peer's picture fills the window when there is one, and everything
    // else is drawn over it.
    let remote = (call.video && call.remote_video)
        .then(|| app.call_remote_frame.clone())
        .flatten();
    if let Some(image) = &remote {
        let at = fit_inside(screen, image_size(image));
        let texture = call_texture(
            ui,
            &mut app.call_remote_texture,
            "zapfast-call-remote",
            image,
        );
        egui::Image::new((texture, at.size())).paint_at(ui, at);
    }
    // Our own camera sits in the top corner at its own shape.
    own_preview(ui, app, call, palette, area);
    if remote.is_none() {
        ui.vertical_centered(|ui| {
            ui.add_space(area.height() * 0.16);
            let size = (area.height() * 0.26).clamp(96.0, 168.0);
            if call.group.as_ref().is_some_and(|group| group.link) {
                // A call link has no chat and no face: its own sign instead.
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
                paint_link_avatar(ui, palette, rect);
            } else {
                widgets::avatar(ui, palette, peer, &call.chat, size, picture);
            }
            ui.add_space(18.0);
            theme::text(ui, peer, theme::bold(26.0), palette.text);
            ui.add_space(6.0);
            theme::text(
                ui,
                status(locale, call),
                theme::medium(15.0),
                status_color(call, palette),
            );
            if call.video_requested {
                // The camera button below answers it.
                ui.add_space(4.0);
                theme::text(
                    ui,
                    gettext(
                        locale,
                        "Wants to switch to video: turn on your camera to answer",
                    ),
                    theme::medium(12.5),
                    palette.accent,
                );
            }
            if call.video && call.phase == CallPhase::Active && !call.remote_video {
                ui.add_space(4.0);
                theme::text(
                    ui,
                    gettext(locale, "Their camera is off"),
                    theme::medium(12.5),
                    palette.secondary,
                );
            }
            // Ours is going out though theirs is not: the screen still says so.
            if call.sharing_screen {
                ui.add_space(4.0);
                theme::text(
                    ui,
                    gettext(locale, "Sharing your screen"),
                    theme::medium(12.5),
                    palette.accent,
                );
            }
            notes(ui, locale, call, palette);
        });
    } else {
        // Over a picture, the name and the length sit on a plate of their own,
        // as wide as they are.
        let name =
            ui.painter()
                .layout_no_wrap(peer.to_owned(), theme::semibold(15.0), Color32::WHITE);
        let line =
            ui.painter()
                .layout_no_wrap(status(locale, call), theme::medium(13.0), Color32::WHITE);
        // A peer sharing their screen says so on the plate: what is shown is a screen, all of it.
        let sharing = if call.peer_screen {
            Some(gettext(locale, "Sharing their screen").into_owned())
        } else if call.sharing_screen {
            Some(gettext(locale, "Sharing your screen").into_owned())
        } else {
            None
        }
        .map(|text| {
            ui.painter()
                .layout_no_wrap(text, theme::medium(12.5), Color32::WHITE)
        });
        let sharing_height = sharing.as_ref().map_or(0.0, |line| line.size().y);
        let inner = vec2(
            name.size()
                .x
                .max(line.size().x)
                .max(sharing.as_ref().map_or(0.0, |line| line.size().x)),
            name.size().y + line.size().y + sharing_height,
        );
        let plate = Rect::from_center_size(
            egui::pos2(area.center().x, area.top() + 4.0 + inner.y / 2.0 + 6.0),
            inner + vec2(28.0, 12.0),
        );
        ui.painter()
            .rect_filled(plate, CornerRadius::same(14), VIDEO_SCRIM);
        let top = plate.top() + 6.0;
        ui.painter().galley(
            egui::pos2(plate.center().x - name.size().x / 2.0, top),
            name.clone(),
            Color32::WHITE,
        );
        ui.painter().galley(
            egui::pos2(plate.center().x - line.size().x / 2.0, top + name.size().y),
            line.clone(),
            Color32::WHITE,
        );
        if let Some(sharing) = sharing {
            ui.painter().galley(
                egui::pos2(
                    plate.center().x - sharing.size().x / 2.0,
                    top + name.size().y + line.size().y,
                ),
                sharing,
                Color32::WHITE,
            );
        }
        let below = Rect::from_min_max(
            egui::pos2(area.left(), plate.bottom() + 6.0),
            egui::pos2(area.right(), plate.bottom() + 60.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(below), |ui| {
            ui.vertical_centered(|ui| notes(ui, locale, call, palette));
        });
    }

    corner_buttons(ui, app, call, area, remote.is_some());

    bottom_row(ui, area, CONTROL, |ui| controls(ui, app, call, palette));
}

/// Stepping back to the chat and pinning the call window along the top:
/// neither ends the call. Over a picture they are white, as the plate's words
/// are. When the custom title bar is drawn on Windows or Linux, the controls
/// sit inside its top row beside a subtle divider before `- □ ×`.
fn corner_buttons(
    ui: &mut egui::Ui,
    app: &mut App,
    call: &CallUpdate,
    area: Rect,
    over_picture: bool,
) {
    let locale = app.locale;
    let palette = app.palette;
    let (corner_tint, corner_hover) = if over_picture {
        (Color32::from_white_alpha(200), Color32::WHITE)
    } else {
        (palette.secondary, palette.text)
    };
    let custom_bar = theme::drawn_titlebar(ui.ctx()) && !theme::macos_chrome(ui.ctx());
    let (corner, room) = if custom_bar {
        let window = ui.ctx().content_rect();
        let footprint = theme::caption_footprint(ui.ctx());
        let bar_height = if footprint.height > 0.0 {
            footprint.height
        } else {
            theme::TOP_BAR_HEIGHT
        };
        let raw = Rect::from_min_max(
            egui::pos2(area.left(), window.top()),
            egui::pos2(window.right(), window.top() + bar_height),
        );
        let room = super::caption_room(ui.ctx(), raw, 120.0);
        let rect = if room.top > 0.0 {
            Rect::from_min_max(
                egui::pos2(raw.left() + room.left, window.top() + room.top),
                egui::pos2(raw.right() - room.right, window.top() + room.top + 40.0),
            )
        } else {
            Rect::from_min_max(
                egui::pos2(raw.left() + room.left, raw.top()),
                egui::pos2(raw.right() - room.right, raw.bottom()),
            )
        };
        (rect, room)
    } else {
        let raw = Rect::from_min_size(area.min, vec2(area.width(), 40.0));
        let room = super::caption_room(ui.ctx(), raw, 120.0);
        let rect = Rect::from_min_max(
            egui::pos2(raw.left() + room.left, raw.top() + room.top),
            egui::pos2(raw.right() - room.right, raw.bottom() + room.top),
        );
        (rect, room)
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(corner), |ui| {
        ui.horizontal_centered(|ui| {
            if call.phase.is_live() {
                let back = gettext(locale, "Hide the call screen").into_owned();
                if theme::icon_button(ui, Icon::ArrowLeft, 20.0, corner_tint, corner_hover, &back)
                    .clicked()
                {
                    app.actions.push(Action::LeaveCallSurface);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if room.right > 0.0 {
                    ui.add_space(6.0);
                    let divider_color = if over_picture {
                        Color32::from_white_alpha(55)
                    } else {
                        palette.outline
                    };
                    let (div_rect, _) =
                        ui.allocate_exact_size(vec2(1.0, 18.0), egui::Sense::hover());
                    ui.painter().rect_filled(div_rect, 0.0, divider_color);
                    ui.add_space(8.0);
                }
                let (fs_icon, fs_tip) = if app.call_fullscreen {
                    (Icon::Minimize, gettext(locale, "Exit full screen"))
                } else {
                    (Icon::Maximize, gettext(locale, "Full screen"))
                };
                if theme::icon_button(ui, fs_icon, 18.0, corner_tint, corner_hover, &fs_tip)
                    .clicked()
                {
                    app.actions.push(Action::ToggleCallFullscreen);
                }
                if call.phase.is_live() && call.phase != CallPhase::Incoming {
                    let (pin_icon, pin_tip) = if app.call_window_pinned {
                        (Icon::PinOff, gettext(locale, "Unpin"))
                    } else {
                        (Icon::Pin, gettext(locale, "Pin on top"))
                    };
                    if theme::icon_button(ui, pin_icon, 18.0, corner_tint, corner_hover, &pin_tip)
                        .clicked()
                    {
                        app.actions.push(Action::ToggleCallPin);
                    }
                }
            });
        });
    });
}

/// Our own camera, in the top corner at its own shape and mirrored; our shared screen the same
/// way, but never mirrored, since a mirrored screen reads backwards.
fn own_preview(ui: &mut egui::Ui, app: &mut App, call: &CallUpdate, palette: &Palette, area: Rect) {
    if call.video
        && (call.camera_on || call.sharing_screen)
        && let Some(image) = app.call_local_frame.clone()
    {
        let bounds = vec2(area.width(), area.height()) * PREVIEW_SHARE;
        let size = fit_inside(Rect::from_min_size(area.min, bounds), image_size(&image)).size();
        let at = Rect::from_min_size(egui::pos2(area.right() - size.x, area.top() + 48.0), size);
        let texture = call_texture(
            ui,
            &mut app.call_local_texture,
            "zapfast-call-local",
            &image,
        );
        egui::Image::new((texture, size))
            .uv(if call.sharing_screen {
                WHOLE_PICTURE
            } else {
                mirrored(WHOLE_PICTURE)
            })
            .corner_radius(CornerRadius::same(12))
            .paint_at(ui, at);
        ui.painter().rect_stroke(
            at,
            CornerRadius::same(12),
            egui::Stroke::new(1.0, palette.outline),
            egui::StrokeKind::Outside,
        );
    }
}

/// Draws the call in its own native OS window (switching seamlessly between the
/// full call layout and the compact floating window), or an embedded corner tile
/// in single-window tests and screenshots.
pub fn window(app: &mut App, ctx: &egui::Context) {
    if !app.call_window_open() {
        clear_floating_viewport_state(ctx);
        clear_floating_hover(ctx);
        return;
    }
    if !app.call_floating() {
        clear_floating_hover(ctx);
    }
    if ctx.embed_viewports() {
        clear_floating_viewport_state(ctx);
        if !app.call_floating() {
            return;
        }
        let layout = app.call_layout();
        let (_, size) = app.call_window_sizes(layout);
        let screen = ctx.content_rect();
        let margin = 16.0;
        let max_size = (screen.size() - Vec2::splat(margin * 2.0)).max(Vec2::splat(120.0));
        let tile_size = size.min(max_size);
        let origin = egui::pos2(
            (screen.right() - tile_size.x - margin).max(screen.left() + margin),
            (screen.bottom() - tile_size.y - margin).max(screen.top() + margin),
        );
        let rect = Rect::from_min_size(origin, tile_size);
        let palette = app.palette;
        egui::Area::new(egui::Id::unique(FLOATING_VIEWPORT))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(palette.window)
                    .corner_radius(CornerRadius::same(12))
                    .stroke(egui::Stroke::new(1.0, palette.outline))
                    .shadow(egui::Shadow {
                        offset: [0, 6],
                        blur: 18,
                        spread: 0,
                        color: palette.shadow,
                    })
                    .show(ui, |ui| {
                        let (inner_rect, _) =
                            ui.allocate_exact_size(tile_size, egui::Sense::hover());
                        ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
                            call_contents(ui, app, layout, true);
                        });
                    });
            });
        return;
    }

    let Some(call) = app.call.clone() else {
        return;
    };
    let layout = app.call_layout();
    let compact = layout != CallLayout::Full;
    let fixed = matches!(layout, CallLayout::Card | CallLayout::Bar);
    let (target_min, target_size) = app.call_window_sizes(layout);
    let target_level = app.call_window_level();
    let custom_bar = fastframe_titlebar::enabled();
    let title = app.floating_call_title();
    let vp_state_id = egui::Id::unique(FLOATING_VIEWPORT).with("vp-state");
    let open_at = if fixed {
        work_area(ctx).map(|work| corner_position(work, target_size))
    } else {
        app.call_floating_pos
    };
    let mut vp_state = ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<CallViewportState>(vp_state_id);
        state.open_geom.get_or_insert((target_size, open_at));
        std::mem::take(state)
    });
    let (init_size, init_pos) = vp_state.open_geom.unwrap_or((target_size, open_at));
    let mut builder = egui::ViewportBuilder::default()
        .with_title(title.as_str())
        .with_inner_size(init_size.max(target_min))
        .with_min_inner_size(target_min)
        .with_decorations(!compact && !custom_bar)
        .with_resizable(!fixed)
        .with_window_level(target_level)
        // A call never takes the focus from whatever the reader is using.
        .with_active(false)
        .with_minimize_button(!fixed)
        .with_maximize_button(!fixed);
    if let Some(pos) = init_pos {
        builder = builder.with_position(pos);
    }
    let id = floating_viewport_id();
    let identity_id = call_identity_id();
    let prev_identity = ctx.data(|data| {
        data.get_temp::<Option<(crate::model::AccountId, u64)>>(identity_id)
            .flatten()
    });
    let current_identity = app.current_call_identity();
    ctx.show_viewport_immediate(id, builder, |ui, class| match class {
        egui::ViewportClass::Immediate | egui::ViewportClass::EmbeddedWindow => {
            if ui.input(|input| input.events.iter().any(crate::app::is_user_input)) {
                ctx.data_mut(|data| data.insert_temp(window_input_id(), true));
            }
            let close_action = call_close_action(&call);
            if ui.input(|input| input.viewport().close_requested()) {
                if prev_identity.is_some() && prev_identity != current_identity {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                } else {
                    app.actions.push(close_action.clone());
                }
            }
            let sync = sync_call_viewport(
                ui.ctx(),
                &mut vp_state,
                CallViewportTarget {
                    layout,
                    work_area: work_area(ui.ctx()),
                    live_non_incoming: call.phase.is_live() && call.phase != CallPhase::Incoming,
                    call_fullscreen: app.call_fullscreen,
                    custom_bar,
                    title: &title,
                    target_min,
                    target_size,
                    target_level,
                    saved_pos: app.call_floating_pos,
                    track_geometry: class == egui::ViewportClass::Immediate,
                },
            );
            if sync.leave_call_surface {
                app.actions.push(Action::LeaveCallSurface);
            }
            if sync.exit_fullscreen {
                app.actions.push(Action::ToggleCallFullscreen);
            }
            if let Some((compact, size, pos)) = sync.geometry {
                app.actions
                    .push(Action::UpdateCallGeometry { compact, size, pos });
            }
            super::keys::handle_call_window(app, ui.ctx(), Some(close_action));
            super::track_keyboard_focus(ui.ctx());
            escape_call_window(app, ui, compact);
            egui::CentralPanel::default()
                .frame(Frame::NONE)
                .show(ui, |ui| call_contents(ui, app, layout, false));
            super::focus_ring(app, ui.ctx());
        }
        _ => {}
    });
    ctx.data_mut(|data| {
        data.insert_temp(vp_state_id, vp_state);
        data.insert_temp(identity_id, current_identity);
    });
}

/// Fills a standalone [`crate::app::WindowKind::Call`] window when the main
/// chat window was closed during a call.
pub fn floating_root(app: &mut App, ui: &mut egui::Ui) {
    if !app.call_window_open() {
        return;
    }
    let layout = app.call_layout();
    let compact = layout != CallLayout::Full;
    if !compact {
        clear_floating_hover(ui.ctx());
    }
    escape_call_window(app, ui, compact);
    egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| call_contents(ui, app, layout, false));
}

/// Escape in the call window: out of full screen first, then the full call
/// screen aside. The card reads it itself, to decline; the other compact
/// shapes leave it alone.
fn escape_call_window(app: &mut App, ui: &mut egui::Ui, compact: bool) {
    let live = app
        .call
        .as_ref()
        .is_some_and(|call| call.phase.is_live() && call.phase != CallPhase::Incoming);
    if !(app.call_fullscreen || (!compact && live))
        || egui::Popup::is_any_open(ui.ctx())
        || !ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        return;
    }
    app.actions.push(if app.call_fullscreen {
        Action::ToggleCallFullscreen
    } else {
        Action::LeaveCallSurface
    });
}

/// Draws the call window's contents in its current shape.
fn call_contents(ui: &mut egui::Ui, app: &mut App, layout: CallLayout, embedded: bool) {
    match layout {
        CallLayout::Full => full_contents(app, ui, ui.max_rect(), false),
        CallLayout::Mini => floating_contents(ui, app),
        CallLayout::Card => card_contents(ui, app, embedded),
        CallLayout::Bar => bar_contents(ui, app, embedded),
    }
}

/// Moves the frameless card or bar by a drag on its empty space. Drawn
/// first, so the buttons over it take their own clicks.
fn drag_to_move(ui: &mut egui::Ui, area: Rect, embedded: bool) {
    if embedded {
        return;
    }
    let drag = ui.interact(
        area,
        egui::Id::unique(FLOATING_VIEWPORT).with("move"),
        // Not `Sense::drag()`, which would make the empty space a Tab stop.
        egui::Sense::DRAG,
    );
    if drag.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
}

/// The diameter of the card's three answers.
const CARD_CONTROL: f32 = 42.0;
/// The diameter of the small buttons on the card and the bar.
const SMALL_CONTROL: f32 = 32.0;

/// A small round button on the card or the bar.
fn small_control(
    ui: &mut egui::Ui,
    rect: Rect,
    icon: Icon,
    colors: (Color32, Color32),
    tooltip: &str,
    enabled: bool,
) -> egui::Response {
    let (fill, tint) = colors;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
    );
    if !enabled {
        child.disable();
    }
    let hover = theme::blend(fill, tint, 0.12);
    theme::circle_button(&mut child, icon, rect.width(), fill, hover, tint, tooltip)
}

/// One answer on the card: a round button with its words under it.
fn card_answer(
    ui: &mut egui::Ui,
    column: Rect,
    icon: Icon,
    colors: (Color32, Color32),
    label: &str,
    palette: &Palette,
    enabled: bool,
) -> egui::Response {
    let button = Rect::from_min_size(
        egui::pos2(column.center().x - CARD_CONTROL / 2.0, column.top()),
        Vec2::splat(CARD_CONTROL),
    );
    let response = small_control(ui, button, icon, colors, label, enabled);
    // Longer words, as in other languages, take a second line.
    let mut words = egui::text::LayoutJob::simple(
        label.to_owned(),
        theme::medium(12.0),
        palette.secondary,
        column.width() - 4.0,
    );
    words.halign = egui::Align::Center;
    let words = ui.painter().layout_job(words);
    ui.painter().galley(
        egui::pos2(column.center().x, button.bottom() + 5.0),
        words,
        palette.secondary,
    );
    response
}

/// The name, clipped to its room, and the line under it.
fn who_lines(ui: &egui::Ui, room: Rect, name: &str, line: &str, colors: (Color32, Color32)) {
    let (name_color, line_color) = colors;
    let painter = ui.painter().with_clip_rect(room);
    painter.text(
        egui::pos2(room.left(), room.center().y - 1.0),
        egui::Align2::LEFT_BOTTOM,
        name,
        theme::semibold(14.0),
        name_color,
    );
    painter.text(
        egui::pos2(room.left(), room.center().y + 1.0),
        egui::Align2::LEFT_TOP,
        line,
        theme::medium(12.5),
        line_color,
    );
}

/// The picture on the card or the bar.
fn small_avatar(
    ui: &mut egui::Ui,
    palette: &Palette,
    rect: Rect,
    call: &CallUpdate,
    peer: &str,
    picture: Option<&std::path::Path>,
) {
    if call.group.as_ref().is_some_and(|group| group.link) {
        paint_link_avatar(ui, palette, rect);
    } else {
        widgets::paint_avatar(ui, palette, rect, peer, &call.chat, picture);
    }
}

fn card_focus_id() -> egui::Id {
    egui::Id::unique(FLOATING_VIEWPORT).with("card-focus")
}

/// The card of a ringing call: who it is, and Decline, Reply with a message or
/// Accept, without taking the screen.
fn card_contents(ui: &mut egui::Ui, app: &mut App, embedded: bool) {
    let Some(call) = app.call.clone() else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let peer = app.call_name();
    let picture = app.call_avatar();
    let caller = app.call_caller_name();
    let ringing = call.phase == CallPhase::Incoming;
    let answering = app.call_being_answered();
    let area = ui.max_rect();
    ui.painter().rect_filled(area, 0.0, palette.window);
    drag_to_move(ui, area, embedded);
    let inner = area.shrink(14.0);
    let avatar = Rect::from_min_size(inner.min, Vec2::splat(48.0));
    small_avatar(ui, &palette, avatar, &call, &peer, picture.as_deref());
    let expand = Rect::from_min_size(
        egui::pos2(inner.right() - SMALL_CONTROL, inner.top()),
        Vec2::splat(SMALL_CONTROL),
    );
    let asking = app.call_asks_reason();
    let line = if ringing && !answering && asking {
        match call.stranger.as_ref().and_then(|who| who.said.as_deref()) {
            Some(said) => format!("“{said}”"),
            None => gettext(locale, "Unknown caller, not ringing").into_owned(),
        }
    } else if ringing && !answering {
        incoming_text(locale, &call, caller.as_deref())
    } else if ringing {
        gettext(locale, "Connecting…").into_owned()
    } else {
        status(locale, &call)
    };
    who_lines(
        ui,
        Rect::from_min_max(
            egui::pos2(avatar.right() + 12.0, avatar.top()),
            egui::pos2(expand.left() - 8.0, avatar.bottom()),
        ),
        &peer,
        &line,
        (palette.text, status_color(&call, &palette)),
    );
    if !ringing {
        // The farewell of a call that never connected here.
        return;
    }
    let mut buttons = Vec::new();
    let expand_tip = gettext(locale, "Expand");
    let response = small_control(
        ui,
        expand,
        Icon::Maximize,
        (palette.surface, palette.text),
        &expand_tip,
        true,
    );
    buttons.push(response.id);
    if response.clicked() {
        app.actions.push(Action::ReturnToCall);
    }

    let row = Rect::from_min_max(egui::pos2(inner.left(), avatar.bottom() + 14.0), inner.max);
    // Nothing to reply to on a call link, which has no chat.
    let reply = !call.chat.is_empty();
    let columns: usize = if reply { 3 } else { 2 };
    let width = row.width() / columns as f32;
    let column = |index: usize| {
        Rect::from_min_size(
            egui::pos2(row.left() + width * index as f32, row.top()),
            vec2(width, row.height()),
        )
    };
    let decline = gettext(locale, "Decline");
    let response = card_answer(
        ui,
        column(0),
        Icon::PhoneOff,
        (palette.danger, Color32::WHITE),
        &decline,
        &palette,
        true,
    );
    buttons.push(response.id);
    if response.clicked() {
        app.actions.push(Action::DeclineCall);
    }
    if reply {
        let label = if asking {
            gettext(locale, "Ask the reason")
        } else {
            gettext(locale, "Reply with message")
        };
        let response = card_answer(
            ui,
            column(1),
            Icon::MessageCircle,
            (palette.surface_active, palette.text),
            &label,
            &palette,
            true,
        );
        buttons.push(response.id);
        if response.clicked() {
            app.actions.push(Action::ReplyToCall);
        }
    }
    let accept = gettext(locale, "Accept");
    let response = card_answer(
        ui,
        column(columns - 1),
        if call.video { Icon::Video } else { Icon::Phone },
        (palette.accent, palette.on_accent),
        &accept,
        &palette,
        !answering,
    );
    buttons.push(response.id);
    if response.clicked() {
        app.actions.push(Action::AnswerCall);
    }
    card_keys(app, ui, &buttons, embedded);
}

/// Escape declines and Enter answers, only while the card has the focus: its
/// window's, or one of its buttons'. A focused button takes Enter itself.
fn card_keys(app: &mut App, ui: &mut egui::Ui, buttons: &[egui::Id], embedded: bool) {
    let window_focused = !embedded && ui.input(|input| input.viewport().focused == Some(true));
    let on_button = ui.memory(|memory| memory.focused().is_some_and(|id| buttons.contains(&id)));
    // Escape drops the focus before the frame draws, so the frame before counts.
    let was_on_button = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(card_focus_id()))
        .unwrap_or(false);
    ui.ctx()
        .data_mut(|data| data.insert_temp(card_focus_id(), on_button));
    if egui::Popup::is_any_open(ui.ctx()) {
        return;
    }
    if (window_focused || on_button || was_on_button)
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.actions.push(Action::DeclineCall);
        return;
    }
    let enter = ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    repeat: false,
                    ..
                }
            )
        })
    });
    if window_focused && !on_button && enter && !app.call_being_answered() {
        app.actions.push(Action::AnswerCall);
    }
}

/// The thin bar of a voice call answered from the card: how long it has run,
/// mute, the devices, the full window and hang up.
fn bar_contents(ui: &mut egui::Ui, app: &mut App, embedded: bool) {
    let Some(call) = app.call.clone() else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let peer = app.call_name();
    let picture = app.call_avatar();
    let area = ui.max_rect();
    ui.painter().rect_filled(area, 0.0, palette.window);
    drag_to_move(ui, area, embedded);
    let row = Rect::from_min_max(
        egui::pos2(area.left(), area.bottom() - BAR_SIZE.y),
        area.max,
    )
    .shrink2(vec2(12.0, (BAR_SIZE.y - 36.0) / 2.0));
    let avatar = Rect::from_min_size(row.min, Vec2::splat(row.height()));
    small_avatar(ui, &palette, avatar, &call, &peer, picture.as_deref());
    let live = call.phase.is_live();
    let slot = |index: usize| {
        Rect::from_min_size(
            egui::pos2(
                row.right() - SMALL_CONTROL - index as f32 * (SMALL_CONTROL + 8.0),
                row.center().y - SMALL_CONTROL / 2.0,
            ),
            Vec2::splat(SMALL_CONTROL),
        )
    };
    let text_end = if live { slot(3).left() } else { row.right() };
    who_lines(
        ui,
        Rect::from_min_max(
            egui::pos2(avatar.right() + 10.0, row.top()),
            egui::pos2(text_end - 8.0, row.bottom()),
        ),
        &peer,
        &status(locale, &call),
        (palette.text, status_color(&call, &palette)),
    );
    if !live {
        return;
    }
    let tip = gettext(locale, "Hang up");
    if small_control(
        ui,
        slot(0),
        Icon::PhoneOff,
        (palette.danger, Color32::WHITE),
        &tip,
        true,
    )
    .clicked()
    {
        app.actions.push(Action::HangupCall);
    }
    let tip = gettext(locale, "Expand");
    if small_control(
        ui,
        slot(1),
        Icon::Maximize,
        (palette.surface, palette.text),
        &tip,
        true,
    )
    .clicked()
    {
        app.actions.push(Action::ReturnToCall);
    }
    let tip = gettext(locale, "Audio devices");
    let colors = if app.call_bar_devices {
        (palette.text, palette.window)
    } else {
        (palette.surface_active, palette.text)
    };
    if small_control(ui, slot(2), Icon::Volume2, colors, &tip, true).clicked() {
        app.actions.push(Action::ToggleCallBarDevices);
    }
    let (icon, tip, colors) = if call.muted {
        (
            Icon::MicOff,
            gettext(locale, "Unmute"),
            (palette.text, palette.window),
        )
    } else {
        (
            Icon::Mic,
            gettext(locale, "Mute"),
            (palette.surface_active, palette.text),
        )
    };
    if small_control(ui, slot(3), icon, colors, &tip, call.phase.is_connected()).clicked() {
        app.actions.push(Action::SetCallMuted(!call.muted));
    }
    if app.call_bar_devices {
        let list = Rect::from_min_max(
            area.min + vec2(8.0, 8.0),
            egui::pos2(area.right() - 8.0, area.bottom() - BAR_SIZE.y),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            egui::ScrollArea::vertical()
                .max_height(list.height())
                .show(ui, |ui| {
                    for kind in [DeviceKind::Microphone, DeviceKind::Speaker] {
                        device_rows(ui, app, kind, &call, &palette);
                    }
                });
        });
    }
}

/// The devices of one kind a call may use: the heading, the default's name,
/// the one in use, and each one's id and name.
struct DeviceChoices {
    title: String,
    default_label: String,
    current: Option<String>,
    devices: Vec<(String, String)>,
}

fn device_choices(app: &App, kind: DeviceKind, call: &CallUpdate) -> DeviceChoices {
    let locale = app.locale;
    let pairs = |found: Vec<(&String, &String)>| -> Vec<(String, String)> {
        found
            .into_iter()
            .map(|(id, label)| (id.clone(), label.clone()))
            .collect()
    };
    let list = &app.call_devices;
    let (title, default_label, current, devices) = match kind {
        DeviceKind::Microphone => (
            gettext(locale, "Microphone"),
            gettext(locale, "System default"),
            call.microphone.as_deref(),
            pairs(list.microphones.iter().map(|d| (&d.id, &d.label)).collect()),
        ),
        DeviceKind::Camera => (
            gettext(locale, "Camera"),
            gettext(locale, "First camera"),
            // A voice call has no camera yet: turning video on opens the one
            // picked in Settings unless another is picked here.
            call.camera
                .as_deref()
                .or(app.settings.devices.camera.as_deref()),
            pairs(list.cameras.iter().map(|d| (&d.id, &d.label)).collect()),
        ),
        DeviceKind::Speaker => (
            gettext(locale, "Speaker"),
            gettext(locale, "System default"),
            call.speaker.as_deref(),
            pairs(list.speakers.iter().map(|d| (&d.id, &d.label)).collect()),
        ),
    };
    DeviceChoices {
        title: title.into_owned(),
        default_label: default_label.into_owned(),
        current: current.map(str::to_owned),
        devices,
    }
}

/// The action that moves the running call to `device`.
fn device_action(kind: DeviceKind, device: Option<String>) -> Action {
    match kind {
        DeviceKind::Microphone => Action::SetCallMicrophone(device),
        DeviceKind::Speaker => Action::SetCallSpeaker(device),
        DeviceKind::Camera => Action::SetCallCameraDevice(device),
    }
}

/// One kind's devices, listed in place, for the bar's panel.
fn device_rows(
    ui: &mut egui::Ui,
    app: &mut App,
    kind: DeviceKind,
    call: &CallUpdate,
    palette: &Palette,
) {
    let choices = device_choices(app, kind, call);
    theme::text(ui, &choices.title, theme::medium(12.0), palette.secondary);
    let check = |selected: bool| selected.then_some(Icon::Check);
    let default = check(choices.current.is_none());
    if widgets::menu_item(ui, palette, default, &choices.default_label) {
        app.actions.push(device_action(kind, None));
    }
    for (id, name) in choices.devices {
        let selected = choices.current.as_deref() == Some(id.as_str());
        if widgets::menu_item(ui, palette, check(selected), &name) {
            app.actions.push(device_action(kind, Some(id)));
        }
    }
}

fn compact_local_preview_rect(area: Rect, image_size: Vec2) -> Rect {
    let bounds = area.size() * 0.28;
    let size = fit_inside(Rect::from_min_size(area.min, bounds), image_size).size();
    Rect::from_min_size(
        egui::pos2(area.right() - size.x - 8.0, area.top() + 38.0),
        size,
    )
}

/// Shared contents of the compact floating call window for both voice and video
/// calls: remote video (or caller avatar), optional mirrored self preview,
/// caller name and timer, pin toggle, and quick controls (mute, camera, expand,
/// hang up). Scales smoothly as the window is resized.
fn floating_contents(ui: &mut egui::Ui, app: &mut App) {
    let Some(call) = app.call.clone() else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let peer = app.call_name();
    let picture = app.call_avatar();
    let people = app.call_people();
    let area = ui.max_rect();

    // Smoothly scale controls, avatar, and text from compact corner PiP
    // (~340x220) up toward the full call screen (~700x450+).
    let scale_t = ((area.width() - 340.0) / 360.0)
        .min((area.height() - 220.0) / 230.0)
        .clamp(0.0, 1.0);
    let control_size = 38.0 + 14.0 * scale_t;
    let control_gap = 10.0 + 4.0 * scale_t;

    let remote_group = call.group.as_ref().and_then(|_| {
        people.iter().find_map(|person| {
            person
                .video
                .then(|| app.call_member_frames.get(&person.id).cloned())
                .flatten()
                .map(|image| (person.id.clone(), image))
        })
    });
    let remote_one_to_one = (call.video && call.remote_video)
        .then(|| app.call_remote_frame.clone())
        .flatten();
    let has_remote_video = remote_group.is_some() || remote_one_to_one.is_some();

    let backdrop = if has_remote_video {
        Color32::BLACK
    } else {
        palette.window
    };
    ui.painter().rect_filled(area, 0.0, backdrop);

    let embedded = ui.ctx().embed_viewports();
    let has_local_preview = call.video && call.camera_on && app.call_local_frame.is_some();
    let over_video = has_remote_video || has_local_preview;
    let status_str = status(locale, &call);
    let bar_height = control_size + 12.0;
    let controls_top = area.bottom() - bar_height - (8.0 + 6.0 * scale_t);
    let show_pill = call.phase.is_live();

    let close_size = vec2(34.0, 28.0);
    let close_rect = Rect::from_min_size(
        egui::pos2(area.right() - close_size.x - 4.0, area.top() + 4.0),
        close_size,
    );
    let pin_rect = Rect::from_min_size(
        egui::pos2(close_rect.left() - 32.0, area.top() + 4.0),
        Vec2::splat(28.0),
    );
    let show_camera = call.group.is_none() || call.video;
    let count = if show_camera { 4.0 } else { 3.0 };
    let row_width = count * control_size + (count - 1.0) * control_gap;
    let pill_width = row_width + 20.0;
    let pill_rect = Rect::from_center_size(
        egui::pos2(area.center().x, controls_top + bar_height / 2.0),
        vec2(pill_width.min(area.width() - 12.0), bar_height),
    );

    let now = ui.input(|input| input.time);
    let hover_pos = ui.input(|input| input.pointer.hover_pos());
    let any_pointer_action =
        ui.input(|input| input.pointer.any_down() || input.pointer.any_released());
    let any_key_event = ui.input(|input| {
        input
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
    });
    let inside = hover_pos.is_some_and(|pos| area.contains(pos));
    let over_controls = hover_pos.is_some_and(|pos| {
        close_rect.contains(pos) || pin_rect.contains(pos) || (show_pill && pill_rect.contains(pos))
    });
    let hover_id = egui::Id::unique(FLOATING_VIEWPORT).with("hover-idle");
    let last_active = ui.ctx().data_mut(|data| {
        let state = data.get_temp_mut_or(
            hover_id,
            FloatingHover {
                last_active: now,
                last_pos: hover_pos,
                was_inside: inside,
            },
        );
        if any_key_event
            || (inside
                && (!state.was_inside
                    || hover_pos != state.last_pos
                    || any_pointer_action
                    || over_controls))
        {
            state.last_active = now;
        }
        state.last_pos = hover_pos;
        state.was_inside = inside;
        state.last_active
    });
    let always_show = embedded || call.video_requested;
    let controls_visible = floating_controls_visible(now, last_active, always_show);
    if !always_show && controls_visible {
        let remaining = (FLOATING_CONTROLS_IDLE - (now - last_active)).max(0.05);
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(remaining));
    }
    let overlay_alpha = if embedded {
        1.0
    } else {
        ui.ctx().animate_bool_with_time(
            egui::Id::unique(FLOATING_VIEWPORT).with("overlay-alpha"),
            controls_visible,
            0.18,
        )
    };
    let draw_alpha = if controls_visible {
        overlay_alpha.max(0.05)
    } else {
        overlay_alpha
    };
    let controls_interactive = floating_controls_interactive(overlay_alpha);

    if !embedded {
        let resizing = !over_controls && floating_resize(ui, area);
        if !resizing
            && inside
            && !over_controls
            && ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary))
        {
            ui.ctx().stop_dragging();
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
    }

    if let Some((member_id, image)) = remote_group {
        let at = fit_inside(area, image_size(&image));
        let mut kept = app.call_member_textures.remove(&member_id);
        let texture = call_texture(ui, &mut kept, "zapfast-call-member", &image);
        if let Some(kept) = kept {
            app.call_member_textures.insert(member_id, kept);
        }
        egui::Image::new((texture, at.size())).paint_at(ui, at);
    } else if let Some(image) = remote_one_to_one {
        let at = fit_inside(area, image_size(&image));
        let texture = call_texture(
            ui,
            &mut app.call_remote_texture,
            "zapfast-call-remote",
            &image,
        );
        egui::Image::new((texture, at.size())).paint_at(ui, at);
    }

    // Compact mirrored preview of our own camera in the top-right corner,
    // clear of the Close/Pin controls.
    if call.video
        && call.camera_on
        && let Some(local) = app.call_local_frame.clone()
    {
        let at = compact_local_preview_rect(area, image_size(&local));
        let size = at.size();
        let texture = call_texture(
            ui,
            &mut app.call_local_texture,
            "zapfast-call-local",
            &local,
        );
        egui::Image::new((texture, size))
            .uv(mirrored(WHOLE_PICTURE))
            .corner_radius(CornerRadius::same(8))
            .paint_at(ui, at);
        ui.painter().rect_stroke(
            at,
            CornerRadius::same(8),
            egui::Stroke::new(1.0, palette.outline),
            egui::StrokeKind::Outside,
        );
    }

    if has_remote_video {
        if draw_alpha > 0.01 {
            let name = ui.painter().layout_no_wrap(
                peer.clone(),
                theme::semibold(12.5),
                Color32::WHITE.gamma_multiply(draw_alpha),
            );
            let line = ui.painter().layout_no_wrap(
                status_str.clone(),
                theme::medium(11.5),
                Color32::WHITE.gamma_multiply(draw_alpha),
            );
            let max_label_w = (area.width() * 0.62 - 20.0).max(40.0);
            let inner = vec2(
                name.size().x.max(line.size().x).min(max_label_w),
                name.size().y + line.size().y,
            );
            let plate = Rect::from_min_size(
                egui::pos2(area.left() + 8.0, area.top() + 8.0),
                inner + vec2(18.0, 10.0),
            );
            ui.painter().rect_filled(
                plate,
                CornerRadius::same(10),
                VIDEO_SCRIM.gamma_multiply(draw_alpha),
            );
            let clip = ui.painter().with_clip_rect(plate.shrink2(vec2(8.0, 0.0)));
            let name_h = name.size().y;
            clip.galley(
                egui::pos2(plate.left() + 9.0, plate.top() + 5.0),
                name,
                Color32::WHITE.gamma_multiply(draw_alpha),
            );
            clip.galley(
                egui::pos2(plate.left() + 9.0, plate.top() + 5.0 + name_h),
                line,
                Color32::WHITE.gamma_multiply(draw_alpha),
            );
        }
    } else {
        let content_rect = Rect::from_min_max(
            egui::pos2(area.left() + 12.0, area.top() + 10.0),
            egui::pos2(
                area.right() - 12.0,
                (controls_top - 6.0).max(area.top() + 40.0),
            ),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(content_rect), |ui| {
            ui.vertical_centered(|ui| {
                let max_avatar = 72.0 + 68.0 * scale_t;
                let avatar_size = if call.video_requested {
                    (content_rect.height() * 0.34).clamp(28.0, 56.0 + 50.0 * scale_t)
                } else {
                    (content_rect.height() * 0.42).clamp(40.0, max_avatar)
                };
                let name_size = 15.0 + 9.0 * scale_t;
                let status_size = 13.0 + 2.0 * scale_t;
                let extra = (if call.video_requested { 58.0 } else { 44.0 }) + 16.0 * scale_t;
                let block_height = avatar_size + extra;
                ui.add_space(((content_rect.height() - block_height) / 2.0).max(0.0));
                if call.group.as_ref().is_some_and(|group| group.link) {
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::splat(avatar_size), egui::Sense::hover());
                    paint_link_avatar(ui, &palette, rect);
                } else {
                    widgets::avatar(
                        ui,
                        &palette,
                        &peer,
                        &call.chat,
                        avatar_size,
                        picture.as_deref(),
                    );
                }
                ui.add_space(if call.video_requested {
                    4.0
                } else {
                    6.0 + 6.0 * scale_t
                });
                theme::text(ui, &peer, theme::bold(name_size), palette.text);
                ui.add_space(2.0 + 2.0 * scale_t);
                theme::text(
                    ui,
                    &status_str,
                    theme::medium(status_size),
                    status_color(&call, &palette),
                );
                if call.video_requested {
                    ui.add_space(2.0);
                    theme::text(
                        ui,
                        gettext(locale, "Wants to switch to video"),
                        theme::medium(11.5),
                        palette.accent,
                    );
                }
            });
        });
    }

    if draw_alpha > 0.01 {
        // Top-right overlapping Close (hang up) and Pin controls, WhatsApp style.
        let close_tip = gettext(locale, "Close");
        let close_sense = if controls_interactive {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let mut close_res = ui.interact(
            close_rect,
            egui::Id::unique(FLOATING_VIEWPORT).with("close"),
            close_sense,
        );
        close_res.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, controls_interactive, close_tip.as_ref())
        });
        if controls_interactive {
            close_res = close_res
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(close_tip.as_ref());
        }
        let close_hovered = controls_interactive && close_res.hovered();
        let close_fill = if close_hovered {
            palette.danger
        } else if over_video {
            VIDEO_SCRIM
        } else {
            Color32::TRANSPARENT
        };
        let close_tint = if close_hovered || over_video {
            Color32::WHITE
        } else {
            palette.secondary
        };
        if close_fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(
                close_rect,
                CornerRadius::same(6),
                close_fill.gamma_multiply(draw_alpha),
            );
        }
        theme::paint_icon(
            ui,
            Icon::X,
            close_rect,
            15.0,
            close_tint.gamma_multiply(draw_alpha),
        );
        if controls_interactive && close_res.clicked() {
            if call.phase == CallPhase::Incoming {
                app.actions.push(Action::DeclineCall);
            } else if call.phase.is_live() {
                app.actions.push(Action::HangupCall);
            } else {
                app.actions.push(Action::DismissCallFarewell);
            }
        }

        if show_pill {
            let (pin_icon, pin_tip) = if app.call_window_pinned {
                (Icon::PinOff, gettext(locale, "Unpin"))
            } else {
                (Icon::Pin, gettext(locale, "Pin on top"))
            };
            let (pin_tint, pin_hover) = if over_video {
                (Color32::from_white_alpha(220), Color32::WHITE)
            } else {
                (palette.secondary, palette.text)
            };
            if over_video {
                ui.painter().rect_filled(
                    pin_rect,
                    CornerRadius::same(6),
                    VIDEO_SCRIM.gamma_multiply(draw_alpha),
                );
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(pin_rect), |ui| {
                ui.multiply_opacity(draw_alpha);
                if theme::icon_button(ui, pin_icon, 15.0, pin_tint, pin_hover, &pin_tip).clicked()
                    && controls_interactive
                {
                    app.actions.push(Action::ToggleCallPin);
                }
            });
        }
    }

    if !embedded {
        ui.painter().rect_stroke(
            area,
            0.0,
            egui::Stroke::new(1.0, palette.outline),
            egui::StrokeKind::Inside,
        );
    }

    if !show_pill || draw_alpha <= 0.01 {
        return;
    }

    // Bottom quick controls: mute, camera (when available), expand, hang up.
    let pill_fill = if has_remote_video {
        VIDEO_SCRIM
    } else {
        palette.surface
    };
    ui.painter().rect_filled(
        pill_rect,
        CornerRadius::same(26),
        pill_fill.gamma_multiply(draw_alpha),
    );
    if !has_remote_video {
        ui.painter().rect_stroke(
            pill_rect,
            CornerRadius::same(26),
            egui::Stroke::new(1.0, palette.outline.gamma_multiply(draw_alpha)),
            egui::StrokeKind::Inside,
        );
    }

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(pill_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.multiply_opacity(draw_alpha);
            ui.spacing_mut().item_spacing.x = control_gap;
            ui.add_space(((pill_rect.width() - row_width) / 2.0).max(4.0));

            let (mic_icon, mic_tip, mic_fill, mic_tint) = if call.muted {
                (
                    Icon::MicOff,
                    gettext(locale, "Unmute"),
                    palette.text,
                    palette.window,
                )
            } else if has_remote_video {
                (
                    Icon::Mic,
                    gettext(locale, "Mute"),
                    Color32::from_white_alpha(38),
                    Color32::WHITE,
                )
            } else {
                (
                    Icon::Mic,
                    gettext(locale, "Mute"),
                    palette.surface_active,
                    palette.text,
                )
            };
            if floating_control(
                ui,
                mic_icon,
                control_size,
                mic_fill,
                mic_tint,
                &mic_tip,
                call.phase.is_connected(),
            )
            .clicked()
                && controls_interactive
            {
                app.actions.push(Action::SetCallMuted(!call.muted));
            }

            if show_camera {
                let (cam_icon, cam_tip, cam_fill, cam_tint) = if !call.video {
                    if has_remote_video {
                        (
                            Icon::Video,
                            gettext(locale, "Start video"),
                            Color32::from_white_alpha(38),
                            Color32::WHITE,
                        )
                    } else {
                        (
                            Icon::Video,
                            gettext(locale, "Start video"),
                            palette.surface_active,
                            palette.text,
                        )
                    }
                } else if call.camera_on {
                    if has_remote_video {
                        (
                            Icon::Video,
                            gettext(locale, "Turn the camera off"),
                            Color32::from_white_alpha(38),
                            Color32::WHITE,
                        )
                    } else {
                        (
                            Icon::Video,
                            gettext(locale, "Turn the camera off"),
                            palette.surface_active,
                            palette.text,
                        )
                    }
                } else {
                    (
                        Icon::VideoOff,
                        gettext(locale, "Turn the camera on"),
                        palette.text,
                        palette.window,
                    )
                };
                if floating_control(
                    ui,
                    cam_icon,
                    control_size,
                    cam_fill,
                    cam_tint,
                    &cam_tip,
                    call.phase.is_connected(),
                )
                .clicked()
                    && controls_interactive
                {
                    app.actions.push(Action::SetCallCamera(!call.camera_on));
                }
            }

            let expand_tip = gettext(locale, "Return to the call");
            let (expand_fill, expand_tint) = if has_remote_video {
                (Color32::from_white_alpha(38), Color32::WHITE)
            } else {
                (palette.surface_active, palette.text)
            };
            if floating_control(
                ui,
                Icon::Maximize,
                control_size,
                expand_fill,
                expand_tint,
                &expand_tip,
                true,
            )
            .clicked()
                && controls_interactive
            {
                app.actions.push(Action::ReturnToCall);
            }

            let hangup_tip = gettext(locale, "Hang up");
            if floating_control(
                ui,
                Icon::PhoneOff,
                control_size,
                palette.danger,
                Color32::WHITE,
                &hangup_tip,
                call.phase.is_live(),
            )
            .clicked()
                && controls_interactive
            {
                app.actions.push(Action::HangupCall);
            }
        },
    );
}

/// One compact round control in the floating call window.
fn floating_control(
    ui: &mut egui::Ui,
    icon: Icon,
    size: f32,
    fill: Color32,
    tint: Color32,
    tooltip: &str,
    enabled: bool,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let hover = theme::blend(fill, tint, 0.12);
        let fill = if enabled {
            fill
        } else {
            fill.gamma_multiply(0.6)
        };
        theme::circle_button(ui, icon, size, fill, hover, tint, tooltip)
    })
    .inner
}

/// Lays `add` out as a row of `height` along the bottom of `area` and
/// returns where it went. Placed by rectangle rather than by layout, so the
/// controls keep their place whatever the column above them holds.
fn bottom_row(ui: &mut egui::Ui, area: Rect, height: f32, add: impl FnOnce(&mut egui::Ui)) -> Rect {
    let rect = Rect::from_min_max(egui::pos2(area.left(), area.bottom() - height), area.max);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
        add,
    );
    rect
}

/// The line under the peer's name, from the backend's phase and nothing else.
pub(crate) fn status(locale: Locale, call: &CallUpdate) -> String {
    match call.phase {
        // The button was pressed and the offer is still on its way out.
        CallPhase::Placing => gettext(locale, "Connecting…").into_owned(),
        // The offer is out; no device of the peer's has said it rings yet.
        CallPhase::Dialing => gettext(locale, "Calling…").into_owned(),
        // The peer's phone rings: its preaccept arrived.
        CallPhase::Ringing => gettext(locale, "Ringing…").into_owned(),
        // Answered, and the media is still coming up.
        CallPhase::Connecting | CallPhase::Accepted => gettext(locale, "Connecting…").into_owned(),
        // The length runs from when the media came up, not from the button.
        CallPhase::Active => call
            .started
            .map(elapsed)
            .unwrap_or_else(|| gettext(locale, "Connecting…").into_owned()),
        CallPhase::Ended | CallPhase::Failed => call
            .outcome
            .map(|outcome| outcome_text(locale, outcome, call.phase))
            .unwrap_or_else(|| gettext(locale, "Call ended").into_owned()),
        CallPhase::Incoming => incoming_text(locale, call, None),
    }
}

/// How a call that is over reads.
fn outcome_text(locale: Locale, outcome: CallOutcome, phase: CallPhase) -> String {
    match outcome {
        CallOutcome::Answered => gettext(locale, "Call ended").into_owned(),
        CallOutcome::Missed => gettext(locale, "Missed call").into_owned(),
        CallOutcome::Declined => gettext(locale, "Declined").into_owned(),
        CallOutcome::Busy => gettext(locale, "Busy").into_owned(),
        CallOutcome::Failed => gettext(locale, "Could not connect").into_owned(),
        CallOutcome::NoAnswer => gettext(locale, "No answer").into_owned(),
        CallOutcome::ConnectionLost if phase == CallPhase::Ended => {
            gettext(locale, "Connection lost").into_owned()
        }
        CallOutcome::ConnectionLost => gettext(locale, "Could not connect").into_owned(),
        CallOutcome::AnsweredElsewhere => {
            gettext(locale, "Answered on another device").into_owned()
        }
        CallOutcome::DeclinedElsewhere => {
            gettext(locale, "Declined on another device").into_owned()
        }
    }
}

fn status_color(call: &CallUpdate, palette: &Palette) -> Color32 {
    match call.phase {
        CallPhase::Failed => palette.danger,
        CallPhase::Ended => palette.secondary,
        _ => palette.accent,
    }
}

/// What moved under the call: a device that went away, or the peer's audio
/// not arriving, said rather than swallowed.
fn notes(ui: &mut egui::Ui, locale: Locale, call: &CallUpdate, palette: &Palette) {
    for lost in &call.lost_devices {
        ui.add_space(4.0);
        let template = match lost.kind {
            crate::calls::DeviceKind::Microphone => gettext(
                locale,
                "Microphone “{name}” is not available; using the system default",
            ),
            crate::calls::DeviceKind::Speaker => gettext(
                locale,
                "Speaker “{name}” is not available; using the system default",
            ),
            crate::calls::DeviceKind::Camera => gettext(locale, "Camera “{name}” is not available"),
        };
        theme::text(
            ui,
            template.replace("{name}", &lost.name),
            theme::medium(12.5),
            palette.warning,
        );
    }
    if let Some(audio) = call.peer_audio {
        ui.add_space(4.0);
        theme::text(
            ui,
            peer_audio_text(locale, audio),
            theme::medium(12.5),
            palette.warning,
        );
    }
}

/// What the engine says about the peer's audio, in the reader's language.
fn peer_audio_text(locale: Locale, audio: PeerAudio) -> String {
    match audio {
        PeerAudio::Stalled => gettext(locale, "No audio is arriving from this call").into_owned(),
        PeerAudio::Silent(SilenceReason::NoDecoder) => {
            gettext(locale, "This call's audio cannot be decoded").into_owned()
        }
        PeerAudio::Silent(
            SilenceReason::AuthenticationFailing
            | SilenceReason::UnexpectedPayloadType
            | SilenceReason::CodecRejectingFrames
            | SilenceReason::CodecFlapping
            | SilenceReason::Unknown,
        ) => gettext(locale, "The other side's audio is not getting through").into_owned(),
    }
}

/// `m:ss`, or `h:mm:ss` past an hour.
fn elapsed(started: Instant) -> String {
    crate::util::call_duration(started.elapsed().as_secs())
}

/// One round control; a control that does not apply yet still reads as one.
fn control(
    ui: &mut egui::Ui,
    icon: Icon,
    fill: Color32,
    tint: Color32,
    tooltip: &str,
    enabled: bool,
) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| {
        let hover = theme::blend(fill, tint, 0.12);
        let fill = if enabled {
            fill
        } else {
            fill.gamma_multiply(0.6)
        };
        theme::circle_button(ui, icon, CONTROL, fill, hover, tint, tooltip)
    })
    .inner
}

/// Mute, the camera and the speaker, each with its device menu, and hang up.
fn controls(ui: &mut egui::Ui, app: &mut App, call: &CallUpdate, palette: &Palette) {
    let locale = app.locale;
    app.call_device_menu_open = false;
    let live = call.phase.is_live();
    // A group call takes video only when it began as a video call: the
    // library refuses to turn a group's voice call into one, so no button
    // offers it.
    let camera = call.group.is_none() || call.video;
    // Sharing the screen is offered in one-to-one calls; each system captures through its own
    // means (`crate::screen`).
    let share = crate::screen::SUPPORTED && call.group.is_none();
    let buttons = 3.0 + f32::from(u8::from(camera)) + f32::from(u8::from(share));
    {
        ui.spacing_mut().item_spacing.x = CONTROL_GAP;
        let width = buttons * CONTROL + (buttons - 1.0) * CONTROL_GAP;
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));

        // The engine's own mute, which also tells the peer.
        let (icon, tip, fill, tint) = if call.muted {
            (
                Icon::MicOff,
                gettext(locale, "Unmute"),
                palette.text,
                palette.window,
            )
        } else {
            (
                Icon::Mic,
                gettext(locale, "Mute"),
                palette.surface_active,
                palette.text,
            )
        };
        let mute = control(ui, icon, fill, tint, &tip, call.phase.is_connected());
        if mute.clicked() {
            app.actions.push(Action::SetCallMuted(!call.muted));
        }
        device_menu(ui, app, &mute, DeviceKind::Microphone, call, palette);

        // The camera: starts video on a voice call, and stops or starts
        // sending our picture on a video call.
        let (icon, tip, fill, tint) = if !call.video {
            (
                Icon::Video,
                gettext(locale, "Start video"),
                palette.surface_active,
                palette.text,
            )
        } else if call.camera_on {
            (
                Icon::Video,
                gettext(locale, "Turn the camera off"),
                palette.surface_active,
                palette.text,
            )
        } else {
            (
                Icon::VideoOff,
                gettext(locale, "Turn the camera on"),
                palette.text,
                palette.window,
            )
        };
        if camera {
            // The screen has the picture while it is shared; the camera comes back when it ends.
            let toggle = control(
                ui,
                icon,
                fill,
                tint,
                &tip,
                call.phase.is_connected() && !call.sharing_screen,
            );
            if toggle.clicked() {
                app.actions.push(Action::SetCallCamera(!call.camera_on));
            }
            device_menu(ui, app, &toggle, DeviceKind::Camera, call, palette);
        }

        // The screen: opens the system's own dialog for what to share, or ends the share.
        if share {
            let (fill, tint, tip) = if call.sharing_screen {
                (
                    palette.accent,
                    palette.on_accent,
                    gettext(locale, "Stop sharing your screen"),
                )
            } else {
                (
                    palette.surface_active,
                    palette.text,
                    gettext(locale, "Share your screen"),
                )
            };
            let screen = control(
                ui,
                Icon::Monitor,
                fill,
                tint,
                &tip,
                call.phase.is_connected(),
            );
            if screen.clicked() {
                app.actions
                    .push(Action::SetCallScreenShare(!call.sharing_screen));
            }
        }

        // The speaker: silences what this computer plays of the call, or
        // lets it play again, without telling the peer. Its arrow picks the
        // device.
        let (icon, tip, fill, tint) = if call.speaker_muted {
            (
                Icon::VolumeX,
                gettext(locale, "Turn the speaker on"),
                palette.text,
                palette.window,
            )
        } else {
            (
                Icon::Volume2,
                gettext(locale, "Turn the speaker off"),
                palette.surface_active,
                palette.text,
            )
        };
        let speaker = control(ui, icon, fill, tint, &tip, call.phase.is_connected());
        if speaker.clicked() {
            app.actions
                .push(Action::SetCallSpeakerMuted(!call.speaker_muted));
        }
        device_menu(ui, app, &speaker, DeviceKind::Speaker, call, palette);

        let tip = gettext(locale, "Hang up");
        if control(
            ui,
            Icon::PhoneOff,
            palette.danger,
            Color32::WHITE,
            &tip,
            live,
        )
        .clicked()
        {
            app.actions.push(Action::HangupCall);
        }
    }
}

/// The diameter of the arrow on a control's corner that opens its device menu.
const MENU_ARROW: f32 = 18.0;

/// The arrow on the microphone's, the speaker's or the camera's control, and
/// the menu it opens: the devices of that kind, with the one the call uses
/// checked. It is the call screen's one way to pick a device. Picking one moves
/// the running call to it, without changing Settings; in a voice call the
/// camera picked is the one turning video on opens.
fn device_menu(
    ui: &mut egui::Ui,
    app: &mut App,
    control: &egui::Response,
    kind: DeviceKind,
    call: &CallUpdate,
    palette: &Palette,
) {
    let locale = app.locale;
    let DeviceChoices {
        title,
        default_label,
        current,
        devices,
    } = device_choices(app, kind, call);
    let center = control.rect.right_top() + vec2(-MENU_ARROW / 4.0, MENU_ARROW / 4.0);
    let rect = Rect::from_center_size(center, Vec2::splat(MENU_ARROW));
    let tip = match kind {
        DeviceKind::Microphone => gettext(locale, "Choose a microphone"),
        DeviceKind::Speaker => gettext(locale, "Choose a speaker"),
        DeviceKind::Camera => gettext(locale, "Choose a camera"),
    };
    let enabled = call.phase.is_live();
    // A child of its own, placed over the control's corner without taking
    // room in the row: allocated in the row, the arrow reaching above it made
    // the row taller and moved each control after it up.
    let mut corner = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
    );
    if !enabled {
        corner.disable();
    }
    let arrow = theme::circle_button(
        &mut corner,
        Icon::ChevronUp,
        MENU_ARROW,
        palette.surface,
        theme::blend(palette.surface, palette.text, 0.12),
        palette.text,
        &tip,
    );
    let menu = arrow.id.with("popup");
    // Demo/test: hold this menu open for a screenshot.
    #[cfg(any(test, feature = "demo"))]
    if app.open_call_device_menu == Some(kind) {
        egui::Popup::open_id(ui.ctx(), menu);
    }
    let mut actions = Vec::new();
    egui::Popup::menu(&arrow)
        .width(260.0)
        .frame(widgets::menu_frame(palette))
        .show(|ui| {
            theme::text(ui, &title, theme::medium(12.0), palette.secondary);
            let check = |selected: bool| selected.then_some(Icon::Check);
            if widgets::menu_item(ui, palette, check(current.is_none()), &default_label) {
                actions.push(None);
            }
            for (id, name) in &devices {
                let selected = current.as_deref() == Some(id.as_str());
                if widgets::menu_item(ui, palette, check(selected), name) {
                    actions.push(Some(id.clone()));
                }
            }
        });
    app.call_device_menu_open |= egui::Popup::is_id_open(ui.ctx(), menu);
    for device in actions {
        app.actions.push(device_action(kind, device));
    }
}

/// Who a call is with, as the surface names them: the chat (a group's own
/// name for a group call), and for a group call who rang and who is on it.
struct Who<'a> {
    peer: &'a str,
    picture: Option<&'a std::path::Path>,
    caller: Option<&'a str>,
    people: &'a [CallPerson],
    /// Ourselves, as our own tile on a group call shows us.
    me: Option<&'a CallPerson>,
}

/// What a ringing call says it is: a one-to-one call its kind, a group call
/// also who is calling, as WhatsApp's own prompt does. The desktop
/// notification says the same.
pub(crate) fn incoming_text(locale: Locale, call: &CallUpdate, caller: Option<&str>) -> String {
    match (call.group.is_some(), caller, call.video) {
        (false, _, false) => gettext(locale, "Incoming voice call").into_owned(),
        (false, _, true) => gettext(locale, "Incoming video call").into_owned(),
        (true, Some(name), false) => {
            gettext(locale, "Group voice call from {name}").replace("{name}", name)
        }
        (true, Some(name), true) => {
            gettext(locale, "Group video call from {name}").replace("{name}", name)
        }
        (true, None, false) => gettext(locale, "Incoming group voice call").into_owned(),
        (true, None, true) => gettext(locale, "Incoming group video call").into_owned(),
    }
}

/// A call that rings: who it is, and the two answers.
fn ringing(
    ui: &mut egui::Ui,
    app: &mut App,
    call: &CallUpdate,
    who: &Who<'_>,
    palette: &Palette,
    area: Rect,
) {
    let locale = app.locale;
    ui.vertical_centered(|ui| {
        ui.add_space(area.height() * 0.18);
        let size = (area.height() * 0.24).clamp(96.0, 160.0);
        widgets::avatar(ui, palette, who.peer, &call.chat, size, who.picture);
        ui.add_space(18.0);
        theme::text(ui, who.peer, theme::bold(26.0), palette.text);
        ui.add_space(6.0);
        theme::text(
            ui,
            incoming_text(locale, call, who.caller),
            theme::medium(15.0),
            palette.secondary,
        );
        // Who is on the group call already, by their pictures.
        let joined: Vec<&CallPerson> = who.people.iter().filter(|person| person.joined).collect();
        if !joined.is_empty() {
            ui.add_space(16.0);
            faces(ui, palette, &joined);
        }
    });
    bottom_row(ui, area, CONTROL + 26.0, |ui| {
        let gap = 72.0;
        ui.spacing_mut().item_spacing.x = gap;
        let width = 2.0 * CONTROL + gap;
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        let decline = gettext(locale, "Decline");
        if answer(
            ui,
            Icon::PhoneOff,
            palette.danger,
            Color32::WHITE,
            &decline,
            palette,
            true,
        )
        .clicked()
        {
            app.actions.push(Action::DeclineCall);
        }
        let accept = gettext(locale, "Accept");
        if answer(
            ui,
            Icon::Phone,
            palette.accent,
            palette.on_accent,
            &accept,
            palette,
            // Answering takes a few seconds; a second click would only ask again.
            !app.call_being_answered(),
        )
        .clicked()
        {
            app.actions.push(Action::AnswerCall);
        }
    });
}

/// How many faces the ringing prompt shows before it counts the rest.
const FACES: usize = 5;
/// The size of one of them.
const FACE: f32 = 36.0;

/// A row of the pictures of the people on a group call, overlapping as
/// WhatsApp draws them, and "+N" for those past the first few.
fn faces(ui: &mut egui::Ui, palette: &Palette, people: &[&CallPerson]) {
    let shown = people.len().min(FACES);
    let extra = people.len() - shown;
    let step = FACE * 0.72;
    let count = shown + usize::from(extra > 0);
    let width = FACE + step * (count.saturating_sub(1)) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(width, FACE), egui::Sense::hover());
    for (index, person) in people.iter().take(shown).enumerate() {
        let at = Rect::from_min_size(
            egui::pos2(rect.left() + step * index as f32, rect.top()),
            Vec2::splat(FACE),
        );
        // A ring of the window's colour keeps overlapping faces apart.
        ui.painter()
            .circle_filled(at.center(), FACE / 2.0 + 2.0, palette.window);
        widgets::paint_avatar(
            ui,
            palette,
            at,
            &person.name,
            &person.id,
            person.picture.as_deref(),
        );
    }
    if extra > 0 {
        let at = Rect::from_min_size(
            egui::pos2(rect.left() + step * shown as f32, rect.top()),
            Vec2::splat(FACE),
        );
        ui.painter()
            .circle_filled(at.center(), FACE / 2.0 + 2.0, palette.window);
        ui.painter()
            .circle_filled(at.center(), FACE / 2.0, palette.surface_active);
        ui.painter().text(
            at.center(),
            egui::Align2::CENTER_CENTER,
            format!("+{extra}"),
            theme::semibold(13.0),
            palette.text,
        );
    }
}

/// The most tiles a group call lays out; the rest are counted on the last.
const MAX_TILES: usize = 12;
/// The gap between tiles.
const TILE_GAP: f32 = 10.0;
/// The narrowest and the widest a tile may be. A tile fills its cell between
/// the two, and each picture covers its tile from its middle: a phone's
/// upright picture and a computer's wide one both fit, and the grid no longer
/// leaves most of the room empty around 4:3 tiles, as a three-person call did.
const TILE_ASPECT_MIN: f32 = 3.0 / 4.0;
const TILE_ASPECT_MAX: f32 = 16.0 / 9.0;

/// Lays out `count` tiles in `area`, as large as they fit: each fills its
/// cell within [`TILE_ASPECT_MIN`] and [`TILE_ASPECT_MAX`], the column count
/// that leaves the biggest tile wins, the grid sits in the middle, and a short
/// last row is centred under the others.
pub(crate) fn tile_grid(count: usize, area: Rect, gap: f32) -> Vec<Rect> {
    if count == 0 || area.width() <= 0.0 || area.height() <= 0.0 {
        return Vec::new();
    }
    let mut best: Option<(usize, Vec2)> = None;
    for columns in 1..=count {
        let rows = count.div_ceil(columns);
        let cell = vec2(
            (area.width() - gap * (columns - 1) as f32) / columns as f32,
            (area.height() - gap * (rows - 1) as f32) / rows as f32,
        );
        if cell.x <= 0.0 || cell.y <= 0.0 {
            continue;
        }
        let aspect = cell.x / cell.y;
        let tile = if aspect > TILE_ASPECT_MAX {
            vec2(cell.y * TILE_ASPECT_MAX, cell.y)
        } else if aspect < TILE_ASPECT_MIN {
            vec2(cell.x, cell.x / TILE_ASPECT_MIN)
        } else {
            cell
        };
        if best.is_none_or(|(_, size)| tile.x * tile.y > size.x * size.y) {
            best = Some((columns, tile));
        }
    }
    let Some((columns, tile)) = best else {
        return Vec::new();
    };
    let rows = count.div_ceil(columns);
    let height = rows as f32 * tile.y + gap * (rows - 1) as f32;
    let top = area.center().y - height / 2.0;
    (0..count)
        .map(|index| {
            let (row, column) = (index / columns, index % columns);
            let in_row = if row == rows - 1 {
                count - row * columns
            } else {
                columns
            };
            let width = in_row as f32 * tile.x + gap * (in_row - 1) as f32;
            let left = area.center().x - width / 2.0;
            Rect::from_min_size(
                egui::pos2(
                    left + column as f32 * (tile.x + gap),
                    top + row as f32 * (tile.y + gap),
                ),
                tile,
            )
        })
        .collect()
}

/// A group call that is up, coming up, or just over: the group's name and
/// the call's length on top, a tile for each person on it, and the controls.
fn group_live(
    ui: &mut egui::Ui,
    app: &mut App,
    call: &CallUpdate,
    who: &Who<'_>,
    palette: &Palette,
    area: Rect,
) {
    let locale = app.locale;
    // The group's name and how the call is going, over the tiles.
    // Inset past the corner buttons on either side.
    let header = Rect::from_min_size(area.min, vec2(area.width(), 52.0)).shrink2(vec2(56.0, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(header), |ui| {
        ui.vertical_centered(|ui| {
            theme::text(ui, who.peer, theme::bold(19.0), palette.text);
            ui.add_space(2.0);
            theme::text(
                ui,
                status(locale, call),
                theme::medium(13.5),
                status_color(call, palette),
            );
        });
    });
    corner_buttons(ui, app, call, area, false);

    let controls_row = bottom_row(ui, area, CONTROL, |ui| controls(ui, app, call, palette));
    let mut bottom = controls_row.top() - 20.0;
    // What moved under the call, between the tiles and the controls.
    let notes_height = notes_height(call);
    if notes_height > 0.0 {
        let room = Rect::from_min_max(
            egui::pos2(area.left(), bottom - notes_height),
            egui::pos2(area.right(), bottom),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
            ui.vertical_centered(|ui| notes(ui, locale, call, palette));
        });
        bottom -= notes_height + 8.0;
    }

    // Those in the call first, then our own camera while it runs, then those
    // only asked to it; past the most a grid holds, the last tile counts the
    // rest.
    let camera = (call.video && call.camera_on)
        .then(|| app.call_local_frame.clone())
        .flatten();
    let mut tiles: Vec<Tile<'_>> = who
        .people
        .iter()
        .filter(|person| person.joined)
        .map(Tile::Person)
        .collect();
    // Our own tile, in a voice call as in a video one: our camera while it
    // runs, else our photo.
    match (camera, who.me) {
        (Some(image), _) => tiles.push(Tile::Me(image)),
        (None, Some(me)) => tiles.push(Tile::MyPhoto(me)),
        (None, None) => {}
    }
    tiles.extend(
        who.people
            .iter()
            .filter(|person| !person.joined)
            .map(Tile::Person),
    );
    if tiles.len() > MAX_TILES {
        let rest = tiles.len() - (MAX_TILES - 1);
        tiles.truncate(MAX_TILES - 1);
        tiles.push(Tile::More(rest));
    }
    let grid = Rect::from_min_max(
        egui::pos2(area.left(), header.bottom() + 12.0),
        egui::pos2(area.right(), bottom.max(header.bottom() + 60.0)),
    );
    let rects = tile_grid(tiles.len(), grid, TILE_GAP);
    let you = gettext(locale, "You").into_owned();
    for (tile, rect) in tiles.into_iter().zip(rects) {
        match tile {
            // A member whose camera is on fills their tile with it; anyone
            // else keeps their photo, so nobody leaves the grid by turning it
            // off.
            Tile::Person(person) => match person
                .video
                .then(|| app.call_member_frames.get(&person.id).cloned())
                .flatten()
            {
                Some(image) => {
                    let mut kept = app.call_member_textures.remove(&person.id);
                    let texture = call_texture(ui, &mut kept, "zapfast-call-member", &image);
                    if let Some(kept) = kept {
                        app.call_member_textures.insert(person.id.clone(), kept);
                    }
                    if person.screen {
                        screen_tile(ui, palette, locale, &person.name, texture, &image, rect);
                    } else {
                        let uv = cover_uv(image_size(&image), rect.size());
                        video_tile(ui, &person.name, texture, uv, rect);
                    }
                }
                None => person_tile(ui, locale, palette, person, rect),
            },
            // Our own camera takes a tile of its own beside the others rather
            // than floating over one of them.
            Tile::Me(image) => {
                let texture = call_texture(
                    ui,
                    &mut app.call_local_texture,
                    "zapfast-call-local",
                    &image,
                );
                let uv = mirrored(cover_uv(image_size(&image), rect.size()));
                video_tile(ui, &you, texture, uv, rect);
                if call.muted {
                    muted_badge(ui, palette, rect);
                }
            }
            Tile::MyPhoto(me) => {
                person_tile(ui, locale, palette, me, rect);
                if call.muted {
                    muted_badge(ui, palette, rect);
                }
            }
            Tile::More(rest) => {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(14), tile_fill(palette));
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("+{rest}"),
                    theme::bold(24.0),
                    palette.secondary,
                );
            }
        }
    }
}

/// One tile of a group call's grid.
enum Tile<'a> {
    Person(&'a CallPerson),
    /// Our own camera's picture.
    Me(std::sync::Arc<egui::ColorImage>),
    /// Ourselves while our camera is off, or on a voice call.
    MyPhoto(&'a CallPerson),
    /// How many more are on the call than the grid holds.
    More(usize),
}

/// The sign a muted microphone wears in the corner of our own tile: only
/// ours, since the library says nothing of anyone else's.
fn muted_badge(ui: &egui::Ui, palette: &Palette, tile: Rect) {
    let size = 30.0;
    let at = Rect::from_min_size(
        egui::pos2(tile.right() - size - 10.0, tile.top() + 10.0),
        Vec2::splat(size),
    );
    ui.painter()
        .circle_filled(at.center(), size / 2.0, palette.danger);
    theme::paint_icon(ui, Icon::MicOff, at, 16.0, Color32::WHITE);
}

/// A call link's picture: a link on a plain disc, where a chat would have
/// its photo.
pub(crate) fn paint_link_avatar(ui: &egui::Ui, palette: &Palette, rect: Rect) {
    ui.painter()
        .circle_filled(rect.center(), rect.width() / 2.0, palette.surface_active);
    theme::paint_icon(ui, Icon::Link, rect, rect.width() * 0.45, palette.text);
}

/// A tile's ground: a shade off the window in either theme, where a light
/// theme's surface is the window's own colour.
fn tile_fill(palette: &Palette) -> Color32 {
    theme::blend(
        palette.window,
        palette.text,
        if palette.dark { 0.08 } else { 0.06 },
    )
}

/// The room the notes under a call take, so a group call's tiles leave it.
fn notes_height(call: &CallUpdate) -> f32 {
    let lines = call.lost_devices.len() + usize::from(call.peer_audio.is_some());
    lines as f32 * 22.0
}

/// A member's tile while their camera is on: the part of the picture `uv`
/// names fills it, cropped to its shape as WhatsApp's grid does, with their
/// name on a plate in the corner.
fn video_tile(ui: &mut egui::Ui, name: &str, texture: egui::TextureId, uv: Rect, rect: Rect) {
    egui::Image::new((texture, rect.size()))
        .uv(uv)
        .corner_radius(CornerRadius::same(14))
        .paint_at(ui, rect);
    name_plate(ui, name, rect);
}

/// A member's tile while they share their screen: all of it, at its own shape, on the tile's
/// ground. A crop to the tile's shape, as a camera gets, would cut off the edges of a screen,
/// where its menus and its text are.
fn screen_tile(
    ui: &mut egui::Ui,
    palette: &Palette,
    locale: Locale,
    name: &str,
    texture: egui::TextureId,
    image: &egui::ColorImage,
    rect: Rect,
) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(14), tile_fill(palette));
    let at = fit_inside(rect, image_size(image));
    egui::Image::new((texture, at.size()))
        .uv(WHOLE_PICTURE)
        .corner_radius(CornerRadius::same(6))
        .paint_at(ui, at);
    name_plate(ui, &screen_sharing_text(locale, name), rect);
}

/// What the call says of someone sharing their screen.
fn screen_sharing_text(locale: Locale, name: &str) -> String {
    gettext(locale, "{name} is sharing their screen").replace("{name}", name)
}

/// The name on a plate in the corner of a tile.
fn name_plate(ui: &mut egui::Ui, name: &str, rect: Rect) {
    let label = ui
        .painter()
        .layout_no_wrap(name.to_owned(), theme::semibold(13.0), Color32::WHITE);
    let width = label.size().x.min(rect.width() - 36.0).max(0.0);
    let plate = Rect::from_min_size(
        egui::pos2(
            rect.left() + 10.0,
            rect.bottom() - 10.0 - label.size().y - 8.0,
        ),
        vec2(width + 16.0, label.size().y + 8.0),
    );
    ui.painter()
        .rect_filled(plate, CornerRadius::same(8), VIDEO_SCRIM);
    let clip = ui.painter().with_clip_rect(plate.shrink2(vec2(8.0, 0.0)));
    clip.galley(
        egui::pos2(plate.left() + 8.0, plate.top() + 4.0),
        label,
        Color32::WHITE,
    );
}

/// The texture coordinates of a picture shown whole.
const WHOLE_PICTURE: Rect = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

/// `uv` with its left and right swapped: our own camera shows us as a mirror
/// does, so moving to one side moves the picture to that side. Only what we
/// see turns; the video sent to the others is never mirrored.
fn mirrored(uv: Rect) -> Rect {
    Rect::from_min_max(
        egui::pos2(uv.right(), uv.top()),
        egui::pos2(uv.left(), uv.bottom()),
    )
}

/// The part of a picture of `image` size that covers a tile of `tile` size:
/// the middle of it, cut down on whichever side is too long.
fn cover_uv(image: Vec2, tile: Vec2) -> Rect {
    if image.x <= 0.0 || image.y <= 0.0 || tile.x <= 0.0 || tile.y <= 0.0 {
        return WHOLE_PICTURE;
    }
    let (picture, frame) = (image.x / image.y, tile.x / tile.y);
    if picture > frame {
        let keep = frame / picture;
        Rect::from_min_max(
            egui::pos2((1.0 - keep) / 2.0, 0.0),
            egui::pos2((1.0 + keep) / 2.0, 1.0),
        )
    } else {
        let keep = picture / frame;
        Rect::from_min_max(
            egui::pos2(0.0, (1.0 - keep) / 2.0),
            egui::pos2(1.0, (1.0 + keep) / 2.0),
        )
    }
}

/// One person's tile on a group call: their picture and name, dimmed while
/// they are only asked to the call rather than in it.
fn person_tile(
    ui: &mut egui::Ui,
    locale: Locale,
    palette: &Palette,
    person: &CallPerson,
    rect: Rect,
) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(14), tile_fill(palette));
    let label_height = if person.joined { 22.0 } else { 40.0 };
    let size = (rect.height() - label_height - 24.0)
        .min(rect.width() * 0.5)
        .clamp(28.0, 120.0);
    let block = size + 8.0 + label_height;
    let top = rect.center().y - block / 2.0;
    let face = Rect::from_center_size(
        egui::pos2(rect.center().x, top + size / 2.0),
        Vec2::splat(size),
    );
    widgets::paint_avatar(
        ui,
        palette,
        face,
        &person.name,
        &person.id,
        person.picture.as_deref(),
    );
    if !person.joined {
        // Asked, not in yet: the face waits behind a veil.
        ui.painter().circle_filled(
            face.center(),
            size / 2.0,
            tile_fill(palette).gamma_multiply(0.55),
        );
    }
    let label = Rect::from_min_size(
        egui::pos2(rect.left() + 10.0, face.bottom() + 8.0),
        vec2(rect.width() - 20.0, label_height),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(label), |ui| {
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let color = if person.joined {
                palette.text
            } else {
                palette.secondary
            };
            theme::text(ui, &person.name, theme::semibold(14.0), color);
            if !person.joined {
                theme::text(
                    ui,
                    gettext(locale, "Invited"),
                    theme::medium(12.0),
                    palette.dim,
                );
            }
        });
    });
}

/// One of a ringing call's two answers, its word under it.
fn answer(
    ui: &mut egui::Ui,
    icon: Icon,
    fill: Color32,
    tint: Color32,
    label: &str,
    palette: &Palette,
    enabled: bool,
) -> egui::Response {
    ui.allocate_ui_with_layout(
        vec2(CONTROL, CONTROL + 26.0),
        Layout::top_down(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            let response = control(ui, icon, fill, tint, label, enabled);
            theme::text(ui, label, theme::medium(13.0), palette.secondary);
            response
        },
    )
    .inner
}

/// A picture's size as a vector.
fn image_size(image: &egui::ColorImage) -> Vec2 {
    vec2(image.width() as f32, image.height() as f32)
}

/// The largest rect with `size`'s shape that fits inside `area`, centred.
pub(crate) fn fit_inside(area: Rect, size: Vec2) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return area;
    }
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

/// Draws `image` through the kept texture, uploaded only when a new frame
/// arrived and then in place: the surface also repaints for its timer, and a
/// texture per repaint would churn GPU memory.
pub(crate) fn call_texture(
    ui: &egui::Ui,
    kept: &mut Option<crate::app::CallTexture>,
    name: &str,
    image: &std::sync::Arc<egui::ColorImage>,
) -> egui::TextureId {
    match kept {
        Some(kept) if std::sync::Arc::ptr_eq(&kept.frame, image) => kept.texture.id(),
        Some(kept) => {
            kept.texture
                .set(std::sync::Arc::clone(image), TextureOptions::LINEAR);
            kept.frame = std::sync::Arc::clone(image);
            kept.texture.id()
        }
        None => {
            let texture =
                ui.ctx()
                    .load_texture(name, std::sync::Arc::clone(image), TextureOptions::LINEAR);
            let id = texture.id();
            *kept = Some(crate::app::CallTexture {
                texture,
                frame: std::sync::Arc::clone(image),
            });
            id
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_fill_the_room_without_overlapping() {
        let area = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(1200.0, 600.0));
        for count in 1..=MAX_TILES {
            let tiles = tile_grid(count, area, TILE_GAP);
            assert_eq!(tiles.len(), count);
            for (index, tile) in tiles.iter().enumerate() {
                assert!(
                    area.expand(0.5).contains_rect(*tile),
                    "{count} tiles: {tile:?} leaves the room"
                );
                let aspect = tile.width() / tile.height();
                assert!((TILE_ASPECT_MIN - 0.01..=TILE_ASPECT_MAX + 0.01).contains(&aspect));
                for other in &tiles[index + 1..] {
                    assert!(
                        !tile.shrink(0.5).intersects(other.shrink(0.5)),
                        "{count} tiles overlap"
                    );
                }
            }
        }
        // Two people on a wide window sit side by side, as large as fits.
        let two = tile_grid(2, area, TILE_GAP);
        assert!((two[0].center().y - two[1].center().y).abs() < 0.5);
        // Five are three over two, the short row centred.
        let five = tile_grid(5, area, TILE_GAP);
        let middle = (five[3].left() + five[4].right()) / 2.0;
        assert!((middle - area.center().x).abs() < 0.5);
        assert!(tile_grid(0, area, TILE_GAP).is_empty());
    }

    /// Three people in a call screen beside the chat list: the tiles take the
    /// room's height instead of shrinking to 4:3 strips across its middle.
    #[test]
    fn three_tiles_use_most_of_the_room() {
        let area = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(800.0, 700.0));
        let tiles = tile_grid(3, area, TILE_GAP);
        let used: f32 = tiles.iter().map(|tile| tile.area()).sum();
        assert!(used > area.area() * 0.7, "{used} of {}", area.area());
    }

    #[test]
    fn a_members_picture_covers_their_tile_from_its_middle() {
        // A wide picture in a 4:3 tile loses its sides.
        let wide = cover_uv(vec2(1600.0, 900.0), vec2(400.0, 300.0));
        assert!((wide.top() - 0.0).abs() < 1e-6 && (wide.bottom() - 1.0).abs() < 1e-6);
        assert!((wide.center().x - 0.5).abs() < 1e-6);
        assert!((wide.width() - (4.0 / 3.0) / (16.0 / 9.0)).abs() < 1e-4);
        // A portrait one loses its top and bottom.
        let tall = cover_uv(vec2(720.0, 1280.0), vec2(400.0, 300.0));
        assert!((tall.width() - 1.0).abs() < 1e-6);
        assert!((tall.center().y - 0.5).abs() < 1e-6);
        assert!(tall.height() < 1.0);
    }

    #[test]
    fn floating_controls_auto_hide_after_idle_timeout() {
        assert!(floating_controls_visible(10.0, 10.0, false));
        assert!(floating_controls_visible(12.4, 10.0, false));
        assert!(!floating_controls_visible(12.5, 10.0, false));
        assert!(!floating_controls_visible(20.0, 10.0, false));
        assert!(floating_controls_visible(20.0, 10.0, true));
    }

    #[test]
    fn floating_controls_require_visible_overlay_before_accepting_clicks() {
        assert!(!floating_controls_interactive(0.0));
        assert!(!floating_controls_interactive(0.05));
        assert!(!floating_controls_interactive(0.5));
        assert!(floating_controls_interactive(0.51));
        assert!(floating_controls_interactive(1.0));
    }

    #[test]
    fn sync_call_viewport_does_not_gate_when_already_at_target_size() {
        let ctx = egui::Context::default();
        let same_size = vec2(420.0, 360.0);
        let mut state = CallViewportState {
            mode_applied: Some((CallLayout::Full, Vec2::ZERO)),
            ..Default::default()
        };
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::pos2(0.0, 0.0), same_size)),
            ..Default::default()
        };
        let vp = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        vp.inner_rect = Some(Rect::from_min_size(egui::pos2(10.0, 10.0), same_size));
        vp.outer_rect = Some(Rect::from_min_size(egui::pos2(10.0, 10.0), same_size));
        let mut sync = CallViewportSync::default();
        let mut out = ctx.run_ui(input, |ui| {
            sync = sync_call_viewport(
                ui.ctx(),
                &mut state,
                CallViewportTarget {
                    layout: CallLayout::Mini,
                    work_area: None,
                    live_non_incoming: true,
                    call_fullscreen: false,
                    custom_bar: false,
                    title: "ZapFast call",
                    target_min: FLOATING_MIN,
                    target_size: same_size,
                    target_level: egui::viewport::WindowLevel::AlwaysOnTop,
                    saved_pos: Some(egui::pos2(10.0, 10.0)),
                    track_geometry: true,
                },
            );
        });
        out.textures_delta.clear();
        assert_eq!(state.pending_resize_from, None);

        // Moving at the same size must still report the new position immediately.
        let mut moved = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::pos2(0.0, 0.0), same_size)),
            ..Default::default()
        };
        let vp = moved.viewports.entry(egui::ViewportId::ROOT).or_default();
        vp.inner_rect = Some(Rect::from_min_size(egui::pos2(50.0, 60.0), same_size));
        vp.outer_rect = Some(Rect::from_min_size(egui::pos2(50.0, 60.0), same_size));
        let mut out = ctx.run_ui(moved, |ui| {
            sync = sync_call_viewport(
                ui.ctx(),
                &mut state,
                CallViewportTarget {
                    layout: CallLayout::Mini,
                    work_area: None,
                    live_non_incoming: true,
                    call_fullscreen: false,
                    custom_bar: false,
                    title: "ZapFast call",
                    target_min: FLOATING_MIN,
                    target_size: same_size,
                    target_level: egui::viewport::WindowLevel::AlwaysOnTop,
                    saved_pos: Some(egui::pos2(10.0, 10.0)),
                    track_geometry: true,
                },
            );
        });
        out.textures_delta.clear();
        assert_eq!(
            sync.geometry,
            Some((true, same_size, Some(egui::pos2(50.0, 60.0))))
        );
    }

    #[test]
    fn call_window_routes_global_shortcuts_without_chat_shortcuts() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.settings.app_lock_hash = Some(crate::app_lock::verifier("secret"));
        let ctx = egui::Context::default();
        let send = |app: &mut App, key: egui::Key, modifiers: egui::Modifiers| {
            app.actions.clear();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    super::super::keys::handle_call_window(app, ui.ctx(), Some(Action::HangupCall));
                },
            );
            out.textures_delta.clear();
            std::mem::take(&mut app.actions)
        };
        assert_eq!(
            send(&mut app, egui::Key::Q, egui::Modifiers::COMMAND),
            [Action::Quit]
        );
        assert_eq!(
            send(
                &mut app,
                egui::Key::L,
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
            ),
            [Action::LockApp]
        );
        assert_eq!(
            send(&mut app, egui::Key::W, egui::Modifiers::COMMAND),
            [Action::HangupCall]
        );
        assert_eq!(
            send(&mut app, egui::Key::Minus, egui::Modifiers::COMMAND),
            [Action::ZoomBy(-0.1)]
        );
        // Chat shortcut (Ctrl+B toggle sidebar) must not fire.
        assert!(send(&mut app, egui::Key::B, egui::Modifiers::COMMAND).is_empty());
    }

    #[test]
    fn secondary_call_window_input_sets_window_input_flag() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        app.call = Some(CallUpdate {
            generation: 1,
            chat: "ada@s.whatsapp.net".to_owned(),
            direction: crate::model::CallDirection::Incoming,
            video: false,
            phase: CallPhase::Active,
            started: Some(Instant::now()),
            muted: false,
            camera_on: false,
            speaker_muted: false,
            remote_video: false,
            video_requested: false,
            outcome: None,
            peer_audio: None,
            lost_devices: Vec::new(),
            stranger: None,
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
            sharing_screen: false,
            peer_screen: false,
        });
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let mut out = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(egui::pos2(20.0, 20.0))],
                ..Default::default()
            },
            |ui| {
                window(&mut app, ui.ctx());
            },
        );
        out.textures_delta.clear();
        assert!(take_window_input(&ctx));
        assert!(!take_window_input(&ctx));
    }

    #[test]
    fn floating_close_button_exposes_accessible_name_and_role() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(
            crate::paths::AppDirs::under(dir.path()),
            crate::settings::Settings::default(),
        );
        app.call_account = Some(app.account().id.clone());
        app.call_surface_hidden = true;
        app.call = Some(CallUpdate {
            generation: 1,
            chat: "15550000000@s.whatsapp.net".into(),
            direction: crate::model::CallDirection::Outgoing,
            video: false,
            phase: CallPhase::Active,
            started: Some(Instant::now()),
            outcome: None,
            muted: false,
            speaker_muted: false,
            camera_on: false,
            remote_video: false,
            video_requested: false,
            peer_audio: None,
            lost_devices: Vec::new(),
            stranger: None,
            microphone: None,
            speaker: None,
            camera: None,
            group: None,
            sharing_screen: false,
            peer_screen: false,
        });

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, CALL_WINDOW_DEFAULT)),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input.clone(), |ui| window(&mut app, ui.ctx()));
        out.textures_delta.clear();
        let mut out = ctx.run_ui(input, |ui| window(&mut app, ui.ctx()));
        out.textures_delta.clear();
        let tree = out.platform_output.accesskit_update.unwrap();
        let close = tree
            .nodes
            .iter()
            .find_map(|(_, node)| (node.label() == Some("Close")).then_some(node));
        let close = close.expect("floating Close control must expose accessible name");
        assert_eq!(close.role(), egui::accesskit::Role::Button);
    }
}
