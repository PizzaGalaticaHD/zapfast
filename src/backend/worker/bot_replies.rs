//! Meta AI messages.
//!
//! A message that invokes Meta AI arrives wrapped in `bot_invoke_message`, and
//! Meta AI answers with a `rich_response_message`: a list of parts, or a JSON
//! document (`unified_response`) describing the same answer. Either becomes a
//! list of [`ReplyBlock`]s in the order it was sent. A reply that is only text
//! and code is an ordinary text message; one with tables, files, links or
//! suggestions keeps its blocks. A part of a kind not known here still shows
//! the text inside it, and only a reply with nothing to read at all shows as
//! an unsupported message.

use super::*;
use crate::model::{InteractiveCard, ReplyBlock};
use blocks::Blocks;
use whatsapp_rust::waproto::whatsapp::{
    AIRichResponseImageURL, AIRichResponseMessage, AIRichResponseSubMessage,
    AIRichResponseSubMessageType, BotMediaMetadata, BotMetadata,
};

mod blocks;
mod diagnostics;
mod unified;

/// What an unreadable reply is called in its placeholder.
const UNREADABLE: &str = "Meta AI reply";

/// The largest reply whose payload is kept in the archive to be read again by
/// a later version. A larger one is still read when it arrives.
const PAYLOAD_LIMIT: usize = 1024 * 1024;

/// Raised whenever replies already archived would read better if decoded
/// again from their stored payload.
const DECODER_VERSION: &str = "2";

/// The message inside a Meta AI invocation, unwrapped like the library's own
/// wrappers.
pub(super) fn invoked(base: &wa::Message) -> Option<&wa::Message> {
    base.bot_invoke_message
        .as_option()
        .and_then(|wrapper| wrapper.message.as_option())
        .map(|inner| inner.base_message())
}

fn bot_metadata(base: &wa::Message) -> Option<&BotMetadata> {
    base.message_context_info
        .as_option()
        .and_then(|context| context.bot_metadata.as_option())
}

/// A rich response as the blocks it reads as.
pub(super) fn content(base: &wa::Message, reply: &AIRichResponseMessage) -> Content {
    let files = files(base);
    let ids: Vec<Option<String>> = files.iter().map(|(id, _)| id.clone()).collect();
    let mut listed = Blocks::new(&ids);
    for part in &reply.submessages {
        submessage(part, &mut listed);
    }
    let decoded = |data: Option<&[u8]>| {
        let mut out = Blocks::new(&ids);
        if let Some(value) = data.and_then(unified::decode) {
            unified::read(&value, &mut out);
        }
        out
    };
    let mut unified = decoded(
        reply
            .unified_response
            .as_option()
            .and_then(|unified| unified.data.as_deref()),
    );
    if unified.weight() == 0 {
        unified = decoded(
            reply
                .original_recipient_metadata
                .as_option()
                .and_then(|unified| unified.data.as_deref()),
        );
    }
    // Both describe the same answer, and either may be the shortened one.
    let mut out = if unified.weight() > listed.weight() {
        unified
    } else {
        listed
    };
    if let Some(metadata) = bot_metadata(base) {
        if let Some(sources) = metadata.rich_response_sources_metadata.as_option() {
            for source in &sources.sources {
                out.source(
                    source.source_title.as_deref(),
                    source.source_provider_url.as_deref(),
                );
            }
        }
        if let Some(prompts) = metadata.suggested_prompt_metadata.as_option() {
            for prompt in &prompts.suggested_prompts {
                out.option(prompt);
            }
        }
    }
    let blocks = out.finish();
    if !blocks.iter().any(readable) {
        log_unreadable_reply(reply);
        return Content::Unsupported {
            what: UNREADABLE.to_owned(),
        };
    }
    finished(blocks, files.into_iter().map(|(_, media)| media).collect())
}

/// Whether a block shows something of the reply, rather than a note about it.
fn readable(block: &ReplyBlock) -> bool {
    !matches!(block, ReplyBlock::Unavailable | ReplyBlock::Outdated)
}

/// The content for `blocks`: plain text when that is all they are.
fn finished(blocks: Vec<ReplyBlock>, files: Vec<Media>) -> Content {
    let text = blocks::flat(&blocks);
    if blocks
        .iter()
        .all(|block| matches!(block, ReplyBlock::Text { .. }))
    {
        return Content::Text {
            text,
            preview: None,
        };
    }
    Content::Interactive {
        text: if text.is_empty() {
            UNREADABLE.to_owned()
        } else {
            text
        },
        card: Some(Box::new(InteractiveCard {
            reply: blocks,
            // Each downloadable file takes a carousel place of its own, so it
            // downloads, retries and opens as a card's picture does.
            carousel: files
                .into_iter()
                .map(|media| InteractiveCard {
                    image: Some(media),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })),
    }
}

/// Marks a recovered reply as possibly older than the last edit: its row was
/// edited while only the first version's payload was kept.
fn outdated(content: Content) -> Content {
    let (mut blocks, files) = match content {
        Content::Text { text, .. } => (vec![ReplyBlock::Text { text }], Vec::new()),
        Content::Interactive {
            card: Some(card), ..
        } => (
            card.reply,
            card.carousel
                .into_iter()
                .filter_map(|card| card.image)
                .collect(),
        ),
        other => return other,
    };
    blocks.insert(0, ReplyBlock::Outdated);
    finished(blocks, files)
}

/// Pictures WhatsApp stored for this reply, with the keys to download them:
/// the id the reply may name each by, and what is known of the file.
fn files(base: &wa::Message) -> Vec<(Option<String>, Media)> {
    stored(base)
        .map(|(id, file)| {
            (
                id.map(str::to_owned),
                media(file.mimetype.as_ref(), None, None, None),
            )
        })
        .collect()
}

fn stored(base: &wa::Message) -> impl Iterator<Item = (Option<&str>, &BotMediaMetadata)> {
    bot_metadata(base)
        .and_then(|metadata| metadata.unified_response_mutation.as_option())
        .into_iter()
        .flat_map(|mutation| &mutation.media_details_metadata_list)
        .filter_map(|details| {
            [&details.high_res_media, &details.preview_media]
                .into_iter()
                .filter_map(|file| file.as_option())
                .find(|file| image_of(file).is_some())
                .map(|file| (details.id.as_deref(), file))
        })
}

/// The picture at `card` as an image message the download path understands.
pub(super) fn download_base(base: &wa::Message, card: usize) -> Option<wa::Message> {
    let (_, file) = stored(base).nth(card)?;
    let mut message = wa::Message::default();
    message.image_message = MessageField::some(image_of(file)?);
    Some(message)
}

/// `None` when a key, a hash or the path is missing, or it is not a picture.
fn image_of(file: &BotMediaMetadata) -> Option<wa::message::ImageMessage> {
    let bytes = |value: &Option<String>| {
        let value = value.as_deref()?.trim();
        unified::base64_bytes(value).filter(|bytes| bytes.len() == 32)
    };
    let mime = file
        .mimetype
        .clone()
        .unwrap_or_else(|| "image/jpeg".to_owned());
    if !mime.starts_with("image/") {
        return None;
    }
    let mut image = wa::message::ImageMessage::default();
    image.media_key = Some(bytes(&file.media_key)?);
    image.file_sha256 = Some(bytes(&file.file_sha256)?);
    image.file_enc_sha256 = Some(bytes(&file.file_enc_sha256)?);
    image.direct_path = Some(file.direct_path.clone().filter(|path| !path.is_empty())?);
    image.media_key_timestamp = file.media_key_timestamp;
    image.mimetype = Some(mime);
    Some(image)
}

fn image_url(image: &AIRichResponseImageURL) -> Option<&str> {
    [
        &image.image_high_res_url,
        &image.image_preview_url,
        &image.source_url,
    ]
    .into_iter()
    .find_map(|url| url.as_deref().filter(|url| !url.trim().is_empty()))
}

fn submessage(part: &AIRichResponseSubMessage, out: &mut Blocks<'_>) {
    let before = out.added();
    if let Some(text) = part.message_text.as_deref() {
        out.markdown(text);
    }
    if let Some(code) = part.code_metadata.as_option() {
        let body: String = code
            .code_blocks
            .iter()
            .filter_map(|block| block.code_content.as_deref())
            .collect();
        out.code(&body);
    }
    if let Some(table) = part.table_metadata.as_option() {
        out.table(
            table.title.as_deref(),
            table
                .rows
                .first()
                .is_some_and(|row| row.is_heading == Some(true)),
            table.rows.iter().map(|row| row.items.clone()).collect(),
        );
    }
    if let Some(latex) = part.latex_metadata.as_option() {
        match latex.text.as_deref().filter(|text| !text.trim().is_empty()) {
            Some(text) => out.text(text),
            None => {
                for expression in &latex.expressions {
                    out.text(expression.latex_expression.as_deref().unwrap_or_default());
                }
            }
        }
    }
    if let Some(image) = part.image_metadata.as_option() {
        out.image(
            image.image_text.as_deref(),
            image.image_url.as_option().and_then(image_url),
        );
        out.link(None, image.tap_link_url.as_deref());
    }
    if let Some(grid) = part.grid_image_metadata.as_option() {
        if grid.image_urls.is_empty() {
            out.image(None, grid.grid_image_url.as_option().and_then(image_url));
        }
        for image in &grid.image_urls {
            out.image(None, image_url(image));
        }
    }
    if let Some(dynamic) = part.dynamic_metadata.as_option() {
        out.image(None, dynamic.url.as_deref());
    }
    if let Some(map) = part.map_metadata.as_option() {
        for place in &map.annotations {
            let line = [place.title.as_deref(), place.body.as_deref()]
                .into_iter()
                .flatten()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(": ");
            match place.annotation_number {
                Some(number) if !line.is_empty() => out.text(&format!("{number}. {line}")),
                _ => out.text(&line),
            }
        }
    }
    if let Some(items) = part.content_items_metadata.as_option() {
        use whatsapp_rust::waproto::whatsapp::ai_rich_response_content_items_metadata::ai_rich_response_content_item_metadata::AiRichResponseContentItem;
        for item in &items.items_metadata {
            if let Some(AiRichResponseContentItem::ReelItem(reel)) =
                item.ai_rich_response_content_item.as_ref()
            {
                out.link(reel.title.as_deref(), reel.video_url.as_deref());
            }
        }
    }
    let kind_only = part.message_text.is_none()
        && !matches!(
            part.message_type,
            None | Some(
                AIRichResponseSubMessageType::AI_RICH_RESPONSE_UNKNOWN
                    | AIRichResponseSubMessageType::AI_RICH_RESPONSE_TEXT
            )
        );
    let set = part.map_metadata.is_set()
        || part.grid_image_metadata.is_set()
        || part.image_metadata.is_set()
        || part.dynamic_metadata.is_set()
        || part.content_items_metadata.is_set();
    if out.added() == before && (kind_only || set) {
        out.unavailable();
    }
}

/// The message a reply is forwarded as: its words, since what carries the
/// answer means nothing outside the chat with the assistant.
pub(super) fn forwardable(original: &wa::Message, content: &mut Content) -> Option<wa::Message> {
    original.base_message().rich_response_message.as_option()?;
    let (Content::Text { text, .. } | Content::Interactive { text, .. }) = &*content else {
        return None;
    };
    let text = text.clone();
    *content = Content::text(text.clone());
    Some(wa::Message::text(text))
}

/// `raw`, without a reply's payload when that is over [`PAYLOAD_LIMIT`]. What
/// other features read from the message, such as its secret, stays.
pub(super) fn capped(raw: Vec<u8>) -> Vec<u8> {
    if raw.len() <= PAYLOAD_LIMIT {
        return raw;
    }
    let Ok(mut message) = wa::Message::decode_from_slice(&raw) else {
        return raw;
    };
    let Some(reply) = message.rich_response_message.as_option_mut() else {
        return raw;
    };
    reply.submessages.clear();
    reply.unified_response = MessageField::none();
    reply.original_recipient_metadata = MessageField::none();
    message.encode_to_vec()
}

/// The payload of an edited reply, to be kept beside the original's message.
/// `None` for anything else, and for one over [`PAYLOAD_LIMIT`].
pub(super) fn edited_payload(edited: &wa::Message) -> Option<Vec<u8>> {
    let base = edited.base_message();
    base.rich_response_message.as_option()?;
    Some(base.encode_to_vec()).filter(|raw| raw.len() <= PAYLOAD_LIMIT)
}

/// Drops the payload of a reply its sender deleted, once its row says so.
pub(super) fn forget_revoked(archive: &Archive, chat: &str, id: &str) {
    let reply = archive
        .raw(chat, id)
        .ok()
        .flatten()
        .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
        .is_some_and(|message| message.base_message().rich_response_message.is_set());
    let forgotten = if reply {
        archive.forget_revoked(chat, id).map(drop)
    } else {
        archive.set_edited_raw(chat, id, None)
    };
    if let Err(error) = forgotten {
        log::warn!("could not forget a deleted reply: {error}");
    }
}

impl Worker {
    /// Answers a click on Copy diagnostics.
    pub(super) fn diagnose(&mut self, chat: &str, id: &str) {
        let Ok(Some(message)) = self.archive.message(chat, id) else {
            return;
        };
        let raw = self.archive.current_raw(chat, id).ok().flatten();
        let report = diagnostics::report(&message.content, message.timestamp, raw.as_deref());
        self.emit(Event::Diagnostics(report));
    }

    /// Reads archived replies again from their stored payload, once per
    /// [`DECODER_VERSION`]: placeholders this build can read (#948), and
    /// replies an earlier decoder flattened.
    ///
    /// A row edited before edits kept their payload has only one version of
    /// the reply, perhaps the first. It is read only where the row shows a
    /// placeholder, so no text is ever lost to an older one, and says so.
    pub(super) fn backfill_bot_replies(&mut self) {
        const KEY: &str = "bot_replies_text";
        if self.archive.meta(KEY).ok().flatten().as_deref() == Some(DECODER_VERSION) {
            return;
        }
        let rows = match self.archive.bot_reply_payloads() {
            Ok(rows) => rows,
            Err(error) => {
                log::warn!("could not read archived bot replies: {error}");
                return;
            }
        };
        let mut updated = 0;
        let mut failed = false;
        for row in rows {
            let Ok(message) = wa::Message::decode_from_slice(&row.raw) else {
                continue;
            };
            let base = message.base_message();
            if !base.rich_response_message.is_set() {
                continue;
            }
            let Some(mut content) = classify(base) else {
                continue;
            };
            if matches!(content, Content::Unsupported { .. }) {
                continue;
            }
            if row.uncertain {
                content = outdated(content);
            }
            let Ok(Some(old)) = self.archive.message(&row.chat, &row.id) else {
                continue;
            };
            content.keep_local_paths(&old.content);
            if content == old.content {
                continue;
            }
            if let Err(error) = self.archive.set_derived(
                &row.chat,
                &row.id,
                &content,
                &self.mentions_of(&recorded_mention_ids(base)),
                thumbnail_of(base).as_deref(),
                forwarded_of(base),
            ) {
                log::warn!("could not recover an archived bot reply: {error}");
                failed = true;
                continue;
            }
            updated += 1;
        }
        if !failed {
            let _ = self.archive.set_meta(KEY, DECODER_VERSION);
        }
        if updated > 0 {
            log::info!("read {updated} archived bot replies again");
            self.emit_chats();
        }
    }
}

fn log_unreadable_reply(reply: &AIRichResponseMessage) {
    let unified = reply
        .unified_response
        .as_option()
        .and_then(|u| u.data.as_deref());
    let mut typenames = Vec::new();
    if let Some(value) = unified.and_then(unified::decode) {
        diagnostics::typenames(&value, &mut typenames);
    }
    log::info!(
        "unreadable Meta AI reply: submessages={} data_len={} typenames={typenames:?}",
        reply.submessages.len(),
        unified.map_or(0, <[u8]>::len),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::waproto::whatsapp::{
        AIRichResponseCodeMetadata, AIRichResponseMapMetadata, AIRichResponseTableMetadata,
        ai_rich_response_code_metadata::AIRichResponseCodeBlock,
        ai_rich_response_table_metadata::AIRichResponseTableRow,
    };

    fn text(text: &str) -> AIRichResponseSubMessage {
        {
            let mut proto = AIRichResponseSubMessage::default();
            proto.message_text = Some(text.into());
            proto
        }
    }

    fn reply(parts: Vec<AIRichResponseSubMessage>) -> wa::Message {
        {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = parts;
                proto
            });
            // Bot replies carry their bot metadata here.
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        }
    }

    fn words(text: &str) -> ReplyBlock {
        ReplyBlock::Text { text: text.into() }
    }

    fn grid(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
            .collect()
    }

    fn links(sources: bool, links: &[(&str, &str)]) -> ReplyBlock {
        ReplyBlock::Links {
            sources,
            links: links
                .iter()
                .map(|(title, url)| crate::model::ReplyLink {
                    title: (*title).into(),
                    url: (*url).into(),
                })
                .collect(),
        }
    }

    /// A reply's text and blocks, read from its encoded form as it arrives.
    fn parts(message: &wa::Message) -> (String, Vec<ReplyBlock>) {
        let message = wa::Message::decode_from_slice(&message.encode_to_vec()).unwrap();
        match classify(&message) {
            Some(Content::Interactive {
                text,
                card: Some(card),
            }) => (text, card.reply),
            other => panic!("not a reply with parts: {other:?}"),
        }
    }

    fn unified(json: &serde_json::Value) -> wa::Message {
        let mut message = reply(Vec::new());
        let reply = message.rich_response_message.as_option_mut().unwrap();
        reply.unified_response = MessageField::some({
            let mut data =
                whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
            data.data = Some(serde_json::to_vec(json).unwrap());
            data
        });
        message
    }

    fn one(primitive: serde_json::Value) -> wa::Message {
        unified(&serde_json::json!({
            "sections": [{"view_model": {
                "__typename": "GenAISingleLayoutViewModel",
                "primitive": primitive,
            }}]
        }))
    }

    /// A long answer with every kind of part, each where the reply has it.
    #[test]
    fn a_long_reply_keeps_every_part_in_its_place() {
        let steps = (1..=60)
            .map(|step| format!("{step}. Step number {step} of the **fixture**"))
            .collect::<Vec<_>>()
            .join("\n");
        let markdown = format!(
            "## Plan\n{steps}\n\n| Item | Qty |\n|:---|---:|\n| Rope | **2** |\n| Tape | 1 |\n\n\
             See [the guide](https://example.com/guide_(new)) and {{{{IE_0}}}}¹{{{{/IE_0}}}}.\n\
             ```rust\nlet a = \"**not bold**\";\n```\nDone."
        );
        let message = unified(&serde_json::json!({
            "response_id": "fixture",
            "sections": [
                {"view_model": {
                    "__typename": "GenAISingleLayoutViewModel",
                    "primitive": {
                        "__typename": "GenAIMarkdownTextUXPrimitive",
                        "text": markdown,
                        "inline_entities": [{"key": "IE_0", "metadata": {
                            "__typename": "GenAISearchCitationItem",
                            "reference_title": "Fixture source",
                            "reference_url": "https://source.example.com/a"
                        }}]
                    }
                }},
                {"view_model": {
                    "__typename": "GenAIHScrollLayoutViewModel",
                    "primitives": [
                        {"__typename": "GenAIImagePrimitive",
                         "title": "A knot",
                         "full_image": {"url": "https://cdn.example.com/knot.jpg", "mime_type": "image/jpeg"}},
                        {"__typename": "GenAIFileUXPrimitive",
                         "file_name": "plan.pdf",
                         "download_url": "https://cdn.example.com/plan.pdf"},
                        {"__typename": "GenAIFileUXPrimitive", "file_name": "notes.docx"}
                    ]
                }},
                {"view_model": {"__typename": "GenAISingleLayoutViewModel", "primitive": {
                    "__typename": "GenAIFollowUpSuggestionPillPrimitive",
                    "suggestions": ["Which rope?", {"text": "How long?"}]
                }}}
            ],
            "footer_sections": {"actions": [
                {"label": "Read more", "url": "https://example.com/more"}
            ]}
        }));
        let (text, blocks) = parts(&message);
        assert_eq!(blocks.len(), 9, "{blocks:#?}");
        let ReplyBlock::Text { text: first } = &blocks[0] else {
            panic!("{:?}", blocks[0]);
        };
        assert!(first.starts_with("*Plan*\n1. Step number 1 of the *fixture*\n"));
        assert!(first.ends_with("60. Step number 60 of the *fixture*"));
        assert_eq!(
            blocks[1..],
            [
                ReplyBlock::Table {
                    title: None,
                    header: true,
                    rows: grid(&[&["Item", "Qty"], &["Rope", "2"], &["Tape", "1"]]),
                },
                words(
                    "See the guide (https://example.com/guide_(new)) and [1].\n\n```\nlet a = \"**not bold**\";\n```\n\nDone."
                ),
                ReplyBlock::Image {
                    caption: Some("A knot".into()),
                    url: Some("https://cdn.example.com/knot.jpg".into()),
                    card: None,
                },
                ReplyBlock::File {
                    name: "plan.pdf".into(),
                    url: Some("https://cdn.example.com/plan.pdf".into()),
                },
                ReplyBlock::File {
                    name: "notes.docx".into(),
                    url: None,
                },
                links(false, &[("Read more", "https://example.com/more")]),
                links(true, &[("Fixture source", "https://source.example.com/a")]),
                ReplyBlock::Options {
                    options: vec!["Which rope?".into(), "How long?".into()],
                },
            ]
        );
        for part in [
            "60. Step",
            "Rope | 2",
            "A knot",
            "plan.pdf",
            "notes.docx",
            "Read more",
            "[1] Fixture source",
            "• Which rope?",
            "• How long?",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    #[test]
    fn a_part_of_an_unknown_kind_shows_the_text_inside_it() {
        assert_eq!(
            classify(&one(serde_json::json!({
                "__typename": "GenAIBrandNewUXPrimitive",
                "icon_url": "https://cdn.example.com/icon.png",
                "inner": {"deeper": [{"title": "Head"}, {"body": "Words"}]}
            }))),
            Some(Content::text("Head\n\nWords"))
        );
        // One with nothing to read says so, beside what there is.
        let message = unified(&serde_json::json!({"sections": [
            {"view_model": {"__typename": "GenAIMarkdownTextUXPrimitive", "text": "Before"}},
            {"view_model": {"__typename": "GenAIBrandNewUXPrimitive", "blob": 7}},
            {"view_model": {"__typename": "GenAIDividerPrimitive", "type": "DOT"}},
            {"view_model": {"__typename": "GenAIMarkdownTextUXPrimitive", "text": "After"}}
        ]}));
        assert_eq!(
            parts(&message).1,
            [words("Before"), ReplyBlock::Unavailable, words("After")]
        );
        // And alone it leaves only the placeholder.
        assert!(matches!(
            classify(&one(
                serde_json::json!({"__typename": "GenAIBrandNewUXPrimitive"})
            )),
            Some(Content::Unsupported { .. })
        ));
    }

    #[test]
    fn marks_become_links_formulas_or_their_own_label() {
        let read = |text: &str| {
            classify(&one(serde_json::json!({
                "__typename": "GenAIMarkdownTextUXPrimitive",
                "text": text,
                "inline_entities": [
                    {"key": "L", "metadata": {"__typename": "GenAIInlineLinkItem",
                        "display_name": "site", "url": "https://example.com/x"}},
                    {"key": "F", "metadata": {"__typename": "GenAILatexItem",
                        "latex_expression": "x^2"}},
                    {"key": "J", "metadata": {"__typename": "GenAIInlineLinkItem",
                        "display_name": "bad", "url": "javascript:alert(1)"}}
                ]
            })))
        };
        for (text, shown) in [
            ("a {{L}}", "a site (https://example.com/x)"),
            ("{{F}} grows", "x^2 grows"),
            ("{{J}}", "bad"),
            ("{{Z}}kept{{/Z}}", "kept"),
            // A template's own braces are the answer, not a mark.
            ("{{name}} and {{ name }}", "{{name}} and {{ name }}"),
            ("2**3**4 and `**x**` ~~old~~", "2**3**4 and `**x**` ~old~"),
        ] {
            assert_eq!(read(text), Some(Content::text(shown)), "{text}");
        }
    }

    fn stored_picture(id: &str, key: u8, mime: &str) -> wa::Message {
        use base64::Engine as _;
        let text = |byte: u8| Some(base64::engine::general_purpose::STANDARD.encode([byte; 32]));
        let mut file = BotMediaMetadata::default();
        file.media_key = text(key);
        file.file_sha256 = text(2);
        file.file_enc_sha256 = text(3);
        file.direct_path = Some("/v/fixture".into());
        file.mimetype = Some(mime.into());
        let mut details =
            whatsapp_rust::waproto::whatsapp::bot_unified_response_mutation::MediaDetailsMetadata::default();
        details.id = Some(id.into());
        details.high_res_media = MessageField::some(file);
        let mut mutation = whatsapp_rust::waproto::whatsapp::BotUnifiedResponseMutation::default();
        mutation.media_details_metadata_list = vec![details];
        let mut metadata = BotMetadata::default();
        metadata.unified_response_mutation = MessageField::some(mutation);
        let mut context = wa::MessageContextInfo::default();
        context.bot_metadata = MessageField::some(metadata);
        let mut message = one(serde_json::json!({
            "__typename": "GenAIImaginePrimitive",
            "prompt": "a moth",
            "media_id": "picture-1",
            "media": {"mime_type": "image/jpeg"}
        }));
        message.message_context_info = MessageField::some(context);
        message
    }

    #[test]
    fn a_picture_whatsapp_stores_downloads_from_its_own_place() {
        let message = stored_picture("picture-1", 7, "image/jpeg");
        assert_eq!(
            parts(&message).1,
            [ReplyBlock::Image {
                caption: Some("a moth".into()),
                url: None,
                card: Some(0),
            }]
        );
        let mut content = classify(&message).unwrap();
        assert_eq!(content.media_at_mut(Some(0)).unwrap().mime, "image/jpeg");
        let image = interactive::download_base(&message, Some(0)).unwrap();
        let image = image.image_message.as_option().unwrap();
        assert_eq!(image.media_key.as_deref(), Some(&[7u8; 32][..]));
        assert_eq!(image.direct_path.as_deref(), Some("/v/fixture"));
        assert!(interactive::download_base(&message, Some(1)).is_none());
        // One the reply does not place still shows, after the rest.
        assert_eq!(
            parts(&stored_picture("other", 7, "image/jpeg")).1,
            [
                ReplyBlock::Image {
                    caption: Some("a moth".into()),
                    url: None,
                    card: None,
                },
                ReplyBlock::Image {
                    caption: None,
                    url: None,
                    card: Some(0),
                },
            ]
        );
        // Without usable keys there is nothing to download.
        assert!(
            interactive::download_base(&stored_picture("picture-1", 7, "video/mp4"), Some(0))
                .is_none()
        );
    }

    #[test]
    fn sources_and_suggestions_beside_the_reply_are_shown() {
        use whatsapp_rust::waproto::whatsapp::{
            BotSourcesMetadata, BotSuggestedPromptMetadata, bot_sources_metadata::BotSourceItem,
        };
        let mut source = BotSourceItem::default();
        source.source_title = Some("Fixture".into());
        source.source_provider_url = Some("https://source.example.com/".into());
        let mut sources = BotSourcesMetadata::default();
        sources.sources = vec![source.clone(), source];
        let mut prompts = BotSuggestedPromptMetadata::default();
        prompts.suggested_prompts = vec!["And then?".into()];
        let mut metadata = BotMetadata::default();
        metadata.rich_response_sources_metadata = MessageField::some(sources);
        metadata.suggested_prompt_metadata = MessageField::some(prompts);
        let mut message = reply(vec![text("Answer")]);
        message
            .message_context_info
            .as_option_mut()
            .unwrap()
            .bot_metadata = MessageField::some(metadata);
        assert_eq!(
            parts(&message).1,
            [
                words("Answer"),
                links(true, &[("Fixture", "https://source.example.com/")]),
                ReplyBlock::Options {
                    options: vec!["And then?".into()],
                },
            ]
        );
    }

    /// The older list of parts may hold only some of the answer.
    #[test]
    fn the_fuller_form_of_a_reply_is_the_one_read() {
        let mut message = one(serde_json::json!({
            "__typename": "GenAIMarkdownTextUXPrimitive", "text": "The whole answer, at length."
        }));
        message
            .rich_response_message
            .as_option_mut()
            .unwrap()
            .submessages = vec![text("The whole")];
        assert_eq!(
            classify(&message),
            Some(Content::text("The whole answer, at length."))
        );
    }

    #[test]
    fn a_payload_over_the_limit_is_read_but_not_kept() {
        let mut message = reply(vec![text(&"a".repeat(PAYLOAD_LIMIT + 1))]);
        message
            .message_context_info
            .as_option_mut()
            .unwrap()
            .message_secret = Some(vec![9; 32]);
        assert!(matches!(classify(&message), Some(Content::Text { .. })));
        assert_eq!(edited_payload(&message), None);
        let raw = capped(message.encode_to_vec());
        assert!(raw.len() < 200, "{}", raw.len());
        assert_eq!(message_secret_from_raw(&raw), Some(vec![9; 32]));
        // Nothing else is touched, however large.
        let other = wa::Message::text("b".repeat(PAYLOAD_LIMIT + 1)).encode_to_vec();
        assert_eq!(capped(other.clone()), other);
    }

    #[test]
    fn a_forwarded_reply_goes_as_its_words() {
        let message = reply(vec![text("Answer")]);
        let mut content = classify(&message).unwrap();
        let sent = forwardable(&message, &mut content).unwrap();
        assert_eq!(sent.text_content(), Some("Answer"));
        assert!(!sent.rich_response_message.is_set());
        assert_eq!(content, Content::text("Answer"));
        assert!(forwardable(&wa::Message::text("x"), &mut content).is_none());
    }

    #[test]
    fn diagnostics_name_kinds_and_never_content() {
        let message = one(serde_json::json!({
            "__typename": "GenAIBrandNewUXPrimitive",
            "title": "Private words 5511999990000",
            "child": {"__typename": "Somebody 5511999990000"}
        }));
        let report = diagnostics::report(
            &Content::Unsupported {
                what: UNREADABLE.into(),
            },
            1_700_000_000,
            Some(&message.encode_to_vec()),
        );
        assert!(report.starts_with(&format!("ZapFast {}", env!("CARGO_PKG_VERSION"))));
        for line in [
            "type: Meta AI reply",
            "time: 2023-11-14 22:13 UTC",
            "blocks: GenAISingleLayoutViewModel, GenAIBrandNewUXPrimitive",
        ] {
            assert!(report.lines().any(|found| found == line), "{report}");
        }
        assert!(report.contains("97"), "{report}");
        assert!(!report.contains("Private") && !report.contains("5511999990000"));
        let none = diagnostics::report(
            &Content::Unsupported {
                what: "a later build's words about Ada".into(),
            },
            0,
            None,
        );
        assert!(none.ends_with("payload: none") && !none.contains("Ada"));
    }

    #[test]
    fn a_rich_reply_reads_as_its_parts() {
        let code = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.code_metadata = MessageField::some({
                let mut proto = AIRichResponseCodeMetadata::default();
                proto.code_language = Some("rust".into());
                proto.code_blocks = ["fn main() ", "{}", "\n"]
                    .into_iter()
                    .map(|piece| {
                        let mut proto = AIRichResponseCodeBlock::default();
                        proto.code_content = Some(piece.into());
                        proto
                    })
                    .collect();
                proto
            });
            proto
        };
        let table = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.table_metadata = MessageField::some({
                let mut proto = AIRichResponseTableMetadata::default();
                proto.title = Some("Planets".into());
                proto.rows = vec![
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Name".into(), "Moons".into()];
                        proto.is_heading = Some(true);
                        proto
                    },
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Mars".into(), "2".into()];
                        proto.is_heading = None;
                        proto
                    },
                ];
                proto
            });
            proto
        };
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        let message = reply(vec![text("Here you go:\n"), code, table, map]);
        let (text, blocks) = parts(&message);
        assert_eq!(
            text,
            "Here you go:\n\n```\nfn main() {}\n```\n\nPlanets\nName | Moons\nMars | 2"
        );
        assert_eq!(
            blocks,
            [
                words("Here you go:\n\n```\nfn main() {}\n```"),
                ReplyBlock::Table {
                    title: Some("Planets".into()),
                    header: true,
                    rows: grid(&[&["Name", "Moons"], &["Mars", "2"]]),
                },
                // The map says nothing, and the reply says so.
                ReplyBlock::Unavailable,
            ]
        );
    }

    #[test]
    fn a_reply_without_readable_parts_is_a_placeholder() {
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        for message in [reply(Vec::new()), reply(vec![map, text("  ")])] {
            assert_eq!(
                classify(&message),
                Some(Content::Unsupported {
                    what: UNREADABLE.into()
                })
            );
        }
    }

    #[test]
    fn a_reply_keeps_its_quote() {
        let message = {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = vec![text("Answer")];
                proto.context_info = MessageField::some({
                    let mut proto = wa::ContextInfo::default();
                    proto.stanza_id = Some("question".into());
                    proto
                });
                proto
            });
            proto
        };
        assert_eq!(
            context_of(&message).and_then(|context| context.stanza_id.as_deref()),
            Some("question")
        );
    }

    #[test]
    fn an_invocation_shows_the_message_inside_it() {
        let invocation = {
            let mut proto = wa::Message::default();
            proto.bot_invoke_message = MessageField::some({
                let mut proto = wa::message::FutureProofMessage::default();
                proto.message = MessageField::some({
                    let mut proto = wa::Message::default();
                    proto.extended_text_message = MessageField::some({
                        let mut proto = wa::message::ExtendedTextMessage::default();
                        proto.text = Some("@Meta AI what is a moth?".into());
                        proto.context_info = MessageField::some({
                            let mut proto = wa::ContextInfo::default();
                            proto.mentioned_jid = vec!["fixture@bot".into()];
                            proto
                        });
                        proto
                    });
                    proto
                });
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(
            classify(&invocation),
            Some(Content::text("@Meta AI what is a moth?"))
        );
        assert_eq!(mentioned_of(&invocation), ["fixture@bot"]);
    }

    #[test]
    fn unknown_content_with_context_info_is_a_placeholder_and_metadata_alone_is_not() {
        let unknown = {
            let mut proto = wa::Message::default();
            proto.music_message = MessageField::some({
                let mut proto = wa::message::MusicMessage::default();
                proto.song_uri = Some("https://example.invalid/song".into());
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert!(matches!(
            classify(&unknown),
            Some(Content::Unsupported { .. })
        ));
        let metadata = {
            let mut proto = wa::Message::default();
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&metadata), None);
        let key_share = {
            let mut proto = wa::Message::default();
            proto.sender_key_distribution_message = MessageField::some(Default::default());
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&key_share), None);
    }

    #[test]
    fn a_unified_response_json_reads_as_text() {
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        let json = serde_json::json!({
            "response_id": "resp-123",
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAIHScrollLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "payload": "Não há previsão de chuva significativa hoje."
                        }
                    }
                }
            ]
        });
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut u = AIRichResponseUnifiedResponse::default();
                u.data = Some(serde_json::to_vec(&json).unwrap());
                u
            });
            rich
        });
        assert_eq!(
            classify(&msg),
            Some(Content::text(
                "Não há previsão de chuva significativa hoje."
            ))
        );
    }

    #[test]
    fn a_unified_response_base64_and_structured_blocks_read_in_order() {
        use base64::Engine as _;
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        let json = serde_json::json!({
            "response_id": "resp-456",
            "citations": [{"url": "https://source.example.com/a", "title": "Fixture source"}],
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAIMarkdownTextUXPrimitive",
                        "payload": "Resumo:"
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAICodeUXPrimitive",
                        "code": "println!(\"hi\");"
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAITableUXPrimitive",
                        "title": "Previsão",
                        "rows": [
                            {"items": ["Dia", "Clima"]},
                            {"items": ["Hoje", "Sol"]}
                        ]
                    }
                }
            ]
        });
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&json).unwrap());
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut u = AIRichResponseUnifiedResponse::default();
                u.data = Some(encoded.into_bytes());
                u
            });
            rich
        });
        let (text, blocks) = parts(&msg);
        assert_eq!(
            text,
            "Resumo:\n\n```\nprintln!(\"hi\");\n```\n\nPrevisão\nDia | Clima\nHoje | Sol\n\n[1] Fixture source: https://source.example.com/a"
        );
        assert_eq!(
            blocks,
            [
                words("Resumo:\n\n```\nprintln!(\"hi\");\n```"),
                ReplyBlock::Table {
                    title: Some("Previsão".into()),
                    header: false,
                    rows: grid(&[&["Dia", "Clima"], &["Hoje", "Sol"]]),
                },
                links(true, &[("Fixture source", "https://source.example.com/a")]),
            ]
        );
    }

    #[test]
    fn a_unified_code_block_preserves_embedded_triple_backticks() {
        use whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse;
        let json = serde_json::json!({
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAICodeUXPrimitive",
                        "code": "before\n```\nafter"
                    }
                },
                {
                    "view_model": {
                        "__typename": "GenAIMarkdownTextUXPrimitive",
                        "payload": "Done."
                    }
                }
            ]
        });
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut u = AIRichResponseUnifiedResponse::default();
                u.data = Some(serde_json::to_vec(&json).unwrap());
                u
            });
            rich
        });
        assert_eq!(
            classify(&msg),
            Some(Content::text("````\nbefore\n```\nafter\n````\n\nDone."))
        );
    }
}
