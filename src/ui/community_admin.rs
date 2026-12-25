//! The dialogs that create a community and manage one: the new community's
//! form, the management dialog with its groups and members, the picker of
//! groups to link, and the question before anything is taken away.
//!
//! They draw from `Account::community_admin` and push `Act`s. Enter never
//! answers a question about removing something, and a locked chat is neither
//! offered nor named.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Rect, Sense, pos2, vec2};

use super::{communities, dialogs, new_group, widgets};
use crate::app::App;
use crate::community_admin::{Act, Change, CreateFailure, Loading, Member, Outcome, View};
use crate::i18n::{gettext, ngettext, pgettext};
use crate::model::{Action, CommunityInfo, GROUP_DESCRIPTION_LIMIT, GROUP_NAME_LIMIT};
use crate::theme::{self, Icon};

/// The id a new community's photo is drawn under before it exists.
const PREVIEW_ID: &str = "new-community@g.us";
const ROW_HEIGHT: f32 = 52.0;
/// How much of the groups and of the members shows before each scrolls.
const LIST_HEIGHT: f32 = ROW_HEIGHT * 4.5;

pub fn show(app: &mut App, ui: &mut egui::Ui, view: &View) {
    match view {
        View::Create => create(app, ui),
        View::Manage(id) => manage(app, ui, id),
        View::NewGroup(id) => {
            if app.new_group.is_some() {
                new_group::show(app, ui);
            } else {
                push(app, Act::Manage(id.clone()));
            }
        }
        View::Link(id) => link(app, ui, id),
        View::Confirm { community, change } => confirm(app, ui, community, change),
    }
}

fn push(app: &mut App, act: Act) {
    app.actions.push(Action::Community(act));
}

/// The new community's name field.
pub fn name_field_id() -> egui::Id {
    egui::Id::unique("new-community-name")
}

/// The new community's description field.
pub fn description_field_id() -> egui::Id {
    egui::Id::unique("new-community-description")
}

/// A small heading over a list.
fn section(app: &App, ui: &mut egui::Ui, label: &str) {
    ui.add_space(10.0);
    theme::text(ui, label, theme::semibold(13.5), app.palette.secondary);
    ui.add_space(2.0);
}

/// A sentence in the dialog's quieter text.
fn note(app: &App, ui: &mut egui::Ui, text: impl Into<String>) {
    theme::paragraph(ui, text, theme::regular(13.0), app.palette.secondary);
}

/// A filled frame around a text field, with its focus outline.
fn field(
    app: &App,
    ui: &mut egui::Ui,
    contents: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let field = Frame::new()
        .fill(app.palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, contents);
    theme::focus_outline(
        ui,
        field.inner.id,
        field.response.rect,
        f32::from(theme::RADIUS),
    );
    theme::reveal_focus_in(ui, &field.inner);
    field.inner
}

fn create(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    let Some(draft) = app.community_admin.draft.clone() else {
        app.actions.push(Action::CloseDialog);
        return;
    };
    new_group::body(ui, "create-community", |ui, _| {
        dialogs::title(ui, app, &gettext(locale, "New community"));
        ui.vertical_centered(|ui| {
            widgets::avatar(
                ui,
                &palette,
                draft.subject(),
                PREVIEW_ID,
                96.0,
                draft.picture.as_deref(),
            );
        });
        ui.add_space(2.0);
        photo_buttons(app, ui, draft.picture.is_some(), !draft.creating);
        ui.add_space(8.0);
        name_field(app, ui, &draft);
        ui.add_space(6.0);
        description_field(app, ui, &draft);
        ui.add_space(8.0);
        note(
            app,
            ui,
            gettext(
                locale,
                "WhatsApp adds an Announcements group. You can link or create other groups after the community exists.",
            ),
        );
        if draft.unsure && !draft.creating {
            ui.add_space(6.0);
            theme::paragraph(
                ui,
                CreateFailure::Unknown.message(locale),
                theme::medium(13.0),
                palette.danger,
            );
        }
    });
    ui.add_space(12.0);
    let ready = app
        .community_admin
        .draft
        .as_ref()
        .is_some_and(|draft| draft.can_create());
    ui.horizontal(|ui| {
        if draft.creating {
            theme::spinner(ui, 16.0, palette.accent);
            theme::text(
                ui,
                gettext(locale, "Creating the community…"),
                theme::regular(12.5),
                palette.secondary,
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if draft.unsure {
                gettext(locale, "Create again")
            } else {
                gettext(locale, "Create")
            };
            let missing = draft
                .problem()
                .unwrap_or(CreateFailure::Busy)
                .message(locale);
            let clicked = ui
                .add_enabled_ui(ready, |ui| {
                    theme::pill_button(ui, &palette, &label, true).on_disabled_hover_text(missing)
                })
                .inner
                .clicked();
            if clicked && ready {
                push(app, Act::Create);
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Close"), false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        });
    });
}

fn photo_buttons(app: &mut App, ui: &mut egui::Ui, has_picture: bool, enabled: bool) {
    let palette = app.palette;
    let locale = app.locale;
    let pick = if has_picture {
        gettext(locale, "Change photo")
    } else {
        gettext(locale, "Add community photo")
    };
    let remove = gettext(locale, "Remove photo");
    let mut row = theme::soft_button_width(ui, &pick, true);
    if has_picture {
        row += ui.spacing().item_spacing.x + theme::soft_button_width(ui, &remove, true);
    }
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - row) / 2.0).max(0.0));
        ui.add_enabled_ui(enabled, |ui| {
            if theme::soft_button(ui, &palette, Some(Icon::Image), &pick, false).clicked() {
                push(app, Act::PickPicture);
            }
            if has_picture
                && theme::soft_button(ui, &palette, Some(Icon::Trash), &remove, false).clicked()
            {
                push(app, Act::RemovePicture);
            }
        });
    });
}

fn name_field(app: &mut App, ui: &mut egui::Ui, draft: &crate::community_admin::Draft) {
    let palette = app.palette;
    let hint = gettext(app.locale, "Community name (required)");
    let format = egui::TextFormat::simple(theme::regular(16.0), palette.text);
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _: f32| {
        crate::bidi::layout_field(ui, text.as_str(), &format)
    };
    let mut name = draft.name.clone();
    let align = if crate::bidi::base_rtl(&name) {
        Align::RIGHT
    } else {
        Align::LEFT
    };
    let typed = name.chars().count();
    let response = field(app, ui, |ui| {
        ui.horizontal(|ui| {
            let counter = widgets::line(
                ui,
                &format!("{typed}/{GROUP_NAME_LIMIT}"),
                theme::regular(12.0),
                palette.dim,
                80.0,
                1,
            );
            let width = (ui.available_width() - counter.size().x - 8.0).max(40.0);
            let response = ui.add_enabled(
                !draft.creating,
                egui::TextEdit::singleline(&mut name)
                    .id(name_field_id())
                    .hint_text(
                        egui::RichText::new(hint.as_ref())
                            .color(palette.dim)
                            .font(theme::regular(16.0)),
                    )
                    .font(theme::regular(16.0))
                    .text_color(palette.text)
                    .frame(Frame::NONE)
                    .char_limit(GROUP_NAME_LIMIT)
                    .desired_width(width)
                    .align(egui::Align2([align, egui::Align::TOP]))
                    .layouter(&mut layouter),
            );
            let (spot, _) = ui.allocate_exact_size(counter.size(), Sense::hover());
            counter.paint(ui, spot.min, palette.dim);
            response
        })
        .inner
    });
    if !draft.creating && ui.memory(|memory| memory.focused().is_none()) {
        response.request_focus();
    }
    if let Some(edited) = app.community_admin.draft.as_mut() {
        edited.name = name;
    }
}

fn description_field(app: &mut App, ui: &mut egui::Ui, draft: &crate::community_admin::Draft) {
    let palette = app.palette;
    let hint = gettext(app.locale, "Community description (optional)");
    let mut description = draft.description.clone();
    field(app, ui, |ui| {
        ui.add_enabled(
            !draft.creating,
            egui::TextEdit::multiline(&mut description)
                .id(description_field_id())
                .hint_text(
                    egui::RichText::new(hint.as_ref())
                        .color(palette.dim)
                        .font(theme::regular(13.5)),
                )
                .font(theme::regular(13.5))
                .text_color(palette.text)
                .frame(Frame::NONE)
                .char_limit(GROUP_DESCRIPTION_LIMIT)
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        )
    });
    if let Some(edited) = app.community_admin.draft.as_mut() {
        edited.description = description;
    }
}

fn manage(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let Some(community) = app.community(id).cloned() else {
        dialogs::title(ui, app, &gettext(locale, "Manage community"));
        note(
            app,
            ui,
            gettext(
                locale,
                "This community is not in the list any more. It may have been deactivated.",
            ),
        );
        return;
    };
    let loading = app.community_admin.loading(id).cloned();
    let asked = matches!(loading, None | Some(Loading::Asked));
    let changing = app.community_admin.changing.contains_key(id);
    new_group::body(ui, "manage-community", |ui, _| {
        dialogs::title(
            ui,
            app,
            &gettext(locale, "Manage {community}").replace("{community}", &community.name),
        );
        if changing {
            ui.horizontal(|ui| {
                theme::spinner(ui, 16.0, palette.accent);
                theme::text(
                    ui,
                    gettext(locale, "Waiting for WhatsApp…"),
                    theme::regular(13.0),
                    palette.secondary,
                );
            });
        }
        report(app, ui, id);
        if !app.community_admin.manages(id) {
            if asked {
                theme::spinner(ui, 18.0, palette.accent);
            } else if let Some(Loading::Failed(failure)) = loading {
                failed(app, ui, id, &failure.message(locale));
            } else {
                note(
                    app,
                    ui,
                    gettext(
                        locale,
                        "Only the community's admins can create or link groups, remove members or deactivate it. You are a member.",
                    ),
                );
            }
            return;
        }
        groups(app, ui, &community, changing);
        section(app, ui, &gettext(locale, "Members"));
        match loading {
            Some(Loading::Known(details)) => match details.members {
                Some(members) => member_list(app, ui, id, &members, changing),
                None => failed(
                    app,
                    ui,
                    id,
                    &gettext(locale, "WhatsApp did not send the community's members."),
                ),
            },
            Some(Loading::Failed(failure)) => failed(app, ui, id, &failure.message(locale)),
            None | Some(Loading::Asked) => {
                theme::spinner(ui, 18.0, palette.accent);
            }
        }
        ui.add_space(12.0);
        note(
            app,
            ui,
            gettext(
                locale,
                "Deactivating deletes the community and unlinks its groups. It cannot be undone.",
            ),
        );
        ui.add_space(4.0);
        ui.add_enabled_ui(!changing, |ui| {
            if dialogs::danger_button(ui, app, &gettext(locale, "Deactivate community")).clicked() {
                push(app, Act::Ask(id.to_owned(), Change::Deactivate));
            }
        });
    });
}

/// Why the members are missing, with a way to read them again.
fn failed(app: &mut App, ui: &mut egui::Ui, id: &str, why: &str) {
    let palette = app.palette;
    note(app, ui, why);
    ui.add_space(4.0);
    if theme::soft_button(
        ui,
        &palette,
        Some(Icon::Refresh),
        &gettext(app.locale, "Try again"),
        false,
    )
    .clicked()
    {
        push(app, Act::Reload(id.to_owned()));
    }
}

/// What came of the last change, one line for each target. Shown when it
/// did not all go through; a full success only needs its toast.
fn report(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let locale = app.locale;
    let palette = app.palette;
    let Some(report) = app
        .community_admin
        .report
        .clone()
        .filter(|report| report.community == id)
    else {
        return;
    };
    if report
        .outcomes
        .iter()
        .all(|(_, outcome)| *outcome == Outcome::Done)
    {
        return;
    }
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            theme::text(
                ui,
                gettext(locale, "Not everything went through"),
                theme::semibold(13.5),
                palette.text,
            );
            for (target, outcome) in &report.outcomes {
                // A chat locked since then is not named.
                let Some(name) = app.community_target_name(id, &report.change, target) else {
                    continue;
                };
                let color = if *outcome == Outcome::Done {
                    palette.secondary
                } else {
                    palette.danger
                };
                theme::text(ui, name, theme::medium(13.0), palette.text);
                theme::paragraph(
                    ui,
                    report.change.outcome_message(locale, *outcome),
                    theme::regular(12.5),
                    color,
                );
            }
            ui.add_space(2.0);
            if theme::soft_button(ui, &palette, None, &gettext(locale, "Dismiss"), false).clicked()
            {
                push(app, Act::DismissReport);
            }
        });
}

/// One row of a list: a picture, a name with what is said under it, and a
/// button at the right. Returns whether the button was clicked.
fn row(
    app: &mut App,
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    detail: Option<&str>,
    button: Option<(&str, bool)>,
) -> bool {
    let palette = app.palette;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let avatar = Rect::from_center_size(
        pos2(rect.left() + 23.0, rect.center().y),
        egui::Vec2::splat(38.0),
    );
    let picture = app.avatar(id);
    widgets::paint_avatar(ui, &palette, avatar, name, id, picture.as_deref());
    let mut right = rect.right() - 6.0;
    let mut clicked = false;
    if let Some((label, enabled)) = button {
        let area = Rect::from_min_max(
            pos2(rect.center().x, rect.top()),
            pos2(right, rect.bottom()),
        );
        // Keyed by who the row is for: the keyboard's place follows them.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("community-row", id))
                .max_rect(area)
                .layout(Layout::right_to_left(Align::Center)),
        );
        let response = child
            .add_enabled_ui(enabled, |ui| {
                theme::soft_button(ui, &palette, None, label, false)
            })
            .inner;
        theme::reveal_focus(&response);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, format!("{label} {name}"))
        });
        right = response.rect.left() - 8.0;
        clicked = response.clicked();
    }
    let left = rect.left() + 50.0;
    let width = (right - left).max(0.0);
    let line = widgets::line(ui, name, theme::medium(14.5), palette.text, width, 1);
    match detail {
        Some(detail) => {
            let detail = widgets::line(ui, detail, theme::regular(12.5), palette.dim, width, 1);
            line.paint(ui, pos2(left, rect.top() + 8.0), palette.text);
            detail.paint(ui, pos2(left, rect.top() + 29.0), palette.dim);
        }
        None => line.paint(
            ui,
            pos2(left, rect.center().y - line.size().y / 2.0),
            palette.text,
        ),
    }
    clicked
}

fn groups(app: &mut App, ui: &mut egui::Ui, community: &CommunityInfo, changing: bool) {
    let palette = app.palette;
    let locale = app.locale;
    section(app, ui, &gettext(locale, "Groups"));
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!changing, |ui| {
            let new = gettext(locale, "New group");
            if theme::soft_button(ui, &palette, Some(Icon::Plus), &new, false).clicked() {
                push(app, Act::NewGroup(community.id.clone()));
            }
            let link = gettext(locale, "Link groups");
            if theme::soft_button(ui, &palette, Some(Icon::Users), &link, false).clicked() {
                push(app, Act::ChooseGroups(community.id.clone()));
            }
        });
    });
    let groups: Vec<_> = communities::visible_subgroups(app, community)
        .into_iter()
        .cloned()
        .collect();
    let unlink = pgettext(locale, "community group", "Unlink");
    egui::ScrollArea::vertical()
        .id_salt("managed-community-groups")
        .max_height(LIST_HEIGHT)
        .min_scrolled_height(ROW_HEIGHT)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_HEIGHT, groups.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for group in &groups[range] {
                let detail = if group.is_default_sub_group {
                    Some(gettext(locale, "Announcements").into_owned())
                } else {
                    group
                        .participant_count
                        .map(|count| communities::members_count_label(locale, count as usize))
                };
                let button = (!group.is_default_sub_group).then_some((unlink.as_ref(), !changing));
                if row(app, ui, &group.id, &group.name, detail.as_deref(), button) {
                    push(
                        app,
                        Act::Ask(community.id.clone(), Change::Unlink(group.id.clone())),
                    );
                }
            }
        });
}

fn member_list(app: &mut App, ui: &mut egui::Ui, id: &str, members: &[Member], changing: bool) {
    let palette = app.palette;
    let locale = app.locale;
    note(
        app,
        ui,
        communities::members_count_label(locale, members.len()),
    );
    let width = ui.available_width();
    let search = widgets::search_field(
        ui,
        locale,
        &palette,
        egui::Id::unique("community-member-search"),
        &mut app.community_admin.search,
        &gettext(locale, "Search members"),
        width,
    );
    theme::reveal_focus_in(ui, &search);
    let needle = crate::util::search_key(app.community_admin.search.trim());
    let mut shown: Vec<(&Member, String)> = members
        .iter()
        .map(|member| {
            let name = if member.me {
                gettext(locale, "You").into_owned()
            } else {
                app.display_name(&member.id)
            };
            (member, name)
        })
        .filter(|(_, name)| needle.is_empty() || app.name_matches(name, &needle))
        .collect();
    // Who runs it first, then by name.
    shown
        .sort_by_cached_key(|(member, name)| (std::cmp::Reverse(member.role), name.to_lowercase()));
    let remove = gettext(locale, "Remove");
    ui.add_space(2.0);
    egui::ScrollArea::vertical()
        .id_salt("managed-community-members")
        .max_height(LIST_HEIGHT)
        .min_scrolled_height(ROW_HEIGHT)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_HEIGHT, shown.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (member, name) in &shown[range] {
                let detail = member.role.label(locale);
                let button = member.removable().then_some((remove.as_ref(), !changing));
                if row(app, ui, &member.id, name, detail.as_deref(), button) {
                    push(
                        app,
                        Act::Ask(id.to_owned(), Change::Remove(member.id.clone())),
                    );
                }
            }
        });
    if shown.is_empty() {
        note(app, ui, gettext(locale, "No matching members"));
    }
}

fn link(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let palette = app.palette;
    let locale = app.locale;
    let picked = app.community_admin.picked.clone();
    new_group::body(ui, "link-community-groups", |ui, height| {
        let top = ui.cursor().top();
        dialogs::title(ui, app, &gettext(locale, "Link groups"));
        note(
            app,
            ui,
            gettext(
                locale,
                "Only groups you are an admin of, and that are in no community, can be linked. Their members join the community.",
            ),
        );
        ui.add_space(4.0);
        let width = ui.available_width();
        let search = widgets::search_field(
            ui,
            locale,
            &palette,
            egui::Id::unique("community-group-search"),
            &mut app.community_admin.search,
            &gettext(locale, "Search groups"),
            width,
        );
        if ui.memory(|memory| memory.focused().is_none()) {
            search.request_focus();
        }
        theme::reveal_focus_in(ui, &search);
        ui.add_space(4.0);
        let needle = crate::util::search_key(app.community_admin.search.trim());
        let groups = app.linkable_groups(&needle);
        let max_height = (height - (ui.cursor().top() - top)).clamp(ROW_HEIGHT, 420.0);
        egui::ScrollArea::vertical()
            .id_salt("linkable-groups")
            .max_height(max_height)
            .min_scrolled_height(0.0)
            .auto_shrink([false, true])
            .show_rows(ui, ROW_HEIGHT, groups.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (group, name) in &groups[range] {
                    choice(app, ui, group, name, picked.contains(group));
                }
            });
        if groups.is_empty() {
            ui.add_space(8.0);
            note(app, ui, gettext(locale, "No groups to link"));
        }
    });
    ui.add_space(8.0);
    let ready = !picked.is_empty()
        && app.community_admin.manages(id)
        && !app.community_admin.changing.contains_key(id);
    ui.horizontal(|ui| {
        theme::text(
            ui,
            ngettext(
                locale,
                "{count} selected",
                "{count} selected",
                picked.len() as u32,
            )
            .replace("{count}", &picked.len().to_string()),
            theme::regular(13.5),
            palette.secondary,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let clicked = ui
                .add_enabled_ui(ready, |ui| {
                    theme::pill_button(ui, &palette, &gettext(locale, "Link"), true)
                })
                .inner
                .clicked();
            if clicked && ready {
                push(app, Act::Apply(id.to_owned(), Change::Link(picked.clone())));
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Back"), false).clicked() {
                push(app, Act::Manage(id.to_owned()));
            }
        });
    });
}

/// One group with its check box. The row and the box both pick.
fn choice(app: &mut App, ui: &mut egui::Ui, id: &str, name: &str, picked: bool) {
    let palette = app.palette;
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW_HEIGHT));
    let response = ui.interact(
        rect,
        ui.scope_id().with(("community-choice", id)),
        Sense::click(),
    );
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), picked, name)
    });
    if response.hovered() || picked {
        widgets::dialog_row_highlight(ui, rect, palette.surface_hover);
    }
    let check = Rect::from_center_size(
        pos2(rect.right() - 18.0, rect.center().y),
        egui::Vec2::splat(20.0),
    );
    let toggled = widgets::round_check(ui, &palette, check, id, picked, true, name);
    let avatar = Rect::from_center_size(
        pos2(rect.left() + 23.0, rect.center().y),
        egui::Vec2::splat(38.0),
    );
    let picture = app.avatar(id);
    widgets::paint_avatar(ui, &palette, avatar, name, id, picture.as_deref());
    let line = widgets::line(
        ui,
        name,
        theme::medium(14.5),
        palette.text,
        rect.width() - 90.0,
        1,
    );
    line.paint(
        ui,
        pos2(rect.left() + 50.0, rect.center().y - line.size().y / 2.0),
        palette.text,
    );
    if response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
        || toggled
    {
        push(app, Act::ToggleGroup(id.to_owned()));
    }
}

/// The question before a change that takes something away: what happens, to
/// whom, and what stays.
fn confirm(app: &mut App, ui: &mut egui::Ui, id: &str, change: &Change) {
    let palette = app.palette;
    let locale = app.locale;
    let community = app
        .community(id)
        .cloned()
        .filter(|_| app.community_admin.manages(id));
    let target = change
        .targets(id)
        .first()
        .and_then(|target| app.community_target_name(id, change, target));
    let (Some(community), Some(target)) = (community, target) else {
        // Not ours to run any more, or a chat locked meanwhile.
        push(app, Act::Manage(id.to_owned()));
        return;
    };
    let (question, button) = match change {
        Change::Unlink(_) => (
            gettext(locale, "Unlink this group?"),
            pgettext(locale, "community group", "Unlink"),
        ),
        Change::Remove(_) => (
            gettext(locale, "Remove from the community?"),
            gettext(locale, "Remove"),
        ),
        Change::Deactivate => (
            gettext(locale, "Deactivate this community?"),
            gettext(locale, "Deactivate"),
        ),
        // Linking takes nothing away and is chosen in its own dialog.
        Change::Link(_) => {
            push(app, Act::Manage(id.to_owned()));
            return;
        }
    };
    new_group::body(ui, "confirm-community-change", |ui, _| {
        dialogs::title(ui, app, &question);
        let mut say = |text: String| {
            theme::paragraph(ui, text, theme::regular(13.5), palette.text);
            ui.add_space(4.0);
        };
        match change {
            Change::Unlink(_) => say(gettext(
                locale,
                "{group} will no longer be part of {community}. The group keeps its members and messages, and nobody is removed from the community. You can link it again later.",
            )
            .replace("{group}", &target)
            .replace("{community}", &community.name)),
            Change::Remove(_) => say(gettext(
                locale,
                "{name} will be removed from {community} and from all of its groups. They can only return if they are invited or added again.",
            )
            .replace("{name}", &target)
            .replace("{community}", &community.name)),
            Change::Deactivate => {
                say(gettext(
                    locale,
                    "{community} will be deleted for everyone in it, along with its Announcements group.",
                )
                .replace("{community}", &community.name));
                if let Some(count) = community.participant_count {
                    say(communities::members_count_label(locale, count as usize));
                }
                let groups: Vec<&str> = communities::visible_subgroups(app, &community)
                    .into_iter()
                    .filter(|group| !group.is_default_sub_group)
                    .map(|group| group.name.as_str())
                    .collect();
                if !groups.is_empty() {
                    say(gettext(
                        locale,
                        "These groups are unlinked, and keep their members and messages: {groups}.",
                    )
                    .replace("{groups}", &groups.join(", ")));
                }
                theme::paragraph(
                    ui,
                    gettext(locale, "This cannot be undone."),
                    theme::semibold(13.5),
                    palette.danger,
                );
            }
            Change::Link(_) => {}
        }
    });
    ui.add_space(10.0);
    let ready = !app.community_admin.changing.contains_key(id);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let clicked = ui
                .add_enabled_ui(ready, |ui| dialogs::danger_button(ui, app, &button))
                .inner
                .clicked();
            if clicked && ready {
                push(app, Act::Apply(id.to_owned(), change.clone()));
            }
            if theme::pill_button(ui, &palette, &gettext(locale, "Cancel"), false).clicked() {
                push(app, Act::Manage(id.to_owned()));
            }
        });
    });
}
