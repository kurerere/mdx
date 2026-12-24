use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use pulldown_cmark::{
    BlockQuoteKind, BrokenLink, CodeBlockKind, CowStr, Event, LinkType, MetadataBlockKind, Options,
    Parser, Tag, TagEnd,
};
use rune::{Block, MAX_LIST_LEVEL, Mark, MarkRange, TextEdit};

use crate::blocks::{FenceKind, serialize_code_block};
#[cfg(test)]
use crate::blocks::{code_block_body, detect_fence_with_kind, extract_link_ref_defs};
use crate::i18n::{
    Language, heading_level_label, nested_block_heading, nested_list_level_label, strings,
};
#[cfg(test)]
use crate::table::parse_gfm_table;
use crate::table::{TableEditState, serialize_gfm_table};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    pub(crate) const ALL: [Self; 5] = [
        Self::Note,
        Self::Tip,
        Self::Important,
        Self::Warning,
        Self::Caution,
    ];

    pub(crate) fn from_cmark(kind: BlockQuoteKind) -> Self {
        match kind {
            BlockQuoteKind::Note => Self::Note,
            BlockQuoteKind::Tip => Self::Tip,
            BlockQuoteKind::Important => Self::Important,
            BlockQuoteKind::Warning => Self::Warning,
            BlockQuoteKind::Caution => Self::Caution,
        }
    }

    pub(crate) fn from_marker(marker: &str) -> Option<Self> {
        let trimmed = marker.trim();
        if trimmed.eq_ignore_ascii_case("NOTE") {
            Some(Self::Note)
        } else if trimmed.eq_ignore_ascii_case("TIP") {
            Some(Self::Tip)
        } else if trimmed.eq_ignore_ascii_case("IMPORTANT") {
            Some(Self::Important)
        } else if trimmed.eq_ignore_ascii_case("WARNING") {
            Some(Self::Warning)
        } else if trimmed.eq_ignore_ascii_case("CAUTION") {
            Some(Self::Caution)
        } else {
            None
        }
    }

    pub(crate) fn marker(self) -> &'static str {
        match self {
            Self::Note => "NOTE",
            Self::Tip => "TIP",
            Self::Important => "IMPORTANT",
            Self::Warning => "WARNING",
            Self::Caution => "CAUTION",
        }
    }

    pub(crate) fn css_slug(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Tip => "tip",
            Self::Important => "important",
            Self::Warning => "warning",
            Self::Caution => "caution",
        }
    }

    pub(crate) fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::Note => t.alert_note,
            Self::Tip => t.alert_tip,
            Self::Important => t.alert_important,
            Self::Warning => t.alert_warning,
            Self::Caution => t.alert_caution,
        }
    }

    pub(crate) const fn badge(self) -> &'static str {
        match self {
            Self::Note => "i",
            Self::Tip => "✦",
            Self::Important => "!",
            Self::Warning => "△",
            Self::Caution => "⊘",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RichBlockKind {
    Paragraph,
    Heading(u8),
    Quote {
        heading: Option<u8>,
        alert: Option<AlertKind>,
        continuation: bool,
    },
    Bullet {
        level: u8,
        heading: Option<u8>,
    },
    Numbered {
        level: u8,
        heading: Option<u8>,
    },
    Task {
        level: u8,
        checked: bool,
    },
}

impl RichBlockKind {
    pub(crate) fn heading_level(self) -> Option<u8> {
        match self {
            Self::Heading(h)
            | Self::Quote {
                heading: Some(h), ..
            }
            | Self::Bullet {
                heading: Some(h), ..
            }
            | Self::Numbered {
                heading: Some(h), ..
            } => Some(h.clamp(1, 6)),
            _ => None,
        }
    }

    pub(crate) fn is_quote(self) -> bool {
        matches!(self, Self::Quote { .. })
    }

    pub(crate) fn alert_kind(self) -> Option<AlertKind> {
        match self {
            Self::Quote { alert, .. } => alert,
            _ => None,
        }
    }

    pub(crate) fn is_alert_continuation(self) -> bool {
        matches!(
            self,
            Self::Quote {
                alert: Some(_),
                continuation: true,
                ..
            }
        )
    }

    pub(crate) fn is_numbered(self) -> bool {
        matches!(self, Self::Numbered { .. })
    }

    pub(crate) fn badge(self) -> &'static str {
        if let Some(alert) = self.alert_kind() {
            return alert.badge();
        }
        if let Some(h) = self.heading_level() {
            return match h {
                1 => "H1",
                2 => "H2",
                3 => "H3",
                4 => "H4",
                5 => "H5",
                _ => "H6",
            };
        }
        match self {
            Self::Paragraph => "T",
            Self::Heading(_) => "H1",
            Self::Quote { .. } => "❝",
            Self::Bullet { .. } => "•",
            Self::Numbered { .. } => "1.",
            Self::Task { .. } => "☑",
        }
    }

    pub(crate) fn a11y_label(self, lang: Language) -> Cow<'static, str> {
        let t = strings(lang);
        match self {
            Self::Paragraph => Cow::Borrowed(t.slash_paragraph),
            Self::Heading(h) => Cow::Borrowed(heading_level_label(lang, h.clamp(1, 6))),
            Self::Quote {
                heading: None,
                alert: None,
                ..
            } => Cow::Borrowed(t.slash_quote),
            Self::Quote {
                heading: Some(h),
                alert: None,
                ..
            } => Cow::Owned(nested_block_heading(
                lang,
                t.slash_quote,
                heading_level_label(lang, h.clamp(1, 6)),
            )),
            Self::Quote {
                heading: None,
                alert: Some(alert),
                ..
            } => Cow::Borrowed(alert.label(lang)),
            Self::Quote {
                heading: Some(h),
                alert: Some(alert),
                ..
            } => Cow::Owned(nested_block_heading(
                lang,
                alert.label(lang),
                heading_level_label(lang, h.clamp(1, 6)),
            )),
            Self::Bullet {
                level: 0,
                heading: None,
            } => Cow::Borrowed(t.slash_bullet_list),
            Self::Bullet {
                level,
                heading: None,
            } => Cow::Owned(nested_list_level_label(lang, t.slash_bullet_list, level)),
            Self::Bullet {
                level: 0,
                heading: Some(h),
            } => Cow::Owned(nested_block_heading(
                lang,
                t.slash_bullet_list,
                heading_level_label(lang, h.clamp(1, 6)),
            )),
            Self::Bullet {
                level,
                heading: Some(h),
            } => Cow::Owned(nested_list_level_label(
                lang,
                &nested_block_heading(
                    lang,
                    t.slash_bullet_list,
                    heading_level_label(lang, h.clamp(1, 6)),
                ),
                level,
            )),
            Self::Numbered {
                level: 0,
                heading: None,
            } => Cow::Borrowed(t.slash_ordered_list),
            Self::Numbered {
                level,
                heading: None,
            } => Cow::Owned(nested_list_level_label(lang, t.slash_ordered_list, level)),
            Self::Numbered {
                level: 0,
                heading: Some(h),
            } => Cow::Owned(nested_block_heading(
                lang,
                t.slash_ordered_list,
                heading_level_label(lang, h.clamp(1, 6)),
            )),
            Self::Numbered {
                level,
                heading: Some(h),
            } => Cow::Owned(nested_list_level_label(
                lang,
                &nested_block_heading(
                    lang,
                    t.slash_ordered_list,
                    heading_level_label(lang, h.clamp(1, 6)),
                ),
                level,
            )),
            Self::Task { level: 0, .. } => Cow::Borrowed(t.task_item),
            Self::Task { level, .. } => {
                Cow::Owned(nested_list_level_label(lang, t.task_item, level))
            }
        }
    }

    pub(crate) fn is_list(self) -> bool {
        matches!(
            self,
            Self::Bullet { .. } | Self::Numbered { .. } | Self::Task { .. }
        )
    }

    pub(crate) fn list_level(self) -> Option<u8> {
        match self {
            Self::Bullet { level, .. }
            | Self::Numbered { level, .. }
            | Self::Task { level, .. } => Some(level),
            _ => None,
        }
    }

    pub(crate) fn numbered_level(self) -> Option<u8> {
        match self {
            Self::Numbered { level, .. } => Some(level),
            _ => None,
        }
    }

    pub(crate) fn with_list_level(self, level: u8) -> Self {
        let clamped = level.min(MAX_LIST_LEVEL);
        match self {
            Self::Bullet { heading, .. } => Self::Bullet {
                level: clamped,
                heading,
            },
            Self::Numbered { heading, .. } => Self::Numbered {
                level: clamped,
                heading,
            },
            Self::Task { checked, .. } => Self::Task {
                level: clamped,
                checked,
            },
            other => other,
        }
    }

    pub(crate) fn with_heading(self, heading: Option<u8>) -> Self {
        let heading = heading.map(|h| h.clamp(1, 6));
        match self {
            Self::Paragraph | Self::Heading(_) => match heading {
                Some(h) => Self::Heading(h),
                None => Self::Paragraph,
            },
            Self::Quote {
                alert,
                continuation,
                ..
            } => Self::Quote {
                heading,
                alert,
                continuation,
            },
            Self::Bullet { level, .. } => Self::Bullet { level, heading },
            Self::Numbered { level, .. } => Self::Numbered { level, heading },
            Self::Task { .. } => self,
        }
    }

    pub(crate) fn strip_container(self) -> Self {
        match self {
            Self::Quote {
                heading: Some(h), ..
            }
            | Self::Bullet {
                heading: Some(h), ..
            }
            | Self::Numbered {
                heading: Some(h), ..
            } => Self::Heading(h.clamp(1, 6)),
            _ => Self::Paragraph,
        }
    }

    pub(crate) fn same_family(self, target: Self) -> bool {
        match (self, target) {
            (Self::Paragraph, Self::Paragraph) => true,
            (Self::Heading(a), Self::Heading(b)) => a == b,
            (Self::Quote { alert: a, .. }, Self::Quote { alert: b, .. }) => a == b,
            (Self::Bullet { .. }, Self::Bullet { .. }) => true,
            (Self::Numbered { .. }, Self::Numbered { .. }) => true,
            (Self::Task { .. }, Self::Task { .. }) => true,
            (
                Self::Quote {
                    heading: Some(h), ..
                }
                | Self::Bullet {
                    heading: Some(h), ..
                }
                | Self::Numbered {
                    heading: Some(h), ..
                },
                Self::Heading(b),
            ) => h == b,
            _ => false,
        }
    }

    pub(crate) fn convert_preserving(self, target: Self) -> Self {
        match target {
            Self::Paragraph => Self::Paragraph,
            Self::Heading(h) => match self {
                Self::Quote { .. } | Self::Bullet { .. } | Self::Numbered { .. } => {
                    self.with_heading(Some(h))
                }
                _ => Self::Heading(h),
            },
            Self::Quote {
                alert,
                continuation,
                ..
            } => Self::Quote {
                heading: self.heading_level(),
                alert,
                continuation: if alert.is_some() && self.alert_kind().is_some() {
                    self.is_alert_continuation()
                } else {
                    continuation
                },
            },
            Self::Bullet { .. } => Self::Bullet {
                level: self.list_level().unwrap_or(0),
                heading: self.heading_level(),
            },
            Self::Numbered { .. } => Self::Numbered {
                level: self.list_level().unwrap_or(0),
                heading: self.heading_level(),
            },
            Self::Task { .. } => Self::Task {
                level: self.list_level().unwrap_or(0),
                checked: matches!(self, Self::Task { checked: true, .. }),
            },
        }
    }

    pub(crate) fn margin_pair(self) -> (f32, f32) {
        match self {
            Self::Heading(1) => (12.0, 14.0),
            Self::Heading(2) => (26.0, 10.0),
            Self::Heading(_) => (18.0, 8.0),
            Self::Paragraph => (0.0, 10.0),
            Self::Quote { alert: Some(_), .. } => (12.0, 14.0),
            Self::Quote {
                heading: None,
                alert: None,
                ..
            } => (10.0, 12.0),
            Self::Quote {
                heading: Some(_),
                alert: None,
                ..
            } => (12.0, 12.0),
            Self::Bullet { heading: None, .. }
            | Self::Numbered { heading: None, .. }
            | Self::Task { .. } => (3.0, 4.0),
            Self::Bullet {
                heading: Some(h), ..
            }
            | Self::Numbered {
                heading: Some(h), ..
            } => match h.clamp(1, 6) {
                1 => (12.0, 10.0),
                2 => (16.0, 8.0),
                _ => (12.0, 6.0),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum EditorBlock {
    Rich {
        id: u64,
        kind: RichBlockKind,
        edit: TextEdit,
    },
    Code {
        id: u64,
        language: Option<String>,
        fence: FenceKind,
        edit: TextEdit,
    },
    Table {
        id: u64,
        table: Box<TableEditState>,
    },
    Rule {
        id: u64,
    },
    Toc {
        id: u64,
    },
    Html {
        id: u64,
        raw: String,
    },
    Frontmatter {
        id: u64,
        edit: TextEdit,
    },
    MathBlock {
        id: u64,
        edit: TextEdit,
    },
    FootnoteDef {
        id: u64,
        label: String,
        edit: TextEdit,
    },
    Image {
        id: u64,
        alt: String,
        url: String,
        title: Option<String>,
    },
}

impl EditorBlock {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Rich { id, .. }
            | Self::Code { id, .. }
            | Self::Table { id, .. }
            | Self::Rule { id }
            | Self::Toc { id }
            | Self::Html { id, .. }
            | Self::Frontmatter { id, .. }
            | Self::MathBlock { id, .. }
            | Self::FootnoteDef { id, .. }
            | Self::Image { id, .. } => *id,
        }
    }

    pub(crate) fn badge(&self) -> &'static str {
        match self {
            Self::Rich { kind, .. } => kind.badge(),
            Self::Code { .. } => "</>",
            Self::Table { .. } => "⊞",
            Self::Rule { .. } => "—",
            Self::Toc { .. } => "TOC",
            Self::Html { .. } => "H",
            Self::Frontmatter { .. } => "YAML",
            Self::MathBlock { .. } => "∑",
            Self::FootnoteDef { .. } => "[^]",
            Self::Image { .. } => "IMG",
        }
    }

    pub(crate) fn rich_edit(&self) -> Option<&TextEdit> {
        match self {
            Self::Rich { edit, .. } => Some(edit),
            _ => None,
        }
    }

    pub(crate) fn clone_with_new_id(&self, id: u64) -> Self {
        match self {
            Self::Rich { kind, edit, .. } => {
                let mut cloned = edit.clone();
                cloned.focused = false;
                Self::Rich {
                    id,
                    kind: *kind,
                    edit: cloned,
                }
            }
            Self::Code {
                language,
                fence,
                edit,
                ..
            } => {
                let mut cloned = edit.clone();
                cloned.focused = false;
                Self::Code {
                    id,
                    language: language.clone(),
                    fence: fence.clone(),
                    edit: cloned,
                }
            }
            Self::Table { table, .. } => {
                let mut cloned = table.clone();
                cloned.clear_focus();
                Self::Table { id, table: cloned }
            }
            Self::Rule { .. } => Self::Rule { id },
            Self::Toc { .. } => Self::Toc { id },
            Self::Html { raw, .. } => Self::Html {
                id,
                raw: raw.clone(),
            },
            Self::Frontmatter { edit, .. } => {
                let mut cloned = edit.clone();
                cloned.focused = false;
                Self::Frontmatter { id, edit: cloned }
            }
            Self::MathBlock { edit, .. } => {
                let mut cloned = edit.clone();
                cloned.focused = false;
                Self::MathBlock { id, edit: cloned }
            }
            Self::FootnoteDef { label, edit, .. } => {
                let mut cloned = edit.clone();
                cloned.focused = false;
                Self::FootnoteDef {
                    id,
                    label: label.clone(),
                    edit: cloned,
                }
            }
            Self::Image {
                alt, url, title, ..
            } => Self::Image {
                id,
                alt: alt.clone(),
                url: url.clone(),
                title: title.clone(),
            },
        }
    }

    pub(crate) fn kind_tag(&self) -> BlockKindTag {
        match self {
            Self::Rich { kind, .. } => BlockKindTag::Rich(*kind),
            Self::Code { .. } => BlockKindTag::Code,
            Self::Table { .. } => BlockKindTag::Table,
            Self::Rule { .. } => BlockKindTag::Rule,
            Self::Toc { .. } => BlockKindTag::Toc,
            Self::Html { .. } => BlockKindTag::Html,
            Self::Frontmatter { .. } => BlockKindTag::Frontmatter,
            Self::MathBlock { .. } => BlockKindTag::MathBlock,
            Self::FootnoteDef { .. } => BlockKindTag::FootnoteDef,
            Self::Image { .. } => BlockKindTag::Image,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockKindTag {
    Rich(RichBlockKind),
    Code,
    Table,
    Rule,
    Toc,
    Html,
    Frontmatter,
    MathBlock,
    FootnoteDef,
    Image,
}

impl BlockKindTag {
    pub(crate) fn margins(self) -> (f32, f32) {
        match self {
            Self::Rich(kind) => kind.margin_pair(),
            Self::Code => (10.0, 16.0),
            Self::Table => (10.0, 14.0),
            Self::Rule => (20.0, 20.0),
            Self::Toc => (10.0, 14.0),
            Self::Html => (4.0, 10.0),
            Self::Frontmatter => (0.0, 16.0),
            Self::MathBlock => (10.0, 14.0),
            Self::FootnoteDef => (4.0, 6.0),
            Self::Image => (10.0, 14.0),
        }
    }
}

pub(crate) fn format_markdown_image(alt: &str, url: &str, title: Option<&str>) -> String {
    let dest = if url.chars().any(char::is_whitespace) || url.contains('(') || url.contains(')') {
        format!("<{url}>")
    } else {
        url.to_owned()
    };
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        let escaped_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        format!("![{alt}]({dest} \"{escaped_title}\")")
    } else {
        format!("![{alt}]({dest})")
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) enum StandaloneImageState {
    #[default]
    Inactive,
    Empty,
    InImage {
        url: String,
        title: Option<String>,
        alt: String,
    },
    Complete {
        url: String,
        title: Option<String>,
        alt: String,
    },
    NotStandalone,
}

impl StandaloneImageState {
    pub(crate) fn begin_paragraph(&mut self, is_plain_paragraph: bool) {
        *self = if is_plain_paragraph {
            Self::Empty
        } else {
            Self::Inactive
        };
    }

    pub(crate) fn on_image_start(&mut self, url: &str, title: &str) {
        match self {
            Self::Empty => {
                *self = Self::InImage {
                    url: url.to_owned(),
                    title: (!title.is_empty()).then(|| title.to_owned()),
                    alt: String::new(),
                };
            }
            Self::Inactive => {}
            _ => *self = Self::NotStandalone,
        }
    }

    pub(crate) fn on_image_end(&mut self, remaining_img_depth: usize) {
        if remaining_img_depth == 0
            && let Self::InImage { url, title, alt } = std::mem::take(self)
        {
            *self = Self::Complete { url, title, alt };
        }
    }

    pub(crate) fn on_other_inline_tag(&mut self) {
        if !matches!(self, Self::Inactive | Self::InImage { .. }) {
            *self = Self::NotStandalone;
        }
    }

    pub(crate) fn on_text(&mut self, text: &str) {
        match self {
            Self::InImage { alt, .. } => alt.push_str(text),
            Self::Empty | Self::Complete { .. } if !text.trim().is_empty() => {
                *self = Self::NotStandalone;
            }
            _ => {}
        }
    }

    pub(crate) fn on_code(&mut self, code: &str) {
        match self {
            Self::InImage { alt, .. } => alt.push_str(code),
            Self::Empty | Self::Complete { .. } => *self = Self::NotStandalone,
            _ => {}
        }
    }

    pub(crate) fn on_break(&mut self) {
        if let Self::InImage { alt, .. } = self {
            alt.push(' ');
        }
    }

    pub(crate) fn on_inline_html(&mut self) {
        if matches!(self, Self::Empty | Self::Complete { .. }) {
            *self = Self::NotStandalone;
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::Inactive;
    }

    pub(crate) fn take_complete(&mut self) -> Option<(String, String, Option<String>)> {
        match std::mem::take(self) {
            Self::Complete { alt, url, title } => Some((alt, url, title)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
enum StandaloneTocState {
    #[default]
    Inactive,
    Collecting(String),
    NotStandalone,
}

impl StandaloneTocState {
    fn begin_paragraph(&mut self, is_plain_paragraph: bool) {
        *self = if is_plain_paragraph {
            Self::Collecting(String::new())
        } else {
            Self::Inactive
        };
    }

    fn on_text(&mut self, text: &str) {
        if let Self::Collecting(buf) = self {
            if buf.len() + text.len() <= 64 {
                buf.push_str(text);
            } else {
                *self = Self::NotStandalone;
            }
        }
    }

    fn on_non_plain(&mut self) {
        if matches!(self, Self::Collecting(_)) {
            *self = Self::NotStandalone;
        }
    }

    fn reset(&mut self) {
        *self = Self::Inactive;
    }

    fn take_is_toc(&mut self) -> bool {
        match std::mem::take(self) {
            Self::Collecting(buf) => buf.trim().eq_ignore_ascii_case("[TOC]"),
            _ => false,
        }
    }
}

pub(crate) fn collapsed_gap_for_tags(prev: Option<BlockKindTag>, cur: BlockKindTag) -> f32 {
    let Some(prev_tag) = prev else {
        return 0.0;
    };
    let (_, prev_mb) = prev_tag.margins();
    let (cur_mt, _) = cur.margins();
    if let (BlockKindTag::Rich(pk), BlockKindTag::Rich(ck)) = (prev_tag, cur) {
        if pk.is_list() && ck.is_list() {
            return 3.0;
        }
        if ck.is_alert_continuation()
            && pk.alert_kind().is_some()
            && pk.alert_kind() == ck.alert_kind()
        {
            return 0.0;
        }
    }
    if matches!(cur, BlockKindTag::Rich(k) if k.heading_level().is_some())
        || matches!(cur, BlockKindTag::Rule)
    {
        cur_mt.max(prev_mb)
    } else if matches!(prev_tag, BlockKindTag::Rich(k) if k.heading_level().is_some()) {
        prev_mb
    } else {
        cur_mt.max(prev_mb)
    }
}

pub(crate) fn new_rich_edit(text: impl Into<String>, marks: Vec<MarkRange>) -> TextEdit {
    let mut edit = TextEdit::from_parts(text, marks, Vec::<Block>::new()).allow_marks([
        Mark::Bold,
        Mark::Italic,
        Mark::Strike,
        Mark::Code,
        Mark::Link(String::new()),
    ]);
    let len = edit.text.len();
    edit.anchor = len;
    edit.focus = len;
    edit.sync_invariants();
    edit
}

#[derive(Clone, Debug)]
enum InlineOpen {
    Bold(usize),
    Italic(usize),
    Strike(usize),
    Link(usize, String),
    Image(usize, String),
}

pub(crate) const WIKILINK_URL_PREFIX: &str = "mdx-wikilink:";

pub(crate) fn encode_wikilink_url(target: &str) -> String {
    let mut out = String::with_capacity(WIKILINK_URL_PREFIX.len() + target.len());
    out.push_str(WIKILINK_URL_PREFIX);
    out.push_str(target);
    out
}

pub(crate) fn decode_wikilink_url(url: &str) -> Option<&str> {
    url.strip_prefix(WIKILINK_URL_PREFIX)
}

// Note: `is_plain_inline_text` relies on `ENABLE_SMART_PUNCTUATION` and bare-URL
// autolinks remaining disabled here. Update `is_plain_inline_text` if future
// changes enable smart punctuation, GFM autolinks, or other inline extensions.
pub(crate) fn markdown_options() -> Options {
    Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_MATH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
        | Options::ENABLE_WIKILINKS
}

pub(crate) fn extract_frontmatter_body(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let mut lines: Vec<&str> = trimmed.lines().collect();
    if lines.first().is_some_and(|l| l.trim() == "---") {
        lines.remove(0);
    }
    if lines
        .last()
        .is_some_and(|l| matches!(l.trim(), "---" | "..."))
    {
        lines.pop();
    }
    lines.join("\n")
}

pub(crate) fn extract_display_math_body(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("$$")
        .and_then(|s| s.strip_suffix("$$"))
        .unwrap_or(trimmed);
    let inner = inner
        .strip_prefix("\r\n")
        .or_else(|| inner.strip_prefix('\n'))
        .unwrap_or(inner);
    let inner = inner
        .strip_suffix("\r\n")
        .or_else(|| inner.strip_suffix('\n'))
        .unwrap_or(inner);
    inner.to_owned()
}

pub(crate) fn extract_footnote_def_body(raw: &str, label: &str) -> String {
    let prefix = format!("[^{label}]:");
    let mut lines = raw.lines();
    let mut out = String::new();
    if let Some(first) = lines.next() {
        let trimmed_start = first.trim_start();
        let rest = trimmed_start.strip_prefix(&prefix).unwrap_or(trimmed_start);
        let rest = rest
            .strip_prefix(' ')
            .or_else(|| rest.strip_prefix('\t'))
            .unwrap_or(rest);
        out.push_str(rest);
    }
    for line in lines {
        out.push('\n');
        let stripped = line
            .strip_prefix("    ")
            .or_else(|| line.strip_prefix('\t'))
            .unwrap_or_else(|| line.trim_start_matches(' '));
        out.push_str(stripped);
    }
    out
}

pub(crate) fn is_html_br(html: &str) -> bool {
    let t = html.trim();
    let Some(inner) = t.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
        return false;
    };
    let inner = inner.trim().strip_suffix('/').unwrap_or(inner).trim();
    inner.eq_ignore_ascii_case("br")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkRefDef {
    pub(crate) dest: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LinkRefMap {
    entries: HashMap<String, LinkRefDef>,
}

impl LinkRefMap {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn get(&self, label: &str) -> Option<&LinkRefDef> {
        if is_normalized_ascii_label(label) {
            return self.entries.get(label);
        }
        let normalized = normalize_link_label(label);
        self.entries.get(&normalized)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn is_normalized_ascii_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() {
        return true;
    }
    if bytes[0].is_ascii_whitespace() || bytes[bytes.len() - 1].is_ascii_whitespace() {
        return false;
    }
    let mut prev_space = false;
    for &b in bytes {
        if !b.is_ascii() || b.is_ascii_uppercase() {
            return false;
        }
        if b == b' ' {
            if prev_space {
                return false;
            }
            prev_space = true;
        } else if b.is_ascii_whitespace() {
            return false;
        } else {
            prev_space = false;
        }
    }
    true
}

fn normalize_link_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for (idx, part) in label.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if part.is_ascii() {
            for b in part.bytes() {
                out.push(b.to_ascii_lowercase() as char);
            }
        } else {
            for ch in part.chars() {
                // Full Unicode case folding (e.g. ẞ/ß -> ss, Σ/σ/ς -> σ).
                for lc in ch.to_lowercase() {
                    for uc in lc.to_uppercase() {
                        for folded in uc.to_lowercase() {
                            out.push(folded);
                        }
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn parse_link_ref_defs(ref_defs: &str) -> LinkRefMap {
    if ref_defs.trim().is_empty() {
        return LinkRefMap::default();
    }
    let parser = Parser::new_ext(ref_defs, markdown_options());
    let defs = parser.reference_definitions();
    let mut entries = HashMap::new();
    for (label, def) in defs.iter() {
        let key = normalize_link_label(label);
        entries.entry(key).or_insert_with(|| LinkRefDef {
            dest: def.dest.as_ref().to_owned(),
            title: def.title.as_deref().unwrap_or("").to_owned(),
        });
    }
    LinkRefMap { entries }
}

fn is_plain_inline_text(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return true;
    }
    if bytes[0].is_ascii_whitespace() || bytes[bytes.len() - 1].is_ascii_whitespace() {
        return false;
    }
    if matches!(bytes[0], b'#' | b'>' | b'-' | b'+') {
        return false;
    }
    if bytes[0].is_ascii_digit() {
        let mut idx = 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx < bytes.len()
            && matches!(bytes[idx], b'.' | b')')
            && (idx + 1 == bytes.len() || bytes[idx + 1].is_ascii_whitespace())
        {
            return false;
        }
    }
    for &b in bytes {
        if matches!(
            b,
            b'*' | b'_'
                | b'~'
                | b'`'
                | b'['
                | b']'
                | b'!'
                | b'<'
                | b'&'
                | b'\\'
                | b'\n'
                | b'\r'
                | b'\0'
        ) {
            return false;
        }
    }
    true
}

pub(crate) fn parse_inline_markdown_with_refs<'a>(
    raw: &'a str,
    ref_map: &'a LinkRefMap,
) -> TextEdit {
    if raw.is_empty() {
        return new_rich_edit(String::new(), Vec::new());
    }
    if is_plain_inline_text(raw) {
        return new_rich_edit(raw, Vec::new());
    }
    parse_inline_markdown_with_refs_slow(raw, ref_map)
}

fn parse_inline_markdown_with_refs_slow<'a>(raw: &'a str, ref_map: &'a LinkRefMap) -> TextEdit {
    let mut text = String::new();
    let mut marks = Vec::new();
    let mut stack: Vec<InlineOpen> = Vec::new();
    let mut img_depth = 0usize;

    let broken_link_callback = (raw.contains('[') && !ref_map.is_empty()).then_some(
        |broken: BrokenLink<'a>| -> Option<(CowStr<'a>, CowStr<'a>)> {
            ref_map.get(broken.reference.as_ref()).map(|def| {
                (
                    CowStr::Borrowed(def.dest.as_str()),
                    CowStr::Borrowed(def.title.as_str()),
                )
            })
        },
    );

    for event in
        Parser::new_with_broken_link_callback(raw, markdown_options(), broken_link_callback)
    {
        match event {
            Event::Start(Tag::Strong) => stack.push(InlineOpen::Bold(text.len())),
            Event::End(TagEnd::Strong) => {
                if let Some(InlineOpen::Bold(start)) = stack.pop()
                    && start < text.len()
                {
                    marks.push(MarkRange::new(start..text.len(), Mark::Bold));
                }
            }
            Event::Start(Tag::Emphasis) => stack.push(InlineOpen::Italic(text.len())),
            Event::End(TagEnd::Emphasis) => {
                if let Some(InlineOpen::Italic(start)) = stack.pop()
                    && start < text.len()
                {
                    marks.push(MarkRange::new(start..text.len(), Mark::Italic));
                }
            }
            Event::Start(Tag::Strikethrough) => stack.push(InlineOpen::Strike(text.len())),
            Event::End(TagEnd::Strikethrough) => {
                if let Some(InlineOpen::Strike(start)) = stack.pop()
                    && start < text.len()
                {
                    marks.push(MarkRange::new(start..text.len(), Mark::Strike));
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                let url = match link_type {
                    LinkType::WikiLink { .. } => encode_wikilink_url(dest_url.as_ref()),
                    _ => dest_url.into_string(),
                };
                stack.push(InlineOpen::Link(text.len(), url));
            }
            Event::End(TagEnd::Link) => {
                if let Some(InlineOpen::Link(start, url)) = stack.pop()
                    && start < text.len()
                {
                    marks.push(MarkRange::new(start..text.len(), Mark::Link(url)));
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                img_depth += 1;
                stack.push(InlineOpen::Image(text.len(), dest_url.into_string()));
            }
            Event::End(TagEnd::Image) => {
                img_depth = img_depth.saturating_sub(1);
                if let Some(InlineOpen::Image(start, url)) = stack.pop() {
                    let alt = text[start..].to_owned();
                    text.truncate(start);
                    text.push_str(&format!("![{alt}]({url})"));
                }
            }
            Event::Text(t) => text.push_str(&t),
            Event::Code(code) => {
                if img_depth > 0 {
                    text.push_str(&code);
                } else {
                    let start = text.len();
                    text.push_str(&code);
                    if start < text.len() {
                        marks.push(MarkRange::new(start..text.len(), Mark::Code));
                    }
                }
            }
            Event::InlineMath(tex) => {
                text.push('$');
                text.push_str(&tex);
                text.push('$');
            }
            Event::DisplayMath(tex) => {
                text.push_str("$$");
                text.push_str(&tex);
                text.push_str("$$");
            }
            Event::FootnoteReference(label) => {
                text.push_str("[^");
                text.push_str(&label);
                text.push(']');
            }
            Event::SoftBreak | Event::HardBreak if !text.is_empty() => {
                text.push('\n');
            }
            Event::InlineHtml(html) => {
                if is_html_br(&html) {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                } else {
                    text.push_str(&html);
                }
            }
            _ => {}
        }
    }

    new_rich_edit(text, marks)
}

pub(crate) fn parse_inline_markdown(raw: &str) -> TextEdit {
    let empty = LinkRefMap::default();
    parse_inline_markdown_with_refs(raw, &empty)
}

fn max_backtick_run(s: &str) -> usize {
    let mut best = 0usize;
    let mut run = 0usize;
    for b in s.bytes() {
        if b == b'`' {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

fn wrap_inline_code_segment(slice: &str) -> String {
    let ticks = max_backtick_run(slice) + 1;
    let fence: String = std::iter::repeat_n('`', ticks).collect();
    let needs_pad = slice.starts_with('`')
        || slice.ends_with('`')
        || (slice.len() >= 2 && slice.starts_with(' ') && slice.ends_with(' '));
    if needs_pad {
        format!("{fence} {slice} {fence}")
    } else {
        format!("{fence}{slice}{fence}")
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ActiveSpanFlags<'a> {
    pub(crate) link: Option<&'a str>,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) strike: bool,
    pub(crate) code: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenInlineTag<'a> {
    Link(&'a str),
    WikiLink {
        url: &'a str,
        target: &'a str,
        content_start: usize,
    },
    Bold,
    Italic,
    Strike,
}

impl<'a> OpenInlineTag<'a> {
    fn is_active_in(self, flags: &ActiveSpanFlags<'a>) -> bool {
        match self {
            Self::Link(url) | Self::WikiLink { url, .. } => flags.link == Some(url),
            Self::Bold => flags.bold,
            Self::Italic => flags.italic,
            Self::Strike => flags.strike,
        }
    }

    fn is_same_link(self, url: &str) -> bool {
        match self {
            Self::Link(u) | Self::WikiLink { url: u, .. } => u == url,
            _ => false,
        }
    }

    fn write_open(self, out: &mut String) {
        match self {
            Self::Link(_) => out.push('['),
            Self::WikiLink { .. } => out.push_str("[["),
            Self::Bold => out.push_str("**"),
            Self::Italic => out.push('*'),
            Self::Strike => out.push_str("~~"),
        }
    }

    fn write_close(self, out: &mut String) {
        match self {
            Self::Link(url) => {
                out.push_str("](");
                out.push_str(url);
                out.push(')');
            }
            Self::WikiLink {
                target,
                content_start,
                ..
            } => {
                let inner = &out[content_start..];
                if inner == target {
                    out.push_str("]]");
                } else {
                    let alias = inner.to_owned();
                    out.truncate(content_start);
                    out.push_str(target);
                    out.push('|');
                    out.push_str(&alias);
                    out.push_str("]]");
                }
            }
            Self::Bold => out.push_str("**"),
            Self::Italic => out.push('*'),
            Self::Strike => out.push_str("~~"),
        }
    }
}

#[derive(Clone, Copy)]
enum MarkEventKind<'a> {
    Link { idx: usize, url: &'a str },
    Bold,
    Italic,
    Strike,
    Code,
}

#[derive(Clone, Copy)]
struct MarkEvent<'a> {
    offset: usize,
    is_enter: bool,
    kind: MarkEventKind<'a>,
}

#[derive(Default)]
struct ActiveMarkCounts<'a> {
    links: BTreeMap<usize, &'a str>,
    bold: usize,
    italic: usize,
    strike: usize,
    code: usize,
}

impl<'a> ActiveMarkCounts<'a> {
    fn apply(&mut self, ev: MarkEvent<'a>) {
        match ev.kind {
            MarkEventKind::Link { idx, url } => {
                if ev.is_enter {
                    self.links.insert(idx, url);
                } else {
                    self.links.remove(&idx);
                }
            }
            MarkEventKind::Bold => {
                if ev.is_enter {
                    self.bold += 1;
                } else {
                    debug_assert!(self.bold > 0);
                    self.bold = self.bold.saturating_sub(1);
                }
            }
            MarkEventKind::Italic => {
                if ev.is_enter {
                    self.italic += 1;
                } else {
                    debug_assert!(self.italic > 0);
                    self.italic = self.italic.saturating_sub(1);
                }
            }
            MarkEventKind::Strike => {
                if ev.is_enter {
                    self.strike += 1;
                } else {
                    debug_assert!(self.strike > 0);
                    self.strike = self.strike.saturating_sub(1);
                }
            }
            MarkEventKind::Code => {
                if ev.is_enter {
                    self.code += 1;
                } else {
                    debug_assert!(self.code > 0);
                    self.code = self.code.saturating_sub(1);
                }
            }
        }
    }

    fn flags(&self) -> ActiveSpanFlags<'a> {
        ActiveSpanFlags {
            link: self.links.last_key_value().map(|(_, &url)| url),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code: self.code > 0,
        }
    }
}

pub(crate) fn for_each_marked_segment<'a>(
    edit: &'a TextEdit,
    mut visit: impl FnMut(&'a str, ActiveSpanFlags<'a>),
) {
    let text = edit.text.as_str();
    let len = text.len();
    if len == 0 {
        return;
    }

    let marks = edit.marks();
    if marks.is_empty() {
        visit(text, ActiveSpanFlags::default());
        return;
    }

    let mut events = Vec::with_capacity(marks.len() * 2);
    for (idx, m) in marks.iter().enumerate() {
        let s = text.floor_char_boundary(m.start);
        let e = text.floor_char_boundary(m.end);
        if s >= e {
            continue;
        }
        let kind = match &m.mark {
            Mark::Link(url) => MarkEventKind::Link {
                idx,
                url: url.as_str(),
            },
            Mark::Bold => MarkEventKind::Bold,
            Mark::Italic => MarkEventKind::Italic,
            Mark::Strike => MarkEventKind::Strike,
            Mark::Code => MarkEventKind::Code,
            _ => continue,
        };
        events.push(MarkEvent {
            offset: s,
            is_enter: true,
            kind,
        });
        events.push(MarkEvent {
            offset: e,
            is_enter: false,
            kind,
        });
    }
    events.sort_unstable_by_key(|ev| ev.offset);

    let mut active = ActiveMarkCounts::default();
    let mut event_idx = 0usize;
    let mut cur = 0usize;
    while cur < len {
        while event_idx < events.len() && events[event_idx].offset <= cur {
            active.apply(events[event_idx]);
            event_idx += 1;
        }
        let seg_end = if event_idx < events.len() {
            events[event_idx].offset
        } else {
            len
        };
        visit(&text[cur..seg_end], active.flags());
        cur = seg_end;
    }
}

pub(crate) fn serialize_inline_markdown(edit: &TextEdit) -> String {
    if edit.marks().is_empty() {
        return edit.text.clone();
    }

    let mut out = String::with_capacity(edit.text.len());
    let mut open_stack: Vec<OpenInlineTag<'_>> = Vec::new();

    for_each_marked_segment(edit, |seg, next| {
        for (part_idx, part) in seg.split('\n').enumerate() {
            if part_idx > 0 {
                while let Some(tag) = open_stack.pop() {
                    tag.write_close(&mut out);
                }
                out.push('\n');
            }
            if part.is_empty() {
                continue;
            }

            if let Some(cut) = open_stack.iter().position(|tag| !tag.is_active_in(&next)) {
                while open_stack.len() > cut {
                    if let Some(tag) = open_stack.pop() {
                        tag.write_close(&mut out);
                    }
                }
            }

            if let Some(url) = next.link
                && !open_stack.iter().any(|tag| tag.is_same_link(url))
            {
                let tag = if let Some(target) = decode_wikilink_url(url) {
                    out.push_str("[[");
                    OpenInlineTag::WikiLink {
                        url,
                        target,
                        content_start: out.len(),
                    }
                } else {
                    let t = OpenInlineTag::Link(url);
                    t.write_open(&mut out);
                    t
                };
                open_stack.push(tag);
            }
            for (is_active, tag) in [
                (next.bold, OpenInlineTag::Bold),
                (next.italic, OpenInlineTag::Italic),
                (next.strike, OpenInlineTag::Strike),
            ] {
                if is_active && !open_stack.contains(&tag) {
                    tag.write_open(&mut out);
                    open_stack.push(tag);
                }
            }

            if next.code {
                out.push_str(&wrap_inline_code_segment(part));
            } else {
                out.push_str(part);
            }
        }
    });

    while let Some(tag) = open_stack.pop() {
        tag.write_close(&mut out);
    }

    out
}

#[derive(Clone, Copy)]
struct ListLevelCtx {
    ordered: bool,
    level: u8,
}

pub(crate) fn line_start_at(s: &str, offset: usize) -> usize {
    s[..offset].rfind('\n').map_or(0, |i| i + 1)
}

pub(crate) fn trim_trailing_line_breaks(s: &str, min_start: usize, mut end: usize) -> usize {
    let bytes = s.as_bytes();
    while end > min_start && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    end
}

pub(crate) trait MarkdownBlockSink {
    fn has_pending_rich_content(&self) -> bool;
    fn flush_rich(&mut self, kind: RichBlockKind, block_start: usize, end_hint: usize);
    fn on_heading_start(&mut self, range: Range<usize>);
    fn on_paragraph_start(&mut self);
    fn try_finish_display_math(&mut self, block_start: usize, block_end: usize) -> bool;
    fn emit_standalone_image(
        &mut self,
        alt: String,
        url: String,
        title: Option<String>,
        block_start: usize,
        block_end: usize,
    );
    fn emit_toc(&mut self, block_start: usize, block_end: usize);
    fn emit_empty_alert(&mut self, alert: AlertKind, block_start: usize, block_end: usize);
    fn clear_paragraph_math(&mut self);
    fn on_frontmatter(&mut self, range: Range<usize>);
    fn on_footnote_def(&mut self, label: CowStr<'_>, range: Range<usize>);
    fn on_code_block(&mut self, is_fenced: bool, range: Range<usize>);
    fn on_table(&mut self, range: Range<usize>);
    fn on_inline_tag_start(&mut self, tag: Tag<'_>, range: &Range<usize>);
    fn on_inline_tag_end(&mut self, tag_end: TagEnd, range: &Range<usize>);
    fn on_image_start(&mut self, dest_url: CowStr<'_>, range: &Range<usize>);
    fn on_image_end(&mut self, range: &Range<usize>);
    fn on_text(&mut self, text: &str, range: &Range<usize>);
    fn on_inline_math(&mut self, tex: &str, range: &Range<usize>);
    fn on_display_math(&mut self, tex: &str, in_plain_paragraph: bool, range: &Range<usize>);
    fn on_footnote_ref(&mut self, label: &str, range: &Range<usize>);
    fn on_code(&mut self, code: &str, in_image: bool, range: &Range<usize>);
    fn on_inline_html(&mut self, html: &str, range: &Range<usize>);
    fn on_break(&mut self, range: &Range<usize>);
    fn on_rule(&mut self, range: Range<usize>);
    fn last_is_html(&self) -> bool;
    fn extend_last_html(&mut self, range: Range<usize>);
    fn on_html(&mut self, range: Range<usize>);
}

fn list_item_kind(ctx: ListLevelCtx, task_for_item: &mut Option<bool>) -> RichBlockKind {
    if let Some(checked) = task_for_item.take() {
        RichBlockKind::Task {
            level: ctx.level,
            checked,
        }
    } else if ctx.ordered {
        RichBlockKind::Numbered {
            level: ctx.level,
            heading: None,
        }
    } else {
        RichBlockKind::Bullet {
            level: ctx.level,
            heading: None,
        }
    }
}

pub(crate) fn parse_markdown_blocks<S: MarkdownBlockSink>(
    src: &str,
    sink: &mut S,
) -> Vec<Range<usize>> {
    let mut covered_ranges: Vec<Range<usize>> = Vec::new();

    let mut depth = 0usize;
    let mut top_start: Option<usize> = None;
    let mut quote_stack: Vec<(Option<AlertKind>, Option<usize>, bool)> = Vec::new();
    let mut list_stack: Vec<ListLevelCtx> = Vec::new();

    let mut in_text_container: Option<RichBlockKind> = None;
    let mut container_block_start: Option<usize> = None;
    let mut item_line_start: Option<usize> = None;
    let mut item_emitted_primary: Vec<bool> = Vec::new();
    let mut task_for_item: Option<bool> = None;
    let mut skip_depth = 0usize;
    let mut img_depth = 0usize;
    let mut standalone_img = StandaloneImageState::Inactive;
    let mut standalone_toc = StandaloneTocState::Inactive;

    let flush_pending_rich = |in_text_container: &mut Option<RichBlockKind>,
                              container_block_start: &mut Option<usize>,
                              sink: &mut S,
                              range_start: usize| {
        if let Some(pending_kind) = in_text_container.take()
            && sink.has_pending_rich_content()
        {
            let bs = container_block_start
                .take()
                .unwrap_or_else(|| line_start_at(src, range_start));
            sink.flush_rich(pending_kind, bs, range_start);
        }
    };

    let ensure_list_container = |in_text_container: &mut Option<RichBlockKind>,
                                 container_block_start: &mut Option<usize>,
                                 item_line_start: &mut Option<usize>,
                                 list_stack: &[ListLevelCtx],
                                 task_for_item: &mut Option<bool>,
                                 item_emitted_primary: &mut [bool],
                                 range_start: usize| {
        if in_text_container.is_none()
            && let Some(&ctx) = list_stack.last()
        {
            let kind = list_item_kind(ctx, task_for_item);
            if let Some(emitted) = item_emitted_primary.last_mut() {
                *emitted = true;
            }
            *container_block_start = Some(
                item_line_start
                    .take()
                    .unwrap_or_else(|| line_start_at(src, range_start)),
            );
            *in_text_container = Some(kind);
        }
    };

    for (event, range) in Parser::new_ext(src, markdown_options()).into_offset_iter() {
        if skip_depth > 0 {
            match event {
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => {
                    skip_depth -= 1;
                    if skip_depth == 0 {
                        depth = depth.saturating_sub(1);
                        if depth == 0
                            && let Some(start) = top_start.take()
                        {
                            covered_ranges
                                .push(start..trim_trailing_line_breaks(src, start, range.end));
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    let ls = line_start_at(src, range.start);
                    let start = if src[ls..range.start].chars().all(|c| c == ' ' || c == '\t') {
                        ls
                    } else {
                        range.start
                    };
                    top_start = Some(start);
                }
                depth += 1;

                match tag {
                    Tag::BlockQuote(bq_kind) => {
                        flush_pending_rich(
                            &mut in_text_container,
                            &mut container_block_start,
                            sink,
                            range.start,
                        );
                        let alert = bq_kind.map(AlertKind::from_cmark);
                        let quote_start = alert.map(|_| line_start_at(src, range.start));
                        quote_stack.push((alert, quote_start, false));
                    }
                    Tag::List(first_num) => {
                        flush_pending_rich(
                            &mut in_text_container,
                            &mut container_block_start,
                            sink,
                            range.start,
                        );
                        let lvl = (list_stack.len() as u8).min(MAX_LIST_LEVEL);
                        list_stack.push(ListLevelCtx {
                            ordered: first_num.is_some(),
                            level: lvl,
                        });
                    }
                    Tag::Item => {
                        task_for_item = None;
                        item_line_start = Some(line_start_at(src, range.start));
                        item_emitted_primary.push(false);
                    }
                    Tag::Heading { level, .. } => {
                        sink.on_heading_start(range.clone());
                        let h = (level as u8).clamp(1, 6);
                        let (kind, bs) = if let Some(&ctx) = list_stack.last()
                            && item_emitted_primary.last() != Some(&true)
                        {
                            if let Some(emitted) = item_emitted_primary.last_mut() {
                                *emitted = true;
                            }
                            let kind = if ctx.ordered {
                                RichBlockKind::Numbered {
                                    level: ctx.level,
                                    heading: Some(h),
                                }
                            } else {
                                RichBlockKind::Bullet {
                                    level: ctx.level,
                                    heading: Some(h),
                                }
                            };
                            let bs = item_line_start
                                .take()
                                .unwrap_or_else(|| line_start_at(src, range.start));
                            (kind, bs)
                        } else if let Some((alert, quote_start, emitted)) = quote_stack.last_mut() {
                            let continuation = alert.is_some() && *emitted;
                            *emitted = true;
                            let bs = quote_start
                                .take()
                                .unwrap_or_else(|| line_start_at(src, range.start));
                            (
                                RichBlockKind::Quote {
                                    heading: Some(h),
                                    alert: *alert,
                                    continuation,
                                },
                                bs,
                            )
                        } else {
                            (RichBlockKind::Heading(h), line_start_at(src, range.start))
                        };
                        container_block_start = Some(bs);
                        in_text_container = Some(kind);
                    }
                    Tag::Paragraph => {
                        sink.on_paragraph_start();
                        let is_primary_list_para =
                            !list_stack.is_empty() && item_emitted_primary.last() != Some(&true);
                        let mut alert_block_start = None;
                        let kind = if is_primary_list_para && let Some(&ctx) = list_stack.last() {
                            if let Some(emitted) = item_emitted_primary.last_mut() {
                                *emitted = true;
                            }
                            list_item_kind(ctx, &mut task_for_item)
                        } else if let Some((alert, quote_start, emitted)) = quote_stack.last_mut() {
                            let continuation = alert.is_some() && *emitted;
                            *emitted = true;
                            alert_block_start = quote_start.take();
                            RichBlockKind::Quote {
                                heading: None,
                                alert: *alert,
                                continuation,
                            }
                        } else {
                            RichBlockKind::Paragraph
                        };
                        let bs = if is_primary_list_para {
                            item_line_start
                                .take()
                                .unwrap_or_else(|| line_start_at(src, range.start))
                        } else if let Some(abs) = alert_block_start {
                            abs
                        } else {
                            line_start_at(src, range.start)
                        };
                        container_block_start = Some(bs);
                        in_text_container = Some(kind);
                        standalone_img.begin_paragraph(kind == RichBlockKind::Paragraph);
                        standalone_toc.begin_paragraph(kind == RichBlockKind::Paragraph);
                    }
                    Tag::MetadataBlock(MetadataBlockKind::YamlStyle) => {
                        let ls = line_start_at(src, range.start);
                        let end = trim_trailing_line_breaks(src, ls, range.end);
                        sink.on_frontmatter(ls..end);
                        skip_depth = 1;
                    }
                    Tag::FootnoteDefinition(label) => {
                        let ls = line_start_at(src, range.start);
                        let end = trim_trailing_line_breaks(src, ls, range.end);
                        sink.on_footnote_def(label, ls..end);
                        skip_depth = 1;
                    }
                    Tag::CodeBlock(cb_kind) => {
                        flush_pending_rich(
                            &mut in_text_container,
                            &mut container_block_start,
                            sink,
                            range.start,
                        );
                        if let Some(emitted) = item_emitted_primary.last_mut() {
                            *emitted = true;
                        }
                        let ls = line_start_at(src, range.start);
                        let end = trim_trailing_line_breaks(src, ls, range.end);
                        let is_fenced = matches!(cb_kind, CodeBlockKind::Fenced(_));
                        sink.on_code_block(is_fenced, ls..end);
                        skip_depth = 1;
                    }
                    Tag::Table(_) => {
                        flush_pending_rich(
                            &mut in_text_container,
                            &mut container_block_start,
                            sink,
                            range.start,
                        );
                        if let Some(emitted) = item_emitted_primary.last_mut() {
                            *emitted = true;
                        }
                        let ls = line_start_at(src, range.start);
                        let end = trim_trailing_line_breaks(src, ls, range.end);
                        sink.on_table(ls..end);
                        skip_depth = 1;
                    }
                    tag @ (Tag::Strong | Tag::Emphasis | Tag::Strikethrough | Tag::Link { .. }) => {
                        ensure_list_container(
                            &mut in_text_container,
                            &mut container_block_start,
                            &mut item_line_start,
                            &list_stack,
                            &mut task_for_item,
                            &mut item_emitted_primary,
                            range.start,
                        );
                        standalone_img.on_other_inline_tag();
                        standalone_toc.on_non_plain();
                        sink.on_inline_tag_start(tag, &range);
                    }
                    Tag::Image {
                        dest_url, title, ..
                    } => {
                        ensure_list_container(
                            &mut in_text_container,
                            &mut container_block_start,
                            &mut item_line_start,
                            &list_stack,
                            &mut task_for_item,
                            &mut item_emitted_primary,
                            range.start,
                        );
                        standalone_img.on_image_start(dest_url.as_ref(), title.as_ref());
                        standalone_toc.on_non_plain();
                        img_depth += 1;
                        sink.on_image_start(dest_url, &range);
                    }
                    _ => {}
                }
            }
            Event::End(tag_end) => {
                match tag_end {
                    TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link => {
                        sink.on_inline_tag_end(tag_end, &range);
                    }
                    TagEnd::Image => {
                        img_depth = img_depth.saturating_sub(1);
                        standalone_img.on_image_end(img_depth);
                        sink.on_image_end(&range);
                    }
                    TagEnd::Heading(_) | TagEnd::Paragraph => {
                        if let Some(kind) = in_text_container.take() {
                            let bs = container_block_start
                                .take()
                                .unwrap_or_else(|| line_start_at(src, range.start));
                            let block_end = trim_trailing_line_breaks(src, bs, range.end);
                            if kind == RichBlockKind::Paragraph
                                && sink.try_finish_display_math(bs, block_end)
                            {
                                standalone_img.reset();
                                standalone_toc.reset();
                            } else if kind == RichBlockKind::Paragraph
                                && let Some((alt, url, title)) = standalone_img.take_complete()
                            {
                                standalone_toc.reset();
                                sink.emit_standalone_image(alt, url, title, bs, block_end);
                            } else if kind == RichBlockKind::Paragraph
                                && standalone_toc.take_is_toc()
                                && src
                                    .get(bs..block_end)
                                    .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("[TOC]"))
                            {
                                standalone_img.reset();
                                sink.emit_toc(bs, block_end);
                            } else {
                                sink.clear_paragraph_math();
                                standalone_img.reset();
                                standalone_toc.reset();
                                sink.flush_rich(kind, bs, range.end);
                            }
                        } else {
                            sink.clear_paragraph_math();
                            standalone_img.reset();
                            standalone_toc.reset();
                        }
                    }
                    TagEnd::Item => {
                        if let Some(kind) = in_text_container.take() {
                            let bs = container_block_start
                                .take()
                                .or_else(|| item_line_start.take())
                                .unwrap_or_else(|| line_start_at(src, range.start));
                            sink.flush_rich(kind, bs, range.end);
                        } else if sink.has_pending_rich_content()
                            && let Some(&ctx) = list_stack.last()
                        {
                            let kind = list_item_kind(ctx, &mut task_for_item);
                            let bs = item_line_start
                                .take()
                                .unwrap_or_else(|| line_start_at(src, range.start));
                            sink.flush_rich(kind, bs, range.end);
                        }
                        item_emitted_primary.pop();
                        item_line_start = None;
                        task_for_item = None;
                    }
                    TagEnd::List(_) => {
                        list_stack.pop();
                    }
                    TagEnd::BlockQuote(_) => {
                        if let Some((Some(alert), quote_start, false)) = quote_stack.pop() {
                            let bs = quote_start.unwrap_or_else(|| line_start_at(src, range.start));
                            let block_end = trim_trailing_line_breaks(src, bs, range.end);
                            sink.emit_empty_alert(alert, bs, block_end);
                        }
                    }
                    _ => {}
                }

                depth = depth.saturating_sub(1);
                if depth == 0
                    && let Some(start) = top_start.take()
                {
                    let end = trim_trailing_line_breaks(src, start, range.end);
                    covered_ranges.push(start..end);
                }
            }
            Event::TaskListMarker(checked) => {
                task_for_item = Some(checked);
            }
            Event::Text(t) => {
                ensure_list_container(
                    &mut in_text_container,
                    &mut container_block_start,
                    &mut item_line_start,
                    &list_stack,
                    &mut task_for_item,
                    &mut item_emitted_primary,
                    range.start,
                );
                standalone_img.on_text(&t);
                standalone_toc.on_text(&t);
                sink.on_text(&t, &range);
            }
            Event::InlineMath(tex) => {
                ensure_list_container(
                    &mut in_text_container,
                    &mut container_block_start,
                    &mut item_line_start,
                    &list_stack,
                    &mut task_for_item,
                    &mut item_emitted_primary,
                    range.start,
                );
                standalone_img.on_other_inline_tag();
                standalone_toc.on_non_plain();
                sink.on_inline_math(&tex, &range);
            }
            Event::DisplayMath(tex) => {
                ensure_list_container(
                    &mut in_text_container,
                    &mut container_block_start,
                    &mut item_line_start,
                    &list_stack,
                    &mut task_for_item,
                    &mut item_emitted_primary,
                    range.start,
                );
                standalone_img.on_other_inline_tag();
                standalone_toc.on_non_plain();
                sink.on_display_math(
                    &tex,
                    in_text_container == Some(RichBlockKind::Paragraph),
                    &range,
                );
            }
            Event::FootnoteReference(label) => {
                ensure_list_container(
                    &mut in_text_container,
                    &mut container_block_start,
                    &mut item_line_start,
                    &list_stack,
                    &mut task_for_item,
                    &mut item_emitted_primary,
                    range.start,
                );
                standalone_img.on_other_inline_tag();
                standalone_toc.on_non_plain();
                sink.on_footnote_ref(&label, &range);
            }
            Event::Code(code) => {
                ensure_list_container(
                    &mut in_text_container,
                    &mut container_block_start,
                    &mut item_line_start,
                    &list_stack,
                    &mut task_for_item,
                    &mut item_emitted_primary,
                    range.start,
                );
                standalone_img.on_code(&code);
                standalone_toc.on_non_plain();
                sink.on_code(&code, img_depth > 0, &range);
            }
            Event::InlineHtml(html) => {
                ensure_list_container(
                    &mut in_text_container,
                    &mut container_block_start,
                    &mut item_line_start,
                    &list_stack,
                    &mut task_for_item,
                    &mut item_emitted_primary,
                    range.start,
                );
                standalone_img.on_inline_html();
                standalone_toc.on_non_plain();
                sink.on_inline_html(&html, &range);
            }
            Event::SoftBreak | Event::HardBreak => {
                standalone_img.on_break();
                standalone_toc.on_non_plain();
                sink.on_break(&range);
            }
            Event::Rule => {
                flush_pending_rich(
                    &mut in_text_container,
                    &mut container_block_start,
                    sink,
                    range.start,
                );
                let start = line_start_at(src, range.start);
                let end = trim_trailing_line_breaks(src, start, range.end);
                if depth == 0 {
                    covered_ranges.push(start..end);
                }
                sink.on_rule(start..end);
            }
            Event::Html(_) => {
                flush_pending_rich(
                    &mut in_text_container,
                    &mut container_block_start,
                    sink,
                    range.start,
                );
                let start = line_start_at(src, range.start);
                let end = trim_trailing_line_breaks(src, start, range.end);
                if depth == 0
                    && let Some(prev_range) = covered_ranges.last_mut()
                    && sink.last_is_html()
                {
                    let gap = src.get(prev_range.end..start).unwrap_or("");
                    if gap.lines().filter(|l| l.trim().is_empty()).count() == 0 {
                        prev_range.end = end;
                        sink.extend_last_html(prev_range.clone());
                        continue;
                    }
                }
                if depth == 0 {
                    covered_ranges.push(start..end);
                }
                sink.on_html(start..end);
            }
        }
    }

    covered_ranges
}

#[cfg(test)]
struct EagerBlockSink<'a> {
    source: &'a str,
    next_id: &'a mut u64,
    blocks: Vec<EditorBlock>,
    cur_text: String,
    cur_marks: Vec<MarkRange>,
    inline_stack: Vec<InlineOpen>,
    para_display_math: Option<String>,
    para_has_non_display_math: bool,
}

#[cfg(test)]
impl<'a> EagerBlockSink<'a> {
    fn new(source: &'a str, next_id: &'a mut u64) -> Self {
        Self {
            source,
            next_id,
            blocks: Vec::new(),
            cur_text: String::new(),
            cur_marks: Vec::new(),
            inline_stack: Vec::new(),
            para_display_math: None,
            para_has_non_display_math: false,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = *self.next_id;
        *self.next_id += 1;
        id
    }
}

#[cfg(test)]
impl MarkdownBlockSink for EagerBlockSink<'_> {
    fn has_pending_rich_content(&self) -> bool {
        !self.cur_text.is_empty()
    }

    fn flush_rich(&mut self, kind: RichBlockKind, _block_start: usize, _end_hint: usize) {
        self.inline_stack.clear();
        let edit = new_rich_edit(
            std::mem::take(&mut self.cur_text),
            std::mem::take(&mut self.cur_marks),
        );
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Rich { id, kind, edit });
    }

    fn on_heading_start(&mut self, _range: Range<usize>) {
        self.cur_text.clear();
        self.cur_marks.clear();
        self.inline_stack.clear();
    }

    fn on_paragraph_start(&mut self) {
        self.cur_text.clear();
        self.cur_marks.clear();
        self.inline_stack.clear();
        self.para_display_math = None;
        self.para_has_non_display_math = false;
    }

    fn try_finish_display_math(&mut self, _block_start: usize, _block_end: usize) -> bool {
        if !self.para_has_non_display_math
            && let Some(tex) = self.para_display_math.take()
        {
            self.cur_text.clear();
            self.cur_marks.clear();
            self.inline_stack.clear();
            let mut edit = TextEdit::new(tex);
            let len = edit.text.len();
            edit.anchor = len;
            edit.focus = len;
            let id = self.alloc_id();
            self.blocks.push(EditorBlock::MathBlock { id, edit });
            true
        } else {
            false
        }
    }

    fn emit_standalone_image(
        &mut self,
        alt: String,
        url: String,
        title: Option<String>,
        _block_start: usize,
        _block_end: usize,
    ) {
        self.para_display_math = None;
        self.cur_text.clear();
        self.cur_marks.clear();
        self.inline_stack.clear();
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Image {
            id,
            alt,
            url,
            title,
        });
    }

    fn emit_toc(&mut self, _block_start: usize, _block_end: usize) {
        self.para_display_math = None;
        self.cur_text.clear();
        self.cur_marks.clear();
        self.inline_stack.clear();
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Toc { id });
    }

    fn emit_empty_alert(&mut self, alert: AlertKind, _block_start: usize, _block_end: usize) {
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Rich {
            id,
            kind: RichBlockKind::Quote {
                heading: None,
                alert: Some(alert),
                continuation: false,
            },
            edit: new_rich_edit("", Vec::new()),
        });
    }

    fn clear_paragraph_math(&mut self) {
        self.para_display_math = None;
    }

    fn on_frontmatter(&mut self, range: Range<usize>) {
        let raw = self.source.get(range).unwrap_or("");
        let body = extract_frontmatter_body(raw);
        let mut edit = TextEdit::new(body);
        let len = edit.text.len();
        edit.anchor = len;
        edit.focus = len;
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Frontmatter { id, edit });
    }

    fn on_footnote_def(&mut self, label: CowStr<'_>, range: Range<usize>) {
        let raw = self.source.get(range).unwrap_or("");
        let label_str = label.into_string();
        let body = extract_footnote_def_body(raw, &label_str);
        let edit = parse_inline_markdown(&body);
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::FootnoteDef {
            id,
            label: label_str,
            edit,
        });
    }

    fn on_code_block(&mut self, is_fenced: bool, range: Range<usize>) {
        let ls = range.start;
        let raw = self.source.get(range).unwrap_or("");
        let (fence, language) = detect_fence_with_kind(self.source, ls, is_fenced);
        let body = code_block_body(raw, &fence);
        let mut edit = TextEdit::new(body);
        let len = edit.text.len();
        edit.anchor = len;
        edit.focus = len;
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Code {
            id,
            language,
            fence,
            edit,
        });
    }

    fn on_table(&mut self, range: Range<usize>) {
        let raw = self.source.get(range).unwrap_or("");
        if let Some(tbl) = parse_gfm_table(raw) {
            let id = self.alloc_id();
            self.blocks.push(EditorBlock::Table {
                id,
                table: Box::new(tbl),
            });
        } else {
            let id = self.alloc_id();
            self.blocks.push(EditorBlock::Rich {
                id,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit(raw.to_owned(), Vec::new()),
            });
        }
    }

    fn on_inline_tag_start(&mut self, tag: Tag<'_>, _range: &Range<usize>) {
        match tag {
            Tag::Strong => self
                .inline_stack
                .push(InlineOpen::Bold(self.cur_text.len())),
            Tag::Emphasis => self
                .inline_stack
                .push(InlineOpen::Italic(self.cur_text.len())),
            Tag::Strikethrough => self
                .inline_stack
                .push(InlineOpen::Strike(self.cur_text.len())),
            Tag::Link {
                link_type,
                dest_url,
                ..
            } => {
                let url = match link_type {
                    LinkType::WikiLink { .. } => encode_wikilink_url(dest_url.as_ref()),
                    _ => dest_url.into_string(),
                };
                self.inline_stack
                    .push(InlineOpen::Link(self.cur_text.len(), url));
            }
            _ => {}
        }
    }

    fn on_inline_tag_end(&mut self, tag_end: TagEnd, _range: &Range<usize>) {
        match tag_end {
            TagEnd::Strong => {
                if let Some(InlineOpen::Bold(s)) = self.inline_stack.pop()
                    && s < self.cur_text.len()
                {
                    self.cur_marks
                        .push(MarkRange::new(s..self.cur_text.len(), Mark::Bold));
                }
            }
            TagEnd::Emphasis => {
                if let Some(InlineOpen::Italic(s)) = self.inline_stack.pop()
                    && s < self.cur_text.len()
                {
                    self.cur_marks
                        .push(MarkRange::new(s..self.cur_text.len(), Mark::Italic));
                }
            }
            TagEnd::Strikethrough => {
                if let Some(InlineOpen::Strike(s)) = self.inline_stack.pop()
                    && s < self.cur_text.len()
                {
                    self.cur_marks
                        .push(MarkRange::new(s..self.cur_text.len(), Mark::Strike));
                }
            }
            TagEnd::Link => {
                if let Some(InlineOpen::Link(s, url)) = self.inline_stack.pop()
                    && s < self.cur_text.len()
                {
                    self.cur_marks
                        .push(MarkRange::new(s..self.cur_text.len(), Mark::Link(url)));
                }
            }
            _ => {}
        }
    }

    fn on_image_start(&mut self, dest_url: CowStr<'_>, _range: &Range<usize>) {
        self.inline_stack.push(InlineOpen::Image(
            self.cur_text.len(),
            dest_url.into_string(),
        ));
    }

    fn on_image_end(&mut self, _range: &Range<usize>) {
        if let Some(InlineOpen::Image(s, url)) = self.inline_stack.pop() {
            let alt = self.cur_text[s..].to_owned();
            self.cur_text.truncate(s);
            self.cur_text.push_str(&format!("![{alt}]({url})"));
        }
    }

    fn on_text(&mut self, text: &str, _range: &Range<usize>) {
        if !text.trim().is_empty() {
            self.para_has_non_display_math = true;
        }
        self.cur_text.push_str(text);
    }

    fn on_inline_math(&mut self, tex: &str, _range: &Range<usize>) {
        self.para_has_non_display_math = true;
        self.cur_text.push('$');
        self.cur_text.push_str(tex);
        self.cur_text.push('$');
    }

    fn on_display_math(&mut self, tex: &str, in_plain_paragraph: bool, range: &Range<usize>) {
        if in_plain_paragraph && !self.para_has_non_display_math && self.para_display_math.is_none()
        {
            let inner = extract_display_math_body(self.source.get(range.clone()).unwrap_or(tex));
            self.para_display_math = Some(inner);
        } else {
            self.para_has_non_display_math = true;
            if let Some(prev) = self.para_display_math.take() {
                self.cur_text.push_str("$$");
                self.cur_text.push_str(&prev);
                self.cur_text.push_str("$$");
            }
            self.cur_text.push_str("$$");
            self.cur_text.push_str(tex);
            self.cur_text.push_str("$$");
        }
    }

    fn on_footnote_ref(&mut self, label: &str, _range: &Range<usize>) {
        self.para_has_non_display_math = true;
        self.cur_text.push_str("[^");
        self.cur_text.push_str(label);
        self.cur_text.push(']');
    }

    fn on_code(&mut self, code: &str, in_image: bool, _range: &Range<usize>) {
        if in_image {
            self.cur_text.push_str(code);
        } else {
            let start = self.cur_text.len();
            self.cur_text.push_str(code);
            if start < self.cur_text.len() {
                self.cur_marks
                    .push(MarkRange::new(start..self.cur_text.len(), Mark::Code));
            }
        }
    }

    fn on_inline_html(&mut self, html: &str, _range: &Range<usize>) {
        if is_html_br(html) {
            if !self.cur_text.is_empty() {
                self.cur_text.push('\n');
            }
        } else {
            self.cur_text.push_str(html);
        }
    }

    fn on_break(&mut self, _range: &Range<usize>) {
        if !self.cur_text.is_empty() {
            self.cur_text.push('\n');
        }
    }

    fn on_rule(&mut self, _range: Range<usize>) {
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Rule { id });
    }

    fn last_is_html(&self) -> bool {
        matches!(self.blocks.last(), Some(EditorBlock::Html { .. }))
    }

    fn extend_last_html(&mut self, range: Range<usize>) {
        if let Some(EditorBlock::Html { raw, .. }) = self.blocks.last_mut() {
            *raw = self.source.get(range).unwrap_or("").to_owned();
        }
    }

    fn on_html(&mut self, range: Range<usize>) {
        let raw_chunk = self.source.get(range).unwrap_or("");
        let id = self.alloc_id();
        self.blocks.push(EditorBlock::Html {
            id,
            raw: raw_chunk.to_owned(),
        });
    }
}

#[cfg(test)]
pub(crate) fn markdown_to_blocks(source: &str, next_id: &mut u64) -> (Vec<EditorBlock>, String) {
    let mut sink = EagerBlockSink::new(source, next_id);
    let covered_ranges = parse_markdown_blocks(source, &mut sink);
    let ref_defs = extract_link_ref_defs(source, &covered_ranges);
    (sink.blocks, ref_defs)
}

fn write_heading_hashes<W: std::fmt::Write>(out: &mut W, heading: Option<u8>) -> std::fmt::Result {
    if let Some(lvl) = heading {
        for _ in 0..lvl.clamp(1, 6) {
            out.write_char('#')?;
        }
        out.write_char(' ')?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) enum EditedBlockSnapshot {
    Rich {
        kind: RichBlockKind,
        edit: TextEdit,
    },
    Code {
        fence: FenceKind,
        text: String,
    },
    Table {
        markdown: String,
    },
    Rule,
    Toc,
    Html {
        raw: String,
    },
    Frontmatter {
        text: String,
    },
    MathBlock {
        text: String,
    },
    FootnoteDef {
        label: String,
        edit: TextEdit,
    },
    Image {
        alt: String,
        url: String,
        title: Option<String>,
    },
}

impl EditedBlockSnapshot {
    pub(crate) fn from_editor_block(block: &EditorBlock) -> Self {
        match block {
            EditorBlock::Rich { kind, edit, .. } => Self::Rich {
                kind: *kind,
                edit: edit.clone(),
            },
            EditorBlock::Code { fence, edit, .. } => Self::Code {
                fence: fence.clone(),
                text: edit.text.clone(),
            },
            EditorBlock::Table { table, .. } => Self::Table {
                markdown: serialize_gfm_table(table),
            },
            EditorBlock::Rule { .. } => Self::Rule,
            EditorBlock::Toc { .. } => Self::Toc,
            EditorBlock::Html { raw, .. } => Self::Html { raw: raw.clone() },
            EditorBlock::Frontmatter { edit, .. } => Self::Frontmatter {
                text: edit.text.clone(),
            },
            EditorBlock::MathBlock { edit, .. } => Self::MathBlock {
                text: edit.text.clone(),
            },
            EditorBlock::FootnoteDef { label, edit, .. } => Self::FootnoteDef {
                label: label.clone(),
                edit: edit.clone(),
            },
            EditorBlock::Image {
                alt, url, title, ..
            } => Self::Image {
                alt: alt.clone(),
                url: url.clone(),
                title: title.clone(),
            },
        }
    }

    pub(crate) fn is_list(&self) -> bool {
        matches!(self, Self::Rich { kind, .. } if kind.is_list())
    }

    pub(crate) fn alert_group_info(&self) -> (Option<AlertKind>, bool) {
        match self {
            Self::Rich { kind, .. } => (kind.alert_kind(), kind.is_alert_continuation()),
            _ => (None, false),
        }
    }

    pub(crate) fn is_empty_paragraph(&self) -> bool {
        matches!(
            self,
            Self::Rich {
                kind: RichBlockKind::Paragraph,
                edit,
            } if edit.text.is_empty()
        )
    }

    pub(crate) fn write_markdown<W: std::fmt::Write>(
        &self,
        out: &mut W,
        ordered_counters: &mut [usize; 4],
    ) -> std::fmt::Result {
        if !self.is_list() {
            *ordered_counters = [0; 4];
        }
        match self {
            Self::Rich { kind, edit } => {
                write_rich_block_markdown(out, *kind, edit, ordered_counters)
            }
            Self::Code { fence, text } => out.write_str(&serialize_code_block(fence, text)),
            Self::Table { markdown } => out.write_str(markdown),
            Self::Rule => out.write_str("---"),
            Self::Toc => out.write_str("[TOC]"),
            Self::Html { raw } => out.write_str(raw),
            Self::Frontmatter { text } => write_frontmatter_markdown(out, text),
            Self::MathBlock { text } => write_math_block_markdown(out, text),
            Self::FootnoteDef { label, edit } => write_footnote_def_markdown(out, label, edit),
            Self::Image { alt, url, title } => {
                out.write_str(&format_markdown_image(alt, url, title.as_deref()))
            }
        }
    }
}

fn write_rich_block_markdown<W: std::fmt::Write>(
    out: &mut W,
    kind: RichBlockKind,
    edit: &TextEdit,
    ordered_counters: &mut [usize; 4],
) -> std::fmt::Result {
    let inline = serialize_inline_markdown(edit);
    match kind {
        RichBlockKind::Paragraph => out.write_str(&inline),
        RichBlockKind::Heading(lvl) => {
            write_heading_hashes(out, Some(lvl))?;
            out.write_str(&inline)
        }
        RichBlockKind::Quote {
            heading,
            alert,
            continuation,
        } => {
            if let Some(alert_kind) = alert
                && !continuation
            {
                writeln!(out, "> [!{}]", alert_kind.marker())?;
            }
            for (line_idx, line) in inline.split('\n').enumerate() {
                if line_idx > 0 {
                    out.write_char('\n')?;
                }
                out.write_str("> ")?;
                if line_idx == 0 {
                    write_heading_hashes(out, heading)?;
                }
                out.write_str(line)?;
            }
            Ok(())
        }
        RichBlockKind::Bullet { level, heading } => {
            let slot = (level as usize).min(3);
            for counter in ordered_counters.iter_mut().skip(slot) {
                *counter = 0;
            }
            let indent = "    ".repeat(level.min(MAX_LIST_LEVEL) as usize);
            out.write_str(&indent)?;
            out.write_str("- ")?;
            write_heading_hashes(out, heading)?;
            out.write_str(&inline)
        }
        RichBlockKind::Numbered { level, heading } => {
            let slot = (level as usize).min(3);
            for counter in ordered_counters.iter_mut().skip(slot + 1) {
                *counter = 0;
            }
            ordered_counters[slot] += 1;
            let n = ordered_counters[slot];
            let indent = "    ".repeat(level.min(MAX_LIST_LEVEL) as usize);
            write!(out, "{indent}{n}. ")?;
            write_heading_hashes(out, heading)?;
            out.write_str(&inline)
        }
        RichBlockKind::Task { level, checked } => {
            let slot = (level as usize).min(3);
            for counter in ordered_counters.iter_mut().skip(slot) {
                *counter = 0;
            }
            let indent = "    ".repeat(level.min(MAX_LIST_LEVEL) as usize);
            let box_mark = if checked { "[x]" } else { "[ ]" };
            write!(out, "{indent}- {box_mark} {inline}")
        }
    }
}

fn write_frontmatter_markdown<W: std::fmt::Write>(out: &mut W, text: &str) -> std::fmt::Result {
    out.write_str("---\n")?;
    out.write_str(text)?;
    if !text.is_empty() && !text.ends_with('\n') {
        out.write_char('\n')?;
    }
    out.write_str("---")
}

fn write_math_block_markdown<W: std::fmt::Write>(out: &mut W, text: &str) -> std::fmt::Result {
    out.write_str("$$\n")?;
    out.write_str(text)?;
    if !text.is_empty() && !text.ends_with('\n') {
        out.write_char('\n')?;
    }
    out.write_str("$$")
}

fn write_footnote_def_markdown<W: std::fmt::Write>(
    out: &mut W,
    label: &str,
    edit: &TextEdit,
) -> std::fmt::Result {
    let inline = serialize_inline_markdown(edit);
    write!(out, "[^{label}]: ")?;
    for (line_idx, line) in inline.split('\n').enumerate() {
        if line_idx > 0 {
            out.write_str("\n    ")?;
        }
        out.write_str(line)?;
    }
    Ok(())
}

pub(crate) fn write_editor_block_markdown<W: std::fmt::Write>(
    out: &mut W,
    block: &EditorBlock,
    ordered_counters: &mut [usize; 4],
) -> std::fmt::Result {
    let cur_list = matches!(block, EditorBlock::Rich { kind, .. } if kind.is_list());
    if !cur_list {
        *ordered_counters = [0; 4];
    }

    match block {
        EditorBlock::Rich { kind, edit, .. } => {
            write_rich_block_markdown(out, *kind, edit, ordered_counters)?;
        }
        EditorBlock::Code { fence, edit, .. } => {
            out.write_str(&serialize_code_block(fence, &edit.text))?;
        }
        EditorBlock::Table { table, .. } => {
            out.write_str(&serialize_gfm_table(table))?;
        }
        EditorBlock::Rule { .. } => {
            out.write_str("---")?;
        }
        EditorBlock::Toc { .. } => {
            out.write_str("[TOC]")?;
        }
        EditorBlock::Html { raw, .. } => {
            out.write_str(raw)?;
        }
        EditorBlock::Frontmatter { edit, .. } => {
            write_frontmatter_markdown(out, &edit.text)?;
        }
        EditorBlock::MathBlock { edit, .. } => {
            write_math_block_markdown(out, &edit.text)?;
        }
        EditorBlock::FootnoteDef { label, edit, .. } => {
            write_footnote_def_markdown(out, label, edit)?;
        }
        EditorBlock::Image {
            alt, url, title, ..
        } => {
            out.write_str(&format_markdown_image(alt, url, title.as_deref()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn blocks_to_markdown(blocks: &[EditorBlock], ref_defs: &str) -> String {
    if blocks.is_empty() && ref_defs.trim().is_empty() {
        return String::new();
    }
    if blocks.len() == 1
        && ref_defs.trim().is_empty()
        && let EditorBlock::Rich {
            kind: RichBlockKind::Paragraph,
            edit,
            ..
        } = &blocks[0]
        && edit.text.is_empty()
    {
        return String::new();
    }

    let mut out = String::new();
    let mut ordered_counters = [0usize; 4];
    let mut prev_list = false;
    let mut prev_alert: Option<AlertKind> = None;

    for (idx, block) in blocks.iter().enumerate() {
        let cur_list = matches!(block, EditorBlock::Rich { kind, .. } if kind.is_list());
        let (cur_alert, cur_continuation) = match block {
            EditorBlock::Rich { kind, .. } => (kind.alert_kind(), kind.is_alert_continuation()),
            _ => (None, false),
        };
        let joins_alert = cur_continuation && cur_alert.is_some() && prev_alert == cur_alert;

        if idx > 0 {
            if joins_alert {
                out.push_str("\n>\n");
            } else if cur_list && prev_list {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }

        if cur_continuation
            && !joins_alert
            && let Some(alert_kind) = cur_alert
        {
            out.push_str("> [!");
            out.push_str(alert_kind.marker());
            out.push_str("]\n");
        }
        let _ = write_editor_block_markdown(&mut out, block, &mut ordered_counters);
        prev_list = cur_list;
        prev_alert = cur_alert;
    }

    if !ref_defs.trim().is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(ref_defs.trim());
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub(crate) fn split_rich_edit(edit: &TextEdit, at: usize) -> (TextEdit, TextEdit) {
    let split_at = edit.text.floor_char_boundary(at);
    let left_text = edit.text[..split_at].to_owned();
    let right_text = edit.text[split_at..].to_owned();

    let mut left_marks = Vec::new();
    let mut right_marks = Vec::new();
    for m in edit.marks() {
        if m.start < split_at {
            left_marks.push(MarkRange::new(m.start..m.end.min(split_at), m.mark.clone()));
        }
        if m.end > split_at {
            let rs = m.start.saturating_sub(split_at);
            let re = m.end - split_at;
            if rs < re {
                right_marks.push(MarkRange::new(rs..re, m.mark.clone()));
            }
        }
    }

    let mut left = new_rich_edit(left_text, left_marks);
    left.focused = false;
    let mut right = new_rich_edit(right_text, right_marks);
    right.set_caret(0);
    right.focused = true;
    (left, right)
}

pub(crate) fn merge_rich_edits(left: &mut TextEdit, right: &TextEdit) -> usize {
    let join_pos = left.text.len();
    left.text.push_str(&right.text);
    let mut merged = left.marks().to_vec();
    for m in right.marks() {
        merged.push(MarkRange::new(
            join_pos + m.start..join_pos + m.end,
            m.mark.clone(),
        ));
    }
    left.set_marks(merged);
    left.set_caret(join_pos);
    left.focused = true;
    join_pos
}

fn shift_edit_prefix(edit: &mut TextEdit, consume_bytes: usize) {
    if consume_bytes == 0 || consume_bytes > edit.text.len() {
        return;
    }
    edit.text.drain(..consume_bytes);
    let shifted: Vec<MarkRange> = edit
        .marks()
        .iter()
        .filter_map(|m| {
            let s = m.start.saturating_sub(consume_bytes);
            let e = m.end.saturating_sub(consume_bytes);
            (s < e).then(|| MarkRange::new(s..e, m.mark.clone()))
        })
        .collect();
    edit.anchor = edit.anchor.saturating_sub(consume_bytes);
    edit.focus = edit.focus.saturating_sub(consume_bytes);
    edit.set_marks(shifted);
}

fn apply_block_input_rule_once(kind: &mut RichBlockKind, edit: &mut TextEdit) -> bool {
    let text = edit.text.as_str();
    if (*kind == RichBlockKind::Paragraph
        || matches!(*kind, RichBlockKind::Bullet { heading: None, .. }))
        && let Some(rest_start) = ["[x] ", "[X] "]
            .iter()
            .find_map(|p| text.starts_with(p).then_some(p.len()))
    {
        *kind = RichBlockKind::Task {
            level: kind.list_level().unwrap_or(0),
            checked: true,
        };
        shift_edit_prefix(edit, rest_start);
        return true;
    }
    if (*kind == RichBlockKind::Paragraph
        || matches!(*kind, RichBlockKind::Bullet { heading: None, .. }))
        && let Some(rest_start) = ["[] ", "[ ] "]
            .iter()
            .find_map(|p| text.starts_with(p).then_some(p.len()))
    {
        *kind = RichBlockKind::Task {
            level: kind.list_level().unwrap_or(0),
            checked: false,
        };
        shift_edit_prefix(edit, rest_start);
        return true;
    }

    if *kind == RichBlockKind::Paragraph
        || matches!(
            *kind,
            RichBlockKind::Bullet { heading: None, .. }
                | RichBlockKind::Numbered { heading: None, .. }
                | RichBlockKind::Quote { heading: None, .. }
        )
    {
        let hashes = text.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && text.as_bytes().get(hashes) == Some(&b' ') {
            *kind = kind.with_heading(Some(hashes as u8));
            shift_edit_prefix(edit, hashes + 1);
            return true;
        }
    }

    if let RichBlockKind::Quote {
        heading,
        alert: None,
        ..
    } = *kind
        && let Some((alert, prefix_len)) = match_alert_marker_prefix(text)
    {
        *kind = RichBlockKind::Quote {
            heading,
            alert: Some(alert),
            continuation: false,
        };
        shift_edit_prefix(edit, prefix_len);
        return true;
    }

    if matches!(*kind, RichBlockKind::Paragraph | RichBlockKind::Heading(_)) {
        let heading = kind.heading_level();
        if let Some(after_gt) = text.strip_prefix("> ") {
            if let Some((alert, prefix_len)) = match_alert_marker_prefix(after_gt) {
                *kind = RichBlockKind::Quote {
                    heading,
                    alert: Some(alert),
                    continuation: false,
                };
                shift_edit_prefix(edit, 2 + prefix_len);
                return true;
            }
            *kind = RichBlockKind::Quote {
                heading,
                alert: None,
                continuation: false,
            };
            shift_edit_prefix(edit, 2);
            return true;
        }
        if text.starts_with("- ") || text.starts_with("* ") || text.starts_with("+ ") {
            *kind = RichBlockKind::Bullet { level: 0, heading };
            shift_edit_prefix(edit, 2);
            return true;
        }
        let digits = text.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (1..=9).contains(&digits)
            && (text[digits..].starts_with(". ") || text[digits..].starts_with(") "))
        {
            *kind = RichBlockKind::Numbered { level: 0, heading };
            shift_edit_prefix(edit, digits + 2);
            return true;
        }
    }
    false
}

pub(crate) fn match_alert_marker_prefix(text: &str) -> Option<(AlertKind, usize)> {
    const PREFIXES: [(&str, AlertKind); 5] = [
        ("[!NOTE] ", AlertKind::Note),
        ("[!TIP] ", AlertKind::Tip),
        ("[!IMPORTANT] ", AlertKind::Important),
        ("[!WARNING] ", AlertKind::Warning),
        ("[!CAUTION] ", AlertKind::Caution),
    ];
    for (prefix, alert) in PREFIXES {
        if text.len() >= prefix.len()
            && text.is_char_boundary(prefix.len())
            && text[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            return Some((alert, prefix.len()));
        }
    }
    None
}

pub(crate) fn apply_block_input_rule(kind: &mut RichBlockKind, edit: &mut TextEdit) -> bool {
    let mut changed = false;
    for _ in 0..2 {
        if !apply_block_input_rule_once(kind, edit) {
            break;
        }
        changed = true;
    }
    changed
}

pub(crate) fn apply_inline_input_rule(edit: &mut TextEdit) -> bool {
    if edit.anchor != edit.focus {
        return false;
    }
    let caret = edit.focus.min(edit.text.len());
    if caret == 0 || !edit.text.is_char_boundary(caret) {
        return false;
    }
    let before = &edit.text[..caret];

    let rules: [(&str, Mark); 3] = [("**", Mark::Bold), ("~~", Mark::Strike), ("`", Mark::Code)];

    for (delim, mark) in rules {
        if !before.ends_with(delim) {
            continue;
        }
        let dlen = delim.len();
        let inner_end = before.len() - dlen;
        if inner_end == 0 {
            continue;
        }
        let search_slice = &before[..inner_end];
        let Some(open_pos) = search_slice.rfind(delim) else {
            continue;
        };
        let content_start = open_pos + dlen;
        if content_start >= inner_end {
            continue;
        }
        if delim == "`" && edit.text[content_start..inner_end].contains('\n') {
            continue;
        }
        let content = &edit.text[content_start..inner_end];
        if content.trim().is_empty() {
            continue;
        }
        let existing_marks_overlap = edit
            .marks()
            .iter()
            .any(|m| m.start < inner_end && m.end > open_pos && m.mark == Mark::Code);
        if existing_marks_overlap {
            continue;
        }

        let new_start = open_pos;
        let new_end = inner_end - dlen;
        edit.text.replace_range(inner_end..inner_end + dlen, "");
        edit.text.replace_range(open_pos..open_pos + dlen, "");

        let mut marks = Vec::with_capacity(edit.marks().len() + 1);
        for m in edit.marks() {
            let map_pos = |p: usize| -> usize {
                if p <= open_pos {
                    p
                } else if p <= open_pos + dlen {
                    open_pos
                } else if p <= inner_end {
                    p - dlen
                } else if p <= inner_end + dlen {
                    new_end
                } else {
                    p - dlen * 2
                }
            };
            let s = map_pos(m.start);
            let e = map_pos(m.end);
            if s < e {
                marks.push(MarkRange::new(s..e, m.mark.clone()));
            }
        }
        marks.push(MarkRange::new(new_start..new_end, mark.clone()));
        edit.set_marks(marks);
        edit.set_caret(new_end);
        edit.remove_mark(&mark);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TEST_SAMPLE;

    #[test]
    fn inline_markdown_round_trips_bold_italic_code_strike_and_links() {
        let src = "段落支持 **强调**、*斜体*、~~删除~~、`inline code` 和 [链接](https://github.com/anomalyco/rune)。";
        let edit = parse_inline_markdown(src);
        assert_eq!(
            edit.text,
            "段落支持 强调、斜体、删除、inline code 和 链接。"
        );
        assert!(
            edit.marks()
                .iter()
                .any(|m| m.mark == Mark::Bold && &edit.text[m.range()] == "强调")
        );
        assert!(
            edit.marks()
                .iter()
                .any(|m| m.mark == Mark::Italic && &edit.text[m.range()] == "斜体")
        );
        assert!(
            edit.marks()
                .iter()
                .any(|m| m.mark == Mark::Strike && &edit.text[m.range()] == "删除")
        );
        assert!(
            edit.marks()
                .iter()
                .any(|m| m.mark == Mark::Code && &edit.text[m.range()] == "inline code")
        );
        assert!(edit.marks().iter().any(|m| {
            matches!(&m.mark, Mark::Link(u) if u == "https://github.com/anomalyco/rune")
                && &edit.text[m.range()] == "链接"
        }));

        let out = serialize_inline_markdown(&edit);
        assert_eq!(out, src);
    }

    #[test]
    fn sample_document_round_trips_through_rich_blocks_cleanly() {
        let mut next_id = 1u64;
        let (blocks, ref_defs) = markdown_to_blocks(TEST_SAMPLE, &mut next_id);
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, EditorBlock::Table { .. }))
        );
        assert!(blocks.iter().any(|b| matches!(b, EditorBlock::Code { .. })));
        assert!(blocks.iter().any(|b| matches!(
            b,
            EditorBlock::Rich {
                kind: RichBlockKind::Bullet {
                    level: 0,
                    heading: None
                },
                ..
            }
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            EditorBlock::Rich {
                kind: RichBlockKind::Quote {
                    heading: None,
                    alert: None,
                    continuation: false,
                },
                ..
            }
        )));

        let serialized = blocks_to_markdown(&blocks, &ref_defs);
        let mut next_id_2 = 100u64;
        let (re_blocks, _) = markdown_to_blocks(&serialized, &mut next_id_2);
        assert_eq!(blocks.len(), re_blocks.len());
    }

    #[test]
    fn split_merge_and_input_rules_preserve_marks_cleanly() {
        let mut edit = parse_inline_markdown("hello **world**!");
        let (mut left, right) = split_rich_edit(&edit, 9);
        assert_eq!(left.text, "hello wor");
        assert_eq!(right.text, "ld!");
        assert_eq!(serialize_inline_markdown(&left), "hello **wor**");
        assert_eq!(serialize_inline_markdown(&right), "**ld**!");

        let join = merge_rich_edits(&mut left, &right);
        assert_eq!(join, 9);
        assert_eq!(serialize_inline_markdown(&left), "hello **world**!");

        let mut kind = RichBlockKind::Paragraph;
        let mut heading_edit = new_rich_edit("## Title", Vec::new());
        assert!(apply_block_input_rule(&mut kind, &mut heading_edit));
        assert_eq!(kind, RichBlockKind::Heading(2));
        assert_eq!(heading_edit.text, "Title");

        edit = new_rich_edit("use `cargo test`", Vec::new());
        assert!(apply_inline_input_rule(&mut edit));
        assert_eq!(edit.text, "use cargo test");
        assert!(!edit.has_mark(&Mark::Code));
        edit.insert(" now");
        assert_eq!(serialize_inline_markdown(&edit), "use `cargo test` now");
    }

    #[test]
    fn split_rich_edit_handles_out_of_range_and_mid_codepoint_offsets() {
        let edit = parse_inline_markdown("a **é😀** z");
        // "a " (2) + "é" (2: 2..4) + "😀" (4: 4..8) + " z" (2: 8..10)
        assert_eq!(edit.text, "a é😀 z");
        let (left_mid, right_mid) = split_rich_edit(&edit, 6);
        assert_eq!(left_mid.text, "a é");
        assert_eq!(right_mid.text, "😀 z");
        assert_eq!(serialize_inline_markdown(&left_mid), "a **é**");
        assert_eq!(serialize_inline_markdown(&right_mid), "**😀** z");

        let (left_oob, right_oob) = split_rich_edit(&edit, usize::MAX);
        assert_eq!(left_oob.text, edit.text);
        assert!(right_oob.text.is_empty());
        assert_eq!(serialize_inline_markdown(&left_oob), "a **é😀** z");
        assert!(right_oob.marks().is_empty());
    }

    #[test]
    fn heading_list_input_rules_and_round_trip_work_both_orders() {
        let mut kind = RichBlockKind::Paragraph;
        let mut edit = new_rich_edit("## ", Vec::new());
        assert!(apply_block_input_rule(&mut kind, &mut edit));
        assert_eq!(kind, RichBlockKind::Heading(2));
        edit.insert("1. ");
        assert!(apply_block_input_rule(&mut kind, &mut edit));
        assert_eq!(
            kind,
            RichBlockKind::Numbered {
                level: 0,
                heading: Some(2)
            }
        );
        assert_eq!(edit.text, "");

        let mut rev_kind = RichBlockKind::Paragraph;
        let mut rev_edit = new_rich_edit("1. ", Vec::new());
        assert!(apply_block_input_rule(&mut rev_kind, &mut rev_edit));
        assert_eq!(
            rev_kind,
            RichBlockKind::Numbered {
                level: 0,
                heading: None
            }
        );
        rev_edit.insert("## ");
        assert!(apply_block_input_rule(&mut rev_kind, &mut rev_edit));
        assert_eq!(rev_kind, kind);

        let mut one_shot_kind = RichBlockKind::Paragraph;
        let mut one_shot_edit = new_rich_edit("## 1. Title", Vec::new());
        assert!(apply_block_input_rule(
            &mut one_shot_kind,
            &mut one_shot_edit
        ));
        assert_eq!(one_shot_kind, kind);
        assert_eq!(one_shot_edit.text, "Title");

        let mut paren_kind = RichBlockKind::Heading(2);
        let mut paren_edit = new_rich_edit("1) Item", Vec::new());
        assert!(apply_block_input_rule(&mut paren_kind, &mut paren_edit));
        assert_eq!(paren_kind, kind);
        assert_eq!(paren_edit.text, "Item");

        let mut bullet_kind = RichBlockKind::Heading(3);
        let mut bullet_edit = new_rich_edit("- Branch", Vec::new());
        assert!(apply_block_input_rule(&mut bullet_kind, &mut bullet_edit));
        assert_eq!(
            bullet_kind,
            RichBlockKind::Bullet {
                level: 0,
                heading: Some(3)
            }
        );

        let mut quote_kind = RichBlockKind::Heading(2);
        let mut quote_edit = new_rich_edit("> Quoted", Vec::new());
        assert!(apply_block_input_rule(&mut quote_kind, &mut quote_edit));
        assert_eq!(
            quote_kind,
            RichBlockKind::Quote {
                heading: Some(2),
                alert: None,
                continuation: false,
            }
        );

        // `[ ] ` inside heading or numbered list must NOT overwrite the block into a Task.
        let mut guarded_kind = RichBlockKind::Heading(2);
        let mut guarded_edit = new_rich_edit("[ ] keep", Vec::new());
        assert!(!apply_block_input_rule(
            &mut guarded_kind,
            &mut guarded_edit
        ));
        assert_eq!(guarded_kind, RichBlockKind::Heading(2));

        let md = "1. ## First\n2. ## Second\n- ### Bullet Heading\n\n> ## Quote Heading\n";
        let mut id = 1;
        let (blocks, refs) = markdown_to_blocks(md, &mut id);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks_to_markdown(&blocks, &refs), md);
    }

    #[test]
    fn p0_nested_lists_inline_marks_html_and_loose_lists_round_trip() {
        // 1. Nested tight list must stay distinct blocks with preserved levels.
        let nested = "- Bullet one\n- Bullet two\n  - Nested bullet\n";
        let mut id = 1;
        let (blocks, refs) = markdown_to_blocks(nested, &mut id);
        assert_eq!(blocks.len(), 3, "nested tight list must produce 3 blocks");
        assert!(matches!(
            &blocks[1],
            EditorBlock::Rich {
                kind: RichBlockKind::Bullet { level: 0, heading: None },
                edit,
                ..
            } if edit.text == "Bullet two"
        ));
        assert!(matches!(
            &blocks[2],
            EditorBlock::Rich {
                kind: RichBlockKind::Bullet { level: 1, heading: None },
                edit,
                ..
            } if edit.text == "Nested bullet"
        ));
        let re_md = blocks_to_markdown(&blocks, &refs);
        let mut id2 = 1;
        let (re_blocks, _) = markdown_to_blocks(&re_md, &mut id2);
        assert_eq!(re_blocks.len(), 3);

        // 2. Nested inline marks without bold/italic parent must not duplicate markers.
        for src in [
            "*hello `code` world*",
            "*hello ~~strike~~*",
            "~~hello `code` world~~",
            "*a **b** c*",
            "**a *b* c**",
            "~~a **b** c~~",
            "[link *italic*](https://example.com)",
        ] {
            let edit = parse_inline_markdown(src);
            let out = serialize_inline_markdown(&edit);
            assert_eq!(out, src, "nested inline serialization corrupted {src:?}");
            let reparsed = parse_inline_markdown(&out);
            assert_eq!(reparsed.text, edit.text);
            assert_eq!(serialize_inline_markdown(&reparsed), src);
        }

        // 3. Inline HTML (`<br>` and tags) must not be silently dropped.
        let br_edit = parse_inline_markdown("foo<br>bar");
        assert_eq!(br_edit.text, "foo\nbar");
        let kbd_edit = parse_inline_markdown("Press <kbd>Ctrl</kbd>");
        assert_eq!(kbd_edit.text, "Press <kbd>Ctrl</kbd>");

        // 4. Multi-paragraph loose list continuation must not become a new numbered item.
        let loose = "1. Para1\n\n   Para2\n\n2. Para3\n";
        let mut lid = 1;
        let (loose_blocks, _) = markdown_to_blocks(loose, &mut lid);
        assert_eq!(loose_blocks.len(), 3);
        assert!(matches!(
            &loose_blocks[0],
            EditorBlock::Rich {
                kind: RichBlockKind::Numbered { level: 0, heading: None },
                edit,
                ..
            } if edit.text == "Para1"
        ));
        assert!(matches!(
            &loose_blocks[1],
            EditorBlock::Rich {
                kind: RichBlockKind::Paragraph,
                edit,
                ..
            } if edit.text == "Para2"
        ));
        assert!(matches!(
            &loose_blocks[2],
            EditorBlock::Rich {
                kind: RichBlockKind::Numbered { level: 0, heading: None },
                edit,
                ..
            } if edit.text == "Para3"
        ));

        // 5. Ordered list child indented with Tab must survive serialize + reparse.
        let ordered_nested = vec![
            EditorBlock::Rich {
                id: 1,
                kind: RichBlockKind::Numbered {
                    level: 0,
                    heading: None,
                },
                edit: new_rich_edit("Parent", Vec::new()),
            },
            EditorBlock::Rich {
                id: 2,
                kind: RichBlockKind::Bullet {
                    level: 1,
                    heading: None,
                },
                edit: new_rich_edit("Child", Vec::new()),
            },
        ];
        let ord_md = blocks_to_markdown(&ordered_nested, "");
        let mut oid = 1;
        let (ord_reparsed, _) = markdown_to_blocks(&ord_md, &mut oid);
        assert!(matches!(
            &ord_reparsed[1],
            EditorBlock::Rich {
                kind: RichBlockKind::Bullet { level: 1, heading: None },
                edit,
                ..
            } if edit.text == "Child"
        ));
    }

    fn reference_serialize_inline_markdown(edit: &TextEdit) -> String {
        fn serialize_line(text: &str, line_range: Range<usize>, marks: &[MarkRange]) -> String {
            if line_range.is_empty() {
                return String::new();
            }
            let lo = line_range.start;
            let hi = line_range.end;
            let mut boundaries = vec![lo, hi];
            for m in marks {
                if m.start >= m.end || m.end <= lo || m.start >= hi {
                    continue;
                }
                boundaries.push(m.start.max(lo));
                boundaries.push(m.end.min(hi));
            }
            boundaries.sort_unstable();
            boundaries.dedup();

            let mut out = String::new();
            let mut open_stack: Vec<OpenInlineTag<'_>> = Vec::new();
            for &[s, e] in boundaries.array_windows() {
                if s >= e {
                    continue;
                }
                let mut next = ActiveSpanFlags::default();
                for m in marks {
                    if m.start < m.end && m.start <= s && m.end >= e {
                        match &m.mark {
                            Mark::Link(url) => next.link = Some(url.as_str()),
                            Mark::Bold => next.bold = true,
                            Mark::Italic => next.italic = true,
                            Mark::Strike => next.strike = true,
                            Mark::Code => next.code = true,
                            _ => {}
                        }
                    }
                }
                if let Some(cut) = open_stack.iter().position(|tag| !tag.is_active_in(&next)) {
                    while open_stack.len() > cut {
                        if let Some(tag) = open_stack.pop() {
                            tag.write_close(&mut out);
                        }
                    }
                }
                if let Some(url) = next.link
                    && !open_stack.contains(&OpenInlineTag::Link(url))
                {
                    let tag = OpenInlineTag::Link(url);
                    tag.write_open(&mut out);
                    open_stack.push(tag);
                }
                for (active, tag) in [
                    (next.bold, OpenInlineTag::Bold),
                    (next.italic, OpenInlineTag::Italic),
                    (next.strike, OpenInlineTag::Strike),
                ] {
                    if active && !open_stack.contains(&tag) {
                        tag.write_open(&mut out);
                        open_stack.push(tag);
                    }
                }
                let seg = &text[s..e];
                if next.code {
                    out.push_str(&wrap_inline_code_segment(seg));
                } else {
                    out.push_str(seg);
                }
            }
            while let Some(tag) = open_stack.pop() {
                tag.write_close(&mut out);
            }
            out
        }

        if edit.marks().is_empty() {
            return edit.text.clone();
        }
        let mut out = Vec::new();
        let mut start = 0usize;
        for (idx, b) in edit.text.bytes().enumerate() {
            if b == b'\n' {
                out.push(serialize_line(&edit.text, start..idx, edit.marks()));
                start = idx + 1;
            }
        }
        out.push(serialize_line(
            &edit.text,
            start..edit.text.len(),
            edit.marks(),
        ));
        out.join("\n")
    }

    #[test]
    fn sweep_line_markdown_matches_reference_for_complex_and_edge_cases() {
        // 1. Overlapping marks (staggered italic + bold + strike).
        let overlap = new_rich_edit(
            "abcdef",
            vec![
                MarkRange::new(0..4, Mark::Italic),
                MarkRange::new(2..6, Mark::Bold),
                MarkRange::new(1..5, Mark::Strike),
            ],
        );
        assert_eq!(
            serialize_inline_markdown(&overlap),
            reference_serialize_inline_markdown(&overlap)
        );

        // 2. Multi-line marks with empty lines, leading/trailing newlines, and marks spanning '\n'.
        let multiline = new_rich_edit(
            "\nline one\n\nline two\nline three\n",
            vec![
                MarkRange::new(0..31, Mark::Bold),
                MarkRange::new(1..20, Mark::Link("https://example.com".to_owned())),
                MarkRange::new(5..25, Mark::Italic),
                MarkRange::new(9..10, Mark::Strike), // strictly over '\n'
                MarkRange::new(10..11, Mark::Code),  // strictly over empty-line '\n'
                MarkRange::new(15..15, Mark::Bold),  // degenerate empty mark
            ],
        );
        let multiline_out = serialize_inline_markdown(&multiline);
        assert_eq!(
            multiline_out,
            reference_serialize_inline_markdown(&multiline)
        );
        assert!(multiline_out.starts_with("\n["));
        assert!(multiline_out.contains("\n\n"));
        assert!(multiline_out.ends_with('\n'));

        // 3. Overlapping links: highest original slice index wins in both nesting orders.
        let link_inner_later = new_rich_edit(
            "hello world",
            vec![
                MarkRange::new(0..11, Mark::Link("https://outer.example".to_owned())),
                MarkRange::new(3..8, Mark::Link("https://inner.example".to_owned())),
            ],
        );
        assert_eq!(
            serialize_inline_markdown(&link_inner_later),
            "[hel](https://outer.example)[lo wo](https://inner.example)[rld](https://outer.example)"
        );
        assert_eq!(
            serialize_inline_markdown(&link_inner_later),
            reference_serialize_inline_markdown(&link_inner_later)
        );

        let link_outer_later = new_rich_edit(
            "hello world",
            vec![
                MarkRange::new(3..8, Mark::Link("https://inner.example".to_owned())),
                MarkRange::new(0..11, Mark::Link("https://outer.example".to_owned())),
            ],
        );
        assert_eq!(
            serialize_inline_markdown(&link_outer_later),
            "[hello world](https://outer.example)"
        );
        assert_eq!(
            serialize_inline_markdown(&link_outer_later),
            reference_serialize_inline_markdown(&link_outer_later)
        );

        // 4. Inline code with backticks, leading/trailing spaces, and degenerate marks inside code.
        let code_edit = new_rich_edit(
            "use `a``b` and  padded ",
            vec![
                MarkRange::new(4..10, Mark::Code),
                MarkRange::new(7..7, Mark::Bold), // degenerate mark must not split code span
                MarkRange::new(15..23, Mark::Code),
                MarkRange::new(4..10, Mark::Bold),
            ],
        );
        let code_out = serialize_inline_markdown(&code_edit);
        assert_eq!(code_out, reference_serialize_inline_markdown(&code_edit));
        assert!(code_out.contains("**``` `a``b` ```**"));
        assert!(code_out.contains("`  padded  `"));

        // 5. Duplicate/overlapping identical marks keep delimiter active until last one exits.
        let dup = new_rich_edit(
            "abcdef",
            vec![
                MarkRange::new(0..4, Mark::Bold),
                MarkRange::new(2..6, Mark::Bold),
            ],
        );
        assert_eq!(serialize_inline_markdown(&dup), "**abcdef**");
        assert_eq!(
            serialize_inline_markdown(&dup),
            reference_serialize_inline_markdown(&dup)
        );
    }

    #[test]
    fn sweep_line_markdown_scales_linearly_past_2500_marks() {
        let mut text = String::new();
        let mut marks = Vec::with_capacity(2600);
        for i in 0..2500usize {
            if i > 0 && i % 25 == 0 {
                text.push('\n');
            } else if i > 0 {
                text.push(' ');
            }
            let start = text.len();
            text.push_str("word");
            let end = text.len();
            let mark = match i % 5 {
                0 => Mark::Bold,
                1 => Mark::Italic,
                2 => Mark::Strike,
                3 => Mark::Code,
                _ => Mark::Link(format!("https://example.com/{i}")),
            };
            marks.push(MarkRange::new(start..end, mark));
        }
        // Add multi-line spanning marks across the whole block.
        let total_len = text.len();
        marks.push(MarkRange::new(0..total_len, Mark::Bold));
        marks.push(MarkRange::new(10..total_len - 10, Mark::Italic));

        let edit = new_rich_edit(text, marks);
        let out = serialize_inline_markdown(&edit);

        assert!(out.contains("`word`"));
        assert!(out.contains("[word](https://example.com/4)"));
        assert_eq!(out.matches('\n').count(), 99);
    }

    #[test]
    #[ignore = "benchmark harness; run with cargo test -- --ignored --nocapture"]
    fn bench_sweep_line_markdown_vs_reference_2500_marks() {
        let mut text = String::new();
        let mut marks = Vec::with_capacity(2600);
        for i in 0..2500usize {
            if i > 0 && i % 25 == 0 {
                text.push('\n');
            } else if i > 0 {
                text.push(' ');
            }
            let start = text.len();
            text.push_str("word");
            let end = text.len();
            let mark = match i % 5 {
                0 => Mark::Bold,
                1 => Mark::Italic,
                2 => Mark::Strike,
                3 => Mark::Code,
                _ => Mark::Link(format!("https://example.com/{i}")),
            };
            marks.push(MarkRange::new(start..end, mark));
        }
        let total_len = text.len();
        marks.push(MarkRange::new(0..total_len, Mark::Bold));
        marks.push(MarkRange::new(10..total_len - 10, Mark::Italic));
        let edit = new_rich_edit(text, marks);

        let ref_start = std::time::Instant::now();
        let ref_out = reference_serialize_inline_markdown(&edit);
        let ref_elapsed = ref_start.elapsed();

        let sweep_start = std::time::Instant::now();
        let sweep_out = serialize_inline_markdown(&edit);
        let sweep_elapsed = sweep_start.elapsed();

        assert_eq!(sweep_out, ref_out);
        println!(
            "BENCH markdown 2502 marks: reference={ref_elapsed:?} sweep_line={sweep_elapsed:?} speedup={:.1}x",
            ref_elapsed.as_secs_f64() / sweep_elapsed.as_secs_f64().max(1e-9)
        );
    }

    #[test]
    fn parse_link_ref_defs_and_inline_resolution_cover_commonmark_cases() {
        assert!(parse_link_ref_defs("").is_empty());
        assert!(parse_link_ref_defs("   \n\t  ").is_empty());

        let defs = concat!(
            "[docs]: https://example.com/docs \"Docs Title\"\n",
            "[Multi   Space\tLabel]: https://example.com/multi\n",
            "[dup]: https://first.example.com \"First\"\n",
            "[DUP]: https://second.example.com \"Second\"\n",
            "[logo]: https://example.com/logo.png \"Logo\"\n",
            "[straße]: https://example.com/strasse\n",
        );
        let ref_map = parse_link_ref_defs(defs);
        assert_eq!(ref_map.len(), 5);
        assert_eq!(
            ref_map
                .get("DOCS")
                .map(|d| (d.dest.as_str(), d.title.as_str())),
            Some(("https://example.com/docs", "Docs Title"))
        );
        assert_eq!(
            ref_map
                .get("  multi\n  space   label ")
                .map(|d| d.dest.as_str()),
            Some("https://example.com/multi")
        );
        // First definition wins per CommonMark.
        assert_eq!(
            ref_map
                .get("dup")
                .map(|d| (d.dest.as_str(), d.title.as_str())),
            Some(("https://first.example.com", "First"))
        );
        // Unicode case folding (ß / ẞ / SS).
        assert_eq!(
            ref_map.get("STRASSE").map(|d| d.dest.as_str()),
            Some("https://example.com/strasse")
        );
        assert_eq!(
            ref_map.get("STRAẞE").map(|d| d.dest.as_str()),
            Some("https://example.com/strasse")
        );

        // Full, collapsed, and shortcut reference links.
        let full = parse_inline_markdown_with_refs("See [the docs][DOCS].", &ref_map);
        assert_eq!(full.text, "See the docs.");
        assert_eq!(
            full.marks(),
            &[MarkRange::new(
                4..12,
                Mark::Link("https://example.com/docs".to_owned())
            )]
        );

        let collapsed = parse_inline_markdown_with_refs("Visit [multi   space label][].", &ref_map);
        assert_eq!(collapsed.text, "Visit multi   space label.");
        assert_eq!(
            collapsed.marks(),
            &[MarkRange::new(
                6..25,
                Mark::Link("https://example.com/multi".to_owned())
            )]
        );

        let shortcut = parse_inline_markdown_with_refs("Open [dup] and [STRASSE].", &ref_map);
        assert_eq!(shortcut.text, "Open dup and STRASSE.");
        assert_eq!(
            shortcut.marks(),
            &[
                MarkRange::new(5..8, Mark::Link("https://first.example.com".to_owned())),
                MarkRange::new(13..20, Mark::Link("https://example.com/strasse".to_owned())),
            ]
        );

        // Reference images (full, collapsed, shortcut) resolve to `![alt](url)`.
        let img_full = parse_inline_markdown_with_refs("Brand ![Site Logo][LOGO]!", &ref_map);
        assert_eq!(
            img_full.text,
            "Brand ![Site Logo](https://example.com/logo.png)!"
        );
        assert!(img_full.marks().is_empty());

        let img_collapsed = parse_inline_markdown_with_refs("![logo][]", &ref_map);
        assert_eq!(img_collapsed.text, "![logo](https://example.com/logo.png)");

        let img_shortcut = parse_inline_markdown_with_refs("![logo]", &ref_map);
        assert_eq!(img_shortcut.text, "![logo](https://example.com/logo.png)");

        // Escaped brackets and inline code containing `[` must not resolve as links.
        let escaped =
            parse_inline_markdown_with_refs(r"Literal \[docs\] and `arr[docs]`.", &ref_map);
        assert_eq!(escaped.text, "Literal [docs] and arr[docs].");
        assert_eq!(escaped.marks(), &[MarkRange::new(19..28, Mark::Code)]);

        // Unmatched bracketed text stays literal.
        let missing = parse_inline_markdown_with_refs("Keep [unknown] as text.", &ref_map);
        assert_eq!(missing.text, "Keep [unknown] as text.");
        assert!(missing.marks().is_empty());
    }

    #[test]
    fn markdown_options_enables_frontmatter_math_and_footnotes() {
        let opts = markdown_options();
        assert!(opts.contains(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS));
        assert!(opts.contains(Options::ENABLE_MATH));
        assert!(opts.contains(Options::ENABLE_FOOTNOTES));
    }

    #[test]
    fn frontmatter_math_and_footnotes_round_trip() {
        let md = concat!(
            "---\n",
            "title: Notes\n",
            "tags: [math, rust]\n",
            "---\n\n",
            "# Heading\n\n",
            "Inline $E = mc^2$ and ref[^1].\n\n",
            "$$\n",
            "\\frac{1}{2}\n",
            "$$\n\n",
            "[^1]: Footnote body with $x^2$.\n"
        );
        let mut next_id = 1u64;
        let (blocks, refs) = markdown_to_blocks(md, &mut next_id);
        assert!(matches!(blocks[0], EditorBlock::Frontmatter { .. }));
        assert!(matches!(
            blocks[1],
            EditorBlock::Rich {
                kind: RichBlockKind::Heading(1),
                ..
            }
        ));
        assert!(matches!(blocks[2], EditorBlock::Rich { .. }));
        assert!(matches!(blocks[3], EditorBlock::MathBlock { .. }));
        assert!(matches!(blocks[4], EditorBlock::FootnoteDef { ref label, .. } if label == "1"));

        let serialized = blocks_to_markdown(&blocks, &refs);
        assert!(serialized.starts_with("---\ntitle: Notes\ntags: [math, rust]\n---"));
        assert!(serialized.contains("$E = mc^2$"));
        assert!(serialized.contains("[^1]"));
        assert!(serialized.contains("$$\n\\frac{1}{2}\n$$"));
        assert!(serialized.contains("[^1]: Footnote body with $x^2$."));
    }

    #[test]
    fn parse_inline_markdown_plain_text_fast_path_matches_pulldown_cmark() {
        let ref_map = parse_link_ref_defs("[docs]: https://example.com/docs \"Docs\"\n");

        let fast_path_cases = [
            "Hello world",
            "Plain sentence with commas, colons: and semicolons; plus quotes 'single' \"double\".",
            "42",
            "3.14",
            "2026-12-21",
            "1.a",
            "100% done (mostly) at $5.00/hr",
            "https://example.com/path?a=1",
            "a | b | c",
            "em -- dash --- and ellipsis...",
            "mid\ttab separated",
            "mid\x0bvertical and \x0cform feed",
            "Unicode: 日本語, café, 🚀, and \u{00A0}nbsp\u{00A0}",
            "9999999999",
        ];

        for case in fast_path_cases {
            assert!(
                is_plain_inline_text(case),
                "expected fast path for {case:?}"
            );
            let fast = parse_inline_markdown_with_refs(case, &ref_map);
            let slow = parse_inline_markdown_with_refs_slow(case, &ref_map);
            assert_eq!(fast.text, slow.text, "text mismatch for {case:?}");
            assert_eq!(fast.marks(), slow.marks(), "marks mismatch for {case:?}");
            assert_eq!(fast.anchor, slow.anchor, "anchor mismatch for {case:?}");
            assert_eq!(fast.focus, slow.focus, "focus mismatch for {case:?}");
        }

        let fallback_cases = [
            // Whitespace
            "  padded  ",
            " leading",
            "trailing ",
            "\tleading tab",
            "trailing tab\t",
            "   ",
            // Block-start syntax
            "# title",
            "## subtitle",
            "> blockquote",
            "- item",
            "+ item",
            "---",
            "1. first",
            "1) first",
            "1.",
            "1)",
            "1.\tfirst",
            "123. ordered",
            // Inline and control syntax
            "*italic*",
            "**bold**",
            "_italic_",
            "__bold__",
            "~~strike~~",
            "`code`",
            "[link](https://example.com)",
            "[docs]",
            "![alt](https://example.com/img.png)",
            "Hello!",
            "<https://example.com>",
            "<br>",
            "<b>html</b>",
            "AT&amp;T",
            "&#65;",
            r"\*escaped\*",
            "line1\nline2",
            "line1\r\nline2",
            "line1\rline2",
            "has\0nul",
            "\0",
        ];

        for case in fallback_cases {
            assert!(
                !is_plain_inline_text(case),
                "expected fallback to full parser for {case:?}"
            );
            let actual = parse_inline_markdown_with_refs(case, &ref_map);
            let slow = parse_inline_markdown_with_refs_slow(case, &ref_map);
            assert_eq!(actual.text, slow.text, "text mismatch for {case:?}");
            assert_eq!(actual.marks(), slow.marks(), "marks mismatch for {case:?}");
            assert_eq!(actual.anchor, slow.anchor, "anchor mismatch for {case:?}");
            assert_eq!(actual.focus, slow.focus, "focus mismatch for {case:?}");
        }

        // Empty string short-circuit
        let empty_fast = parse_inline_markdown_with_refs("", &ref_map);
        let empty_slow = parse_inline_markdown_with_refs_slow("", &ref_map);
        assert_eq!(empty_fast.text, empty_slow.text);
        assert_eq!(empty_fast.marks(), empty_slow.marks());
        assert_eq!(empty_fast.anchor, empty_slow.anchor);
        assert_eq!(empty_fast.focus, empty_slow.focus);
    }

    #[test]
    #[ignore = "benchmark harness; run with cargo test -- --ignored --nocapture"]
    fn bench_inline_markdown_plain_text_fast_path() {
        let empty_refs = LinkRefMap::default();
        let paragraphs: Vec<String> = (0..5_000)
            .map(|i| {
                format!(
                    "Paragraph {i}: Plain text content with numbers 3.14 and date 2026-12-21 without markdown syntax."
                )
            })
            .collect();

        let ref_start = std::time::Instant::now();
        let mut ref_len = 0usize;
        for p in &paragraphs {
            ref_len += parse_inline_markdown_with_refs_slow(p, &empty_refs)
                .text
                .len();
        }
        let ref_elapsed = ref_start.elapsed();

        let fast_start = std::time::Instant::now();
        let mut fast_len = 0usize;
        for p in &paragraphs {
            fast_len += parse_inline_markdown_with_refs(p, &empty_refs).text.len();
        }
        let fast_elapsed = fast_start.elapsed();

        assert_eq!(fast_len, ref_len);
        println!(
            "BENCH inline plain-text 5000 paragraphs: reference={ref_elapsed:?} fast_path={fast_elapsed:?} speedup={:.1}x",
            ref_elapsed.as_secs_f64() / fast_elapsed.as_secs_f64().max(1e-9)
        );

        // Large plain-text GFM table (200 rows x 10 cols = 2010 cells).
        let cols = 10usize;
        let rows = 200usize;
        let mut table_md = String::with_capacity(rows * cols * 16);
        table_md.push('|');
        for c in 0..cols {
            table_md.push_str(&format!(" Col {c} |"));
        }
        table_md.push('\n');
        table_md.push('|');
        for _ in 0..cols {
            table_md.push_str(" --- |");
        }
        table_md.push('\n');
        for r in 0..rows {
            table_md.push('|');
            for c in 0..cols {
                if (r + c) % 5 == 0 {
                    table_md.push_str("  |");
                } else {
                    table_md.push_str(&format!(" Row {r} Val {c}.5 |"));
                }
            }
            table_md.push('\n');
        }

        let cell_inputs: Vec<String> = (0..rows)
            .flat_map(|r| {
                (0..cols).map(move |c| {
                    if (r + c) % 5 == 0 {
                        String::new()
                    } else {
                        format!("Row {r} Val {c}.5")
                    }
                })
            })
            .collect();

        let slow_cells_start = std::time::Instant::now();
        let mut slow_cell_len = 0usize;
        for cell in &cell_inputs {
            slow_cell_len += parse_inline_markdown_with_refs_slow(cell, &empty_refs)
                .text
                .len();
        }
        let slow_cells_elapsed = slow_cells_start.elapsed();

        let fast_cells_start = std::time::Instant::now();
        let mut fast_cell_len = 0usize;
        for cell in &cell_inputs {
            fast_cell_len += parse_inline_markdown_with_refs(cell, &empty_refs)
                .text
                .len();
        }
        let fast_cells_elapsed = fast_cells_start.elapsed();
        assert_eq!(fast_cell_len, slow_cell_len);

        let table_start = std::time::Instant::now();
        let parsed = crate::table::parse_gfm_table(&table_md).expect("valid GFM table");
        let table_elapsed = table_start.elapsed();
        assert_eq!(parsed.headers.len(), cols);
        assert_eq!(parsed.rows.len(), rows);

        println!(
            "BENCH GFM table 200x10 cells: slow_cells={slow_cells_elapsed:?} fast_cells={fast_cells_elapsed:?} speedup={:.1}x parse_gfm_table={table_elapsed:?}",
            slow_cells_elapsed.as_secs_f64() / fast_cells_elapsed.as_secs_f64().max(1e-9)
        );
    }

    #[test]
    fn markdown_options_enables_gfm() {
        assert!(markdown_options().contains(Options::ENABLE_GFM));
    }

    #[test]
    fn gfm_alerts_parse_and_roundtrip_all_five_types() {
        let md = concat!(
            "> [!NOTE]\n> Useful information.\n\n",
            "> [!TIP]\n> Helpful advice.\n\n",
            "> [!IMPORTANT]\n> Key information.\n\n",
            "> [!WARNING]\n> Urgent info.\n> Second line.\n\n",
            "> [!CAUTION]\n> Advises about risks.\n\n",
            "> Plain quote stays plain.\n",
        );

        let mut next_id = 1u64;
        let (blocks, ref_defs) = markdown_to_blocks(md, &mut next_id);
        assert_eq!(blocks.len(), 6);

        let expected = [
            (Some(AlertKind::Note), "Useful information."),
            (Some(AlertKind::Tip), "Helpful advice."),
            (Some(AlertKind::Important), "Key information."),
            (Some(AlertKind::Warning), "Urgent info.\nSecond line."),
            (Some(AlertKind::Caution), "Advises about risks."),
            (None, "Plain quote stays plain."),
        ];

        for (block, (expected_alert, expected_text)) in blocks.iter().zip(expected) {
            match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    assert_eq!(
                        *kind,
                        RichBlockKind::Quote {
                            heading: None,
                            alert: expected_alert,
                            continuation: false,
                        }
                    );
                    assert_eq!(edit.text, expected_text);
                    if let Some(alert) = expected_alert {
                        assert_eq!(kind.a11y_label(Language::En), alert.label(Language::En));
                        assert_eq!(kind.a11y_label(Language::Zh), alert.label(Language::Zh));
                    }
                }
                other => panic!("expected rich quote block, got {other:?}"),
            }
        }

        let serialized = blocks_to_markdown(&blocks, &ref_defs);
        assert!(serialized.contains("> [!NOTE]\n> Useful information."));
        assert!(serialized.contains("> [!TIP]\n> Helpful advice."));
        assert!(serialized.contains("> [!IMPORTANT]\n> Key information."));
        assert!(serialized.contains("> [!WARNING]\n> Urgent info.\n> Second line."));
        assert!(serialized.contains("> [!CAUTION]\n> Advises about risks."));
        assert!(serialized.contains("> Plain quote stays plain."));

        let mut next_id_2 = 100u64;
        let (reparsed, _) = markdown_to_blocks(&serialized, &mut next_id_2);
        assert_eq!(reparsed.len(), blocks.len());
        for (orig, again) in blocks.iter().zip(reparsed.iter()) {
            match (orig, again) {
                (
                    EditorBlock::Rich {
                        kind: k1, edit: e1, ..
                    },
                    EditorBlock::Rich {
                        kind: k2, edit: e2, ..
                    },
                ) => {
                    assert_eq!(k1, k2);
                    assert_eq!(e1.text, e2.text);
                }
                _ => panic!("mismatched block kinds after roundtrip"),
            }
        }
    }

    #[test]
    fn gfm_alert_multi_paragraph_and_heading_group_roundtrip() {
        let md = concat!(
            "> [!WARNING]\n",
            "> ## Watch out\n",
            ">\n",
            "> First paragraph.\n",
            ">\n",
            "> Second paragraph.\n",
            "\n",
            "After alert.\n",
        );

        let mut next_id = 1u64;
        let (blocks, ref_defs) = markdown_to_blocks(md, &mut next_id);
        assert_eq!(blocks.len(), 4);

        let expected = [
            (
                RichBlockKind::Quote {
                    heading: Some(2),
                    alert: Some(AlertKind::Warning),
                    continuation: false,
                },
                "Watch out",
            ),
            (
                RichBlockKind::Quote {
                    heading: None,
                    alert: Some(AlertKind::Warning),
                    continuation: true,
                },
                "First paragraph.",
            ),
            (
                RichBlockKind::Quote {
                    heading: None,
                    alert: Some(AlertKind::Warning),
                    continuation: true,
                },
                "Second paragraph.",
            ),
            (RichBlockKind::Paragraph, "After alert."),
        ];

        for (block, (expected_kind, expected_text)) in blocks.iter().zip(expected) {
            match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    assert_eq!(*kind, expected_kind);
                    assert_eq!(edit.text, expected_text);
                }
                other => panic!("expected rich block, got {other:?}"),
            }
        }

        // Consecutive blocks in the same alert group collapse to zero vertical gap.
        let t0 = blocks[0].kind_tag();
        let t1 = blocks[1].kind_tag();
        let t2 = blocks[2].kind_tag();
        let t3 = blocks[3].kind_tag();
        assert_eq!(collapsed_gap_for_tags(Some(t0), t1), 0.0);
        assert_eq!(collapsed_gap_for_tags(Some(t1), t2), 0.0);
        assert!(collapsed_gap_for_tags(Some(t2), t3) > 0.0);

        let serialized = blocks_to_markdown(&blocks, &ref_defs);
        assert_eq!(
            serialized, md,
            "multi-paragraph alert should roundtrip with a single header and `\\n>\\n` joins"
        );
    }

    #[test]
    fn input_rules_convert_paragraphs_headings_and_plain_quotes_to_gfm_alerts() {
        let cases = [
            ("> [!NOTE] Body", AlertKind::Note, "Body"),
            ("> [!tip] Helpful", AlertKind::Tip, "Helpful"),
            ("> [!Important] Key", AlertKind::Important, "Key"),
            ("> [!WARNING] Careful", AlertKind::Warning, "Careful"),
            ("> [!caution] Danger", AlertKind::Caution, "Danger"),
        ];

        for (input, expected_alert, expected_text) in cases {
            let mut kind = RichBlockKind::Paragraph;
            let mut edit = new_rich_edit(input, Vec::new());
            assert!(
                apply_block_input_rule(&mut kind, &mut edit),
                "expected input rule to match {input:?}"
            );
            assert_eq!(
                kind,
                RichBlockKind::Quote {
                    heading: None,
                    alert: Some(expected_alert),
                    continuation: false,
                }
            );
            assert_eq!(edit.text, expected_text);

            // Heading should also convert to an alert while preserving its heading level.
            let mut h_kind = RichBlockKind::Heading(2);
            let mut h_edit = new_rich_edit(input, Vec::new());
            assert!(apply_block_input_rule(&mut h_kind, &mut h_edit));
            assert_eq!(
                h_kind,
                RichBlockKind::Quote {
                    heading: Some(2),
                    alert: Some(expected_alert),
                    continuation: false,
                }
            );
            assert_eq!(h_edit.text, expected_text);
        }

        // Plain quote converts on `[!TYPE] `.
        let mut q_kind = RichBlockKind::Quote {
            heading: None,
            alert: None,
            continuation: false,
        };
        let mut q_edit = new_rich_edit("[!tip] Inside quote", Vec::new());
        assert!(apply_block_input_rule(&mut q_kind, &mut q_edit));
        assert_eq!(
            q_kind,
            RichBlockKind::Quote {
                heading: None,
                alert: Some(AlertKind::Tip),
                continuation: false,
            }
        );
        assert_eq!(q_edit.text, "Inside quote");
    }

    #[test]
    fn toc_parses_case_insensitively_and_roundtrips() {
        let md = concat!(
            "[TOC]\n\n",
            "[toc]\n\n",
            "  [Toc]  \n\n",
            "# Heading One\n\n",
            "See [TOC] inline text.\n\n",
            "`[TOC]`\n\n",
            "\\[TOC\\]\n\n",
            "```markdown\n[TOC]\n```\n\n",
            "> [TOC]\n\n",
            "- [TOC]\n",
        );

        let mut next_id = 1u64;
        let (blocks, ref_defs) = markdown_to_blocks(md, &mut next_id);
        assert_eq!(blocks.len(), 10);
        assert!(matches!(blocks[0], EditorBlock::Toc { .. }));
        assert!(matches!(blocks[1], EditorBlock::Toc { .. }));
        assert!(matches!(blocks[2], EditorBlock::Toc { .. }));
        assert!(matches!(
            blocks[3],
            EditorBlock::Rich {
                kind: RichBlockKind::Heading(1),
                ..
            }
        ));
        assert!(matches!(
            blocks[4],
            EditorBlock::Rich {
                kind: RichBlockKind::Paragraph,
                ..
            }
        ));
        assert!(matches!(
            blocks[5],
            EditorBlock::Rich {
                kind: RichBlockKind::Paragraph,
                ..
            }
        ));
        assert!(matches!(
            blocks[6],
            EditorBlock::Rich {
                kind: RichBlockKind::Paragraph,
                ..
            }
        ));
        assert!(matches!(blocks[7], EditorBlock::Code { .. }));
        assert!(matches!(
            blocks[8],
            EditorBlock::Rich {
                kind: RichBlockKind::Quote { .. },
                ..
            }
        ));
        assert!(matches!(
            blocks[9],
            EditorBlock::Rich {
                kind: RichBlockKind::Bullet { .. },
                ..
            }
        ));

        let serialized = blocks_to_markdown(&blocks[..4], &ref_defs);
        assert_eq!(serialized, "[TOC]\n\n[TOC]\n\n[TOC]\n\n# Heading One\n");
        assert!(matches!(
            EditedBlockSnapshot::from_editor_block(&blocks[0]),
            EditedBlockSnapshot::Toc
        ));
    }
}
