//! What can be told about a message ZapFast cannot show without telling what
//! it says or whose it is: the numbers of the protocol fields it uses and the
//! names of the kinds of block inside.

use super::*;

/// How many block names a report lists.
const NAMES: usize = 40;

/// The report a person copies from an unsupported message.
pub(super) fn report(content: &Content, timestamp: i64, raw: Option<&[u8]>) -> String {
    let kind = match content {
        // Only the words this build files: a placeholder never holds content.
        Content::Unsupported { what } => match what.as_str() {
            UNREADABLE
            | "group invite"
            | "event"
            | "product"
            | "payment"
            | "call"
            | "message"
            | "edited message"
            | "interactive message" => what.as_str(),
            _ => "waiting or unknown",
        },
        Content::PhoneOnly { .. } => "phone only",
        Content::Interactive { .. } => "reply with parts missing",
        _ => "message",
    };
    let time = minute(timestamp);
    let mut lines = vec![
        format!(
            "ZapFast {} ({})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        ),
        format!("type: {kind}"),
        format!("time: {time}"),
    ];
    let Some(raw) = raw else {
        lines.push("payload: none".to_owned());
        return lines.join("\n");
    };
    lines.push(format!("payload: {} bytes", raw.len()));
    lines.push(format!("fields: {}", list(&fields(raw))));
    if let Ok(message) = wa::Message::decode_from_slice(raw) {
        let base = message.base_message();
        let inner = fields(&base.encode_to_vec());
        if inner != fields(raw) {
            lines.push(format!("inner fields: {}", list(&inner)));
        }
        if let Some(reply) = base.rich_response_message.as_option() {
            let mut names: Vec<String> = Vec::new();
            for part in &reply.submessages {
                push(
                    &mut names,
                    format!("part {}", list(&fields(&part.encode_to_vec()))),
                );
            }
            if let Some(value) = reply
                .unified_response
                .as_option()
                .and_then(|unified| unified.data.as_deref())
                .and_then(unified::decode)
            {
                typenames(&value, &mut names);
            }
            lines.push(format!("blocks: {}", names.join(", ")));
        }
    }
    lines.join("\n")
}

/// `timestamp` to the minute, in UTC.
fn minute(timestamp: i64) -> String {
    jiff::Timestamp::from_second(timestamp).map_or_else(
        |_| "unknown".to_owned(),
        |time| time.strftime("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

fn list(numbers: &[u64]) -> String {
    numbers
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn push(names: &mut Vec<String>, name: String) {
    if names.len() < NAMES && !names.contains(&name) {
        names.push(name);
    }
}

/// The `__typename`s in a reply, in order. They name kinds of block, but come
/// from the network, so one that is not a plain identifier is left out.
pub(super) fn typenames(value: &serde_json::Value, names: &mut Vec<String>) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                typenames(item, names);
            }
        }
        serde_json::Value::Object(map) => {
            if let Some(name) = map.get("__typename").and_then(|name| name.as_str())
                && name.len() <= 64
                && name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.chars().all(|c| c.is_ascii_alphabetic())
            {
                push(names, name.to_owned());
            }
            for child in map.values() {
                typenames(child, names);
            }
        }
        _ => {}
    }
}

/// The numbers of the fields at the top of an encoded message, each once.
fn fields(raw: &[u8]) -> Vec<u64> {
    fn varint(raw: &[u8], at: &mut usize) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *raw.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    let mut numbers = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        let Some(key) = varint(raw, &mut at) else {
            break;
        };
        let length = match key & 7 {
            0 => varint(raw, &mut at).map(|_| 0),
            1 => Some(8),
            2 => varint(raw, &mut at).and_then(|length| usize::try_from(length).ok()),
            5 => Some(4),
            _ => None,
        };
        let Some(end) = length.and_then(|length| at.checked_add(length)) else {
            break;
        };
        at = end;
        if !numbers.contains(&(key >> 3)) {
            numbers.push(key >> 3);
        }
    }
    numbers
}
