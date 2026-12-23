//! Signs that a stranger's messages are a scam.
//!
//! Everything here runs on this computer, over messages it already has, and
//! nothing about the result leaves it: no text, no reason, not even a log
//! line. The rules are plain word lists, so a warning can always say why it
//! is there. A sign that hardly ever appears in an honest first message
//! warns alone ([`Reason::is_strong`]); one that honest strangers send too
//! (a shortened link, a request for money) only counts beside another.
//!
//! The worker decides whose messages are looked at (`backend/worker/scam.rs`):
//! never a saved contact's, nor those of someone the reader has answered.

use crate::app::App;
use crate::model::{Content, Message};

/// Why a conversation looks like a scam, in the order the warning lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// Asks for the code WhatsApp or a bank sent by SMS.
    AsksForCode,
    /// Says to be someone with a new number, and asks for money.
    NewNumberAndMoney,
    /// A link dressed up as another site.
    DisguisedLink,
    /// A file that installs or runs a program.
    RunnableFile,
    AsksForMoney,
    /// Threatens to block an account or cancel something.
    Threat,
    Prize,
    EasyJob,
    /// A shortened link, which hides where it leads.
    ShortLink,
}

impl Reason {
    /// Whether this sign warns by itself.
    pub fn is_strong(self) -> bool {
        matches!(
            self,
            Self::AsksForCode | Self::NewNumberAndMoney | Self::DisguisedLink | Self::RunnableFile
        )
    }

    pub fn text(self, locale: crate::i18n::Locale) -> std::borrow::Cow<'static, str> {
        use crate::i18n::gettext;
        match self {
            Self::AsksForCode => gettext(
                locale,
                "Asks for a verification code. Never share it: it gives away your account.",
            ),
            Self::NewNumberAndMoney => gettext(
                locale,
                "Says to have a new number and asks for money. Call the old number first.",
            ),
            Self::DisguisedLink => gettext(locale, "Sent a link that imitates another site."),
            Self::RunnableFile => gettext(locale, "Sent a file that can install a program."),
            Self::AsksForMoney => gettext(locale, "Asks for money."),
            Self::Threat => gettext(locale, "Says an account will be blocked or cancelled."),
            Self::Prize => gettext(locale, "Promises a prize."),
            Self::EasyJob => gettext(locale, "Offers easy money or work from home."),
            Self::ShortLink => gettext(locale, "Sent a shortened link that hides where it leads."),
        }
    }
}

/// Someone asking for the code, in the languages the lists cover.
const ASKS: &[&str] = &[
    "me manda",
    "me mande",
    "me envia",
    "me envie",
    "me passa",
    "me passe",
    "me informa",
    "me informe",
    "pode mandar",
    "pode me mandar",
    "pode enviar",
    "pode me enviar",
    "pode informar",
    "envie o codigo",
    "mande o codigo",
    "informe o codigo",
    "informar o codigo",
    "send me",
    "give me",
    "tell me",
    "forward me",
    "share the code",
    "mandame",
    "enviame",
    "pasame",
    "me mandas",
    "me envias",
    "me pasas",
    "envia el codigo",
];
const CODES: &[&str] = &[
    "codigo de verificacao",
    "codigo do whatsapp",
    "codigo de whatsapp",
    "codigo de 6 digitos",
    "codigo de seis digitos",
    "codigo por sms",
    "codigo via sms",
    "codigo sms",
    "codigo que chegou por sms",
    "codigo que chegou no sms",
    "codigo que recebeu por sms",
    "verification code",
    "whatsapp code",
    "6 digit code",
    "six digit code",
    "code by sms",
    "code via sms",
    "sms code",
    "codigo de verificacion",
    "codigo de seis digitos por sms",
    "codigo que te llego por sms",
];
/// A real service tells people to keep the code: such a message is the
/// opposite of a request.
const KEEP_IT: &[&str] = &[
    "nao compartilhe",
    "nunca compartilhe",
    "nao informe",
    "nao passe",
    "nao envie",
    "do not share",
    "don t share",
    "never share",
    "no compartas",
    "no lo compartas",
    "nunca compartas",
];
const NEW_NUMBER: &[&str] = &[
    "troquei de numero",
    "troquei meu numero",
    "troquei o numero",
    "mudei de numero",
    "mudei meu numero",
    "meu novo numero",
    "meu numero novo",
    "esse e meu numero agora",
    "my new number",
    "changed my number",
    "changed numbers",
    "got a new number",
    "cambie de numero",
    "mi nuevo numero",
    "mi numero nuevo",
];
/// Only somebody asking to be paid or lent money: customers offer to pay, and
/// ask for a Pix key, all day long.
const MONEY: &[&str] = &[
    "faz um pix pra mim",
    "faz um pix para mim",
    "faca um pix para",
    "me faz um pix",
    "me faz o pix",
    "me manda um pix",
    "me envia um pix",
    "consegue me fazer um pix",
    "consegue fazer um pix",
    "pode me fazer um pix",
    "me empresta",
    "me emprestar",
    "consegue me transferir",
    "transferir para mim",
    "transferir pra mim",
    "pagar um boleto pra mim",
    "pagar um boleto para mim",
    "pagar uma conta pra mim",
    "pagar uma conta para mim",
    "send me money",
    "lend me",
    "wire me",
    "buy gift cards",
    "send gift cards",
    "gift card code",
    "prestame",
    "me prestas",
    "hazme una transferencia",
    "me puedes transferir",
];
const THREATS: &[&str] = &[
    "conta sera bloqueada",
    "conta foi bloqueada",
    "conta sera suspensa",
    "conta foi suspensa",
    "conta sera cancelada",
    "evitar o bloqueio",
    "evitar a suspensao",
    "cpf sera bloqueado",
    "cpf esta irregular",
    "cpf irregular",
    "compra suspeita",
    "compra nao reconhecida",
    "account will be blocked",
    "account will be suspended",
    "account has been suspended",
    "account has been blocked",
    "account will be closed",
    "avoid suspension",
    "cuenta sera bloqueada",
    "cuenta sera suspendida",
    "cuenta ha sido bloqueada",
];
const PRIZES: &[&str] = &[
    "voce ganhou",
    "voce foi sorteado",
    "voce foi sorteada",
    "foi contemplado",
    "foi contemplada",
    "resgatar seu premio",
    "resgate seu premio",
    "retirar seu premio",
    "you have won",
    "you ve won",
    "claim your prize",
    "you are the winner",
    "has ganado",
    "reclama tu premio",
];
const JOBS: &[&str] = &[
    "renda extra",
    "ganhe por dia",
    "ganhar por dia",
    "ganhos diarios",
    "trabalhe em casa",
    "trabalho em casa",
    "trabalho de meio periodo",
    "vaga de meio periodo",
    "curtir videos",
    "avaliar produtos",
    "tarefas simples",
    "part time job",
    "earn per day",
    "earn daily",
    "work from home",
    "easy tasks",
    "trabajo desde casa",
    "ingresos extra",
    "gana por dia",
];
/// Services that replace an address with a short one.
const SHORTENERS: &[&str] = &[
    "bit.ly",
    "tinyurl.com",
    "cutt.ly",
    "is.gd",
    "t.ly",
    "shorturl.at",
    "rebrand.ly",
    "encurtador.com.br",
    "encurta.ae",
    "tiny.cc",
    "rb.gy",
];
/// Names scams borrow for their addresses. Each is long or odd enough not to
/// be part of an honest site's own words.
const BRANDS: &[&str] = &[
    "whatsapp",
    "correios",
    "nubank",
    "bradesco",
    "santander",
    "itau",
    "mercadolivre",
    "mercadopago",
    "mercadolibre",
    "picpay",
    "serasa",
    "paypal",
    "netflix",
    "instagram",
    "facebook",
];
/// Files that install or run something when opened.
const RUNNABLE: &[&str] = &[
    "apk", "xapk", "apkm", "exe", "scr", "msi", "bat", "cmd", "pif", "vbs", "vbe", "js", "jse",
    "wsf", "hta", "jar", "lnk", "ps1", "iso",
];

/// The signs in `messages`, or none when they are not enough for a warning.
pub fn assess<'a>(messages: impl IntoIterator<Item = &'a Content>) -> Vec<Reason> {
    let mut found = std::collections::BTreeSet::new();
    let (mut new_number, mut money) = (false, false);
    for content in messages {
        if let Content::Document { file_name, .. } = content
            && runnable(file_name)
        {
            found.insert(Reason::RunnableFile);
        }
        let Some(text) = words_of(content) else {
            continue;
        };
        let spoken = spoken(text);
        let says = |phrases: &[&str]| {
            phrases
                .iter()
                .any(|phrase| spoken.contains(&format!(" {phrase} ")))
        };
        if says(CODES) && says(ASKS) && !says(KEEP_IT) {
            found.insert(Reason::AsksForCode);
        }
        new_number |= says(NEW_NUMBER);
        money |= says(MONEY);
        for (phrases, reason) in [
            (THREATS, Reason::Threat),
            (PRIZES, Reason::Prize),
            (JOBS, Reason::EasyJob),
        ] {
            if says(phrases) {
                found.insert(reason);
            }
        }
        for word in text.split_whitespace() {
            if let Some(reason) = link_sign(word) {
                found.insert(reason);
            }
        }
    }
    match (new_number, money) {
        (true, true) => {
            found.insert(Reason::NewNumberAndMoney);
        }
        (false, true) => {
            found.insert(Reason::AsksForMoney);
        }
        _ => {}
    }
    if found.len() >= 2 || found.iter().any(|reason| reason.is_strong()) {
        found.into_iter().collect()
    } else {
        Vec::new()
    }
}

/// The words the sender wrote in a message.
fn words_of(content: &Content) -> Option<&str> {
    match content {
        Content::Text { text, .. } | Content::Interactive { text, .. } => Some(text),
        Content::Image { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. } => caption.as_deref(),
        _ => None,
    }
}

/// `text` without case, accents or punctuation, one space around each word,
/// so a phrase is only found as whole words.
fn spoken(text: &str) -> String {
    let key = crate::util::search_key(text);
    let mut out = String::with_capacity(key.len() + 2);
    out.push(' ');
    for word in key
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        out.push_str(word);
        out.push(' ');
    }
    out
}

fn runnable(file_name: &str) -> bool {
    file_name
        .trim_end_matches(['.', ' '])
        .rsplit_once('.')
        .is_some_and(|(_, extension)| RUNNABLE.contains(&extension.to_ascii_lowercase().as_str()))
}

/// What is wrong with the address in `word`, if it is one.
fn link_sign(word: &str) -> Option<Reason> {
    let word = word
        .trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '/' | '-'))
        .to_lowercase();
    let (web, rest) = match word
        .strip_prefix("https://")
        .or_else(|| word.strip_prefix("http://"))
    {
        Some(rest) => (true, rest),
        None => (false, word.as_str()),
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    // `https://bank.com@elsewhere.net` opens elsewhere.net. Without the
    // scheme it is an email address.
    let host = match authority.rsplit_once('@') {
        Some(_) if web => return Some(Reason::DisguisedLink),
        Some(_) => return None,
        None => authority,
    };
    let host = host.split_once(':').map_or(host, |(host, _)| host);
    if let Ok(address) = host.parse::<std::net::Ipv4Addr>() {
        let local = address.is_private() || address.is_loopback() || address.is_link_local();
        return (web && !local).then_some(Reason::DisguisedLink);
    }
    let host = host.strip_prefix("www.").unwrap_or(host);
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2
        || labels.iter().any(|label| label.is_empty())
        || !labels.last()?.chars().all(char::is_alphabetic)
    {
        return None;
    }
    if SHORTENERS.contains(&host) {
        return Some(Reason::ShortLink);
    }
    // Letters of two alphabets in one word: `аpple` with a Cyrillic а.
    let mixed = labels.iter().any(|label| {
        label.chars().any(|c| c.is_ascii_alphabetic())
            && label.chars().any(|c| c.is_alphabetic() && c > '\u{24f}')
    });
    (mixed || imitates_brand(&labels)).then_some(Reason::DisguisedLink)
}

/// Whether a host borrows a known name without being its site: the name with
/// something hyphenated to it (`correios-taxa.com`), or the whole address of
/// it in front of another one (`correios.com.br.taxa.site`). A site's own
/// subdomain of that name (`whatsapp.shop.com.br`) is common and honest.
fn imitates_brand(labels: &[&str]) -> bool {
    let count = labels.len();
    let suffix = if count >= 3
        && labels[count - 1].len() == 2
        && matches!(labels[count - 2], "com" | "net" | "org" | "gov" | "co")
    {
        2
    } else {
        1
    };
    let site = count - suffix - 1;
    let hyphenated =
        labels[site].contains('-') && labels[site].split('-').any(|part| BRANDS.contains(&part));
    hyphenated
        || labels[..site]
            .windows(2)
            .any(|pair| BRANDS.contains(&pair[0]) && matches!(pair[1], "com" | "net" | "gov"))
}

impl App {
    /// The warning to draw over `chat`: none once the person is saved,
    /// blocked, or answered, even before the worker looks again.
    pub fn scam_warning(&self, chat: &str) -> Option<&[Reason]> {
        let reasons = self.scam_warnings.get(chat)?;
        let answered = self.conversations.get(chat).is_some_and(|conversation| {
            conversation
                .messages
                .iter()
                .any(|message: &Message| message.from_me)
        });
        (!reasons.is_empty()
            && !answered
            && !self.is_saved_contact(chat)
            && !self.blocklist.contains(chat))
        .then_some(reasons.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signs(lines: &[&str]) -> Vec<Reason> {
        let contents: Vec<Content> = lines.iter().map(|line| Content::text(*line)).collect();
        assess(&contents)
    }

    #[test]
    fn strong_signs_warn_alone() {
        for (line, reason) in [
            (
                "Oi! Me manda o código de verificação que chegou aí, por favor",
                Reason::AsksForCode,
            ),
            (
                "Please send me the 6-digit code you just got",
                Reason::AsksForCode,
            ),
            ("Enviame el código de verificación", Reason::AsksForCode),
            (
                "Sua encomenda foi taxada: https://correios-taxa.com/pagar",
                Reason::DisguisedLink,
            ),
            (
                "veja correios.com.br.rastreio.site/abc",
                Reason::DisguisedLink,
            ),
            (
                "https://nubank.com.br@exemplo.net/entrar",
                Reason::DisguisedLink,
            ),
            ("http://203.0.113.9/login", Reason::DisguisedLink),
            ("https://pаypal.com/x", Reason::DisguisedLink),
        ] {
            assert_eq!(signs(&[line]), [reason], "{line}");
        }
    }

    #[test]
    fn a_new_number_and_a_request_for_money_add_up_across_messages() {
        assert_eq!(
            signs(&[
                "Oi mãe, troquei de número, salva esse",
                "Consegue me fazer um Pix? Te devolvo amanhã",
            ]),
            [Reason::NewNumberAndMoney]
        );
    }

    #[test]
    fn weak_signs_need_company() {
        for line in [
            "Trabalho em casa, renda extra garantida",
            "https://bit.ly/abc123",
            "Você ganhou!",
            "Me empresta o carregador?",
            "Sua conta será bloqueada",
        ] {
            assert!(signs(&[line]).is_empty(), "{line}");
        }
        assert_eq!(
            signs(&["Renda extra! Tarefas simples: https://bit.ly/abc123"]),
            [Reason::EasyJob, Reason::ShortLink]
        );
        assert_eq!(
            signs(&["Você ganhou um carro", "resgate em tinyurl.com/x"]),
            [Reason::Prize, Reason::ShortLink]
        );
    }

    /// What honest strangers write, to a person and to a shop.
    #[test]
    fn ordinary_first_messages_do_not_warn() {
        for lines in [
            &["Oi, troquei de número, anota aí. É a Joana"][..],
            &[
                "Boa noite! Vocês entregam no Centro?",
                "Pago no Pix, pode ser?",
            ],
            &["Me manda a chave Pix que já transfiro"],
            &["Posso fazer um Pix de 50 agora e o resto na entrega?"],
            &["Preciso urgente de uma pizza grande"],
            &["O código da entrega é 4821, me informe quando sair"],
            &["Me envia o código do produto?"],
            &["Seu código de verificação é 123456. Não compartilhe este código."],
            &["Your verification code is 123456. Do not share it."],
            &["https://www.correios.com.br/rastreio"],
            &["https://api.whatsapp.com/send?phone=1", "https://wa.me/1"],
            &["Nosso site: whatsapp.minhaloja.com.br"],
            &["https://caixa-de-presente.com.br/kits"],
            &["meu email é ana@nubank-fas.com"],
            &["o servidor é http://192.168.0.10:8080"],
            &["Reunião às 14.30, pode ser?", "versão 1.2.3"],
            &["Vi seu anúncio, ainda está disponível?"],
            &["Nice to meet you! Lunch tomorrow?"],
        ] {
            assert!(signs(lines).is_empty(), "{lines:?}");
        }
    }

    #[test]
    fn programs_warn_and_documents_do_not() {
        for (name, warns) in [
            ("Comprovante.pdf.apk", true),
            ("nota.EXE", true),
            ("foto.scr.", true),
            ("cardapio.pdf", false),
            ("planilha.xlsx", false),
            ("apk", false),
        ] {
            assert_eq!(runnable(name), warns, "{name}");
        }
    }

    #[test]
    fn phrases_match_whole_words_only() {
        assert!(spoken("Código!!  de—verificação").contains(" codigo de verificacao "));
        // "me empresta" is not in "nome emprestado".
        assert!(!spoken("nome emprestado").contains(" me empresta "));
    }
}
