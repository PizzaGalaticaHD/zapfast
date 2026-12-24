//! WhatsApp events: what a card shows, the form that makes one, and how its
//! dates are read. The protocol side is in `backend::worker::events`.

use std::borrow::Cow;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::i18n::{Locale, gettext};
use crate::model::ChatId;

/// The longest title an event takes here, in characters.
pub const NAME_LIMIT: usize = 100;
/// The longest place an event takes here, in characters.
pub const PLACE_LIMIT: usize = 200;
/// The longest description an event takes here, in characters.
pub const DESCRIPTION_LIMIT: usize = 2048;

/// An answer WhatsApp lets a guest give.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventAnswer {
    Going,
    Maybe,
    Declined,
}

impl EventAnswer {
    pub const ALL: [Self; 3] = [Self::Going, Self::Maybe, Self::Declined];

    /// How the archive names it.
    pub fn key(self) -> &'static str {
        match self {
            Self::Going => "going",
            Self::Maybe => "maybe",
            Self::Declined => "declined",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|answer| answer.key() == key)
    }

    pub fn label(self, locale: Locale) -> Cow<'static, str> {
        match self {
            Self::Going => gettext(locale, "Going"),
            Self::Maybe => gettext(locale, "Maybe"),
            Self::Declined => gettext(locale, "Not going"),
        }
    }
}

/// One person's latest answer.
#[derive(Clone, Debug, PartialEq)]
pub struct EventGuest {
    pub id: ChatId,
    pub name: String,
    pub from_me: bool,
    pub answer: EventAnswer,
    /// How many people they bring along.
    pub extra: u32,
    pub timestamp: i64,
}

/// What the worker knows of an event beside its own message. Never stored:
/// it is read from the archived answers each time the message is loaded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventState {
    /// This device holds the key that seals an answer.
    pub can_answer: bool,
    pub guests: Vec<EventGuest>,
}

impl EventState {
    pub fn mine(&self) -> Option<EventAnswer> {
        self.guests
            .iter()
            .find(|guest| guest.from_me)
            .map(|guest| guest.answer)
    }

    pub fn count(&self, answer: EventAnswer) -> usize {
        self.guests
            .iter()
            .filter(|guest| guest.answer == answer)
            .map(|guest| 1 + guest.extra as usize)
            .sum()
    }
}

/// An event as its message shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EventCard {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// Latitude and longitude, when the place names a spot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<(f64, f64)>,
    /// The call link people join the event through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
    #[serde(default)]
    pub canceled: bool,
    /// Whether guests may bring people, kept so a cancellation repeats it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_guests: Option<bool>,
    #[serde(skip)]
    pub state: EventState,
}

impl EventCard {
    /// When it takes place, in words: one moment, or a start and an end.
    pub fn when(&self, locale: Locale) -> Option<String> {
        let start = self.start?;
        let from = crate::util::full_stamp(locale, start);
        let Some(end) = self.end.filter(|&end| end > start) else {
            return Some(from);
        };
        // The day is not repeated for an event that ends on the day it starts.
        let to = if crate::util::day_key(start) == crate::util::day_key(end) {
            crate::util::clock(end)
        } else {
            crate::util::full_stamp(locale, end)
        };
        Some(
            gettext(locale, "{start} to {end}")
                .replace("{start}", &from)
                .replace("{end}", &to),
        )
    }

    /// The event as text, for copying it.
    pub fn text(&self, locale: Locale) -> String {
        let mut lines = vec![self.name.clone()];
        if self.canceled {
            lines.push(gettext(locale, "Event canceled").into_owned());
        }
        lines.extend(self.when(locale));
        lines.extend(self.place.clone());
        lines.extend(self.link.clone());
        lines.extend(self.description.clone());
        lines.join("\n")
    }
}

/// The call an event offers a link for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventCall {
    #[default]
    None,
    Voice,
    Video,
}

/// The new event form, as typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventDraft {
    pub name: String,
    pub start_date: String,
    pub start_time: String,
    /// Whether the event has an end; its fields count only then.
    pub ends: bool,
    pub end_date: String,
    pub end_time: String,
    pub place: String,
    pub description: String,
    pub call: EventCall,
}

/// A checked event, ready to be sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventPlan {
    pub name: String,
    pub description: Option<String>,
    pub place: Option<String>,
    pub start: i64,
    pub end: Option<i64>,
    pub call: EventCall,
}

/// Why a form cannot be sent yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventRefusal {
    Name,
    Start,
    Past,
    End,
    Order,
}

impl EventRefusal {
    pub fn said(self, locale: Locale) -> Cow<'static, str> {
        match self {
            Self::Name => gettext(locale, "Give the event a name."),
            Self::Start => gettext(locale, "Enter the start as day/month/year and hour:minute."),
            Self::Past => gettext(locale, "The event must start in the future."),
            Self::End => gettext(locale, "Enter the end as day/month/year and hour:minute."),
            Self::Order => gettext(locale, "The event must end after it starts."),
        }
    }
}

impl EventDraft {
    /// An empty form starting at the next full hour, the end an hour later.
    pub fn starting_after(now: i64) -> Self {
        let start = (now / 3600 + 1) * 3600;
        let end = start + 3600;
        Self {
            start_date: crate::util::typed_date(start),
            start_time: crate::util::typed_time(start),
            end_date: crate::util::typed_date(end),
            end_time: crate::util::typed_time(end),
            ..Self::default()
        }
    }

    pub fn start(&self) -> Option<i64> {
        moment(&self.start_date, &self.start_time)
    }

    pub fn end(&self) -> Option<i64> {
        moment(&self.end_date, &self.end_time)
    }

    pub fn validated(&self, now: i64) -> Result<EventPlan, EventRefusal> {
        let name = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() || name.chars().count() > NAME_LIMIT {
            return Err(EventRefusal::Name);
        }
        let start = self.start().ok_or(EventRefusal::Start)?;
        if start <= now {
            return Err(EventRefusal::Past);
        }
        let end = if self.ends {
            let end = self.end().ok_or(EventRefusal::End)?;
            if end <= start {
                return Err(EventRefusal::Order);
            }
            Some(end)
        } else {
            None
        };
        let filled = |text: &str| {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        };
        Ok(EventPlan {
            name,
            description: filled(&self.description),
            place: filled(&self.place),
            start,
            end,
            call: self.call,
        })
    }
}

fn moment(date: &str, time: &str) -> Option<i64> {
    let (hour, minute) = parse_time(time)?;
    crate::util::local_moment(parse_date(date)?, hour, minute).map(|(at, _)| at)
}

/// A typed date: day, month and year in that order, however they are
/// separated, or year first as ISO 8601 writes it. The form shows the date
/// back with the month's name, so a reader used to another order sees it.
pub fn parse_date(text: &str) -> Option<Date> {
    let parts: Vec<&str> = text
        .trim()
        .split(['/', '-', '.', ' '])
        .filter(|part| !part.is_empty())
        .collect();
    let [first, month, last] = parts.as_slice() else {
        return None;
    };
    let (day, year) = if first.len() == 4 {
        (last, first)
    } else {
        (first, last)
    };
    let year: i16 = match year.len() {
        2 => 2000 + year.parse::<i16>().ok()?,
        4 => year.parse().ok()?,
        _ => return None,
    };
    Date::new(year, month.parse().ok()?, day.parse().ok()?).ok()
}

/// A typed time: "14:30", "14h30", "14h" or "2:30 pm".
pub fn parse_time(text: &str) -> Option<(i8, i8)> {
    let text = text.trim().to_lowercase();
    let (digits, half) = match text.strip_suffix("pm") {
        Some(rest) => (rest.trim_end(), Some(12)),
        None => match text.strip_suffix("am") {
            Some(rest) => (rest.trim_end(), Some(0)),
            None => (text.as_str(), None),
        },
    };
    let (hour, minute) = digits.split_once([':', 'h']).unwrap_or((digits, ""));
    // "14" alone may be anything; an hour needs its mark.
    if minute.is_empty() && half.is_none() && !digits.ends_with('h') {
        return None;
    }
    let mut hour: i8 = hour.trim().parse().ok()?;
    let minute: i8 = if minute.is_empty() {
        0
    } else {
        minute.trim().parse().ok()?
    };
    if let Some(half) = half {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + half;
    }
    ((0..24).contains(&hour) && (0..60).contains(&minute)).then_some((hour, minute))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_are_read_as_people_type_them() {
        let date = jiff::civil::date(2027, 3, 5);
        for typed in ["05/03/2027", "5/3/27", "5.3.2027", "2027-03-05"] {
            assert_eq!(parse_date(typed), Some(date), "{typed}");
        }
        for typed in ["", "31/02/2027", "5/3", "tomorrow", "1/13/2027"] {
            assert_eq!(parse_date(typed), None, "{typed}");
        }
        assert_eq!(parse_time("14:30"), Some((14, 30)));
        assert_eq!(parse_time("14h30"), Some((14, 30)));
        assert_eq!(parse_time("9h"), Some((9, 0)));
        assert_eq!(parse_time("2:30 PM"), Some((14, 30)));
        assert_eq!(parse_time("12:05 am"), Some((0, 5)));
        for typed in ["", "14", "24:00", "12:60", "13:00 pm"] {
            assert_eq!(parse_time(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_form_is_refused_until_it_names_a_future_event() {
        let now = 1_800_000_000;
        let mut draft = EventDraft::starting_after(now);
        assert_eq!(draft.validated(now), Err(EventRefusal::Name));
        draft.name = "  Team   lunch ".into();
        let plan = draft.validated(now).expect("a complete form");
        assert_eq!(plan.name, "Team lunch");
        assert!(plan.start > now);
        assert_eq!(plan.end, None, "an end the form does not ask for");
        draft.ends = true;
        assert_eq!(
            draft.validated(now).unwrap().end,
            Some(plan.start + 3600),
            "the prefilled end"
        );
        draft.end_time.clear();
        assert_eq!(draft.validated(now), Err(EventRefusal::End));
        (draft.end_date, draft.end_time) = (draft.start_date.clone(), draft.start_time.clone());
        assert_eq!(draft.validated(now), Err(EventRefusal::Order));
        draft.start_date = "01/01/2020".into();
        assert_eq!(draft.validated(now), Err(EventRefusal::Past));
        draft.start_date = "someday".into();
        assert_eq!(draft.validated(now), Err(EventRefusal::Start));
    }

    #[test]
    fn a_card_states_the_day_once() {
        let _clock = crate::util::fixed_clock::set(crate::util::fixed_clock::Clock {
            now: 0,
            zone: jiff::tz::TimeZone::UTC,
            twelve_hour: false,
        });
        let mut card = EventCard {
            name: "Lunch".into(),
            start: Some(1_800_000_000),
            end: Some(1_800_003_600),
            ..Default::default()
        };
        let when = card.when(Locale::English).unwrap();
        assert_eq!(when.matches("2027").count(), 1, "{when}");
        card.end = Some(1_800_090_000);
        let when = card.when(Locale::English).unwrap();
        assert_eq!(when.matches("2027").count(), 2, "{when}");
    }
}
