use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rune::{Block, MAX_LIST_LEVEL, Mark, MarkRange, TextEdit};

use crate::blocks::{FenceKind, serialize_code_block};
#[cfg(test)]
use crate::blocks::{code_block_body, detect_fence, extract_link_ref_defs};
use crate::i18n::{Language, strings};
#[cfg(test)]
use crate::table::parse_gfm_table;
use crate::table::{TableEditState, serialize_gfm_table};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RichBlockKind {
    Paragraph,
    Heading(u8),
    Quote { heading: Option<u8> },
    Bullet { level: u8, heading: Option<u8> },
    Numbered { level: u8, heading: Option<u8> },
    Task { level: u8, checked: bool },
}

impl RichBlockKind {
    pub(crate) fn heading_level(self) -> Option<u8> {
        match self {
            Self::Heading(h)
            | Self::Quote { heading: Some(h) }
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

    pub(crate) fn is_numbered(self) -> bool {
        matches!(self, Self::Numbered { .. })
    }

    pub(crate) fn badge(self) -> &'static str {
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

    pub(crate) fn a11y_label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::Paragraph => t.slash_paragraph,
            Self::Heading(1) => t.slash_heading1,
            Self::Heading(2) => t.slash_heading2,
            Self::Heading(3) => t.slash_heading3,
            Self::Heading(_) => t.heading_generic,
            Self::Quote { .. } => t.slash_quote,
            Self::Bullet { .. } => t.slash_bullet_list,
            Self::Numbered { .. } => t.slash_ordered_list,
            Self::Task { .. } => t.task_item,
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
            Self::Quote { .. } => Self::Quote { heading },
            Self::Bullet { level, .. } => Self::Bullet { level, heading },
            Self::Numbered { level, .. } => Self::Numbered { level, heading },
            Self::Task { .. } => self,
        }
    }

    pub(crate) fn strip_container(self) -> Self {
        match self {
            Self::Quote { heading: Some(h) }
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
            (Self::Quote { .. }, Self::Quote { .. }) => true,
            (Self::Bullet { .. }, Self::Bullet { .. }) => true,
            (Self::Numbered { .. }, Self::Numbered { .. }) => true,
            (Self::Task { .. }, Self::Task { .. }) => true,
            (
                Self::Quote { heading: Some(h) }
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
            Self::Quote { .. } => Self::Quote {
                heading: self.heading_level(),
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
            Self::Quote { heading: None } => (10.0, 12.0),
            Self::Quote { heading: Some(_) } => (12.0, 12.0),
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
    Html {
        id: u64,
        raw: String,
    },
}

impl EditorBlock {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Self::Rich { id, .. }
            | Self::Code { id, .. }
            | Self::Table { id, .. }
            | Self::Rule { id }
            | Self::Html { id, .. } => *id,
        }
    }

    pub(crate) fn badge(&self) -> &'static str {
        match self {
            Self::Rich { kind, .. } => kind.badge(),
            Self::Code { .. } => "</>",
            Self::Table { .. } => "⊞",
            Self::Rule { .. } => "—",
            Self::Html { .. } => "H",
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
            Self::Table { table, .. } => Self::Table {
                id,
                table: table.clone(),
            },
            Self::Rule { .. } => Self::Rule { id },
            Self::Html { raw, .. } => Self::Html {
                id,
                raw: raw.clone(),
            },
        }
    }

    pub(crate) fn kind_tag(&self) -> BlockKindTag {
        match self {
            Self::Rich { kind, .. } => BlockKindTag::Rich(*kind),
            Self::Code { .. } => BlockKindTag::Code,
            Self::Table { .. } => BlockKindTag::Table,
            Self::Rule { .. } => BlockKindTag::Rule,
            Self::Html { .. } => BlockKindTag::Html,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockKindTag {
    Rich(RichBlockKind),
    Code,
    Table,
    Rule,
    Html,
}

impl BlockKindTag {
    pub(crate) fn margins(self) -> (f32, f32) {
        match self {
            Self::Rich(kind) => kind.margin_pair(),
            Self::Code => (10.0, 16.0),
            Self::Table => (10.0, 14.0),
            Self::Rule => (20.0, 20.0),
            Self::Html => (4.0, 10.0),
        }
    }
}

pub(crate) fn collapsed_gap_for_tags(prev: Option<BlockKindTag>, cur: BlockKindTag) -> f32 {
    let Some(prev_tag) = prev else {
        return 0.0;
    };
    let (_, prev_mb) = prev_tag.margins();
    let (cur_mt, _) = cur.margins();
    if let (BlockKindTag::Rich(pk), BlockKindTag::Rich(ck)) = (prev_tag, cur)
        && pk.is_list()
        && ck.is_list()
    {
        return 3.0;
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

pub(crate) fn markdown_options() -> Options {
    Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS
}

pub(crate) fn parse_inline_markdown_with_refs(raw: &str, ref_defs: &str) -> TextEdit {
    let owned_with_refs;
    let input = if raw.contains('[') && !ref_defs.trim().is_empty() {
        owned_with_refs = format!("{raw}\n\n{}", ref_defs.trim());
        owned_with_refs.as_str()
    } else {
        raw
    };
    let mut text = String::new();
    let mut marks = Vec::new();
    let mut stack: Vec<InlineOpen> = Vec::new();
    let mut img_depth = 0usize;

    for event in Parser::new_ext(input, markdown_options()) {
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
            Event::Start(Tag::Link { dest_url, .. }) => {
                stack.push(InlineOpen::Link(text.len(), dest_url.into_string()));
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
            Event::SoftBreak | Event::HardBreak if !text.is_empty() => {
                text.push('\n');
            }
            _ => {}
        }
    }

    new_rich_edit(text, marks)
}

pub(crate) fn parse_inline_markdown(raw: &str) -> TextEdit {
    parse_inline_markdown_with_refs(raw, "")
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

#[derive(Clone, Default, PartialEq, Eq)]
struct ActiveSpanFlags<'a> {
    link: Option<&'a str>,
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
}

fn serialize_line_marks(text: &str, line_range: Range<usize>, marks: &[MarkRange]) -> String {
    if line_range.is_empty() {
        return String::new();
    }
    let lo = line_range.start;
    let hi = line_range.end;

    let mut boundaries = vec![lo, hi];
    for m in marks {
        if m.end <= lo || m.start >= hi {
            continue;
        }
        boundaries.push(m.start.max(lo));
        boundaries.push(m.end.min(hi));
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out = String::new();
    let mut prev = ActiveSpanFlags::default();

    let close_flags = |cur: &ActiveSpanFlags<'_>,
                       target: &ActiveSpanFlags<'_>,
                       out: &mut String| {
        if cur.strike
            && (!target.strike
                || cur.link != target.link
                || cur.bold != target.bold
                || cur.italic != target.italic)
        {
            out.push_str("~~");
        }
        if cur.italic && (!target.italic || cur.link != target.link || cur.bold != target.bold) {
            out.push('*');
        }
        if cur.bold && (!target.bold || cur.link != target.link) {
            out.push_str("**");
        }
        if let Some(url) = cur.link
            && cur.link != target.link
        {
            out.push_str("](");
            out.push_str(url);
            out.push(')');
        }
    };

    for pair in boundaries.windows(2) {
        let s = pair[0];
        let e = pair[1];
        if s >= e {
            continue;
        }
        let mut next = ActiveSpanFlags::default();
        for m in marks {
            if m.start <= s && m.end >= e {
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

        close_flags(&prev, &next, &mut out);

        let still_bold = prev.bold && prev.link == next.link;
        let still_italic = prev.italic && still_bold;
        let still_strike = prev.strike && still_italic;

        if next.link.is_some() && next.link != prev.link {
            out.push('[');
        }
        if next.bold && !still_bold {
            out.push_str("**");
        }
        if next.italic && !still_italic {
            out.push('*');
        }
        if next.strike && !still_strike {
            out.push_str("~~");
        }

        let seg = &text[s..e];
        if next.code {
            out.push_str(&wrap_inline_code_segment(seg));
        } else {
            out.push_str(seg);
        }
        prev = ActiveSpanFlags {
            code: false,
            ..next
        };
    }

    close_flags(&prev, &ActiveSpanFlags::default(), &mut out);
    out
}

pub(crate) fn serialize_inline_markdown(edit: &TextEdit) -> String {
    if edit.marks().is_empty() {
        return edit.text.clone();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, b) in edit.text.bytes().enumerate() {
        if b == b'\n' {
            out.push(serialize_line_marks(&edit.text, start..idx, edit.marks()));
            start = idx + 1;
        }
    }
    out.push(serialize_line_marks(
        &edit.text,
        start..edit.text.len(),
        edit.marks(),
    ));
    out.join("\n")
}

#[cfg(test)]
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

#[cfg(test)]
pub(crate) fn markdown_to_blocks(source: &str, next_id: &mut u64) -> (Vec<EditorBlock>, String) {
    let mut alloc_id = || {
        let id = *next_id;
        *next_id += 1;
        id
    };

    let mut blocks: Vec<EditorBlock> = Vec::new();
    let mut covered_ranges: Vec<Range<usize>> = Vec::new();

    let mut depth = 0usize;
    let mut top_start: Option<usize> = None;
    let mut quote_depth = 0usize;
    let mut list_stack: Vec<ListLevelCtx> = Vec::new();

    let mut in_text_container: Option<RichBlockKind> = None;
    let mut task_for_item: Option<bool> = None;
    let mut skip_code_depth = 0usize;
    let mut skip_table_depth = 0usize;

    let mut cur_text = String::new();
    let mut cur_marks: Vec<MarkRange> = Vec::new();
    let mut inline_stack: Vec<InlineOpen> = Vec::new();
    let mut img_depth = 0usize;

    let flush_rich = |blocks: &mut Vec<EditorBlock>,
                      kind: RichBlockKind,
                      text: &mut String,
                      marks: &mut Vec<MarkRange>,
                      stack: &mut Vec<InlineOpen>,
                      alloc: &mut dyn FnMut() -> u64| {
        stack.clear();
        let edit = new_rich_edit(std::mem::take(text), std::mem::take(marks));
        blocks.push(EditorBlock::Rich {
            id: alloc(),
            kind,
            edit,
        });
    };

    for (event, range) in Parser::new_ext(source, markdown_options()).into_offset_iter() {
        if skip_code_depth > 0 {
            match event {
                Event::Start(_) => skip_code_depth += 1,
                Event::End(_) => {
                    skip_code_depth -= 1;
                    if skip_code_depth == 0 {
                        depth = depth.saturating_sub(1);
                        if depth == 0
                            && let Some(start) = top_start.take()
                        {
                            covered_ranges
                                .push(start..trim_trailing_line_breaks(source, start, range.end));
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if skip_table_depth > 0 {
            match event {
                Event::Start(_) => skip_table_depth += 1,
                Event::End(_) => {
                    skip_table_depth -= 1;
                    if skip_table_depth == 0 {
                        depth = depth.saturating_sub(1);
                        if depth == 0
                            && let Some(start) = top_start.take()
                        {
                            covered_ranges
                                .push(start..trim_trailing_line_breaks(source, start, range.end));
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
                    let ls = line_start_at(source, range.start);
                    let start = if source[ls..range.start]
                        .chars()
                        .all(|c| c == ' ' || c == '\t')
                    {
                        ls
                    } else {
                        range.start
                    };
                    top_start = Some(start);
                }
                depth += 1;

                match tag {
                    Tag::BlockQuote(_) => quote_depth += 1,
                    Tag::List(first_num) => {
                        let lvl = (list_stack.len() as u8).min(MAX_LIST_LEVEL);
                        list_stack.push(ListLevelCtx {
                            ordered: first_num.is_some(),
                            level: lvl,
                        });
                    }
                    Tag::Item => {
                        task_for_item = None;
                    }
                    Tag::Heading { level, .. } => {
                        cur_text.clear();
                        cur_marks.clear();
                        inline_stack.clear();
                        let h = (level as u8).clamp(1, 6);
                        let kind = if let Some(ctx) = list_stack.last() {
                            if ctx.ordered {
                                RichBlockKind::Numbered {
                                    level: ctx.level,
                                    heading: Some(h),
                                }
                            } else {
                                RichBlockKind::Bullet {
                                    level: ctx.level,
                                    heading: Some(h),
                                }
                            }
                        } else if quote_depth > 0 {
                            RichBlockKind::Quote { heading: Some(h) }
                        } else {
                            RichBlockKind::Heading(h)
                        };
                        in_text_container = Some(kind);
                    }
                    Tag::Paragraph => {
                        cur_text.clear();
                        cur_marks.clear();
                        inline_stack.clear();
                        let kind = if let Some(ctx) = list_stack.last() {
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
                        } else if quote_depth > 0 {
                            RichBlockKind::Quote { heading: None }
                        } else {
                            RichBlockKind::Paragraph
                        };
                        in_text_container = Some(kind);
                    }
                    Tag::CodeBlock(_) => {
                        if let Some(pending_kind) = in_text_container.take()
                            && !cur_text.is_empty()
                        {
                            flush_rich(
                                &mut blocks,
                                pending_kind,
                                &mut cur_text,
                                &mut cur_marks,
                                &mut inline_stack,
                                &mut alloc_id,
                            );
                        }
                        let ls = line_start_at(source, range.start);
                        let end = trim_trailing_line_breaks(source, ls, range.end);
                        let raw = source.get(ls..end).unwrap_or("");
                        let (fence, language) = detect_fence(source, ls);
                        let body = code_block_body(raw, &fence);
                        let mut edit = TextEdit::new(body);
                        let len = edit.text.len();
                        edit.anchor = len;
                        edit.focus = len;
                        blocks.push(EditorBlock::Code {
                            id: alloc_id(),
                            language,
                            fence,
                            edit,
                        });
                        skip_code_depth = 1;
                    }
                    Tag::Table(_) => {
                        let ls = line_start_at(source, range.start);
                        let end = trim_trailing_line_breaks(source, ls, range.end);
                        let raw = source.get(ls..end).unwrap_or("");
                        if let Some(tbl) = parse_gfm_table(raw) {
                            blocks.push(EditorBlock::Table {
                                id: alloc_id(),
                                table: Box::new(tbl),
                            });
                        } else {
                            blocks.push(EditorBlock::Rich {
                                id: alloc_id(),
                                kind: RichBlockKind::Paragraph,
                                edit: new_rich_edit(raw.to_owned(), Vec::new()),
                            });
                        }
                        skip_table_depth = 1;
                    }
                    Tag::Strong => {
                        if in_text_container.is_none() && list_stack.last().is_some() {
                            let ctx = list_stack.last().unwrap();
                            let kind = if let Some(checked) = task_for_item.take() {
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
                            };
                            in_text_container = Some(kind);
                        }
                        inline_stack.push(InlineOpen::Bold(cur_text.len()));
                    }
                    Tag::Emphasis => inline_stack.push(InlineOpen::Italic(cur_text.len())),
                    Tag::Strikethrough => inline_stack.push(InlineOpen::Strike(cur_text.len())),
                    Tag::Link { dest_url, .. } => {
                        inline_stack.push(InlineOpen::Link(cur_text.len(), dest_url.into_string()));
                    }
                    Tag::Image { dest_url, .. } => {
                        img_depth += 1;
                        inline_stack
                            .push(InlineOpen::Image(cur_text.len(), dest_url.into_string()));
                    }
                    _ => {}
                }
            }
            Event::End(tag_end) => {
                match tag_end {
                    TagEnd::Strong => {
                        if let Some(InlineOpen::Bold(s)) = inline_stack.pop()
                            && s < cur_text.len()
                        {
                            cur_marks.push(MarkRange::new(s..cur_text.len(), Mark::Bold));
                        }
                    }
                    TagEnd::Emphasis => {
                        if let Some(InlineOpen::Italic(s)) = inline_stack.pop()
                            && s < cur_text.len()
                        {
                            cur_marks.push(MarkRange::new(s..cur_text.len(), Mark::Italic));
                        }
                    }
                    TagEnd::Strikethrough => {
                        if let Some(InlineOpen::Strike(s)) = inline_stack.pop()
                            && s < cur_text.len()
                        {
                            cur_marks.push(MarkRange::new(s..cur_text.len(), Mark::Strike));
                        }
                    }
                    TagEnd::Link => {
                        if let Some(InlineOpen::Link(s, url)) = inline_stack.pop()
                            && s < cur_text.len()
                        {
                            cur_marks.push(MarkRange::new(s..cur_text.len(), Mark::Link(url)));
                        }
                    }
                    TagEnd::Image => {
                        img_depth = img_depth.saturating_sub(1);
                        if let Some(InlineOpen::Image(s, url)) = inline_stack.pop() {
                            let alt = cur_text[s..].to_owned();
                            cur_text.truncate(s);
                            cur_text.push_str(&format!("![{alt}]({url})"));
                        }
                    }
                    TagEnd::Heading(_) | TagEnd::Paragraph => {
                        if let Some(kind) = in_text_container.take() {
                            flush_rich(
                                &mut blocks,
                                kind,
                                &mut cur_text,
                                &mut cur_marks,
                                &mut inline_stack,
                                &mut alloc_id,
                            );
                        }
                    }
                    TagEnd::Item => {
                        if let Some(kind) = in_text_container.take() {
                            flush_rich(
                                &mut blocks,
                                kind,
                                &mut cur_text,
                                &mut cur_marks,
                                &mut inline_stack,
                                &mut alloc_id,
                            );
                        } else if !cur_text.is_empty()
                            && let Some(ctx) = list_stack.last()
                        {
                            let kind = if let Some(checked) = task_for_item.take() {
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
                            };
                            flush_rich(
                                &mut blocks,
                                kind,
                                &mut cur_text,
                                &mut cur_marks,
                                &mut inline_stack,
                                &mut alloc_id,
                            );
                        }
                        task_for_item = None;
                    }
                    TagEnd::List(_) => {
                        list_stack.pop();
                    }
                    TagEnd::BlockQuote(_) => {
                        quote_depth = quote_depth.saturating_sub(1);
                    }
                    _ => {}
                }

                depth = depth.saturating_sub(1);
                if depth == 0
                    && let Some(start) = top_start.take()
                {
                    let end = trim_trailing_line_breaks(source, start, range.end);
                    covered_ranges.push(start..end);
                }
            }
            Event::TaskListMarker(checked) => {
                task_for_item = Some(checked);
            }
            Event::Text(t) => {
                if in_text_container.is_none() && list_stack.last().is_some() {
                    let ctx = list_stack.last().unwrap();
                    let kind = if let Some(checked) = task_for_item.take() {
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
                    };
                    in_text_container = Some(kind);
                }
                cur_text.push_str(&t);
            }
            Event::Code(code) => {
                if in_text_container.is_none() && list_stack.last().is_some() {
                    let ctx = list_stack.last().unwrap();
                    let kind = if let Some(checked) = task_for_item.take() {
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
                    };
                    in_text_container = Some(kind);
                }
                if img_depth > 0 {
                    cur_text.push_str(&code);
                } else {
                    let start = cur_text.len();
                    cur_text.push_str(&code);
                    if start < cur_text.len() {
                        cur_marks.push(MarkRange::new(start..cur_text.len(), Mark::Code));
                    }
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if !cur_text.is_empty() {
                    cur_text.push('\n');
                }
            }
            Event::Rule if depth == 0 => {
                let start = line_start_at(source, range.start);
                let end = trim_trailing_line_breaks(source, start, range.end);
                covered_ranges.push(start..end);
                blocks.push(EditorBlock::Rule { id: alloc_id() });
            }
            Event::Html(_) if depth == 0 => {
                let start = line_start_at(source, range.start);
                let end = trim_trailing_line_breaks(source, start, range.end);
                let raw_chunk = source.get(start..end).unwrap_or("");
                if let Some(prev_range) = covered_ranges.last_mut()
                    && let Some(EditorBlock::Html { raw, .. }) = blocks.last_mut()
                {
                    let gap = source.get(prev_range.end..start).unwrap_or("");
                    if gap.lines().filter(|l| l.trim().is_empty()).count() == 0 {
                        prev_range.end = end;
                        *raw = source.get(prev_range.clone()).unwrap_or("").to_owned();
                        continue;
                    }
                }
                covered_ranges.push(start..end);
                blocks.push(EditorBlock::Html {
                    id: alloc_id(),
                    raw: raw_chunk.to_owned(),
                });
            }
            _ => {}
        }
    }

    let ref_defs = extract_link_ref_defs(source, &covered_ranges);
    (blocks, ref_defs)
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
            let inline = serialize_inline_markdown(edit);
            match *kind {
                RichBlockKind::Paragraph => out.write_str(&inline)?,
                RichBlockKind::Heading(lvl) => {
                    write_heading_hashes(out, Some(lvl))?;
                    out.write_str(&inline)?;
                }
                RichBlockKind::Quote { heading } => {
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
                }
                RichBlockKind::Bullet { level, heading } => {
                    let slot = (level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(slot) {
                        *counter = 0;
                    }
                    let indent = "  ".repeat(level.min(MAX_LIST_LEVEL) as usize);
                    out.write_str(&indent)?;
                    out.write_str("- ")?;
                    write_heading_hashes(out, heading)?;
                    out.write_str(&inline)?;
                }
                RichBlockKind::Numbered { level, heading } => {
                    let slot = (level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(slot + 1) {
                        *counter = 0;
                    }
                    ordered_counters[slot] += 1;
                    let n = ordered_counters[slot];
                    let indent = "  ".repeat(level.min(MAX_LIST_LEVEL) as usize);
                    write!(out, "{indent}{n}. ")?;
                    write_heading_hashes(out, heading)?;
                    out.write_str(&inline)?;
                }
                RichBlockKind::Task { level, checked } => {
                    let slot = (level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(slot) {
                        *counter = 0;
                    }
                    let indent = "  ".repeat(level.min(MAX_LIST_LEVEL) as usize);
                    let box_mark = if checked { "[x]" } else { "[ ]" };
                    write!(out, "{indent}- {box_mark} {inline}")?;
                }
            }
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
        EditorBlock::Html { raw, .. } => {
            out.write_str(raw)?;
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

    for (idx, block) in blocks.iter().enumerate() {
        let cur_list = matches!(block, EditorBlock::Rich { kind, .. } if kind.is_list());

        if idx > 0 {
            if cur_list && prev_list {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }

        let _ = write_editor_block_markdown(&mut out, block, &mut ordered_counters);
        prev_list = cur_list;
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
    let split_at = at.min(edit.text.len());
    let split_at = if edit.text.is_char_boundary(split_at) {
        split_at
    } else {
        edit.text.floor_char_boundary(split_at)
    };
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
                | RichBlockKind::Quote { heading: None }
        )
    {
        let hashes = text.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && text.as_bytes().get(hashes) == Some(&b' ') {
            *kind = kind.with_heading(Some(hashes as u8));
            shift_edit_prefix(edit, hashes + 1);
            return true;
        }
    }

    if matches!(*kind, RichBlockKind::Paragraph | RichBlockKind::Heading(_)) {
        let heading = kind.heading_level();
        if text.starts_with("> ") {
            *kind = RichBlockKind::Quote { heading };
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
                kind: RichBlockKind::Quote { heading: None },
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
        assert_eq!(quote_kind, RichBlockKind::Quote { heading: Some(2) });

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
}
