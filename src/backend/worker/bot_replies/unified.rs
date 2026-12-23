//! Reads the JSON document form of a reply. It has no published schema: the
//! kinds known are read by name, and any other by the text found inside it.

use super::blocks::Blocks;
use serde_json::{Map, Value};

/// Nesting past this is not followed.
const DEPTH: usize = 48;

/// Never the reply's own words.
const SKIPPED: &[&str] = &[
    "attribution",
    "metadata",
    "debug",
    "logging",
    "analytics",
    "tracking",
    "telemetry",
    "style",
    "theme",
    "feedback",
    "inline_entities",
    "text_with_entities",
    "code_blocks",
    "rows",
];
const HEAD_KEYS: &[&str] = &["heading", "header", "title", "subtitle"];
const BODY_KEYS: &[&str] = &[
    "payload",
    "markdown",
    "markdown_text",
    "message_text",
    "text",
    "body",
    "summary",
    "snippet",
];
const FOOT_KEYS: &[&str] = &["description", "caption", "footer"];
const SOURCE_KEYS: &[&str] = &["citations", "sources"];
const OPTION_KEYS: &[&str] = &[
    "suggestions",
    "follow_up_prompts",
    "suggested_prompts",
    "options",
    "buttons",
    "actions",
];
const URL_KEYS: &[&str] = &[
    "url",
    "source_url",
    "reference_url",
    "link_url",
    "tap_url",
    "download_url",
    "reels_url",
    "post_url",
    "product_url",
    "href",
    "link",
    "uri",
];
const TITLE_KEYS: &[&str] = &[
    "title",
    "source_title",
    "reference_title",
    "reels_title",
    "post_caption",
    "source_display_name",
    "reference_display_name",
    "display_name",
    "label",
    "display_text",
    "prompt_text",
    "prompt",
    "text",
    "name",
    "creator",
    "username",
];
const IMAGE_KEYS: &[&str] = &[
    "full_image",
    "high_res_image",
    "media",
    "image",
    "preview_image",
    "image_url",
    "high_res_url",
    "preview_url",
];

/// Bytes from any of the Base64 spellings WhatsApp uses.
pub(super) fn base64_bytes(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD]
        .into_iter()
        .find_map(|engine| engine.decode(text).ok())
}

/// The document, which arrives as JSON or as Base64 of it.
pub(super) fn decode(data: &[u8]) -> Option<Value> {
    serde_json::from_slice(data).ok().or_else(|| {
        let text = std::str::from_utf8(data).ok()?.trim();
        serde_json::from_slice(&base64_bytes(text)?).ok()
    })
}

pub(super) fn read(value: &Value, out: &mut Blocks<'_>) {
    walk(value, out, 0);
}

fn walk(value: &Value, out: &mut Blocks<'_>, depth: usize) {
    if depth > DEPTH {
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items {
                walk(item, out, depth + 1);
            }
        }
        Value::Object(map) => object(map, out, depth),
        _ => {}
    }
}

fn str_of<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        map.get(*key)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
    })
}

/// A title, but not an address standing in for one.
fn title_of(map: &Map<String, Value>) -> Option<&str> {
    str_of(map, TITLE_KEYS).filter(|title| !is_address(title))
}

fn is_address(text: &str) -> bool {
    let text = text.trim();
    (text.starts_with("http://") || text.starts_with("https://"))
        && !text.contains(char::is_whitespace)
}

fn object(map: &Map<String, Value>, out: &mut Blocks<'_>, depth: usize) {
    let kind = map
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let primitive = kind.ends_with("Primitive");
    // Progress notes and spacing are not part of the answer.
    if ["ThinkingStatus", "ProgressStatus", "Divider", "Spacer"]
        .iter()
        .any(|name| kind.contains(name))
    {
        return;
    }
    let before = out.added();
    if !known(kind, map, out) {
        generic(map, out, depth);
    }
    if primitive && out.added() == before {
        out.unavailable();
    }
}

/// Reads the kinds known by name or by an unmistakable field. False when
/// `map` is none of them, or is one with nothing where it was expected.
fn known(kind: &str, map: &Map<String, Value>, out: &mut Blocks<'_>) -> bool {
    let before = out.added();
    if let Some(blocks) = map.get("code_blocks").and_then(Value::as_array) {
        let body: String = blocks
            .iter()
            .filter_map(|block| {
                str_of_raw(block.as_object()?, &["code_content", "content", "text"])
            })
            .collect();
        out.code(&body);
        return out.added() > before;
    }
    if kind.contains("Code")
        && let Some(code) = str_of(map, &["code", "payload", "text"])
    {
        out.code(code);
        return true;
    }
    if let Some(rows) = map.get("rows").and_then(Value::as_array) {
        let (header, rows) = table(rows, out);
        out.table(str_of(map, &["title"]), header, rows);
        if let Some(note) = str_of(map, FOOT_KEYS) {
            out.markdown(note);
        }
        return out.added() > before;
    }
    if kind.contains("Latex") {
        let expression = map
            .get("item")
            .and_then(Value::as_object)
            .and_then(|item| str_of(item, &["latex_expression"]))
            .or_else(|| str_of(map, &["latex_expression"]));
        out.text(expression.unwrap_or_default());
        return expression.is_some();
    }
    if let Some(name) = str_of(map, &["file_name", "filename", "document_name"]) {
        out.file(name, str_of(map, URL_KEYS));
        return true;
    }
    if kind.contains("Suggestion") || kind.contains("Prompt") {
        for key in OPTION_KEYS {
            options(map.get(*key), out);
        }
        if let Some(prompt) = str_of(map, &["prompt_text", "prompt", "text", "title", "label"]) {
            out.option(prompt);
        }
        return out.added() > before;
    }
    if kind.contains("SearchResult") {
        for key in SOURCE_KEYS {
            sources(map.get(*key), out);
        }
        return out.added() > before;
    }
    if ["Image", "Imagine", "Photo"]
        .iter()
        .any(|name| kind.contains(name))
        && let Some(found) = picture(map)
    {
        let caption = str_of(
            map,
            &["caption", "alt_text", "title", "prompt", "description"],
        );
        if map
            .values()
            .filter_map(Value::as_str)
            .any(|id| out.stored_image(caption, id))
        {
            return true;
        }
        if found.video {
            out.link(caption.or(Some("Video")), found.url);
        } else {
            out.image(caption, found.url);
        }
        return true;
    }
    if ["Reel", "Post", "Product", "Link"]
        .iter()
        .any(|name| kind.contains(name))
        && let Some(url) = str_of(map, URL_KEYS)
    {
        out.link(title_of(map), Some(url));
        for detail in ["subtitle", "brand", "price", "sale_price", "description"] {
            out.text(str_of(map, &[detail]).unwrap_or_default());
        }
        return true;
    }
    false
}

/// [`str_of`], keeping text that is only spaces: a piece of code may be.
fn str_of_raw<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| map.get(*key)?.as_str())
}

struct Picture<'a> {
    url: Option<&'a str>,
    video: bool,
}

/// The picture `map` describes, or `None` when it has no field for one.
fn picture(map: &Map<String, Value>) -> Option<Picture<'_>> {
    let mut found = None;
    for key in IMAGE_KEYS {
        let (url, mime) = match map.get(*key) {
            Some(Value::String(url)) => (Some(url.as_str()), None),
            Some(Value::Object(item)) => (
                str_of(item, &["url", "url_fallback", "uri"]),
                str_of(item, &["mime_type", "mimetype"]),
            ),
            _ => continue,
        };
        let picture = Picture {
            url,
            video: mime.is_some_and(|mime| mime.starts_with("video/")),
        };
        if picture.url.is_some() {
            return Some(picture);
        }
        found.get_or_insert(picture);
    }
    found
}

fn table(rows: &[Value], out: &mut Blocks<'_>) -> (bool, Vec<Vec<String>>) {
    let header = rows.first().is_some_and(|row| {
        ["is_header", "is_heading"]
            .iter()
            .any(|key| row.get(*key).and_then(Value::as_bool) == Some(true))
    });
    let rows = rows
        .iter()
        .filter_map(|row| {
            let cells = row.as_array().or_else(|| {
                ["markdown_cells", "items", "cells"]
                    .iter()
                    .filter_map(|key| row.get(*key)?.as_array())
                    .find(|cells| !cells.is_empty())
            })?;
            Some(
                cells
                    .iter()
                    .map(|cell| match cell {
                        Value::String(text) => entities(text, None, out),
                        Value::Object(cell) => entities(
                            str_of(cell, BODY_KEYS).unwrap_or_default(),
                            cell.get("inline_entities"),
                            out,
                        ),
                        Value::Number(number) => number.to_string(),
                        _ => String::new(),
                    })
                    .collect(),
            )
        })
        .collect();
    (header, rows)
}

/// Reads an unknown object: its headings, its text, then what is inside it.
fn generic(map: &Map<String, Value>, out: &mut Blocks<'_>, depth: usize) {
    let own = map.get("inline_entities");
    for key in HEAD_KEYS.iter().chain(BODY_KEYS).chain(FOOT_KEYS) {
        if let Some(text) = str_of(map, &[*key]).filter(|text| !is_address(text)) {
            let text = entities(text, own, out);
            out.markdown(&text);
        }
    }
    if let Some(rich) = map.get("text_with_entities").and_then(Value::as_object)
        && let Some(text) = str_of(rich, &["text"])
    {
        let text = entities(text, rich.get("inline_entities"), out);
        out.markdown(&text);
    }
    let first = ["sections", "view_model", "primitive", "primitives"];
    for key in first {
        if let Some(child) = map.get(key) {
            walk(child, out, depth + 1);
        }
    }
    for (key, child) in map {
        let key = key.as_str();
        if first.contains(&key) || SKIPPED.contains(&key) {
            continue;
        }
        if SOURCE_KEYS.contains(&key) {
            sources(Some(child), out);
        } else if OPTION_KEYS.contains(&key) {
            options(Some(child), out);
        } else {
            walk(child, out, depth + 1);
        }
    }
}

fn sources(value: Option<&Value>, out: &mut Blocks<'_>) {
    for source in value.and_then(Value::as_array).into_iter().flatten() {
        match source {
            Value::String(url) => {
                out.source(None, Some(url));
            }
            Value::Object(map) => {
                out.source(title_of(map), str_of(map, URL_KEYS));
            }
            _ => {}
        }
    }
}

/// Buttons and suggestions: one that opens a page is a link, and any other
/// only words to read, or to put in the message box.
fn options(value: Option<&Value>, out: &mut Blocks<'_>) {
    for option in value.and_then(Value::as_array).into_iter().flatten() {
        match option {
            Value::String(text) => out.option(text),
            Value::Object(map) => {
                let map = map
                    .get("primitive")
                    .and_then(Value::as_object)
                    .unwrap_or(map);
                let title = title_of(map);
                match str_of(map, URL_KEYS) {
                    Some(url) => out.link(title, Some(url)),
                    None => out.option(title.unwrap_or_default()),
                }
            }
            _ => {}
        }
    }
}

/// `text` with its `{{KEY}}label{{/KEY}}` marks replaced by what each names:
/// a link's address, a source's number, or a formula.
fn entities(text: &str, list: Option<&Value>, out: &mut Blocks<'_>) -> String {
    let list = list.and_then(Value::as_array);
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let (before, mark) = rest.split_at(start);
        result.push_str(before);
        let key = mark[2..]
            .find("}}")
            .map(|end| &mark[2..2 + end])
            .filter(|key| {
                !key.is_empty()
                    && key.len() <= 64
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            });
        let Some(key) = key else {
            result.push_str("{{");
            rest = &mark[2..];
            continue;
        };
        let after = &mark[key.len() + 4..];
        let close = format!("{{{{/{key}}}}}");
        let entity = list.and_then(|list| {
            list.iter()
                .find(|entity| entity.get("key").and_then(Value::as_str) == Some(key))
        });
        let (label, after) = match after.find(&close) {
            Some(end) => (&after[..end], &after[end + close.len()..]),
            // A lone mark nothing describes is the reply's own text.
            None if entity.is_none() => {
                result.push_str(&mark[..key.len() + 4]);
                rest = after;
                continue;
            }
            None => ("", after),
        };
        let shown = entity
            .and_then(|entity| entity.get("metadata"))
            .and_then(Value::as_object)
            .and_then(|metadata| named(metadata, label, out));
        result.push_str(shown.as_deref().unwrap_or(label));
        rest = after;
    }
    result.push_str(rest);
    result
}

fn named(metadata: &Map<String, Value>, label: &str, out: &mut Blocks<'_>) -> Option<String> {
    let kind = metadata
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(formula) = str_of(metadata, &["latex_expression"]) {
        return Some(formula.to_owned());
    }
    let title = title_of(metadata);
    if kind.contains("Citation") {
        let own = out.source(title, str_of(metadata, URL_KEYS));
        let mut number = own;
        for source in metadata
            .get("sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
        {
            let listed = out.source(title_of(source), str_of(source, URL_KEYS));
            number = number.or(listed);
        }
        return number.map(|number| format!("[{number}]"));
    }
    let url = str_of(metadata, URL_KEYS).and_then(crate::safety::preview_url);
    let label = Some(label)
        .filter(|label| !label.trim().is_empty())
        .or(title);
    match (label, url) {
        (Some(label), Some(url)) => Some(format!("[{label}]({url})")),
        (None, Some(url)) => Some(url),
        (label, None) => label.map(str::to_owned),
    }
}
