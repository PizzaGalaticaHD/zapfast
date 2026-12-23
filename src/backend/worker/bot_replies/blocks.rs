//! Collects a reply's parts into [`ReplyBlock`]s, turning the Markdown Meta AI
//! writes into WhatsApp's own markup.

use crate::model::{ReplyBlock, ReplyLink};

/// A table with more rows or columns than this reads as lines of text.
const TABLE_ROWS: usize = 60;
const TABLE_COLUMNS: usize = 8;

/// The parts of one reply read so far.
pub(super) struct Blocks<'a> {
    blocks: Vec<ReplyBlock>,
    /// The last piece of text, so a part and its container saying the same
    /// thing show it once.
    last: String,
    sources: Vec<ReplyLink>,
    options: Vec<String>,
    /// The ids of the files the message carries keys for, by index.
    files: &'a [Option<String>],
    placed: Vec<bool>,
    /// How many times something was added.
    added: usize,
}

impl<'a> Blocks<'a> {
    pub fn new(files: &'a [Option<String>]) -> Self {
        Self {
            blocks: Vec::new(),
            last: String::new(),
            sources: Vec::new(),
            options: Vec::new(),
            files,
            placed: vec![false; files.len()],
            added: 0,
        }
    }

    /// How many times something was added, to tell whether a part had
    /// anything to show.
    pub fn added(&self) -> usize {
        self.added
    }

    /// How complete a reading is: its characters, and a little for each part
    /// that is not text.
    pub fn weight(&self) -> usize {
        let parts = self
            .blocks
            .iter()
            .filter(|block| !matches!(block, ReplyBlock::Text { .. } | ReplyBlock::Unavailable))
            .count();
        flat(&self.blocks).chars().count() + 20 * (parts + self.sources.len() + self.options.len())
    }

    /// The blocks in order: the files nothing named, the sources and the
    /// suggestions come last, as WhatsApp shows them.
    pub fn finish(mut self) -> Vec<ReplyBlock> {
        for (index, placed) in self.placed.iter().enumerate() {
            if !placed {
                self.blocks.push(ReplyBlock::Image {
                    caption: None,
                    url: None,
                    card: Some(index),
                });
            }
        }
        if !self.sources.is_empty() {
            self.blocks.push(ReplyBlock::Links {
                sources: true,
                links: self.sources,
            });
        }
        if !self.options.is_empty() {
            self.blocks.push(ReplyBlock::Options {
                options: self.options,
            });
        }
        self.blocks
    }

    /// Adds text already in WhatsApp's markup.
    pub fn text(&mut self, text: &str) {
        let piece = text.trim_end().trim_start_matches(['\n', '\r']);
        if piece.trim().is_empty() || piece == self.last {
            return;
        }
        self.added += 1;
        self.last = piece.to_owned();
        if let Some(ReplyBlock::Text { text }) = self.blocks.last_mut() {
            text.push_str("\n\n");
            text.push_str(piece);
        } else {
            self.blocks.push(ReplyBlock::Text {
                text: piece.to_owned(),
            });
        }
    }

    /// Adds a monospace block, fenced by more backticks than it holds.
    pub fn code(&mut self, body: &str) {
        let body = body.trim_matches('\n');
        if body.trim().is_empty() {
            return;
        }
        let longest = body
            .split(|c: char| c != '`')
            .map(str::len)
            .max()
            .unwrap_or_default();
        let fence = "`".repeat(longest.max(2) + 1);
        self.text(&format!("{fence}\n{body}\n{fence}"));
    }

    pub fn table(&mut self, title: Option<&str>, header: bool, rows: Vec<Vec<String>>) {
        let title = title.map(str::trim).filter(|title| !title.is_empty());
        let rows: Vec<Vec<String>> = rows
            .into_iter()
            .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
            .map(|row| {
                row.iter()
                    .map(|cell| crate::markup::plain(&inline(cell.trim()), &[]))
                    .collect()
            })
            .collect();
        if rows.is_empty() {
            self.text(title.unwrap_or_default());
            return;
        }
        let table = ReplyBlock::Table {
            title: title.map(str::to_owned),
            header,
            rows,
        };
        if let ReplyBlock::Table { rows, .. } = &table
            && (rows.len() > TABLE_ROWS || rows.iter().any(|row| row.len() > TABLE_COLUMNS))
        {
            self.text(&flat(std::slice::from_ref(&table)));
            return;
        }
        self.push(table);
    }

    /// Adds a picture that is only an address, or that has no address at all.
    pub fn image(&mut self, caption: Option<&str>, url: Option<&str>) {
        let caption = clean(caption);
        let url = url.and_then(crate::safety::preview_url);
        let block = ReplyBlock::Image {
            caption,
            url,
            card: None,
        };
        self.push(block);
    }

    /// Adds a block that is not text, unless it repeats the one before.
    fn push(&mut self, block: ReplyBlock) {
        self.added += 1;
        self.last.clear();
        if self.blocks.last() != Some(&block) {
            self.blocks.push(block);
        }
    }

    /// Places the file whose id is `id` here. False when there is none.
    pub fn stored_image(&mut self, caption: Option<&str>, id: &str) -> bool {
        let Some(card) = self
            .files
            .iter()
            .position(|file| file.as_deref() == Some(id))
        else {
            return false;
        };
        if !std::mem::replace(&mut self.placed[card], true) {
            self.push(ReplyBlock::Image {
                caption: clean(caption),
                url: None,
                card: Some(card),
            });
        }
        true
    }

    pub fn file(&mut self, name: &str, url: Option<&str>) {
        let name = crate::safety::plain_file_name(name);
        let url = url.and_then(crate::safety::preview_url);
        self.push(ReplyBlock::File { name, url });
    }

    /// Adds a link where the reply has it; a title without one is text.
    pub fn link(&mut self, title: Option<&str>, url: Option<&str>) {
        let Some(url) = url.and_then(crate::safety::preview_url) else {
            self.text(title.unwrap_or_default());
            return;
        };
        let link = ReplyLink {
            title: clean(title).unwrap_or_else(|| host(&url)),
            url,
        };
        if let Some(ReplyBlock::Links {
            sources: false,
            links,
        }) = self.blocks.last_mut()
        {
            self.added += 1;
            if !links.contains(&link) {
                links.push(link);
            }
        } else {
            self.push(ReplyBlock::Links {
                sources: false,
                links: vec![link],
            });
        }
    }

    /// Lists a source once, and returns its number.
    pub fn source(&mut self, title: Option<&str>, url: Option<&str>) -> Option<usize> {
        let url = url.and_then(crate::safety::preview_url)?;
        self.added += 1;
        if let Some(index) = self.sources.iter().position(|source| source.url == url) {
            return Some(index + 1);
        }
        self.sources.push(ReplyLink {
            title: clean(title).unwrap_or_else(|| host(&url)),
            url,
        });
        Some(self.sources.len())
    }

    pub fn option(&mut self, option: &str) {
        let option = option.trim();
        if !option.is_empty() && !self.options.iter().any(|known| known == option) {
            self.added += 1;
            self.options.push(option.to_owned());
        }
    }

    /// Notes a part with nothing in it to read here.
    pub fn unavailable(&mut self) {
        self.push(ReplyBlock::Unavailable);
    }

    /// Adds Markdown: its tables and code become blocks of their own.
    pub fn markdown(&mut self, source: &str) {
        let lines: Vec<&str> = source.lines().collect();
        let mut text = String::new();
        let mut at = 0;
        while at < lines.len() {
            let line = lines[at];
            let bare = line.trim_start();
            let ticks = bare.len() - bare.trim_start_matches('`').len();
            if ticks >= 3 && !bare[ticks..].contains('`') {
                let end = (at + 1..lines.len()).find(|&end| {
                    let close = lines[end].trim();
                    close.len() >= ticks && close.bytes().all(|byte| byte == b'`')
                });
                self.text(&std::mem::take(&mut text));
                self.code(&lines[at + 1..end.unwrap_or(lines.len())].join("\n"));
                at = end.map_or(lines.len(), |end| end + 1);
                continue;
            }
            if bare.starts_with('|') && lines.get(at + 1).is_some_and(|next| ruler(next)) {
                let end = (at + 2..lines.len())
                    .find(|&end| !lines[end].trim_start().starts_with('|'))
                    .unwrap_or(lines.len());
                self.text(&std::mem::take(&mut text));
                let rows = std::iter::once(at)
                    .chain(at + 2..end)
                    .map(|row| cells(lines[row]))
                    .collect();
                self.table(None, true, rows);
                at = end;
                continue;
            }
            text.push_str(&block_line(line));
            text.push('\n');
            at += 1;
        }
        self.text(&text);
    }
}

fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn host(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| url.to_owned())
}

/// The reply as plain text, for search, copying, notifications and screen
/// readers.
pub(super) fn flat(blocks: &[ReplyBlock]) -> String {
    let link = |link: &ReplyLink| {
        if link.url.contains(&link.title) {
            link.url.clone()
        } else {
            format!("{}: {}", link.title, link.url)
        }
    };
    blocks
        .iter()
        .filter_map(|block| match block {
            ReplyBlock::Text { text } => Some(text.clone()),
            ReplyBlock::Table { title, rows, .. } => Some(
                title
                    .iter()
                    .cloned()
                    .chain(rows.iter().map(|row| row.join(" | ")))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ReplyBlock::Image { caption, .. } => caption.clone(),
            ReplyBlock::File { name, .. } => Some(name.clone()),
            ReplyBlock::Links { sources, links } => Some(
                links
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        if *sources {
                            format!("[{}] {}", index + 1, link(entry))
                        } else {
                            link(entry)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ReplyBlock::Options { options } => Some(
                options
                    .iter()
                    .map(|option| format!("• {option}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ReplyBlock::Unavailable | ReplyBlock::Outdated => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Whether `line` is the `|---|:--:|` under a Markdown table's head.
fn ruler(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('|')
        && line.contains('-')
        && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let mut cells = vec![String::new()];
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cells.last_mut().expect("never empty").push('|');
            }
            '|' => cells.push(String::new()),
            c => cells.last_mut().expect("never empty").push(c),
        }
    }
    cells
}

/// One Markdown line outside code in WhatsApp's markup.
fn block_line(line: &str) -> String {
    let bare = line.trim_start();
    let indent = &line[..line.len() - bare.len()];
    let hashes = bare.len() - bare.trim_start_matches('#').len();
    if (1..=6).contains(&hashes) && bare[hashes..].starts_with(' ') {
        let title = bare[hashes..].trim().trim_end_matches('#').trim_end();
        let title = inline(title).replace('*', "");
        return if title.is_empty() {
            title
        } else {
            format!("*{title}*")
        };
    }
    if bare.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|c| bare.trim_end().replace(c, "").is_empty())
    {
        return String::new();
    }
    if let Some(item) = bare.strip_prefix("* ").or_else(|| bare.strip_prefix("+ ")) {
        return format!("{indent}- {}", inline(item));
    }
    format!("{indent}{}", inline(bare))
}

/// `**bold**`, `~~struck~~` and `[label](address)` in WhatsApp's markup. What
/// is between backticks stays as it is.
fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            let ticks = rest.len() - rest.trim_start_matches('`').len();
            let (open, after) = rest.split_at(ticks);
            if let Some(end) = after.find(open) {
                out.push_str(&rest[..ticks + end + ticks]);
                rest = &after[end + ticks..];
            } else {
                out.push_str(open);
                rest = after;
            }
            continue;
        }
        let opens = !out.chars().next_back().is_some_and(char::is_alphanumeric);
        if opens
            && let Some((mark, plain)) = [("**", "*"), ("~~", "~")]
                .into_iter()
                .find(|(mark, _)| rest.starts_with(mark))
        {
            let after = &rest[2..];
            if !after.starts_with(char::is_whitespace)
                && let Some(end) = after.find(mark).filter(|&end| end > 0)
            {
                let inner = inline(&after[..end]);
                out.push_str(&format!("{plain}{}{plain}", inner.trim_end()));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some((label, url, after)) = link(rest) {
            let label = inline(label);
            if label.trim().is_empty() || url.contains(label.trim()) {
                out.push_str(url);
            } else {
                out.push_str(&format!("{} ({url})", label.trim()));
            }
            rest = after;
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A `[label](address)` or `![label](address)` that `text` starts with, and
/// what follows it.
fn link(text: &str) -> Option<(&str, &str, &str)> {
    let body = text.strip_prefix('!').unwrap_or(text).strip_prefix('[')?;
    let label = body.find(']')?;
    let target = body[label + 1..].strip_prefix('(')?;
    if !(target.starts_with("https://") || target.starts_with("http://")) {
        return None;
    }
    let mut depth = 0;
    for (at, c) in target.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some((&body[..label], &target[..at], &target[at + 1..])),
            ')' => depth -= 1,
            c if c.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}
