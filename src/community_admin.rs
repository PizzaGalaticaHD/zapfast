//! Creating a WhatsApp Community and running one: the state behind its
//! dialogs, what the window asks of the worker, and what came of it.
//!
//! The dialogs (`ui::community_admin`) draw from [`State`] and push [`Act`]s.
//! `App` turns those into [`Request`]s, and the worker answers with
//! [`Answer`]s. Every change names its targets and is answered target by
//! target, so a batch WhatsApp only half accepted reads as exactly that. An
//! answer that never came is [`Outcome::Unknown`]: nothing here sends the
//! change again, only the person can.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::i18n::{Locale, gettext, ngettext};
use crate::model::{Chat, ChatId, CommunityInfo, GROUP_DESCRIPTION_LIMIT, GROUP_NAME_LIMIT};

/// What someone is in a community.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    #[default]
    Member,
    Admin,
    /// Who created it, whom nobody can remove.
    Owner,
}

impl Role {
    /// Whether the role may manage the community.
    pub fn manages(self) -> bool {
        self != Self::Member
    }

    /// The word beside a member's name; plain members have none.
    pub fn label(self, locale: Locale) -> Option<String> {
        match self {
            Self::Member => None,
            Self::Admin => Some(gettext(locale, "Community admin").into_owned()),
            Self::Owner => Some(gettext(locale, "Community owner").into_owned()),
        }
    }
}

/// Someone in the community, under their canonical chat id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: ChatId,
    pub role: Role,
    pub me: bool,
}

impl Member {
    /// Whether an administrator may be offered to remove them.
    pub fn removable(&self) -> bool {
        !self.me && self.role != Role::Owner
    }
}

/// What the management dialog shows beside the community's groups.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub role: Role,
    /// Everyone in the community's groups; `None` when WhatsApp did not say.
    pub members: Option<Vec<Member>>,
}

/// Why something did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// There is no link to WhatsApp, so nothing was sent.
    Offline,
    /// We do not run this community (any more).
    NotAdmin,
    /// WhatsApp did not confirm our role, so nothing was sent.
    Unchecked,
    /// A group that cannot be linked: not ours to run, or in a community.
    Ineligible,
    /// The Announcements group, the owner or ourselves.
    Protected,
    RateLimited,
    /// It no longer exists, or is no longer there.
    Gone,
    /// WhatsApp refused it with this code.
    Refused(u32),
    Failed,
}

impl Failure {
    /// The failure a WhatsApp error code stands for.
    pub fn from_code(code: u32) -> Self {
        match code {
            401 | 403 => Self::NotAdmin,
            404 | 410 => Self::Gone,
            429 => Self::RateLimited,
            _ => Self::Refused(code),
        }
    }

    /// A short name for the log.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::NotAdmin => "not an admin",
            Self::Unchecked => "role not confirmed",
            Self::Ineligible => "ineligible group",
            Self::Protected => "protected",
            Self::RateLimited => "rate limited",
            Self::Gone => "gone",
            Self::Refused(_) => "refused",
            Self::Failed => "failed",
        }
    }

    /// What the window says. Literal calls, so xgettext extracts each.
    pub fn message(self, locale: Locale) -> String {
        match self {
            Self::Offline => gettext(locale, "Connect to WhatsApp to manage the community."),
            Self::NotAdmin => gettext(locale, "WhatsApp says you are not allowed to do this."),
            Self::Unchecked => gettext(
                locale,
                "WhatsApp did not confirm that you are an admin, so nothing was changed. Try again.",
            ),
            Self::Ineligible => gettext(
                locale,
                "You must be an admin of the group, and it cannot be in a community already.",
            ),
            Self::Protected => gettext(locale, "This cannot be removed from the community."),
            Self::RateLimited => gettext(locale, "Too many changes at once. Try again later."),
            Self::Gone => gettext(locale, "It is no longer there."),
            Self::Refused(code) => {
                return gettext(locale, "WhatsApp did not accept it (code {code}).")
                    .replace("{code}", &code.to_string());
            }
            Self::Failed => gettext(locale, "Could not change the community."),
        }
        .into_owned()
    }
}

/// What came of a change for one of its targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed(Failure),
    /// It was sent, and neither an answer nor the community's current state
    /// said whether it happened.
    Unknown,
}

/// A change to a community that exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Links groups that exist already.
    Link(Vec<ChatId>),
    /// Takes one group out of the community, without deleting it.
    Unlink(ChatId),
    /// Removes someone from the community and all of its groups.
    Remove(ChatId),
    /// Deletes the community, leaving its groups on their own.
    Deactivate,
}

impl Change {
    /// What the change is about, one outcome each.
    pub fn targets(&self, community: &str) -> Vec<ChatId> {
        match self {
            Self::Link(groups) => groups.clone(),
            Self::Unlink(id) | Self::Remove(id) => vec![id.clone()],
            Self::Deactivate => vec![community.to_owned()],
        }
    }

    /// The same outcome for every target.
    pub fn all(&self, community: &str, outcome: Outcome) -> Outcomes {
        self.targets(community)
            .into_iter()
            .map(|id| (id, outcome))
            .collect()
    }

    /// A short name for the log.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Link(_) => "link groups",
            Self::Unlink(_) => "unlink a group",
            Self::Remove(_) => "remove a member",
            Self::Deactivate => "deactivate",
        }
    }

    /// What the report says of one target.
    pub fn outcome_message(&self, locale: Locale, outcome: Outcome) -> String {
        match outcome {
            Outcome::Done => match self {
                Self::Link(_) => gettext(locale, "Linked to the community."),
                Self::Unlink(_) => gettext(locale, "Unlinked from the community."),
                Self::Remove(_) => gettext(locale, "Removed from the community."),
                Self::Deactivate => gettext(locale, "The community was deactivated."),
            }
            .into_owned(),
            Outcome::Failed(failure) => failure.message(locale),
            Outcome::Unknown => gettext(
                locale,
                "WhatsApp did not confirm this. It was not sent again: check the refreshed list before you try again.",
            )
            .into_owned(),
        }
    }

    /// The toast once every target is done. It names nobody.
    pub fn done_message(&self, locale: Locale) -> String {
        match self {
            Self::Link(groups) => ngettext(
                locale,
                "{count} group linked to the community.",
                "{count} groups linked to the community.",
                groups.len() as u32,
            )
            .replace("{count}", &groups.len().to_string()),
            _ => self.outcome_message(locale, Outcome::Done),
        }
    }
}

/// Each target of a change with what came of it.
pub type Outcomes = Vec<(ChatId, Outcome)>;

/// Why a community was not created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateFailure {
    NoName,
    NameTooLong,
    DescriptionTooLong,
    Offline,
    /// Another one is still being created.
    Busy,
    /// It was sent and nothing said whether it exists.
    Unknown,
    Refused,
    RateLimited,
    NotAccepted,
    Failed,
}

impl CreateFailure {
    pub fn from_code(code: u32) -> Self {
        match code {
            401 | 403 => Self::Refused,
            429 => Self::RateLimited,
            400 | 406 | 409 => Self::NotAccepted,
            _ => Self::Failed,
        }
    }

    /// A short name for the log.
    pub fn kind(self) -> &'static str {
        match self {
            Self::NoName => "no name",
            Self::NameTooLong => "name too long",
            Self::DescriptionTooLong => "description too long",
            Self::Offline => "offline",
            Self::Busy => "already creating",
            Self::Unknown => "unknown result",
            Self::Refused => "refused",
            Self::RateLimited => "rate limited",
            Self::NotAccepted => "not accepted",
            Self::Failed => "failed",
        }
    }

    pub fn message(self, locale: Locale) -> String {
        match self {
            Self::NoName => gettext(locale, "Enter a name for the community."),
            Self::NameTooLong => {
                return gettext(
                    locale,
                    "A community name can have at most {count} characters.",
                )
                .replace("{count}", &GROUP_NAME_LIMIT.to_string());
            }
            Self::DescriptionTooLong => {
                return gettext(
                    locale,
                    "A community description can have at most {count} characters.",
                )
                .replace("{count}", &GROUP_DESCRIPTION_LIMIT.to_string());
            }
            Self::Offline => gettext(locale, "Connect to WhatsApp to create a community."),
            Self::Busy => gettext(locale, "A community is already being created."),
            Self::Unknown => gettext(
                locale,
                "WhatsApp did not confirm the community. It may exist: check the refreshed list before creating it again, or you may end up with two.",
            ),
            Self::Refused => gettext(
                locale,
                "WhatsApp does not allow this account to create communities right now.",
            ),
            Self::RateLimited => gettext(
                locale,
                "You have created too many communities recently. Try again later.",
            ),
            Self::NotAccepted => gettext(
                locale,
                "WhatsApp did not accept this community's name or description.",
            ),
            Self::Failed => gettext(locale, "Could not create the community. Try again."),
        }
        .into_owned()
    }
}

/// A community being put together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub name: String,
    pub description: String,
    /// The photo picked for it, already cropped and encoded.
    pub picture: Option<PathBuf>,
    /// Whether it was asked for and WhatsApp has not answered yet.
    pub creating: bool,
    /// Whether an earlier try may have made it already.
    pub unsure: bool,
}

impl Draft {
    /// The name as it is sent: trimmed.
    pub fn subject(&self) -> &str {
        self.name.trim()
    }

    pub fn problem(&self) -> Option<CreateFailure> {
        problem(&self.name, &self.description)
    }

    pub fn can_create(&self) -> bool {
        !self.creating && self.problem().is_none()
    }
}

/// What keeps a community of this name and description from being created.
pub fn problem(name: &str, description: &str) -> Option<CreateFailure> {
    if name.trim().is_empty() {
        Some(CreateFailure::NoName)
    } else if name.trim().chars().count() > GROUP_NAME_LIMIT {
        Some(CreateFailure::NameTooLong)
    } else if description.trim().chars().count() > GROUP_DESCRIPTION_LIMIT {
        Some(CreateFailure::DescriptionTooLong)
    } else {
        None
    }
}

/// A community WhatsApp created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub community: ChatId,
    pub name: String,
    /// The description it has, `None` when it has none or it was not saved.
    pub description: Option<String>,
    /// Whether everything asked for besides the name was saved.
    pub description_saved: bool,
    pub picture_saved: bool,
}

/// What the window asks of the worker.
#[derive(Clone, Debug)]
pub enum Request {
    /// Creates a community with us as its owner.
    Create {
        request: u64,
        name: String,
        description: String,
        picture: Option<PathBuf>,
    },
    /// Reads our role and, for an administrator, the members.
    Load(ChatId),
    Change {
        community: ChatId,
        change: Change,
    },
    /// Creates a group already linked to the community, answered like any
    /// new group by `Event::GroupCreated`.
    CreateGroup {
        request: u64,
        community: ChatId,
        subject: String,
        members: Vec<ChatId>,
        picture: Option<PathBuf>,
    },
}

/// What the worker answers.
#[derive(Clone, Debug)]
pub enum Answer {
    /// Our role in each community WhatsApp listed us in.
    Roles(HashMap<ChatId, Role>),
    Created {
        request: u64,
        result: Result<Created, CreateFailure>,
    },
    Loaded {
        community: ChatId,
        result: Result<Details, Failure>,
    },
    Changed {
        community: ChatId,
        change: Change,
        outcomes: Outcomes,
    },
}

/// What the dialogs ask of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    OpenCreate,
    PickPicture,
    RemovePicture,
    Create,
    /// Opens the management dialog, or returns to it.
    Manage(ChatId),
    /// Reads the members again after a failure.
    Reload(ChatId),
    /// Starts New group's steps for a group inside the community.
    NewGroup(ChatId),
    ChooseGroups(ChatId),
    ToggleGroup(ChatId),
    /// Asks before a change that takes something away.
    Ask(ChatId, Change),
    Apply(ChatId, Change),
    DismissReport,
}

/// Which of the community dialogs is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Create,
    Manage(ChatId),
    NewGroup(ChatId),
    Link(ChatId),
    Confirm { community: ChatId, change: Change },
}

/// The management dialog's members, while they are read and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loading {
    Asked,
    Known(Details),
    Failed(Failure),
}

/// What came of the last change, target by target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub community: ChatId,
    pub change: Change,
    pub outcomes: Outcomes,
}

/// The window's side of one account's community management.
#[derive(Debug, Default)]
pub struct State {
    pub draft: Option<Draft>,
    pub(crate) sequence: u64,
    /// The creation the window waits for.
    pub(crate) request: Option<u64>,
    /// Our role by community, as WhatsApp last said. A community missing
    /// here is one whose role is not known yet.
    pub roles: HashMap<ChatId, Role>,
    /// The community being managed, with what is known of its members.
    pub open: Option<(ChatId, Loading)>,
    /// The change each community is waiting on: one at a time.
    pub changing: HashMap<ChatId, Change>,
    pub picked: Vec<ChatId>,
    pub search: String,
    pub report: Option<Report>,
}

impl State {
    /// Whether we are known to run the community.
    pub fn manages(&self, community: &str) -> bool {
        self.roles.get(community).is_some_and(|role| role.manages())
    }

    /// What is known of the members of `community`.
    pub fn loading(&self, community: &str) -> Option<&Loading> {
        self.open
            .as_ref()
            .filter(|(id, _)| id == community)
            .map(|(_, loading)| loading)
    }

    /// The dialog closed. A creation in flight, or one that may have worked,
    /// keeps its draft: opening the dialog again must show it, not an empty
    /// form that would make a second community.
    pub fn close(&mut self) {
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| !draft.creating && !draft.unsure)
        {
            self.draft = None;
        }
        self.open = None;
        self.picked.clear();
        self.search.clear();
        self.report = None;
    }
}

/// Whether `chat` may be linked to a community: a group we run, in none yet,
/// and not behind the chat lock.
pub fn linkable(chat: &Chat, communities: &[CommunityInfo]) -> bool {
    chat.can_manage_group()
        && !chat.locked
        && !chat.is_parent_group
        && !chat.is_default_sub_group
        && chat.parent_group_jid.is_none()
        && !communities.iter().any(|community| {
            community.id == chat.id || community.subgroups.iter().any(|group| group.id == chat.id)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUP: &str = "120363000000000002@g.us";

    #[test]
    fn a_community_needs_a_name_within_whatsapps_limits() {
        let mut draft = Draft {
            name: "  ".into(),
            ..Draft::default()
        };
        assert_eq!(draft.problem(), Some(CreateFailure::NoName));
        draft.name = "é".repeat(GROUP_NAME_LIMIT);
        assert!(draft.can_create(), "counted in characters");
        draft.name.push('é');
        assert_eq!(draft.problem(), Some(CreateFailure::NameTooLong));
        draft.name = " Neighbours ".into();
        assert_eq!(draft.subject(), "Neighbours");
        draft.description = "x".repeat(GROUP_DESCRIPTION_LIMIT + 1);
        assert_eq!(draft.problem(), Some(CreateFailure::DescriptionTooLong));
        draft.description.clear();
        draft.creating = true;
        assert!(!draft.can_create(), "Create is not offered twice");
    }

    #[test]
    fn closing_keeps_only_a_draft_that_may_have_become_a_community() {
        let mut state = State {
            draft: Some(Draft::default()),
            ..State::default()
        };
        state.close();
        assert!(state.draft.is_none());
        for (creating, unsure) in [(true, false), (false, true)] {
            state.draft = Some(Draft {
                creating,
                unsure,
                ..Draft::default()
            });
            state.close();
            assert!(state.draft.is_some());
        }
    }

    #[test]
    fn only_unlocked_groups_we_run_outside_communities_can_be_linked() {
        let mut chat = Chat::new(GROUP.into(), "Club".into());
        assert!(!linkable(&chat, &[]), "not our group to run");
        chat.admin = true;
        assert!(linkable(&chat, &[]));
        chat.locked = true;
        assert!(!linkable(&chat, &[]), "a locked chat stays hidden");
        chat.locked = false;
        chat.left = true;
        assert!(!linkable(&chat, &[]));
        chat.left = false;
        chat.parent_group_jid = Some("120363000000000001@g.us".into());
        assert!(!linkable(&chat, &[]));
        chat.parent_group_jid = None;
        let community = CommunityInfo {
            id: "120363000000000001@g.us".into(),
            name: "Town".into(),
            description: None,
            participant_count: None,
            subgroups: vec![crate::model::CommunitySubgroup {
                id: GROUP.into(),
                name: "Club".into(),
                participant_count: None,
                is_default_sub_group: false,
                is_general_chat: false,
                is_hidden_group: false,
            }],
        };
        assert!(!linkable(&chat, &[community]), "already in a community");
        let mut person = Chat::new("15550000001@s.whatsapp.net".into(), "Ada".into());
        person.admin = true;
        assert!(!linkable(&person, &[]));
    }

    #[test]
    fn the_owner_and_ourselves_are_never_offered_for_removal() {
        let member = |role, me| Member {
            id: "1@s.whatsapp.net".into(),
            role,
            me,
        };
        assert!(member(Role::Member, false).removable());
        assert!(member(Role::Admin, false).removable());
        assert!(!member(Role::Owner, false).removable());
        assert!(!member(Role::Admin, true).removable());
        assert!(!Role::Member.manages());
        assert!(Role::Admin.manages() && Role::Owner.manages());
    }

    #[test]
    fn an_unknown_result_never_reads_as_done_or_failed() {
        let change = Change::Unlink(GROUP.into());
        let said = change.outcome_message(Locale::English, Outcome::Unknown);
        assert!(said.contains("did not confirm"), "{said}");
        assert_eq!(Failure::from_code(403), Failure::NotAdmin);
        assert_eq!(Failure::from_code(404), Failure::Gone);
        assert!(
            Failure::from_code(406)
                .message(Locale::English)
                .contains("406"),
            "an unnamed refusal keeps its code"
        );
    }
}
