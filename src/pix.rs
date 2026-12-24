//! A person's own Pix key: checking what they typed, and the message that
//! passes it on.
//!
//! ZapFast only writes the key down and sends it as text. It never moves or
//! asks for money, talks to a bank, or reads a payment code. WhatsApp's own
//! Pix card is an interactive `payment_info` message, which its server refuses
//! (error 473) from a linked device, so no such card is offered.

use std::borrow::Cow;

use crate::i18n::{Locale, gettext};

/// The longest name sent with a key, in characters.
pub const NAME_LIMIT: usize = 80;
/// The longest e-mail address the Pix directory takes, in characters.
const EMAIL_LIMIT: usize = 77;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PixKind {
    #[default]
    Cpf,
    Cnpj,
    Phone,
    Email,
    Random,
}

impl PixKind {
    pub const ALL: [Self; 5] = [
        Self::Cpf,
        Self::Cnpj,
        Self::Phone,
        Self::Email,
        Self::Random,
    ];

    /// The name the archive and WhatsApp's `key_type` both use.
    pub fn code(self) -> &'static str {
        match self {
            Self::Cpf => "CPF",
            Self::Cnpj => "CNPJ",
            Self::Phone => "PHONE",
            Self::Email => "EMAIL",
            Self::Random => "EVP",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.code() == code)
    }

    pub fn label(self, locale: Locale) -> Cow<'static, str> {
        match self {
            Self::Cpf => Cow::Borrowed("CPF"),
            Self::Cnpj => Cow::Borrowed("CNPJ"),
            Self::Phone => gettext(locale, "Phone"),
            Self::Email => gettext(locale, "Email"),
            Self::Random => gettext(locale, "Random key"),
        }
    }

    /// The key as the Pix directory writes it, or `None` when what was typed
    /// is not one of this kind.
    pub fn normalized(self, typed: &str) -> Option<String> {
        let typed = typed.trim();
        match self {
            Self::Cpf => cpf(typed),
            Self::Cnpj => cnpj(typed),
            Self::Phone => phone(typed),
            Self::Email => email(typed),
            Self::Random => random(typed),
        }
    }
}

/// A checked key with the name of whoever holds it.
#[derive(Clone, PartialEq, Eq)]
pub struct PixKey {
    pub kind: PixKind,
    pub key: String,
    pub name: String,
}

/// Neither the key nor the name reaches a log through a debug print.
impl std::fmt::Debug for PixKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PixKey")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl PixKey {
    /// The message that passes the key on: the key alone on its line, so it
    /// is copied without anything around it.
    pub fn text(&self, locale: Locale) -> String {
        let heading =
            gettext(locale, "Pix key ({kind})").replace("{kind}", &self.kind.label(locale));
        let name = gettext(locale, "Name: {name}").replace("{name}", &self.name);
        format!("{heading}\n{}\n{name}", self.key)
    }
}

/// The form a key is written in.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PixDraft {
    pub kind: PixKind,
    pub key: String,
    pub name: String,
}

impl std::fmt::Debug for PixDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PixDraft")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl From<&PixKey> for PixDraft {
    fn from(key: &PixKey) -> Self {
        Self {
            kind: key.kind,
            key: key.key.clone(),
            name: key.name.clone(),
        }
    }
}

/// Why a form is not a key yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixRefusal {
    Key(PixKind),
    Name,
}

impl PixRefusal {
    pub fn said(self, locale: Locale) -> Cow<'static, str> {
        match self {
            Self::Key(PixKind::Cpf) => gettext(locale, "This CPF is not valid."),
            Self::Key(PixKind::Cnpj) => gettext(locale, "This CNPJ is not valid."),
            Self::Key(PixKind::Phone) => {
                gettext(locale, "Enter a Brazilian number with its area code.")
            }
            Self::Key(PixKind::Email) => gettext(locale, "This email address is not valid."),
            Self::Key(PixKind::Random) => gettext(
                locale,
                "A random key has 32 letters and digits in five groups.",
            ),
            Self::Name => gettext(locale, "Enter the name of the key's holder."),
        }
    }
}

impl PixDraft {
    pub fn validated(&self) -> Result<PixKey, PixRefusal> {
        let key = self
            .kind
            .normalized(&self.key)
            .ok_or(PixRefusal::Key(self.kind))?;
        let name = self
            .name
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if name.is_empty() || name.chars().count() > NAME_LIMIT {
            return Err(PixRefusal::Name);
        }
        Ok(PixKey {
            kind: self.kind,
            key,
            name,
        })
    }
}

/// `typed` without the marks its formatting allows, or `None` when it holds
/// anything else, so "123.456.789-09x" is refused instead of cut down.
fn plain(typed: &str, marks: &[char], valid: fn(&char) -> bool) -> Option<String> {
    let kept: String = typed.chars().filter(|c| !marks.contains(c)).collect();
    kept.chars().all(|c| valid(&c)).then_some(kept)
}

/// A modulo 11 check digit over `values` with their `weights`.
fn check_digit(values: &[u32], weights: impl Iterator<Item = u32>) -> u32 {
    let sum: u32 = values
        .iter()
        .zip(weights)
        .map(|(value, weight)| value * weight)
        .sum();
    match sum % 11 {
        0 | 1 => 0,
        rest => 11 - rest,
    }
}

fn cpf(typed: &str) -> Option<String> {
    let key = plain(typed, &['.', '-', ' '], char::is_ascii_digit)?;
    let digits: Vec<u32> = key.chars().filter_map(|c| c.to_digit(10)).collect();
    // One digit repeated passes the sums and is never issued.
    if digits.len() != 11 || digits.iter().all(|digit| *digit == digits[0]) {
        return None;
    }
    (9..11)
        .all(|at| digits[at] == check_digit(&digits[..at], (2..=at as u32 + 1).rev()))
        .then_some(key)
}

/// A company number, whose first twelve characters may be letters since 2026:
/// each counts as its ASCII code less 48, which leaves digits as they are.
fn cnpj(typed: &str) -> Option<String> {
    let key = plain(
        &typed.to_ascii_uppercase(),
        &['.', '-', '/', ' '],
        |c: &char| c.is_ascii_digit() || c.is_ascii_uppercase(),
    )?;
    if key.len() != 14 || !key[12..].chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let values: Vec<u32> = key.bytes().map(|byte| u32::from(byte) - 48).collect();
    if values.iter().all(|value| *value == values[0]) {
        return None;
    }
    // The weights run 2 to 9 from the right and start over.
    let weights = |length: usize| (0..length).rev().map(|at| at as u32 % 8 + 2);
    (12..14)
        .all(|at| values[at] == check_digit(&values[..at], weights(at)))
        .then_some(key)
}

/// A Brazilian number in full, as the directory keeps it: "+5511999990000".
fn phone(typed: &str) -> Option<String> {
    let digits = plain(typed, &['+', '(', ')', '-', '.', ' '], char::is_ascii_digit)?;
    let national = if typed.starts_with('+') || digits.len() > 11 {
        digits.strip_prefix("55")?
    } else {
        digits.strip_prefix('0').unwrap_or(&digits)
    };
    let area = national.get(..2)?;
    let number = &national[2..];
    let shaped = match number.len() {
        9 => number.starts_with('9'),
        8 => matches!(number.as_bytes()[0], b'2'..=b'8'),
        _ => false,
    };
    (shaped && !area.contains('0')).then(|| format!("+55{national}"))
}

fn email(typed: &str) -> Option<String> {
    let typed = typed.to_lowercase();
    let (user, host) = typed.split_once('@')?;
    let label = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let valid = typed.len() <= EMAIL_LIMIT
        && !user.is_empty()
        && !user.starts_with('.')
        && !user.ends_with('.')
        && !user.contains("..")
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(c))
        && host.contains('.')
        && host.split('.').all(label);
    valid.then_some(typed)
}

fn random(typed: &str) -> Option<String> {
    let typed = typed.to_ascii_lowercase();
    let groups: Vec<&str> = typed.split('-').collect();
    (groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|group| group.chars().all(|c| c.is_ascii_hexdigit())))
    .then_some(typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Numbers made up for these tests from the published check-digit rules.
    #[test]
    fn keys_are_checked_and_written_as_the_directory_keeps_them() {
        for (kind, typed, key) in [
            (PixKind::Cpf, "123.456.789-09", "12345678909"),
            (PixKind::Cnpj, "11.222.333/0001-81", "11222333000181"),
            (PixKind::Cnpj, "12.abc.345/01de-35", "12ABC34501DE35"),
            (PixKind::Phone, "(11) 99999-0000", "+5511999990000"),
            (PixKind::Phone, "+55 11 3333-0000", "+551133330000"),
            (PixKind::Phone, "5511999990000", "+5511999990000"),
            (PixKind::Email, " Ana@Example.com ", "ana@example.com"),
            (
                PixKind::Random,
                "123E4567-E89B-12D3-A456-426614174000",
                "123e4567-e89b-12d3-a456-426614174000",
            ),
        ] {
            assert_eq!(kind.normalized(typed).as_deref(), Some(key), "{typed}");
        }
        for (kind, typed) in [
            (PixKind::Cpf, "123.456.789-00"),
            (PixKind::Cpf, "111.111.111-11"),
            (PixKind::Cpf, "12345678909x"),
            (PixKind::Cnpj, "11.222.333/0001-80"),
            (PixKind::Cnpj, "00000000000000"),
            (PixKind::Phone, "99999-0000"),
            (PixKind::Phone, "+1 202 555 0100"),
            (PixKind::Phone, "11 19999-0000"),
            (PixKind::Email, "ana@example"),
            (PixKind::Email, "ana @example.com"),
            (PixKind::Email, "@example.com"),
            (PixKind::Random, "123e4567e89b12d3a456426614174000"),
            (PixKind::Random, ""),
        ] {
            assert_eq!(kind.normalized(typed), None, "{typed}");
        }
    }

    #[test]
    fn the_message_keeps_the_key_alone_on_its_line() {
        let key = PixDraft {
            kind: PixKind::Cpf,
            key: "123.456.789-09".into(),
            name: " Ana\nExemplo ".into(),
        }
        .validated()
        .expect("a valid key");
        assert_eq!(key.name, "Ana Exemplo");
        let text = key.text(Locale::English);
        assert_eq!(text, "Pix key (CPF)\n12345678909\nName: Ana Exemplo");
    }

    #[test]
    fn a_debug_print_shows_neither_the_key_nor_the_name() {
        let draft = PixDraft {
            kind: PixKind::Email,
            key: "ana@example.com".into(),
            name: "Ana Exemplo".into(),
        };
        let key = draft.validated().unwrap();
        let printed = format!(
            "{key:?} {draft:?} {:?} {:?} {:?}",
            crate::sharing::ShareAction::SavePix(key.clone()),
            crate::sharing::ShareCommand::SavePix(key.clone()),
            crate::sharing::ShareEvent::Pix(Some(key.clone())),
        );
        assert!(!printed.contains("ana@"), "{printed}");
        assert!(!printed.contains("Exemplo"), "{printed}");
    }

    #[test]
    fn a_form_says_what_is_missing() {
        let mut draft = PixDraft {
            kind: PixKind::Random,
            ..Default::default()
        };
        assert_eq!(draft.validated(), Err(PixRefusal::Key(PixKind::Random)));
        draft.key = "123e4567-e89b-12d3-a456-426614174000".into();
        assert_eq!(draft.validated(), Err(PixRefusal::Name));
    }
}
