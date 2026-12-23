//! Reminders to send a message: the text waits in this computer's encrypted
//! archive, and at the chosen time ZapFast says so and offers to put it in the
//! message field. The person sends it.
//!
//! Nothing here, in the archive's `reminders` table, in the worker's handler or
//! in the views sends a message or talks to WhatsApp. WhatsApp forbids
//! automated sending and bans accounts for it, so a reminder must never grow a
//! path to a send: a test reads these files for one.

use jiff::civil::Date;

use crate::i18n::{Locale, gettext};
use crate::model::{AccountId, ChatId};

/// The soonest a reminder may be set for, from now.
pub const MIN_AHEAD: i64 = 10 * 60;
/// The furthest a reminder may be set for, from now.
pub const MAX_AHEAD: i64 = 14 * 86_400;
/// How long after its time a reminder nobody acted on counts as overdue.
const LATE: i64 = 2 * 60;
/// The longest text WhatsApp takes, in characters.
pub const TEXT_LIMIT: usize = 65_536;

/// A text waiting for its person to send it.
#[derive(Clone, PartialEq, Eq)]
pub struct Reminder {
    /// Its row in the archive, never used twice. Zero before it is stored.
    pub id: i64,
    pub chat: ChatId,
    pub text: String,
    /// People picked with `@` in the text: their id and the name shown.
    pub mentions: Vec<(String, String)>,
    /// The moment it is due, as a Unix time: a new time zone or a clock
    /// change shows another hour and never moves it.
    pub at: i64,
    /// Seconds east of UTC at `at`, where the reminder was set. Another
    /// offset now means the time zone changed since.
    pub offset: i32,
    /// Whether the person was told it is due, which happens once.
    pub announced: bool,
}

/// Leaves the text and the chat out: what is written here may reach a log.
impl std::fmt::Debug for Reminder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reminder")
            .field("id", &self.id)
            .field("at", &self.at)
            .field("announced", &self.announced)
            .finish_non_exhaustive()
    }
}

/// Where a reminder stands against the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Waiting,
    Due,
    Overdue,
}

impl Reminder {
    /// One announced stays due if the clock is then set back: it was
    /// announced already and is not announced again.
    pub fn standing(&self, now: i64) -> Standing {
        if self.at > now && !self.announced {
            Standing::Waiting
        } else if now.saturating_sub(self.at) < LATE {
            Standing::Due
        } else {
            Standing::Overdue
        }
    }

    /// When what it shows next changes: it comes due, or grows overdue.
    pub fn next_change(&self, now: i64) -> Option<i64> {
        match self.standing(now) {
            Standing::Waiting => Some(self.at),
            // Not told yet, with the display off: look again in a while.
            Standing::Due | Standing::Overdue if !self.announced => Some(now.saturating_add(LATE)),
            Standing::Due => Some(self.at.saturating_add(LATE)),
            Standing::Overdue => None,
        }
    }

    /// Whether the person still has to be told it is due.
    pub fn unannounced(&self, now: i64) -> bool {
        !self.announced && self.at <= now
    }
}

/// What the interface asks of the archive. None of it reaches WhatsApp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Stores a new reminder (`id` zero) or replaces the one with its id.
    Save(Reminder),
    /// The person was told about the reminder set for `at`.
    Announced {
        id: i64,
        at: i64,
    },
    Delete(i64),
}

/// What the reminders dialog shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// One chat's reminders, or every account's with `None`.
    List(Option<ChatId>),
    /// The reminder being written, kept in `App::reminder_editor`.
    Editor,
    /// The message field already holds something: what to do with it.
    Conflict(i64),
}

/// How a reminder's text joins what the message field already holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Replace,
    Append,
}

/// What the views ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Starts a reminder from the open chat's message field.
    New,
    /// The shortcut: a reminder from what is written, else the list.
    Shortcut,
    Show(Option<ChatId>),
    Edit {
        account: AccountId,
        id: i64,
    },
    Save,
    /// Opens the reminder's chat with its text in the message field.
    Open {
        account: AccountId,
        id: i64,
    },
    Place {
        id: i64,
        how: Place,
    },
    /// Cancels a reminder, or dismisses one that is due.
    Dismiss {
        account: AccountId,
        id: i64,
    },
}

/// A clicked notification carries the reminder where a message's carries its
/// id, so it takes the same way through the app lock and the accounts.
/// WhatsApp never gives a message such an id.
const TARGET: &str = "zapfast-reminder-";
/// The target of a notification about several reminders: the list.
pub const LIST_TARGET: i64 = 0;

pub fn target(id: i64) -> String {
    format!("{TARGET}{id}")
}

/// The reminder a notification's target names, if it names one.
pub fn targeted(message: &str) -> Option<i64> {
    message.strip_prefix(TARGET)?.parse().ok()
}

/// A quick choice of time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    HalfHour,
    Hour,
    ThreeHours,
    Evening,
    Tomorrow,
    Monday,
}

impl Preset {
    pub const ALL: [Self; 6] = [
        Self::HalfHour,
        Self::Hour,
        Self::ThreeHours,
        Self::Evening,
        Self::Tomorrow,
        Self::Monday,
    ];

    /// When it falls, or `None` when that is too soon to offer.
    pub fn at(self, now: i64) -> Option<i64> {
        let today = crate::util::day_key(now)?;
        let on = |day: Date, hour| crate::util::local_moment(day, hour, 0).map(|(at, _)| at);
        let at = match self {
            Self::HalfHour => whole_minute(now + 30 * 60),
            Self::Hour => whole_minute(now + 3_600),
            Self::ThreeHours => whole_minute(now + 3 * 3_600),
            Self::Evening => on(today, 18)?,
            Self::Tomorrow => on(today.tomorrow().ok()?, 9)?,
            Self::Monday => {
                // Tomorrow has a button of its own.
                let mut day = today.tomorrow().ok()?.tomorrow().ok()?;
                while day.weekday() != jiff::civil::Weekday::Monday {
                    day = day.tomorrow().ok()?;
                }
                on(day, 9)?
            }
        };
        (now + MIN_AHEAD..=now + MAX_AHEAD)
            .contains(&at)
            .then_some(at)
    }

    pub fn label(self, locale: Locale) -> String {
        match self {
            Self::HalfHour => gettext(locale, "In 30 minutes"),
            Self::Hour => gettext(locale, "In 1 hour"),
            Self::ThreeHours => gettext(locale, "In 3 hours"),
            Self::Evening => gettext(locale, "This evening"),
            Self::Tomorrow => gettext(locale, "Tomorrow morning"),
            Self::Monday => gettext(locale, "Monday morning"),
        }
        .into_owned()
    }
}

/// Up to the next whole minute, which is all the time field can say.
fn whole_minute(at: i64) -> i64 {
    at.div_euclid(60) * 60 + if at.rem_euclid(60) > 0 { 60 } else { 0 }
}

/// Why a time cannot be saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The time field does not hold a time of day.
    NotATime,
    TooSoon,
    TooFar,
}

impl Problem {
    pub fn text(self, locale: Locale) -> String {
        match self {
            Self::NotATime => gettext(locale, "Type a time such as 18:30."),
            Self::TooSoon => gettext(locale, "Choose a time at least 10 minutes from now."),
            Self::TooFar => gettext(locale, "Choose a time within the next 14 days."),
        }
        .into_owned()
    }
}

/// Reads a time of day: "18:30", "18h30", "18.30", "1830", "9", "6:30 pm".
pub fn parse_time(text: &str) -> Option<(i8, i8)> {
    let text = text.trim().to_lowercase();
    let (digits, half) = if let Some(rest) = text.strip_suffix("am") {
        (rest.trim_end(), Some(0))
    } else if let Some(rest) = text.strip_suffix("pm") {
        (rest.trim_end(), Some(12))
    } else {
        (text.as_str(), None)
    };
    let number = |part: &str| -> Option<i8> {
        (!part.is_empty() && part.len() <= 2 && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let (hour, minute) = if let Some((hour, minute)) = digits.split_once([':', 'h', '.']) {
        let minute = if minute.is_empty() {
            0
        } else {
            number(minute).filter(|_| minute.len() == 2)?
        };
        (number(hour)?, minute)
    } else if digits.is_ascii() && (3..=4).contains(&digits.len()) {
        let (hour, minute) = digits.split_at(digits.len() - 2);
        (number(hour)?, number(minute)?)
    } else {
        (number(digits)?, 0)
    };
    let hour = match half {
        Some(half) => (1..=12).contains(&hour).then_some(hour % 12 + half)?,
        None => hour,
    };
    ((0..24).contains(&hour) && (0..60).contains(&minute)).then_some((hour, minute))
}

/// The reminder being written or changed.
#[derive(Clone, PartialEq, Eq)]
pub struct Editor {
    /// Zero for a new reminder.
    pub id: i64,
    pub chat: ChatId,
    pub text: String,
    pub mentions: Vec<(String, String)>,
    pub day: Date,
    pub time: String,
    /// The moment behind the day and time fields until one of them changes:
    /// an hour the clocks repeat reads the same twice.
    exact: Option<i64>,
    /// The time the reminder had, which it may keep even when it is closer
    /// than a new one may be.
    kept: Option<i64>,
    /// What the message field held when this opened: saving takes it away.
    pub source: Option<String>,
    /// Whether files staged beside the text stay behind.
    pub attachments: bool,
    /// Whether the text was a reply, whose quote stays behind.
    pub reply: bool,
    /// The list this was opened from, to go back to.
    pub back: Option<Option<ChatId>>,
    /// Asks the view to focus the text once.
    pub focus: bool,
}

/// Leaves the text and the chat out, as [`Reminder`]'s does.
impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Editor {
    /// A new reminder, an hour from now until another time is chosen.
    pub fn new(chat: ChatId, text: String, mentions: Vec<(String, String)>, now: i64) -> Self {
        let mut editor = Self {
            id: 0,
            chat,
            text,
            mentions,
            day: crate::util::today(),
            time: String::new(),
            exact: None,
            kept: None,
            source: None,
            attachments: false,
            reply: false,
            back: None,
            focus: true,
        };
        editor.choose(whole_minute(now + 3_600));
        editor
    }

    /// Changes a stored reminder. One whose time has come starts an hour
    /// from now, since that time cannot be kept.
    pub fn change(reminder: &Reminder, now: i64) -> Self {
        let mut editor = Self::new(
            reminder.chat.clone(),
            reminder.text.clone(),
            reminder.mentions.clone(),
            now,
        );
        editor.id = reminder.id;
        if reminder.standing(now) == Standing::Waiting {
            editor.choose(reminder.at);
            editor.kept = Some(reminder.at);
        }
        editor
    }

    pub fn choose(&mut self, at: i64) {
        if let Some(day) = crate::util::day_key(at) {
            self.day = day;
        }
        self.time = crate::util::clock(at);
        self.exact = Some(at);
    }

    pub fn choose_day(&mut self, day: Date) {
        if self.day != day {
            self.day = day;
            self.exact = None;
        }
    }

    /// The time field was typed in.
    pub fn time_typed(&mut self) {
        self.exact = None;
    }

    /// The moment the fields name, and whether that time exists: when the
    /// clocks go forward some do not, and the moment moves past the gap.
    pub fn moment(&self) -> Option<(i64, bool)> {
        if let Some(at) = self.exact {
            return Some((at, true));
        }
        let (hour, minute) = parse_time(&self.time)?;
        crate::util::local_moment(self.day, hour, minute)
    }

    /// The moment to save, or what is wrong with it.
    pub fn check(&self, now: i64) -> Result<i64, Problem> {
        let (at, _) = self.moment().ok_or(Problem::NotATime)?;
        if self.kept == Some(at) && at > now {
            Ok(at)
        } else if at < now + MIN_AHEAD {
            Err(Problem::TooSoon)
        } else if at > now + MAX_AHEAD {
            Err(Problem::TooFar)
        } else {
            Ok(at)
        }
    }

    /// The days to choose from: today and the fourteen after it.
    pub fn days() -> Vec<Date> {
        std::iter::successors(Some(crate::util::today()), |day| day.tomorrow().ok())
            .take(15)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::fixed_clock::{Clock, set};

    /// Nine on a Wednesday morning, 23 December 2026, in Brazil.
    const NOW: i64 = 1_798_027_200;

    fn at(now: i64, zone: &str) -> crate::util::fixed_clock::Guard {
        set(Clock {
            now,
            zone: jiff::tz::TimeZone::posix(zone).unwrap(),
            twelve_hour: false,
        })
    }

    fn reminder(at: i64) -> Reminder {
        Reminder {
            id: 7,
            chat: "15550001111@s.whatsapp.net".into(),
            text: "Synthetic secret".into(),
            mentions: Vec::new(),
            at,
            offset: -10_800,
            announced: false,
        }
    }

    /// The rule that matters most: no file of this feature names a way to
    /// send. A message goes out only through the message field.
    #[test]
    fn no_reminder_code_can_send() {
        for (name, source) in [
            ("reminders.rs", include_str!("reminders.rs")),
            ("archive", include_str!("archive/reminders.rs")),
            ("worker", include_str!("backend/worker/reminders.rs")),
            ("app", include_str!("app/reminders.rs")),
            ("ui", include_str!("ui/reminders.rs")),
        ] {
            // The tests at the end of a file do name them, to check.
            let code = source.split("#[cfg(test)]").next().unwrap();
            for word in [
                "SendText",
                "SendPending",
                "SendRecording",
                "SendVoice",
                "SendFiles",
                "send_text",
                "send_pending",
                "send_message",
                "Forward",
                "self.client",
                "tell_phone",
            ] {
                assert!(!code.contains(word), "{name} names {word}");
            }
        }
    }

    #[test]
    fn debug_output_never_holds_the_text_or_the_chat() {
        let _clock = at(NOW, "<-03>3");
        let reminder = reminder(NOW);
        let editor = Editor::change(&reminder, NOW);
        let said = format!(
            "{reminder:?} {:?} {editor:?}",
            Request::Save(reminder.clone())
        );
        assert!(!said.contains("secret") && !said.contains("1555"), "{said}");
    }

    #[test]
    fn a_reminder_waits_comes_due_and_turns_overdue() {
        let mut reminder = reminder(NOW);
        assert_eq!(reminder.standing(NOW - 1), Standing::Waiting);
        assert!(!reminder.unannounced(NOW - 1));
        assert_eq!(reminder.standing(NOW), Standing::Due);
        assert!(reminder.unannounced(NOW));
        assert_eq!(reminder.standing(NOW + LATE), Standing::Overdue);
        // Announced, then the clock is set back a day: still due, and silent.
        reminder.announced = true;
        assert_eq!(reminder.standing(NOW - 86_400), Standing::Due);
        assert!(!reminder.unannounced(NOW + 86_400));
    }

    #[test]
    fn times_are_read_as_people_type_them() {
        for (typed, expected) in [
            ("18:30", Some((18, 30))),
            (" 18h30 ", Some((18, 30))),
            ("18h", Some((18, 0))),
            ("18.30", Some((18, 30))),
            ("1830", Some((18, 30))),
            ("930", Some((9, 30))),
            ("9", Some((9, 0))),
            ("6:30 PM", Some((18, 30))),
            ("12:05 am", Some((0, 5))),
            ("12 pm", Some((12, 0))),
            ("", None),
            ("24:00", None),
            ("18:60", None),
            ("18:3", None),
            ("13 pm", None),
            ("+9:00", None),
            ("çé0", None),
            ("noon", None),
        ] {
            assert_eq!(parse_time(typed), expected, "{typed:?}");
        }
    }

    #[test]
    fn only_ten_minutes_to_fourteen_days_can_be_saved() {
        let _clock = at(NOW, "<-03>3");
        let mut editor = Editor::new("1@s.whatsapp.net".into(), "Hi".into(), Vec::new(), NOW);
        assert_eq!(editor.check(NOW), Ok(NOW + 3_600));
        for (moment, expected) in [
            (NOW, Err(Problem::TooSoon)),
            (NOW + MIN_AHEAD - 60, Err(Problem::TooSoon)),
            (NOW + MIN_AHEAD, Ok(NOW + MIN_AHEAD)),
            (NOW + MAX_AHEAD, Ok(NOW + MAX_AHEAD)),
            (NOW + MAX_AHEAD + 60, Err(Problem::TooFar)),
        ] {
            editor.choose(moment);
            assert_eq!(editor.check(NOW), expected);
            // The same through the fields the person sees.
            editor.time_typed();
            assert_eq!(editor.check(NOW), expected);
        }
        editor.time = "later".into();
        assert_eq!(editor.check(NOW), Err(Problem::NotATime));
        assert_eq!(Editor::days().len(), 15);
    }

    #[test]
    fn a_waiting_reminder_keeps_its_time_when_only_its_text_changes() {
        let _clock = at(NOW, "<-03>3");
        let soon = reminder(NOW + 120);
        let mut editor = Editor::change(&soon, NOW);
        assert_eq!(editor.check(NOW), Ok(NOW + 120));
        // Not once that time has passed, nor for another as close.
        assert_eq!(editor.check(NOW + 120), Err(Problem::TooSoon));
        editor.choose(NOW + 180);
        assert_eq!(editor.check(NOW), Err(Problem::TooSoon));
        // One that is due is moved ahead.
        assert_eq!(
            Editor::change(&reminder(NOW - 60), NOW).check(NOW),
            Ok(NOW + 3_600)
        );
    }

    #[test]
    fn quick_choices_fall_inside_the_limits() {
        let _clock = at(NOW, "<-03>3");
        for preset in Preset::ALL {
            let at = preset.at(NOW).unwrap();
            assert!(
                (NOW + MIN_AHEAD..=NOW + MAX_AHEAD).contains(&at),
                "{preset:?}"
            );
        }
        assert_eq!(
            crate::util::clock(Preset::Evening.at(NOW).unwrap()),
            "18:00"
        );
        assert_eq!(
            crate::util::day_key(Preset::Monday.at(NOW).unwrap()).unwrap(),
            jiff::civil::date(2026, 12, 28)
        );
        // Too late in the day for this evening.
        assert_eq!(Preset::Evening.at(NOW + 9 * 3_600), None);
        // Seconds round up, never under the time asked for.
        assert_eq!(Preset::Hour.at(NOW + 1), Some(NOW + 3_660));
    }

    /// Clocks going forward skip 02:00 to 03:00 here, and going back repeat
    /// 01:00 to 02:00 (the United States' rules, in 2026).
    #[test]
    fn clock_changes_move_a_missing_hour_and_tell_a_repeated_one_apart() {
        let zone = "EST5EDT,M3.2.0,M11.1.0";
        let now = 1_772_884_800; // 7 March 2026, 12:00 UTC.
        let clock = at(now, zone);
        let mut editor = Editor::new("1@s.whatsapp.net".into(), "Hi".into(), Vec::new(), now);
        editor.choose_day(jiff::civil::date(2026, 3, 8));
        editor.time = "02:30".into();
        editor.time_typed();
        let (moment, exists) = editor.moment().unwrap();
        assert!(!exists);
        assert_eq!(crate::util::clock(moment), "03:30");
        editor.time = "03:30".into();
        assert_eq!(editor.moment(), Some((moment, true)));
        drop(clock);

        let now = 1_793_509_200; // 1 November 2026, 05:00 UTC: 01:00 EDT.
        let _clock = at(now, zone);
        let hour = Preset::Hour.at(now).unwrap();
        assert_eq!(hour, now + 3_600, "an hour is an hour");
        assert_eq!(crate::util::clock(hour), "01:00");
        editor.choose(hour);
        assert_eq!(editor.check(now), Ok(hour), "the second 01:00 is kept");
    }

    /// Travelling changes the hour shown, never the moment.
    #[test]
    fn another_time_zone_keeps_the_moment() {
        let due = NOW + 3_600;
        {
            let _clock = at(NOW, "<-03>3");
            assert_eq!(crate::util::clock(due), "10:00");
            assert_eq!(crate::util::utc_offset(due), Some(-10_800));
            assert_eq!(crate::util::offset_label(-10_800), "UTC−03:00");
        }
        let _clock = at(NOW, "CET-1");
        assert_eq!(crate::util::clock(due), "14:00");
        assert_ne!(crate::util::utc_offset(due), Some(reminder(due).offset));
        assert_eq!(reminder(due).standing(NOW), Standing::Waiting);
        assert_eq!(crate::util::offset_label(19_800), "UTC+05:30");
        assert_eq!(crate::util::offset_label(0), "UTC+00:00");
    }

    #[test]
    fn a_notification_target_names_its_reminder() {
        assert_eq!(targeted(&target(42)), Some(42));
        assert_eq!(targeted(&target(LIST_TARGET)), Some(LIST_TARGET));
        assert_eq!(targeted("3EB0ABCDEF"), None);
    }
}
