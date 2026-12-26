//! Saved texts the composer offers after a `/`, kept on this computer.
//!
//! A text can hold fields, filled when it goes in the composer so the reader
//! sees them before sending: the person's name and a greeting for the hour.

use serde::{Deserialize, Serialize};

use crate::i18n::{Locale, gettext};

/// Most quick replies kept.
pub const LIMIT: usize = 100;
/// Longest shortcut and text, in characters.
pub const SHORTCUT_LIMIT: usize = 30;
pub const TEXT_LIMIT: usize = 4000;

/// One saved text, called by typing `/` and its shortcut.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickReply {
    pub shortcut: String,
    pub text: String,
}

impl QuickReply {
    /// What was typed in the manager, tidied; `None` while either is empty.
    pub fn typed(shortcut: &str, text: &str) -> Option<Self> {
        let shortcut: String = shortcut
            .trim()
            .trim_start_matches('/')
            .chars()
            .filter(|character| !character.is_whitespace())
            .take(SHORTCUT_LIMIT)
            .collect();
        let text: String = text.trim().chars().take(TEXT_LIMIT).collect();
        (!shortcut.is_empty() && !text.is_empty()).then_some(Self { shortcut, text })
    }
}

/// What the composer looks up: all of it after a leading `/`, on one line.
pub fn query(composer: &str) -> Option<&str> {
    composer
        .strip_prefix('/')
        .filter(|query| !query.contains('\n'))
}

/// The replies `query` finds, by position: shortcuts that start with it,
/// then those holding it, then texts holding it.
pub fn matching(replies: &[QuickReply], query: &str) -> Vec<usize> {
    let needle = crate::util::search_key(query.trim());
    let mut found: Vec<(u8, usize)> = replies
        .iter()
        .enumerate()
        .filter_map(|(index, reply)| {
            let shortcut = crate::util::search_key(&reply.shortcut);
            let rank = if shortcut.starts_with(&needle) {
                0
            } else if shortcut.contains(&needle) {
                1
            } else if crate::util::search_key(&reply.text).contains(&needle) {
                2
            } else {
                return None;
            };
            Some((rank, index))
        })
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, index)| index).collect()
}

/// The greeting for an hour of the day, as it starts a sentence.
pub fn greeting(locale: Locale, hour: i8) -> String {
    match hour {
        5..=11 => gettext(locale, "Good morning"),
        12..=17 => gettext(locale, "Good afternoon"),
        _ => gettext(locale, "Good evening"),
    }
    .into_owned()
}

/// Fills a text's fields in one pass, so what goes in is never read as a
/// field itself. Without a name, its field goes along with the comma and the
/// space it leaves; an unknown field stays as written.
pub fn fill(text: &str, name: Option<&str>, greeting: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let Some(close) = rest.find('}') else {
            break;
        };
        let field = rest[1..close].trim().to_lowercase();
        let after = &rest[close + 1..];
        match field.as_str() {
            "nome" | "name" => match name {
                Some(name) => out.push_str(name),
                None => {
                    rest = without_name(&mut out, after);
                    continue;
                }
            },
            "saudação" | "saudacao" | "greeting" => {
                if starts_sentence(&out) {
                    out.push_str(greeting);
                } else {
                    let mut letters = greeting.chars();
                    out.extend(letters.next().into_iter().flat_map(char::to_lowercase));
                    out.push_str(letters.as_str());
                }
            }
            _ => {
                // Only the brace is passed over: a field may start inside.
                out.push('{');
                rest = &rest[1..];
                continue;
            }
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn starts_sentence(before: &str) -> bool {
    before.ends_with('\n')
        || before
            .trim_end()
            .chars()
            .next_back()
            .is_none_or(|last| matches!(last, '.' | '!' | '?' | '…' | ':'))
}

/// Closes the gap a missing name leaves; returns what follows it.
fn without_name<'a>(out: &mut String, after: &'a str) -> &'a str {
    if out.is_empty() || out.ends_with('\n') {
        return after.trim_start_matches([',', ' ']);
    }
    if out.ends_with(' ') {
        out.pop();
        let punctuation = after
            .chars()
            .next()
            .is_none_or(|next| matches!(next, ',' | '.' | '!' | '?' | ';' | ':' | '\n'));
        if punctuation && out.ends_with(',') {
            out.pop();
        }
    }
    after
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(shortcut: &str, text: &str) -> QuickReply {
        QuickReply {
            shortcut: shortcut.into(),
            text: text.into(),
        }
    }

    #[test]
    fn a_quick_reply_query_is_one_line_after_a_leading_slash() {
        assert_eq!(query("/"), Some(""));
        assert_eq!(query("/bom dia"), Some("bom dia"));
        assert_eq!(query("e/ou"), None);
        assert_eq!(query(" /a"), None);
        assert_eq!(query("/a\nb"), None);
    }

    #[test]
    fn quick_replies_match_by_shortcut_before_text() {
        let replies = [
            reply("fim", "Obrigado pelo endereço"),
            reply("meu-end", "Rua A"),
            reply("endereco", "Rua B"),
        ];
        assert_eq!(matching(&replies, "END"), [2, 1, 0]);
        assert_eq!(matching(&replies, ""), [0, 1, 2]);
        assert!(matching(&replies, "nada").is_empty());
    }

    #[test]
    fn typed_quick_replies_are_tidied_and_limited() {
        let typed = QuickReply::typed(" /bom dia ", "  Olá\nTudo bem? ").unwrap();
        assert_eq!(typed, reply("bomdia", "Olá\nTudo bem?"));
        assert!(QuickReply::typed("/", "Olá").is_none());
        assert!(QuickReply::typed("a", "  ").is_none());
        let long = QuickReply::typed(&"a".repeat(99), &"é".repeat(5000)).unwrap();
        assert_eq!(long.shortcut.chars().count(), SHORTCUT_LIMIT);
        assert_eq!(long.text.chars().count(), TEXT_LIMIT);
    }

    #[test]
    fn the_greeting_follows_the_hour() {
        let at = |hour| greeting(Locale::PortugueseBrazil, hour);
        assert_eq!([at(4), at(5), at(11)], ["Boa noite", "Bom dia", "Bom dia"]);
        assert_eq!(
            [at(12), at(17), at(18)],
            ["Boa tarde", "Boa tarde", "Boa noite"]
        );
    }

    #[test]
    fn fields_are_filled_once() {
        let fill = |text| fill(text, Some("{saudação}"), "Bom dia");
        assert_eq!(fill("{saudação}, {nome}!"), "Bom dia, {saudação}!");
        assert_eq!(fill("Oi, {SAUDACAO}. {saudação}"), "Oi, bom dia. Bom dia");
        assert_eq!(fill("{outro} {nome"), "{outro} {nome");
        assert_eq!(fill("{a {name}}"), "{a {saudação}}");
    }

    #[test]
    fn a_missing_name_leaves_no_gap() {
        let fill = |text| fill(text, None, "Bom dia");
        assert_eq!(fill("Olá {nome}, tudo bem?"), "Olá, tudo bem?");
        assert_eq!(fill("Olá, {nome}!"), "Olá!");
        assert_eq!(fill("Olá, {nome}"), "Olá");
        assert_eq!(fill("{nome}, {saudação}"), "Bom dia");
        assert_eq!(fill("Oi {nome} tudo bem"), "Oi tudo bem");
    }
}
