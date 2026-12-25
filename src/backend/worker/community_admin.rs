//! Creating a WhatsApp Community and running one, for its administrators.
//!
//! Each request goes to whatsapp-rust's `community()` on a task of its own
//! and comes back as `Command::CommunityAnswered`; `community_answered` files
//! what WhatsApp accepted, never before. Before any change the task asks
//! WhatsApp what we are in the community, and sends nothing unless it says we
//! run it: the archive's word may be old.
//!
//! A change is sent once. When its answer never comes, the task reads the
//! community's state instead of sending again: if that shows the change, it
//! happened, and otherwise the window hears that nobody knows. What reaches
//! WhatsApp goes through [`Wire`], so tests stand in for it.
//!
//! The library offers no way to undo a deactivation, to make or dismiss a
//! community admin, or to edit a community's own settings, so neither does
//! this.

use super::*;
use crate::community_admin::{
    Answer, Change, CreateFailure, Created, Details, Failure, Member, Outcome, Outcomes, Request,
    Role, linkable, problem,
};
use whatsapp_rust::{
    CommunityConfigurationStep, CommunityError, CreateCommunityOptions, GroupDescription,
    GroupError, GroupParticipant, IqError, PreviousDescription,
};

/// How much earlier than our request a community may say it was made and
/// still be the one we asked for: the two clocks differ.
const CLOCK_SLACK: i64 = 600;

/// The worker's side: what is on its way to WhatsApp, by account session, so
/// a second click sends nothing and a departed account blocks nothing.
#[derive(Debug, Default)]
pub(super) struct Pending {
    creating: Option<u64>,
    changing: HashSet<(u64, ChatId)>,
}

/// Everyone a community's own metadata lists.
#[derive(Clone, Debug, Default)]
struct Standing {
    people: Vec<Listed>,
}

impl Standing {
    fn mine(&self) -> Role {
        self.people
            .iter()
            .filter(|person| person.member.me)
            .map(|person| person.member.role)
            .max()
            .unwrap_or_default()
    }

    fn of(&self, id: &str) -> Option<&Listed> {
        self.people.iter().find(|person| person.member.id == id)
    }
}

/// Someone as WhatsApp lists them: who they are here, and the address it
/// knows them by there, which a removal must name.
#[derive(Clone, Debug, PartialEq)]
struct Listed {
    member: Member,
    address: Jid,
}

/// How asking for a community went.
#[derive(Clone, Debug)]
enum Made {
    Yes { id: Jid, described: bool },
    No(CreateFailure),
    Unknown,
}

/// A community to create.
#[derive(Clone, Debug)]
struct Wish {
    name: String,
    description: Option<String>,
    picture: Option<Vec<u8>>,
    /// Whether a photo was asked for, even one that could not be read.
    wants_picture: bool,
    /// The communities known before asking.
    known: HashSet<ChatId>,
    asked_at: i64,
}

/// What a change needs once it is known to be ours to make.
#[derive(Clone, Debug)]
enum Work {
    Link(Vec<(ChatId, Jid)>),
    Unlink(ChatId, Jid),
    Remove(ChatId),
    Deactivate(ChatId),
}

impl Work {
    fn all(&self, outcome: Outcome) -> Outcomes {
        match self {
            Self::Link(groups) => groups.iter().map(|(id, _)| (id.clone(), outcome)).collect(),
            Self::Unlink(id, _) | Self::Remove(id) | Self::Deactivate(id) => {
                vec![(id.clone(), outcome)]
            }
        }
    }
}

/// WhatsApp's answer for each group of a batch: its error code, if any.
type GroupAnswers = Vec<(Jid, Option<u32>)>;

/// The requests this module makes of WhatsApp. An `Err(Outcome)` is what the
/// request as a whole came to: failed, or unknown.
trait Wire {
    async fn standing(&self, community: &Jid) -> Result<Standing, Failure>;
    async fn create(&self, name: &str, description: Option<&str>) -> Made;
    /// Looks for the community a lost answer may have been about, and says
    /// whether it has its description.
    async fn find_made(&self, wish: &Wish) -> Option<(Jid, bool)>;
    async fn describe(&self, community: &Jid, description: &str) -> bool;
    async fn set_picture(&self, community: &Jid, jpeg: Vec<u8>) -> bool;
    async fn link(&self, community: &Jid, groups: &[Jid]) -> Result<GroupAnswers, Outcome>;
    async fn unlink(&self, community: &Jid, group: &Jid) -> Result<GroupAnswers, Outcome>;
    /// Removes one person, answered with the error code of each entry.
    async fn remove(&self, community: &Jid, who: &Jid) -> Result<Vec<Option<u32>>, Outcome>;
    async fn deactivate(&self, community: &Jid) -> Outcome;
    /// The groups linked now, or `None` when WhatsApp did not say.
    async fn groups(&self, community: &Jid) -> Option<Vec<Jid>>;
    /// Everyone in the linked groups now.
    async fn people(&self, community: &Jid) -> Option<Vec<Listed>>;
    /// The communities we are in now.
    async fn communities(&self) -> Option<Vec<Jid>>;
}

/// WhatsApp itself.
struct ClientWire {
    client: Arc<Client>,
    me: Vec<String>,
    lids: HashMap<String, String>,
}

impl Wire for ClientWire {
    async fn standing(&self, community: &Jid) -> Result<Standing, Failure> {
        match self.client.groups().fetch_metadata(community).await {
            Ok(metadata) => Ok(Standing {
                people: listed(&metadata.participants, &self.me, &self.lids),
            }),
            Err(error) => Err(match fate_of_group(&error) {
                Fate::NotSent => Failure::Offline,
                Fate::Code(code) => Failure::from_code(code),
                Fate::Invalid | Fate::Unknown => Failure::Unchecked,
            }),
        }
    }

    async fn create(&self, name: &str, description: Option<&str>) -> Made {
        let Ok(mut options) = CreateCommunityOptions::new(name) else {
            return Made::No(CreateFailure::NotAccepted);
        };
        if let Some(text) = description {
            match GroupDescription::new(text) {
                Ok(text) => options = options.with_description(text),
                Err(_) => return Made::No(CreateFailure::DescriptionTooLong),
            }
        }
        match self.client.community().create(options).await {
            Ok(created) => Made::Yes {
                id: created.metadata.id,
                described: true,
            },
            // It exists: only its description did not go.
            Err(CommunityError::ConfigurationFailed {
                created_jid, step, ..
            }) => Made::Yes {
                id: created_jid,
                described: step != CommunityConfigurationStep::SetDescription,
            },
            Err(error) => match fate_of(&error) {
                Fate::NotSent => Made::No(CreateFailure::Offline),
                Fate::Code(code) => Made::No(CreateFailure::from_code(code)),
                Fate::Invalid => Made::No(CreateFailure::NotAccepted),
                Fate::Unknown => Made::Unknown,
            },
        }
    }

    async fn find_made(&self, wish: &Wish) -> Option<(Jid, bool)> {
        let found = self
            .client
            .community()
            .fetch_participating_metadata()
            .await
            .ok()?;
        found.into_iter().find_map(|(id, metadata)| {
            let ours = Standing {
                people: listed(&metadata.participants, &self.me, &self.lids),
            }
            .mine()
                == Role::Owner;
            is_the_one(
                wish,
                &id.to_string(),
                metadata.subject.as_deref(),
                metadata.creation_time,
                ours,
            )
            .then(|| (id, metadata.description == wish.description))
        })
    }

    async fn describe(&self, community: &Jid, description: &str) -> bool {
        let Ok(text) = GroupDescription::new(description) else {
            return false;
        };
        self.client
            .groups()
            .set_description(community, Some(text), PreviousDescription::Resolve)
            .await
            .is_ok()
    }

    async fn set_picture(&self, community: &Jid, jpeg: Vec<u8>) -> bool {
        self.client
            .groups()
            .set_profile_picture(community, jpeg)
            .await
            .is_ok()
    }

    async fn link(&self, community: &Jid, groups: &[Jid]) -> Result<GroupAnswers, Outcome> {
        self.client
            .community()
            .link_subgroups(community, groups)
            .await
            .map(|answer| {
                let failed = answer
                    .failed_groups
                    .into_iter()
                    .map(|group| (group.jid, Some(group.code)));
                let linked = answer.linked_jids.into_iter().map(|jid| (jid, None));
                linked.chain(failed).collect()
            })
            .map_err(|error| fate_of(&error).outcome())
    }

    async fn unlink(&self, community: &Jid, group: &Jid) -> Result<GroupAnswers, Outcome> {
        self.client
            .community()
            // Nobody is removed along with the group.
            .unlink_subgroups(community, std::slice::from_ref(group), false)
            .await
            .map(|answer| {
                let failed = answer
                    .failed_groups
                    .into_iter()
                    .map(|group| (group.jid, Some(group.code)));
                let unlinked = answer.unlinked_jids.into_iter().map(|jid| (jid, None));
                unlinked.chain(failed).collect()
            })
            .map_err(|error| fate_of(&error).outcome())
    }

    async fn remove(&self, community: &Jid, who: &Jid) -> Result<Vec<Option<u32>>, Outcome> {
        self.client
            .community()
            .remove_participants(community, std::slice::from_ref(who))
            .await
            .map(|answers| {
                answers
                    .into_iter()
                    // A code that is no number is still a refusal.
                    .map(|answer| answer.error.map(|code| code.parse().unwrap_or(0)))
                    .collect()
            })
            .map_err(|error| fate_of(&error).outcome())
    }

    async fn deactivate(&self, community: &Jid) -> Outcome {
        match self.client.community().deactivate(community).await {
            Ok(()) => Outcome::Done,
            Err(error) => fate_of(&error).outcome(),
        }
    }

    async fn groups(&self, community: &Jid) -> Option<Vec<Jid>> {
        let groups = self
            .client
            .community()
            .get_subgroups(community)
            .await
            .ok()?;
        Some(groups.into_iter().map(|group| group.id).collect())
    }

    async fn people(&self, community: &Jid) -> Option<Vec<Listed>> {
        let people = self
            .client
            .community()
            .get_linked_groups_participants(community)
            .await
            .ok()?;
        Some(listed(&people, &self.me, &self.lids))
    }

    async fn communities(&self) -> Option<Vec<Jid>> {
        let communities = self.client.community().list_participating().await.ok()?;
        Some(communities.into_iter().map(|found| found.id).collect())
    }
}

/// How far a failed request got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    /// It never left.
    NotSent,
    /// WhatsApp answered no.
    Code(u32),
    /// The library refused to send it.
    Invalid,
    /// It may have been carried out.
    Unknown,
}

impl Fate {
    fn outcome(self) -> Outcome {
        match self {
            Self::NotSent => Outcome::Failed(Failure::Offline),
            Self::Code(code) => Outcome::Failed(Failure::from_code(code)),
            Self::Invalid => Outcome::Failed(Failure::Failed),
            Self::Unknown => Outcome::Unknown,
        }
    }
}

fn fate_of(error: &CommunityError) -> Fate {
    match error {
        CommunityError::Iq(error) => fate_of_iq(error),
        CommunityError::Group(error) => fate_of_group(error),
        CommunityError::InvalidRequest(_) => Fate::Invalid,
        _ => Fate::Unknown,
    }
}

fn fate_of_group(error: &GroupError) -> Fate {
    match error {
        GroupError::Iq(error) => fate_of_iq(error),
        GroupError::InvalidRequest(_) => Fate::Invalid,
        _ => Fate::Unknown,
    }
}

/// Only what is certain not to have happened is a failure. A timeout, a link
/// that dropped, an answer that could not be read and a server that broke
/// down or timed out itself all leave the request's effect open.
fn fate_of_iq(error: &IqError) -> Fate {
    match error {
        IqError::NotConnected | IqError::ClientState(_) => Fate::NotSent,
        IqError::DuplicateRequestId(_) | IqError::EncodeError(_) => Fate::Invalid,
        IqError::ServerError { code, .. } => fate_of_code(*code),
        _ => Fate::Unknown,
    }
}

fn fate_of_code(code: u16) -> Fate {
    match code {
        408 | 500..=599 => Fate::Unknown,
        code => Fate::Code(u32::from(code)),
    }
}

/// A group request's error leaves open whether the group was made.
pub(super) fn may_have_happened(error: &GroupError) -> bool {
    fate_of_group(error) == Fate::Unknown
}

/// Whether a community found after a lost answer is the one asked for.
fn is_the_one(
    wish: &Wish,
    id: &str,
    subject: Option<&str>,
    created: Option<u64>,
    ours: bool,
) -> bool {
    ours && !wish.known.contains(id)
        && subject == Some(wish.name.as_str())
        && created
            .and_then(|at| i64::try_from(at).ok())
            .is_some_and(|at| at + CLOCK_SLACK >= wish.asked_at)
}

/// WhatsApp's participants under canonical chat ids, each once, with the
/// highest role they were listed with.
fn listed(
    participants: &[GroupParticipant],
    me: &[String],
    lids: &HashMap<String, String>,
) -> Vec<Listed> {
    let mut people: Vec<Listed> = Vec::with_capacity(participants.len());
    let mut places: HashMap<ChatId, usize> = HashMap::new();
    for participant in participants {
        let id = new_group::canonical_jid(
            participant
                .phone_number
                .as_ref()
                .unwrap_or(&participant.jid),
            lids,
        );
        let role = if participant.is_super_admin() {
            Role::Owner
        } else if participant.is_admin() {
            Role::Admin
        } else {
            Role::Member
        };
        if let Some(place) = places.get(&id) {
            let known = &mut people[*place].member;
            known.role = known.role.max(role);
            continue;
        }
        let mine = me.contains(&id)
            || me.contains(&participant.jid.to_non_ad_string())
            || participant
                .lid
                .as_ref()
                .is_some_and(|lid| me.contains(&lid.to_non_ad_string()));
        places.insert(id.clone(), people.len());
        people.push(Listed {
            member: Member { id, role, me: mine },
            address: participant.jid.clone(),
        });
    }
    people
}

/// Our role in a community from its metadata, or `None` when we are not
/// listed: it is then not known, which is not the same as being a member.
pub(super) fn role_in(
    participants: &[GroupParticipant],
    me: &[String],
    lids: &HashMap<String, String>,
) -> Option<Role> {
    listed(participants, me, lids)
        .iter()
        .filter(|person| person.member.me)
        .map(|person| person.member.role)
        .max()
}

/// Asks WhatsApp whether we run `community`, for a group about to be made in
/// it. Nothing is sent to it otherwise.
pub(super) async fn confirm_admin(
    client: &Arc<Client>,
    community: &Jid,
    me: &[String],
    lids: &HashMap<String, String>,
) -> Result<(), Failure> {
    let wire = ClientWire {
        client: client.clone(),
        me: me.to_vec(),
        lids: lids.clone(),
    };
    admin_standing(&wire, community).await.map(|_| ())
}

async fn admin_standing<W: Wire>(wire: &W, community: &Jid) -> Result<Standing, Failure> {
    let standing = wire.standing(community).await?;
    if standing.mine().manages() {
        Ok(standing)
    } else {
        Err(Failure::NotAdmin)
    }
}

/// Creates the community once, and finds out what became of it when the
/// answer was lost.
async fn create<W: Wire>(wire: &W, wish: Wish) -> Result<Created, CreateFailure> {
    let (id, mut described) = match wire.create(&wish.name, wish.description.as_deref()).await {
        Made::Yes { id, described } => (id, described),
        Made::No(failure) => return Err(failure),
        Made::Unknown => match wire.find_made(&wish).await {
            Some(found) => found,
            None => return Err(CreateFailure::Unknown),
        },
    };
    if !described && let Some(text) = wish.description.as_deref() {
        described = wire.describe(&id, text).await;
    }
    let picture_saved = match wish.picture {
        Some(jpeg) => wire.set_picture(&id, jpeg).await,
        None => !wish.wants_picture,
    };
    Ok(Created {
        community: id.to_string(),
        name: wish.name,
        description: wish.description.filter(|_| described),
        description_saved: described,
        picture_saved,
    })
}

/// Makes one change, after WhatsApp confirms it is ours to make.
async fn perform<W: Wire>(wire: &W, community: &Jid, work: Work) -> Outcomes {
    let standing = match admin_standing(wire, community).await {
        Ok(standing) => standing,
        Err(failure) => return work.all(Outcome::Failed(failure)),
    };
    match work {
        Work::Link(groups) => {
            if groups.is_empty() {
                return Vec::new();
            }
            let jids: Vec<Jid> = groups.iter().map(|(_, jid)| jid.clone()).collect();
            let answer = wire.link(community, &jids).await;
            let mut outcomes = by_group(&groups, answer);
            settle_groups(wire, community, &groups, &mut outcomes, true).await;
            outcomes
        }
        Work::Unlink(id, jid) => {
            let groups = [(id, jid)];
            let answer = wire.unlink(community, &groups[0].1).await;
            let mut outcomes = by_group(&groups, answer);
            settle_groups(wire, community, &groups, &mut outcomes, false).await;
            outcomes
        }
        Work::Remove(id) => {
            let outcome = remove(wire, community, &standing, &id).await;
            vec![(id, outcome)]
        }
        Work::Deactivate(id) => {
            let mut outcome = wire.deactivate(community).await;
            if outcome == Outcome::Unknown
                && let Some(ours) = wire.communities().await
                && !holds(&ours, community)
            {
                outcome = Outcome::Done;
            }
            vec![(id, outcome)]
        }
    }
}

async fn remove<W: Wire>(wire: &W, community: &Jid, standing: &Standing, id: &str) -> Outcome {
    let who = match standing.of(id) {
        Some(person) => person.clone(),
        // The community's own list may leave out people who are only in its
        // groups. They are named by the address WhatsApp lists them under.
        None => match wire.people(community).await {
            Some(people) => match people.into_iter().find(|person| person.member.id == id) {
                Some(mut person) => {
                    // An admin of one group is not one of the community.
                    person.member.role = Role::Member;
                    person
                }
                None => return Outcome::Failed(Failure::Gone),
            },
            None => return Outcome::Failed(Failure::Unchecked),
        },
    };
    if !who.member.removable() {
        return Outcome::Failed(Failure::Protected);
    }
    let outcome = match wire.remove(community, &who.address).await {
        Ok(answers) if answers.is_empty() => Outcome::Unknown,
        Ok(answers) => answers
            .into_iter()
            .flatten()
            .next()
            .map_or(Outcome::Done, |code| {
                Outcome::Failed(Failure::from_code(code))
            }),
        Err(outcome) => outcome,
    };
    // An empty list says nothing: we are in it ourselves.
    if outcome == Outcome::Unknown
        && let Some(people) = wire.people(community).await
        && !people.is_empty()
        && !people.iter().any(|person| person.member.id == id)
    {
        return Outcome::Done;
    }
    outcome
}

fn holds(jids: &[Jid], wanted: &Jid) -> bool {
    let wanted = wanted.to_non_ad_string();
    jids.iter().any(|jid| jid.to_non_ad_string() == wanted)
}

/// Each group asked about with its own answer. One WhatsApp left out of the
/// answer is unknown, not done.
fn by_group(groups: &[(ChatId, Jid)], answer: Result<GroupAnswers, Outcome>) -> Outcomes {
    groups
        .iter()
        .map(|(id, jid)| {
            let outcome = match &answer {
                Err(outcome) => *outcome,
                Ok(answers) => {
                    let wanted = jid.to_non_ad_string();
                    match answers
                        .iter()
                        .find(|(answered, _)| answered.to_non_ad_string() == wanted)
                    {
                        Some((_, None)) => Outcome::Done,
                        Some((_, Some(code))) => Outcome::Failed(Failure::from_code(*code)),
                        None => Outcome::Unknown,
                    }
                }
            };
            (id.clone(), outcome)
        })
        .collect()
}

/// Reads the community's groups once to learn what became of the unknown
/// ones: `linked` is what was wanted of them. What the list does not show
/// stays unknown, since the change may still land.
async fn settle_groups<W: Wire>(
    wire: &W,
    community: &Jid,
    groups: &[(ChatId, Jid)],
    outcomes: &mut Outcomes,
    linked: bool,
) {
    if !outcomes
        .iter()
        .any(|(_, outcome)| *outcome == Outcome::Unknown)
    {
        return;
    }
    // A community always has its Announcements group, so an empty list is
    // one that could not be read.
    let Some(now) = wire
        .groups(community)
        .await
        .filter(|groups| !groups.is_empty())
    else {
        return;
    };
    for ((_, outcome), (_, jid)) in outcomes.iter_mut().zip(groups) {
        if *outcome == Outcome::Unknown && holds(&now, jid) == linked {
            *outcome = Outcome::Done;
        }
    }
}

/// Reads our role and, when we run the community, everyone in it.
async fn load<W: Wire>(wire: &W, community: &Jid) -> Result<Details, Failure> {
    let standing = wire.standing(community).await?;
    let role = standing.mine();
    if !role.manages() {
        return Ok(Details {
            role,
            members: None,
        });
    }
    let members = wire
        .people(community)
        .await
        .map(|people| everyone(standing, people));
    Ok(Details { role, members })
}

/// The people of the community's groups with their role in the community
/// itself, and those only the community lists.
fn everyone(standing: Standing, people: Vec<Listed>) -> Vec<Member> {
    let roles: HashMap<ChatId, Role> = standing
        .people
        .iter()
        .map(|person| (person.member.id.clone(), person.member.role))
        .collect();
    let mut members: Vec<Member> = people
        .into_iter()
        .map(|person| Member {
            role: roles.get(&person.member.id).copied().unwrap_or_default(),
            ..person.member
        })
        .collect();
    let seen: HashSet<ChatId> = members.iter().map(|member| member.id.clone()).collect();
    members.extend(
        standing
            .people
            .into_iter()
            .map(|person| person.member)
            .filter(|member| !seen.contains(&member.id)),
    );
    members
}

impl Worker {
    /// Every id we may be listed under.
    pub(super) fn own_ids(&self) -> Vec<String> {
        [self.me_pn.clone(), self.me_lid.clone()]
            .into_iter()
            .flatten()
            .collect()
    }

    fn community_wire(&self) -> Option<ClientWire> {
        Some(ClientWire {
            client: self.client.clone()?,
            me: self.own_ids(),
            lids: self.lid_to_pn.clone(),
        })
    }

    pub(super) fn community_request(&mut self, request: Request) {
        match request {
            Request::Create {
                request,
                name,
                description,
                picture,
            } => self.create_community(request, name, description, picture),
            Request::Load(community) => self.load_community(community),
            Request::Change { community, change } => self.change_community(community, change),
            Request::CreateGroup {
                request,
                community,
                subject,
                members,
                picture,
            } => self.create_group_in(request, subject, members, picture, Some(community)),
        }
    }

    /// Sends `answer` back to the worker from a task.
    fn answer_later(&self, answer: impl std::future::Future<Output = Answer> + Send + 'static) {
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        let session = self.account_session;
        tokio::spawn(async move {
            let answer = answer.await;
            let _ = commands.send(Command::CommunityAnswered { session, answer });
            waker.wake();
        });
    }

    fn create_community(
        &mut self,
        request: u64,
        name: String,
        description: String,
        picture: Option<PathBuf>,
    ) {
        let refused = |failure| {
            Event::CommunityAdmin(Answer::Created {
                request,
                result: Err(failure),
            })
        };
        // One at a time: a second click must never make a second community.
        if self.community_admin.creating == Some(self.account_session) {
            return self.emit(refused(CreateFailure::Busy));
        }
        if let Some(failure) = problem(&name, &description) {
            return self.emit(refused(failure));
        }
        let Some(wire) = self.community_wire() else {
            return self.emit(refused(CreateFailure::Offline));
        };
        let known = self
            .archive
            .communities()
            .unwrap_or_default()
            .into_iter()
            .map(|community| community.id)
            .collect();
        let description = description.trim();
        let wish = Wish {
            name: name.trim().to_owned(),
            description: (!description.is_empty()).then(|| description.to_owned()),
            wants_picture: picture.is_some(),
            picture: picture.and_then(|path| std::fs::read(path).ok()),
            known,
            asked_at: crate::util::now(),
        };
        self.community_admin.creating = Some(self.account_session);
        log::info!("creating a community");
        self.answer_later(async move {
            Answer::Created {
                request,
                result: create(&wire, wish).await,
            }
        });
    }

    fn load_community(&mut self, community: ChatId) {
        let (Some(wire), Some(jid)) = (self.community_wire(), Self::jid_of(&community)) else {
            return self.emit(Event::CommunityAdmin(Answer::Loaded {
                community,
                result: Err(Failure::Offline),
            }));
        };
        self.answer_later(async move {
            let result = load(&wire, &jid).await;
            Answer::Loaded { community, result }
        });
    }

    fn change_community(&mut self, community: ChatId, change: Change) {
        let key = (self.account_session, community.clone());
        // The change on its way answers for the community; a second click
        // sends nothing.
        if self.community_admin.changing.contains(&key) {
            return;
        }
        let (Some(wire), Some(jid)) = (self.community_wire(), Self::jid_of(&community)) else {
            let outcomes = change.all(&community, Outcome::Failed(Failure::Offline));
            return self.emit(Event::CommunityAdmin(Answer::Changed {
                community,
                change,
                outcomes,
            }));
        };
        let (work, refused) = self.community_work(&community, &change);
        let Some(work) = work else {
            return self.emit(Event::CommunityAdmin(Answer::Changed {
                community,
                change,
                outcomes: refused,
            }));
        };
        log::info!("changing a community ({})", change.kind());
        self.community_admin.changing.insert(key);
        self.answer_later(async move {
            let mut outcomes = refused;
            outcomes.extend(perform(&wire, &jid, work).await);
            Answer::Changed {
                community,
                change,
                outcomes,
            }
        });
    }

    /// What of `change` may be asked for, going by the archive, and the
    /// outcome of each target that may not.
    fn community_work(&self, community: &str, change: &Change) -> (Option<Work>, Outcomes) {
        let refuse = |failure| (None, change.all(community, Outcome::Failed(failure)));
        let communities = self.archive.communities().unwrap_or_default();
        match change {
            Change::Link(ids) => {
                let mut groups: Vec<(ChatId, Jid)> = Vec::new();
                let mut refused = Vec::new();
                for id in ids {
                    let fits = self
                        .archive
                        .chat(id)
                        .ok()
                        .flatten()
                        .is_some_and(|chat| linkable(&chat, &communities));
                    match Self::jid_of(id).filter(|_| fits) {
                        Some(jid) => {
                            if !groups.iter().any(|(known, _)| known == id) {
                                groups.push((id.clone(), jid));
                            }
                        }
                        None => refused.push((id.clone(), Outcome::Failed(Failure::Ineligible))),
                    }
                }
                ((!groups.is_empty()).then_some(Work::Link(groups)), refused)
            }
            Change::Unlink(id) => {
                let linked = communities
                    .iter()
                    .find(|known| known.id == community)
                    .and_then(|known| known.subgroups.iter().find(|group| group.id == *id));
                match (linked, Self::jid_of(id)) {
                    (Some(group), _) if group.is_default_sub_group => refuse(Failure::Protected),
                    (Some(_), Some(jid)) => (Some(Work::Unlink(id.clone(), jid)), Vec::new()),
                    _ => refuse(Failure::Gone),
                }
            }
            Change::Remove(id) if self.is_me(id) => refuse(Failure::Protected),
            Change::Remove(id) => (Some(Work::Remove(self.canonical_id(id))), Vec::new()),
            Change::Deactivate => (Some(Work::Deactivate(community.to_owned())), Vec::new()),
        }
    }

    /// Files what a task found out and tells the window.
    pub(super) fn community_answered(&mut self, session: u64, answer: Answer) {
        // It belongs to the account that left.
        if session != self.account_session {
            return;
        }
        match &answer {
            Answer::Roles(_) => {}
            Answer::Loaded { result, .. } => {
                if let Err(failure) = result {
                    log::warn!("could not read a community ({})", failure.kind());
                }
            }
            Answer::Created { result, .. } => {
                self.community_admin.creating = None;
                match result {
                    Ok(created) => {
                        log::info!("created a community");
                        self.file_community(created);
                    }
                    Err(failure) => {
                        log::warn!("could not create a community ({})", failure.kind());
                    }
                }
                if matches!(result, Ok(_) | Err(CreateFailure::Unknown)) {
                    self.refresh_communities();
                }
            }
            Answer::Changed {
                community,
                change,
                outcomes,
            } => {
                self.community_admin
                    .changing
                    .remove(&(session, community.clone()));
                let done: Vec<ChatId> = outcomes
                    .iter()
                    .filter(|(_, outcome)| *outcome == Outcome::Done)
                    .map(|(id, _)| id.clone())
                    .collect();
                let unknown = outcomes
                    .iter()
                    .filter(|(_, outcome)| *outcome == Outcome::Unknown)
                    .count();
                log::info!(
                    "community change ({}): {} done, {unknown} unknown, {} in all",
                    change.kind(),
                    done.len(),
                    outcomes.len()
                );
                if !done.is_empty() {
                    self.file_community_change(community, change, &done);
                }
                // Whatever happened, the list is read again: after an unknown
                // result it is all there is to go by, and after a refusal our
                // role may have changed.
                self.refresh_communities();
            }
        }
        self.emit(Event::CommunityAdmin(answer));
    }

    /// Lists a community WhatsApp created before the refresh finds it.
    fn file_community(&mut self, created: &Created) {
        let communities = self.archive.communities().unwrap_or_default();
        if communities
            .iter()
            .any(|known| known.id == created.community)
        {
            return;
        }
        let mut entries: Vec<_> = communities
            .into_iter()
            .map(|community| (community, false))
            .collect();
        entries.push((
            crate::model::CommunityInfo {
                id: created.community.clone(),
                name: created.name.clone(),
                description: created.description.clone(),
                participant_count: Some(1),
                subgroups: Vec::new(),
            },
            false,
        ));
        self.save_community_entries(&entries);
        self.emit_communities();
    }

    /// Files the targets WhatsApp accepted.
    fn file_community_change(&mut self, community: &str, change: &Change, done: &[ChatId]) {
        // `true` rewrites a community's groups, `false` leaves them be.
        let mut entries: Vec<_> = self
            .archive
            .communities()
            .unwrap_or_default()
            .into_iter()
            .map(|community| (community, false))
            .collect();
        let place = entries.iter().position(|(known, _)| known.id == community);
        match (change, place) {
            (Change::Remove(_), _) => {
                let groups: Vec<ChatId> = place
                    .map(|place| &entries[place].0.subgroups)
                    .into_iter()
                    .flatten()
                    .map(|group| group.id.clone())
                    .collect();
                for group in groups {
                    let Ok(Some(chat)) = self.archive.chat(&group) else {
                        continue;
                    };
                    let left: Vec<String> = chat
                        .participants
                        .iter()
                        .filter(|id| !done.contains(id))
                        .cloned()
                        .collect();
                    if left.len() != chat.participants.len() {
                        let _ = self.archive.set_participants(&group, &left);
                        self.emit_chat(&group);
                    }
                }
                return;
            }
            (_, None) => return,
            (Change::Link(_), Some(place)) => {
                let (info, rewrite) = &mut entries[place];
                *rewrite = true;
                for id in done {
                    let Ok(Some(chat)) = self.archive.chat(id) else {
                        continue;
                    };
                    if !info.subgroups.iter().any(|group| group.id == *id) {
                        info.subgroups.push(crate::model::CommunitySubgroup {
                            id: id.clone(),
                            name: chat.name,
                            participant_count: u32::try_from(chat.participants.len())
                                .ok()
                                .filter(|count| *count > 0),
                            is_default_sub_group: false,
                            is_general_chat: false,
                            is_hidden_group: false,
                        });
                    }
                }
            }
            (Change::Unlink(_), Some(place)) => {
                let (info, rewrite) = &mut entries[place];
                *rewrite = true;
                info.subgroups.retain(|group| !done.contains(&group.id));
            }
            (Change::Deactivate, Some(place)) => {
                entries.remove(place);
            }
        }
        self.save_community_entries(&entries);
        self.emit_chats();
    }

    fn save_community_entries(&self, entries: &[(crate::model::CommunityInfo, bool)]) {
        if self.archive.save_communities(entries).is_err() {
            log::warn!("could not save communities");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CommunityInfo, CommunitySubgroup, GroupSettings};
    use std::sync::Mutex;
    use whatsapp_rust::ParticipantType;

    const TOWN: &str = "120363000000000001@g.us";
    const CLUB: &str = "120363000000000002@g.us";
    const CHOIR: &str = "120363000000000003@g.us";
    const NEWS: &str = "120363000000000009@g.us";
    const ME: &str = "15550000000@s.whatsapp.net";
    const ADA: &str = "15550000001@s.whatsapp.net";
    const GRACE: &str = "15550000002@s.whatsapp.net";

    fn jid(id: &str) -> Jid {
        id.parse().unwrap()
    }

    fn person(id: &str, role: Role) -> Listed {
        Listed {
            member: Member {
                id: id.into(),
                role,
                me: id == ME,
            },
            address: jid(id),
        }
    }

    /// WhatsApp as a test wants it, noting each request it was sent.
    struct Fake {
        role: Result<Role, Failure>,
        made: Made,
        found: Option<(Jid, bool)>,
        saves: bool,
        groups_answer: Result<GroupAnswers, Outcome>,
        remove_answer: Result<Vec<Option<u32>>, Outcome>,
        deactivated: Outcome,
        groups_now: Option<Vec<Jid>>,
        /// What each reading of the members says, in turn.
        people_now: Mutex<VecDeque<Option<Vec<Listed>>>>,
        communities_now: Option<Vec<Jid>>,
        sent: Mutex<Vec<&'static str>>,
        removed: Mutex<Vec<Jid>>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                role: Ok(Role::Owner),
                made: Made::Unknown,
                found: None,
                saves: true,
                groups_answer: Err(Outcome::Unknown),
                remove_answer: Err(Outcome::Unknown),
                deactivated: Outcome::Unknown,
                groups_now: None,
                people_now: Mutex::default(),
                communities_now: None,
                sent: Mutex::default(),
                removed: Mutex::default(),
            }
        }
    }

    impl Fake {
        fn note(&self, what: &'static str) {
            self.sent.lock().unwrap().push(what);
        }

        fn sent(&self) -> Vec<&'static str> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl Wire for Fake {
        async fn standing(&self, _: &Jid) -> Result<Standing, Failure> {
            self.note("standing");
            self.role.map(|role| Standing {
                people: vec![person(ME, role), person(ADA, Role::Owner)],
            })
        }
        async fn create(&self, _: &str, _: Option<&str>) -> Made {
            self.note("create");
            self.made.clone()
        }
        async fn find_made(&self, _: &Wish) -> Option<(Jid, bool)> {
            self.note("find");
            self.found.clone()
        }
        async fn describe(&self, _: &Jid, _: &str) -> bool {
            self.note("describe");
            self.saves
        }
        async fn set_picture(&self, _: &Jid, _: Vec<u8>) -> bool {
            self.note("picture");
            self.saves
        }
        async fn link(&self, _: &Jid, _: &[Jid]) -> Result<GroupAnswers, Outcome> {
            self.note("link");
            self.groups_answer.clone()
        }
        async fn unlink(&self, _: &Jid, _: &Jid) -> Result<GroupAnswers, Outcome> {
            self.note("unlink");
            self.groups_answer.clone()
        }
        async fn remove(&self, _: &Jid, who: &Jid) -> Result<Vec<Option<u32>>, Outcome> {
            self.note("remove");
            self.removed.lock().unwrap().push(who.clone());
            self.remove_answer.clone()
        }
        async fn deactivate(&self, _: &Jid) -> Outcome {
            self.note("deactivate");
            self.deactivated
        }
        async fn groups(&self, _: &Jid) -> Option<Vec<Jid>> {
            self.note("groups");
            self.groups_now.clone()
        }
        async fn people(&self, _: &Jid) -> Option<Vec<Listed>> {
            self.note("people");
            self.people_now.lock().unwrap().pop_front().flatten()
        }
        async fn communities(&self) -> Option<Vec<Jid>> {
            self.note("communities");
            self.communities_now.clone()
        }
    }

    fn both() -> Work {
        Work::Link(vec![(CLUB.into(), jid(CLUB)), (CHOIR.into(), jid(CHOIR))])
    }

    /// Nothing is changed unless WhatsApp itself says we run the community.
    #[tokio::test]
    async fn every_change_asks_for_our_role_first() {
        for (role, failure) in [
            (Ok(Role::Member), Failure::NotAdmin),
            (Err(Failure::Unchecked), Failure::Unchecked),
            (Err(Failure::Offline), Failure::Offline),
        ] {
            for work in [
                both(),
                Work::Unlink(CLUB.into(), jid(CLUB)),
                Work::Remove(GRACE.into()),
                Work::Deactivate(TOWN.into()),
            ] {
                let fake = Fake {
                    role,
                    ..Fake::default()
                };
                let outcomes = perform(&fake, &jid(TOWN), work).await;
                assert!(!outcomes.is_empty());
                assert!(
                    outcomes
                        .iter()
                        .all(|(_, outcome)| *outcome == Outcome::Failed(failure))
                );
                assert_eq!(fake.sent(), ["standing"], "nothing else was sent");
            }
        }
    }

    #[tokio::test]
    async fn a_partial_link_is_told_group_by_group() {
        let fake = Fake {
            role: Ok(Role::Admin),
            groups_answer: Ok(vec![(jid(CLUB), None), (jid(CHOIR), Some(406))]),
            ..Fake::default()
        };
        assert_eq!(
            perform(&fake, &jid(TOWN), both()).await,
            [
                (CLUB.to_owned(), Outcome::Done),
                (CHOIR.to_owned(), Outcome::Failed(Failure::Refused(406))),
            ]
        );
        assert_eq!(fake.sent(), ["standing", "link"], "nothing left to look up");
    }

    /// A lost answer is looked up, never sent again, and what the list does
    /// not show stays unknown.
    #[tokio::test]
    async fn a_lost_link_answer_is_looked_up_once() {
        let fake = Fake {
            groups_now: Some(vec![jid(NEWS), jid(CLUB)]),
            ..Fake::default()
        };
        assert_eq!(
            perform(&fake, &jid(TOWN), both()).await,
            [
                (CLUB.to_owned(), Outcome::Done),
                (CHOIR.to_owned(), Outcome::Unknown),
            ]
        );
        assert_eq!(fake.sent(), ["standing", "link", "groups"]);

        // A group the answer leaves out is no success either.
        let fake = Fake {
            groups_answer: Ok(vec![(jid(CLUB), None)]),
            ..Fake::default()
        };
        let outcomes = perform(&fake, &jid(TOWN), both()).await;
        assert_eq!(outcomes[1].1, Outcome::Unknown);
    }

    #[tokio::test]
    async fn a_lost_unlink_answer_needs_a_list_to_go_by() {
        for (now, outcome) in [
            (None, Outcome::Unknown),
            // A list that could not be read comes back empty.
            (Some(Vec::new()), Outcome::Unknown),
            (Some(vec![jid(NEWS), jid(CLUB)]), Outcome::Unknown),
            (Some(vec![jid(NEWS)]), Outcome::Done),
        ] {
            let fake = Fake {
                groups_now: now,
                ..Fake::default()
            };
            let work = Work::Unlink(CLUB.into(), jid(CLUB));
            assert_eq!(
                perform(&fake, &jid(TOWN), work).await,
                [(CLUB.to_owned(), outcome)]
            );
            assert_eq!(fake.sent(), ["standing", "unlink", "groups"]);
        }
    }

    #[tokio::test]
    async fn removing_names_the_address_whatsapp_lists_and_spares_the_owner() {
        let mut hidden = person(GRACE, Role::Admin);
        hidden.address = jid("900@lid");
        let fake = Fake {
            role: Ok(Role::Admin),
            remove_answer: Ok(vec![None]),
            people_now: Mutex::new(VecDeque::from([Some(vec![hidden.clone()])])),
            ..Fake::default()
        };
        let work = || Work::Remove(GRACE.into());
        assert_eq!(
            perform(&fake, &jid(TOWN), work()).await,
            [(GRACE.to_owned(), Outcome::Done)]
        );
        assert_eq!(*fake.removed.lock().unwrap(), [jid("900@lid")]);

        let owner = Fake {
            role: Ok(Role::Admin),
            ..Fake::default()
        };
        assert_eq!(
            perform(&owner, &jid(TOWN), Work::Remove(ADA.into())).await,
            [(ADA.to_owned(), Outcome::Failed(Failure::Protected))]
        );
        assert_eq!(owner.sent(), ["standing"], "nobody was removed");

        // A lost answer: gone from the list means removed.
        for (after, outcome) in [
            (Some(vec![person(ME, Role::Admin)]), Outcome::Done),
            (Some(vec![hidden.clone()]), Outcome::Unknown),
            (Some(Vec::new()), Outcome::Unknown),
            (None, Outcome::Unknown),
        ] {
            let fake = Fake {
                people_now: Mutex::new(VecDeque::from([Some(vec![hidden.clone()]), after])),
                ..Fake::default()
            };
            assert_eq!(
                perform(&fake, &jid(TOWN), work()).await,
                [(GRACE.to_owned(), outcome)]
            );
            assert_eq!(fake.sent(), ["standing", "people", "remove", "people"]);
        }
    }

    #[tokio::test]
    async fn a_lost_deactivation_answer_is_looked_up_once() {
        for (now, outcome) in [
            (None, Outcome::Unknown),
            (Some(vec![jid(TOWN)]), Outcome::Unknown),
            (Some(Vec::new()), Outcome::Done),
        ] {
            let fake = Fake {
                communities_now: now,
                ..Fake::default()
            };
            assert_eq!(
                perform(&fake, &jid(TOWN), Work::Deactivate(TOWN.into())).await,
                [(TOWN.to_owned(), outcome)]
            );
            assert_eq!(fake.sent(), ["standing", "deactivate", "communities"]);
        }
    }

    fn wish() -> Wish {
        Wish {
            name: "Town".into(),
            description: Some("Our street".into()),
            picture: Some(vec![1]),
            wants_picture: true,
            known: HashSet::from([NEWS.to_owned()]),
            asked_at: 1_700_000_000,
        }
    }

    #[tokio::test]
    async fn a_lost_creation_answer_never_creates_twice() {
        let fake = Fake::default();
        assert_eq!(create(&fake, wish()).await, Err(CreateFailure::Unknown));
        assert_eq!(fake.sent(), ["create", "find"]);

        // Found after all: it gets the description and photo it still lacks.
        let fake = Fake {
            found: Some((jid(TOWN), false)),
            ..Fake::default()
        };
        assert_eq!(
            create(&fake, wish()).await,
            Ok(Created {
                community: TOWN.into(),
                name: "Town".into(),
                description: Some("Our street".into()),
                description_saved: true,
                picture_saved: true,
            })
        );
        assert_eq!(fake.sent(), ["create", "find", "describe", "picture"]);
    }

    #[tokio::test]
    async fn a_community_made_without_its_description_or_photo_says_so() {
        let fake = Fake {
            made: Made::Yes {
                id: jid(TOWN),
                described: false,
            },
            saves: false,
            ..Fake::default()
        };
        let created = create(&fake, wish()).await.unwrap();
        assert!(!created.description_saved && !created.picture_saved);
        assert_eq!(created.description, None);

        // A photo that could not be read was asked for and not saved.
        let fake = Fake {
            made: Made::Yes {
                id: jid(TOWN),
                described: true,
            },
            ..Fake::default()
        };
        let created = create(
            &fake,
            Wish {
                picture: None,
                ..wish()
            },
        )
        .await
        .unwrap();
        assert!(created.description_saved && !created.picture_saved);
    }

    #[test]
    fn only_a_new_community_of_ours_with_the_name_is_the_one_asked_for() {
        let wish = wish();
        let at = Some(1_700_000_000);
        assert!(is_the_one(&wish, TOWN, Some("Town"), at, true));
        assert!(!is_the_one(&wish, TOWN, Some("Town"), at, false));
        assert!(!is_the_one(&wish, NEWS, Some("Town"), at, true), "known");
        assert!(!is_the_one(&wish, TOWN, Some("Other"), at, true));
        assert!(!is_the_one(&wish, TOWN, Some("Town"), None, true));
        assert!(
            !is_the_one(&wish, TOWN, Some("Town"), Some(1_600_000_000), true),
            "an older one of the same name"
        );
    }

    #[test]
    fn only_what_never_left_or_was_refused_counts_as_failed() {
        assert_eq!(fate_of_iq(&IqError::NotConnected), Fate::NotSent);
        for error in [IqError::Timeout, IqError::InternalChannelClosed] {
            assert_eq!(fate_of_iq(&error), Fate::Unknown);
        }
        assert_eq!(fate_of_code(403), Fate::Code(403));
        assert_eq!(fate_of_code(408), Fate::Unknown);
        assert_eq!(fate_of_code(503), Fate::Unknown);
        assert_eq!(
            fate_of(&CommunityError::InvalidRequest("x".into())),
            Fate::Invalid
        );
        assert!(may_have_happened(&GroupError::Iq(IqError::Timeout)));
        assert!(!may_have_happened(&GroupError::Iq(IqError::NotConnected)));
        assert_eq!(
            Fate::Code(403).outcome(),
            Outcome::Failed(Failure::NotAdmin)
        );
    }

    #[test]
    fn people_are_listed_once_under_their_canonical_id() {
        let lids = HashMap::from([("900".to_owned(), "15550000001".to_owned())]);
        let me = vec![ME.to_owned(), "100@lid".to_owned()];
        let mut mine = GroupParticipant::new(jid("100@lid"));
        mine.participant_type = ParticipantType::SuperAdmin;
        let plain = GroupParticipant::new(jid("900@lid"));
        let mut admin = GroupParticipant::new(jid("900@lid"));
        admin.participant_type = ParticipantType::Admin;
        let people = listed(&[mine.clone(), plain.clone(), admin], &me, &lids);
        assert_eq!(people.len(), 2);
        assert_eq!(people[1].member.id, ADA);
        assert_eq!(people[1].member.role, Role::Admin);
        assert_eq!(people[1].address, jid("900@lid"));
        assert_eq!(role_in(&[mine], &me, &lids), Some(Role::Owner));
        assert_eq!(role_in(&[plain], &me, &lids), None, "not listed: unknown");
    }

    /// Running one of the groups is not running the community.
    #[tokio::test]
    async fn members_carry_their_role_in_the_community_itself() {
        let fake = Fake {
            people_now: Mutex::new(VecDeque::from([Some(vec![
                person(ME, Role::Member),
                person(GRACE, Role::Admin),
            ])])),
            ..Fake::default()
        };
        let details = load(&fake, &jid(TOWN)).await.unwrap();
        assert_eq!(details.role, Role::Owner);
        let roles: Vec<(ChatId, Role)> = details
            .members
            .unwrap()
            .into_iter()
            .map(|member| (member.id, member.role))
            .collect();
        assert_eq!(
            roles,
            [
                (ME.to_owned(), Role::Owner),
                (GRACE.to_owned(), Role::Member),
                (ADA.to_owned(), Role::Owner),
            ]
        );

        let member = Fake {
            role: Ok(Role::Member),
            ..Fake::default()
        };
        let details = load(&member, &jid(TOWN)).await.unwrap();
        assert_eq!(details.members, None);
        assert_eq!(member.sent(), ["standing"], "members do not read the list");
    }

    fn subgroup(id: &str, default: bool) -> CommunitySubgroup {
        CommunitySubgroup {
            id: id.into(),
            name: "Group".into(),
            participant_count: None,
            is_default_sub_group: default,
            is_general_chat: false,
            is_hidden_group: false,
        }
    }

    /// A worker that knows Town with its Announcements and Club, and runs
    /// Choir outside of it.
    fn town_worker() -> (Worker, std::sync::mpsc::Receiver<Event>) {
        let (mut worker, events, _commands, _wa) = super::super::receipt_tests::worker();
        worker.me_pn = Some(ME.into());
        for (id, name) in [(CLUB, "Club"), (CHOIR, "Choir")] {
            worker.archive.ensure_chat(id, name).unwrap();
            worker
                .archive
                .set_group_info(id, Some(name), &[ME.into(), ADA.into()], false)
                .unwrap();
            worker.archive.set_group_rights(id, false, true).unwrap();
            worker
                .archive
                .set_group_settings(id, &GroupSettings::default())
                .unwrap();
        }
        worker
            .archive
            .save_communities(&[(
                CommunityInfo {
                    id: TOWN.into(),
                    name: "Town".into(),
                    description: None,
                    participant_count: Some(2),
                    subgroups: vec![subgroup(NEWS, true), subgroup(CLUB, false)],
                },
                true,
            )])
            .unwrap();
        (worker, events)
    }

    fn answers(events: &std::sync::mpsc::Receiver<Event>) -> Vec<Answer> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::CommunityAdmin(answer) => Some(answer),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_second_click_sends_nothing() {
        let (mut worker, events) = town_worker();
        worker.community_admin.creating = Some(worker.account_session);
        let create = |request| {
            Command::Community(Request::Create {
                request,
                name: "Town".into(),
                description: String::new(),
                picture: None,
            })
        };
        worker.handle_command(create(2)).await;
        assert!(matches!(
            answers(&events)[..],
            [Answer::Created {
                request: 2,
                result: Err(CreateFailure::Busy)
            }]
        ));

        let deactivate = || {
            Command::Community(Request::Change {
                community: TOWN.into(),
                change: Change::Deactivate,
            })
        };
        worker
            .community_admin
            .changing
            .insert((worker.account_session, TOWN.into()));
        worker.handle_command(deactivate()).await;
        assert!(answers(&events).is_empty(), "the first one answers");

        // What an account that left was doing holds up nothing.
        worker.account_session += 1;
        worker.handle_command(create(3)).await;
        worker.handle_command(deactivate()).await;
        let after = answers(&events);
        assert!(matches!(
            after[0],
            Answer::Created {
                request: 3,
                result: Err(CreateFailure::Offline)
            }
        ));
        assert!(matches!(
            &after[1],
            Answer::Changed { outcomes, .. }
                if outcomes == &[(TOWN.to_owned(), Outcome::Failed(Failure::Offline))]
        ));
    }

    #[test]
    fn the_archive_rules_out_what_cannot_be_asked_for() {
        let (worker, _events) = town_worker();
        let refused = |change: Change| {
            let (work, outcomes) = worker.community_work(TOWN, &change);
            assert!(work.is_none(), "{change:?}");
            outcomes
        };
        assert_eq!(
            refused(Change::Unlink(NEWS.into())),
            [(NEWS.to_owned(), Outcome::Failed(Failure::Protected))]
        );
        assert_eq!(
            refused(Change::Remove(ME.into())),
            [(ME.to_owned(), Outcome::Failed(Failure::Protected))]
        );
        let (work, outcomes) =
            worker.community_work(TOWN, &Change::Link(vec![CLUB.into(), CHOIR.into()]));
        assert!(matches!(work, Some(Work::Link(groups)) if groups.len() == 1));
        assert_eq!(
            outcomes,
            [(CLUB.to_owned(), Outcome::Failed(Failure::Ineligible))],
            "already in a community"
        );
        worker.archive.set_locked(CHOIR, true).unwrap();
        assert_eq!(
            refused(Change::Link(vec![CHOIR.into()])),
            [(CHOIR.to_owned(), Outcome::Failed(Failure::Ineligible))],
            "a locked chat"
        );
    }

    #[tokio::test]
    async fn only_what_whatsapp_accepted_is_filed() {
        let (mut worker, events) = town_worker();
        let groups = |worker: &Worker| -> Vec<ChatId> {
            worker.archive.communities().unwrap()[0]
                .subgroups
                .iter()
                .map(|group| group.id.clone())
                .collect()
        };
        let session = worker.account_session;
        let changed = |change: Change, outcomes: Outcomes| Command::CommunityAnswered {
            session,
            answer: Answer::Changed {
                community: TOWN.into(),
                change,
                outcomes,
            },
        };
        for outcome in [Outcome::Unknown, Outcome::Failed(Failure::NotAdmin)] {
            let change = Change::Link(vec![CHOIR.into()]);
            worker
                .handle_command(changed(change, vec![(CHOIR.into(), outcome)]))
                .await;
            assert!(!groups(&worker).contains(&CHOIR.to_owned()));
        }
        worker
            .handle_command(changed(
                Change::Link(vec![CHOIR.into()]),
                vec![(CHOIR.into(), Outcome::Done)],
            ))
            .await;
        assert!(groups(&worker).contains(&CHOIR.to_owned()));
        let row = worker.archive.chat(CHOIR).unwrap().unwrap();
        assert_eq!(row.parent_group_jid.as_deref(), Some(TOWN));

        worker
            .handle_command(changed(
                Change::Unlink(CHOIR.into()),
                vec![(CHOIR.into(), Outcome::Done)],
            ))
            .await;
        assert!(!groups(&worker).contains(&CHOIR.to_owned()));
        let row = worker.archive.chat(CHOIR).unwrap().unwrap();
        assert_eq!(row.parent_group_jid, None);

        worker
            .handle_command(changed(
                Change::Remove(ADA.into()),
                vec![(ADA.into(), Outcome::Done)],
            ))
            .await;
        let row = worker.archive.chat(CLUB).unwrap().unwrap();
        assert_eq!(row.participants, [ME]);

        worker
            .handle_command(changed(
                Change::Deactivate,
                vec![(TOWN.into(), Outcome::Done)],
            ))
            .await;
        assert!(worker.archive.communities().unwrap().is_empty());
        let row = worker.archive.chat(CLUB).unwrap().unwrap();
        assert_eq!(row.parent_group_jid, None, "the group goes on, on its own");
        assert_eq!(answers(&events).len(), 6);
    }

    #[tokio::test]
    async fn a_created_community_is_listed_and_a_departed_accounts_is_not() {
        let (mut worker, events) = town_worker();
        let created = |session| Command::CommunityAnswered {
            session,
            answer: Answer::Created {
                request: 1,
                result: Ok(Created {
                    community: "120363000000000077@g.us".into(),
                    name: "Allotments".into(),
                    description: None,
                    description_saved: true,
                    picture_saved: true,
                }),
            },
        };
        let session = worker.account_session;
        worker.community_admin.creating = Some(session);
        worker
            .handle_command(created(session.wrapping_sub(1)))
            .await;
        assert!(answers(&events).is_empty());
        assert_eq!(worker.archive.communities().unwrap().len(), 1);
        worker.handle_command(created(session)).await;
        assert_eq!(worker.community_admin.creating, None);
        let listed = worker.archive.communities().unwrap();
        assert_eq!(listed.len(), 2);
        let town = listed.iter().find(|known| known.id == TOWN).unwrap();
        assert_eq!(town.subgroups.len(), 2, "the others keep their groups");
    }
}
