//! Creating a community and managing one, from the window's side: what the
//! dialogs' [`Act`]s do, and what the worker's [`Answer`]s change. What it
//! draws is in `ui::community_admin`.
//!
//! A change goes out once per confirmed click, and only one at a time for
//! each community. Nothing here sends a change again after an answer.

use super::*;
use crate::community_admin::{
    Act, Answer, Change, CreateFailure, Created, Draft, Failure, Loading, Outcome, Outcomes,
    Report, Request, Role, View, linkable,
};
use crate::i18n::gettext;

impl App {
    fn show_community_dialog(&mut self, view: View, ctx: &egui::Context) {
        self.apply(Action::ShowDialog(Dialog::Community(view)), ctx);
    }

    pub(super) fn community_act(&mut self, act: Act, ctx: &egui::Context) {
        match act {
            Act::OpenCreate => {
                // One in flight, or one that may exist already, shows again
                // rather than an empty form.
                self.community_admin.draft.get_or_insert_default();
                self.show_community_dialog(View::Create, ctx);
            }
            Act::PickPicture => {
                if self
                    .community_admin
                    .draft
                    .as_ref()
                    .is_some_and(|draft| !draft.creating)
                {
                    self.backend.send(Command::PickNewGroupPicture);
                }
            }
            Act::RemovePicture => {
                if let Some(draft) = self.community_admin.draft.as_mut()
                    && !draft.creating
                {
                    draft.picture = None;
                }
            }
            Act::Create => self.create_community(),
            Act::Manage(community) => {
                if !matches!(
                    self.community_admin.loading(&community),
                    Some(Loading::Known(_) | Loading::Asked)
                ) {
                    self.load_community(&community);
                }
                self.show_community_dialog(View::Manage(community), ctx);
            }
            Act::Reload(community) => self.load_community(&community),
            Act::NewGroup(community) => {
                if self.community_admin.manages(&community) {
                    self.show_community_dialog(View::NewGroup(community.clone()), ctx);
                    self.new_chat_search.clear();
                    self.new_group = Some(crate::new_group::Draft::inside(community));
                }
            }
            Act::ChooseGroups(community) => {
                if self.community_admin.manages(&community) {
                    self.community_admin.picked.clear();
                    self.community_admin.search.clear();
                    self.show_community_dialog(View::Link(community), ctx);
                }
            }
            Act::ToggleGroup(id) => {
                let offered = self
                    .chat(&id)
                    .is_some_and(|chat| linkable(chat, &self.communities));
                let picked = &mut self.community_admin.picked;
                if let Some(place) = picked.iter().position(|known| *known == id) {
                    picked.remove(place);
                } else if offered {
                    picked.push(id);
                }
            }
            Act::Ask(community, change) => {
                self.show_community_dialog(View::Confirm { community, change }, ctx);
            }
            Act::Apply(community, change) => {
                self.change_community(&community, change);
                self.show_community_dialog(View::Manage(community), ctx);
            }
            Act::DismissReport => self.community_admin.report = None,
        }
    }

    /// Asks WhatsApp for our role in a community just opened, when it is not
    /// known, so that who runs it is offered to manage it.
    pub(super) fn learn_community_role(&mut self, community: &str) {
        if self.is_connected() && !self.community_admin.roles.contains_key(community) {
            self.backend
                .send(Command::Community(Request::Load(community.to_owned())));
        }
    }

    fn load_community(&mut self, community: &str) {
        let loading = if self.is_connected() {
            self.backend
                .send(Command::Community(Request::Load(community.to_owned())));
            Loading::Asked
        } else {
            Loading::Failed(Failure::Offline)
        };
        self.community_admin.open = Some((community.to_owned(), loading));
    }

    fn create_community(&mut self) {
        let connected = self.is_connected();
        let Some(draft) = self.community_admin.draft.as_mut() else {
            return;
        };
        if draft.creating {
            return;
        }
        let problem = draft
            .problem()
            .or((!connected).then_some(CreateFailure::Offline));
        if let Some(problem) = problem {
            let said = problem.message(self.locale);
            self.toast_error(said);
            return;
        }
        draft.creating = true;
        let Draft {
            name,
            description,
            picture,
            ..
        } = draft.clone();
        let state = &mut self.community_admin;
        state.sequence = state.sequence.wrapping_add(1);
        let request = state.sequence;
        state.request = Some(request);
        self.backend.send(Command::Community(Request::Create {
            request,
            name,
            description,
            picture,
        }));
    }

    fn change_community(&mut self, community: &str, mut change: Change) {
        if !self.community_admin.manages(community)
            || self.community_admin.changing.contains_key(community)
        {
            return;
        }
        if let Change::Link(groups) = &mut change {
            // A group locked, left or linked since it was picked goes nowhere.
            groups.retain(|id| {
                self.chat(id)
                    .is_some_and(|chat| linkable(chat, &self.communities))
            });
            if groups.is_empty() {
                return;
            }
        }
        if !self.is_connected() {
            let said = Failure::Offline.message(self.locale);
            self.toast_error(said);
            return;
        }
        let state = &mut self.community_admin;
        state.report = None;
        state.picked.clear();
        state.search.clear();
        state.changing.insert(community.to_owned(), change.clone());
        self.backend.send(Command::Community(Request::Change {
            community: community.to_owned(),
            change,
        }));
    }

    pub(super) fn community_answered(&mut self, answer: Answer, live: bool) {
        match answer {
            // A community it leaves out keeps what was known: one just made
            // may not be in WhatsApp's list yet.
            Answer::Roles(roles) => self.community_admin.roles.extend(roles),
            Answer::Loaded { community, result } => {
                if let Ok(details) = &result {
                    self.community_admin
                        .roles
                        .insert(community.clone(), details.role);
                }
                if let Some((open, loading)) = self.community_admin.open.as_mut()
                    && *open == community
                {
                    match result {
                        Ok(details) => *loading = Loading::Known(details),
                        // What was known stays when it cannot be read again.
                        Err(failure) if *loading == Loading::Asked => {
                            *loading = Loading::Failed(failure);
                        }
                        Err(_) => {}
                    }
                }
            }
            Answer::Created { request, result } => self.community_created(request, result, live),
            Answer::Changed {
                community,
                change,
                outcomes,
            } => self.community_changed(community, change, outcomes, live),
        }
    }

    fn community_created(
        &mut self,
        request: u64,
        result: Result<Created, CreateFailure>,
        live: bool,
    ) {
        if self.community_admin.request != Some(request) {
            return;
        }
        self.community_admin.request = None;
        match result {
            Ok(created) => {
                self.community_admin.draft = None;
                self.community_admin
                    .roles
                    .insert(created.community.clone(), Role::Owner);
                if !live {
                    return;
                }
                // It opens for whoever waited; someone who went on to do
                // something else is only told.
                if self.dialog == Some(Dialog::Community(View::Create)) {
                    self.dialog = None;
                    self.actions.push(Action::OpenCommunity(created.community));
                }
                self.toast(gettext(self.locale, "Community created.").into_owned());
                let missing = match (created.description_saved, created.picture_saved) {
                    (true, true) => return,
                    (false, true) => gettext(
                        self.locale,
                        "WhatsApp did not confirm the community's description.",
                    ),
                    (true, false) => gettext(
                        self.locale,
                        "WhatsApp did not confirm the community's photo.",
                    ),
                    (false, false) => gettext(
                        self.locale,
                        "WhatsApp did not confirm the community's description and photo.",
                    ),
                };
                self.toast_error(missing.into_owned());
            }
            Err(failure) => {
                if let Some(draft) = self.community_admin.draft.as_mut() {
                    draft.creating = false;
                    draft.unsure |= failure == CreateFailure::Unknown;
                }
                if live {
                    let said = failure.message(self.locale);
                    self.toast_error(said);
                }
            }
        }
    }

    fn community_changed(
        &mut self,
        community: ChatId,
        change: Change,
        outcomes: Outcomes,
        live: bool,
    ) {
        self.community_admin.changing.remove(&community);
        let done = outcomes
            .iter()
            .all(|(_, outcome)| *outcome == Outcome::Done);
        if done && change == Change::Deactivate {
            self.community_admin.roles.remove(&community);
            if live
                && let Some(Dialog::Community(
                    View::Manage(open)
                    | View::NewGroup(open)
                    | View::Link(open)
                    | View::Confirm {
                        community: open, ..
                    },
                )) = &self.dialog
                && *open == community
            {
                self.dialog = None;
                self.new_group = None;
                self.community_admin.close();
            }
        }
        if live {
            let watching = self.dialog == Some(Dialog::Community(View::Manage(community.clone())));
            if done {
                let said = change.done_message(self.locale);
                self.toast(said);
            } else if !watching {
                let said = gettext(
                    self.locale,
                    "Not every change to the community went through. Open Manage to see which.",
                );
                self.toast_error(said.into_owned());
            }
        }
        if let Some((open, loading)) = self.community_admin.open.as_mut()
            && *open == community
        {
            if let (Change::Remove(_), Loading::Known(details)) = (&change, loading)
                && let Some(members) = details.members.as_mut()
            {
                members.retain(|member| !outcomes.contains(&(member.id.clone(), Outcome::Done)));
            }
            // The members and our role as they are now. A read, never the
            // change again.
            if self.is_connected() {
                self.backend
                    .send(Command::Community(Request::Load(community.clone())));
            }
        }
        if !(done && change == Change::Deactivate) {
            self.community_admin.report = Some(Report {
                community,
                change,
                outcomes,
            });
        }
    }

    /// The groups Link groups offers, by name: ours to run, in no community
    /// and not locked, matching `needle` (a `search_key`).
    pub(crate) fn linkable_groups(&self, needle: &str) -> Vec<(ChatId, String)> {
        let mut groups: Vec<(ChatId, String)> = self
            .chats
            .iter()
            .filter(|chat| linkable(chat, &self.communities))
            .map(|chat| (chat.id.clone(), self.chat_title(chat)))
            .filter(|(_, name)| needle.is_empty() || self.name_matches(name, needle))
            .collect();
        groups.sort_by_cached_key(|(_, name)| name.to_lowercase());
        groups
    }

    /// What a change's target is called, or `None` for a locked chat, which
    /// must not be named.
    pub(crate) fn community_target_name(
        &self,
        community: &str,
        change: &Change,
        target: &str,
    ) -> Option<String> {
        if matches!(change, Change::Remove(_)) {
            return Some(self.display_name(target));
        }
        if matches!(change, Change::Deactivate) {
            return self.community(community).map(|known| known.name.clone());
        }
        match self.chat(target) {
            Some(chat) if chat.locked => None,
            Some(chat) => Some(self.chat_title(chat)),
            None => self
                .communities
                .iter()
                .flat_map(|known| &known.subgroups)
                .find(|group| group.id == target)
                .map(|group| group.name.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::LinkStatus;
    use crate::community_admin::{Details, Member};
    use crate::model::{CommunityInfo, CommunitySubgroup};

    const TOWN: &str = "120363000000000001@g.us";
    const CLUB: &str = "120363000000000002@g.us";
    const CHOIR: &str = "120363000000000003@g.us";
    const SECRET: &str = "120363000000000004@g.us";
    const ADA: &str = "15550000001@s.whatsapp.net";

    /// A connected app whose account runs Town, with Club in it, and runs
    /// Choir and a locked group outside of it.
    fn town_app() -> (
        App,
        tokio::sync::mpsc::UnboundedReceiver<Command>,
        egui::Context,
        tempfile::TempDir,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let (mut app, _events) = App::headless(
            crate::paths::AppDirs::under(directory.path()),
            Settings::default(),
        );
        let (backend, commands) = Backend::recording();
        app.backend = backend;
        app.link = LinkStatus::Connected;
        app.communities = vec![CommunityInfo {
            id: TOWN.into(),
            name: "Town".into(),
            description: None,
            participant_count: Some(3),
            subgroups: vec![CommunitySubgroup {
                id: CLUB.into(),
                name: "Club".into(),
                participant_count: None,
                is_default_sub_group: false,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        }];
        for (id, name) in [(CLUB, "Club"), (CHOIR, "Choir"), (SECRET, "Secret")] {
            let mut chat = Chat::new(id.into(), name.into());
            chat.admin = true;
            chat.locked = id == SECRET;
            app.chats.push(chat);
        }
        app.community_admin.roles.insert(TOWN.into(), Role::Admin);
        (app, commands, egui::Context::default(), directory)
    }

    fn requests(commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) -> Vec<Request> {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|command| match command {
                Command::Community(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn answer(app: &mut App, answer: Answer) {
        app.apply_backend_event(Event::CommunityAdmin(answer), true);
    }

    #[test]
    fn a_second_click_or_a_reopened_dialog_never_creates_twice() {
        let (mut app, mut commands, ctx, _directory) = town_app();
        app.apply(Action::Community(Act::OpenCreate), &ctx);
        app.apply(Action::Community(Act::Create), &ctx);
        assert!(requests(&mut commands).is_empty(), "not without a name");
        app.community_admin.draft.as_mut().unwrap().name = " Allotments ".into();
        app.apply(Action::Community(Act::Create), &ctx);
        app.apply(Action::Community(Act::Create), &ctx);
        app.apply(Action::CloseDialog, &ctx);
        app.apply(Action::Community(Act::OpenCreate), &ctx);
        app.apply(Action::Community(Act::Create), &ctx);
        let sent = requests(&mut commands);
        let [Request::Create { request, .. }] = sent[..] else {
            panic!("sent once: {sent:?}");
        };

        // Nobody knows whether it exists: the form says so and waits.
        answer(
            &mut app,
            Answer::Created {
                request,
                result: Err(CreateFailure::Unknown),
            },
        );
        let draft = app.community_admin.draft.as_ref().unwrap();
        assert!(!draft.creating && draft.unsure);
        assert!(
            requests(&mut commands).is_empty(),
            "an unknown result is not sent again"
        );
        app.apply(Action::CloseDialog, &ctx);
        app.apply(Action::Community(Act::OpenCreate), &ctx);
        assert!(app.community_admin.draft.as_ref().unwrap().unsure);

        // The person may still decide to.
        app.apply(Action::Community(Act::Create), &ctx);
        let sent = requests(&mut commands);
        let [Request::Create { request, .. }] = sent[..] else {
            panic!("{sent:?}");
        };
        answer(
            &mut app,
            Answer::Created {
                request,
                result: Ok(Created {
                    community: "120363000000000077@g.us".into(),
                    name: "Allotments".into(),
                    description: None,
                    description_saved: true,
                    picture_saved: false,
                }),
            },
        );
        assert_eq!(app.dialog, None);
        assert!(app.community_admin.draft.is_none());
        assert!(app.community_admin.manages("120363000000000077@g.us"));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.contains("photo")),
            "what was not saved is said"
        );
    }

    /// Someone who closed the dialog and went elsewhere is not moved.
    #[test]
    fn a_community_made_after_the_dialog_closed_opens_nothing() {
        let (mut app, mut commands, ctx, _directory) = town_app();
        app.apply(Action::Community(Act::OpenCreate), &ctx);
        app.community_admin.draft.as_mut().unwrap().name = "Allotments".into();
        app.apply(Action::Community(Act::Create), &ctx);
        app.apply(Action::CloseDialog, &ctx);
        let sent = requests(&mut commands);
        let [Request::Create { request, .. }] = sent[..] else {
            panic!("{sent:?}");
        };
        app.actions.clear();
        answer(
            &mut app,
            Answer::Created {
                request,
                result: Ok(Created {
                    community: "120363000000000077@g.us".into(),
                    name: "Allotments".into(),
                    description: None,
                    description_saved: true,
                    picture_saved: true,
                }),
            },
        );
        assert!(
            !app.actions
                .iter()
                .any(|action| matches!(action, Action::OpenCommunity(_)))
        );
    }

    #[test]
    fn linking_offers_no_locked_chat_and_goes_out_once() {
        let (mut app, mut commands, ctx, _directory) = town_app();
        assert_eq!(
            app.linkable_groups(""),
            [(CHOIR.to_owned(), "Choir".to_owned())]
        );
        app.apply(Action::Community(Act::ChooseGroups(TOWN.into())), &ctx);
        app.apply(Action::Community(Act::ToggleGroup(SECRET.into())), &ctx);
        app.apply(Action::Community(Act::ToggleGroup(CLUB.into())), &ctx);
        assert!(app.community_admin.picked.is_empty());
        app.apply(Action::Community(Act::ToggleGroup(CHOIR.into())), &ctx);
        assert_eq!(app.community_admin.picked, [CHOIR]);
        let link = || {
            Action::Community(Act::Apply(
                TOWN.into(),
                Change::Link(vec![CHOIR.into(), SECRET.into()]),
            ))
        };
        app.apply(link(), &ctx);
        app.apply(link(), &ctx);
        let changes: Vec<_> = requests(&mut commands)
            .into_iter()
            .filter(|request| matches!(request, Request::Change { .. }))
            .collect();
        assert!(
            matches!(
                &changes[..],
                [Request::Change { community, change: Change::Link(groups) }]
                    if community == TOWN && groups == &[CHOIR.to_owned()]
            ),
            "{changes:?}"
        );
        // A chat locked since is not named in the report either.
        assert_eq!(
            app.community_target_name(TOWN, &Change::Link(Vec::new()), SECRET),
            None
        );
    }

    #[test]
    fn members_and_confirmations_send_nothing() {
        let (mut app, mut commands, ctx, _directory) = town_app();
        app.apply(
            Action::Community(Act::Ask(TOWN.into(), Change::Deactivate)),
            &ctx,
        );
        assert_eq!(
            app.dialog,
            Some(Dialog::Community(View::Confirm {
                community: TOWN.into(),
                change: Change::Deactivate
            }))
        );
        assert!(requests(&mut commands).is_empty(), "asking is not doing");

        app.community_admin.roles.insert(TOWN.into(), Role::Member);
        app.apply(
            Action::Community(Act::Apply(TOWN.into(), Change::Deactivate)),
            &ctx,
        );
        app.apply(Action::Community(Act::NewGroup(TOWN.into())), &ctx);
        app.apply(Action::Community(Act::ChooseGroups(TOWN.into())), &ctx);
        assert!(app.new_group.is_none());
        assert!(
            !requests(&mut commands)
                .iter()
                .any(|request| matches!(request, Request::Change { .. }))
        );
    }

    #[test]
    fn a_partial_result_is_reported_and_only_read_again() {
        let (mut app, mut commands, ctx, _directory) = town_app();
        app.apply(Action::Community(Act::Manage(TOWN.into())), &ctx);
        let member = |id: &str, role| Member {
            id: id.into(),
            role,
            me: false,
        };
        answer(
            &mut app,
            Answer::Loaded {
                community: TOWN.into(),
                result: Ok(Details {
                    role: Role::Admin,
                    members: Some(vec![member(ADA, Role::Member)]),
                }),
            },
        );
        let _ = requests(&mut commands);
        let outcomes = vec![
            (CHOIR.to_owned(), Outcome::Unknown),
            (CLUB.to_owned(), Outcome::Failed(Failure::Ineligible)),
        ];
        app.community_admin
            .changing
            .insert(TOWN.into(), Change::Deactivate);
        answer(
            &mut app,
            Answer::Changed {
                community: TOWN.into(),
                change: Change::Link(vec![CHOIR.into(), CLUB.into()]),
                outcomes: outcomes.clone(),
            },
        );
        assert!(app.community_admin.changing.is_empty());
        assert_eq!(
            app.community_admin.report.as_ref().unwrap().outcomes,
            outcomes
        );
        assert!(
            matches!(&requests(&mut commands)[..], [Request::Load(id)] if id == TOWN),
            "only a read follows"
        );

        answer(
            &mut app,
            Answer::Changed {
                community: TOWN.into(),
                change: Change::Remove(ADA.into()),
                outcomes: vec![(ADA.into(), Outcome::Done)],
            },
        );
        assert!(matches!(
            app.community_admin.loading(TOWN),
            Some(Loading::Known(Details { members: Some(members), .. })) if members.is_empty()
        ));

        answer(
            &mut app,
            Answer::Changed {
                community: TOWN.into(),
                change: Change::Deactivate,
                outcomes: vec![(TOWN.into(), Outcome::Done)],
            },
        );
        assert_eq!(app.dialog, None);
        assert!(!app.community_admin.manages(TOWN));
        assert!(app.community_admin.report.is_none());
    }

    /// A group made from the management dialog is asked for in the community.
    #[test]
    fn a_group_made_in_a_community_names_it() {
        let (mut app, mut commands, ctx, _directory) = town_app();
        app.apply(Action::Community(Act::NewGroup(TOWN.into())), &ctx);
        app.apply(Action::ToggleNewGroupMember(ADA.into()), &ctx);
        app.apply(Action::NewGroupNext, &ctx);
        app.new_group.as_mut().unwrap().name = "Tools".into();
        app.apply(Action::CreateGroup, &ctx);
        app.apply(Action::CreateGroup, &ctx);
        assert!(matches!(
            &requests(&mut commands)[..],
            [Request::CreateGroup { community, subject, members, .. }]
                if community == TOWN && subject == "Tools" && members == &[ADA.to_owned()]
        ));
        assert_eq!(
            app.dialog,
            Some(Dialog::Community(View::NewGroup(TOWN.into())))
        );
    }
}
