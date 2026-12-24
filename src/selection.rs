use std::fmt::Write as _;

use rune::{ClipboardContent, MarkRange, TextEdit};

use crate::doc_store::BlockStore;
use crate::rich_md::{
    ActiveSpanFlags, EditorBlock, RichBlockKind, for_each_marked_segment, new_rich_edit,
    serialize_inline_markdown, write_editor_block_markdown,
};
use crate::table::{TableEditState, serialize_table_slice};

/// Offset conventions on non-rich blocks (`Code`, `Table`, `Rule`, `Html`):
/// - `0`: gap above / start boundary (before the block)
/// - `1`: anywhere inside the block bounds (covers the block)
/// - `usize::MAX`: gap below / end boundary (after the block)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DocPoint {
    pub(crate) block_id: u64,
    pub(crate) offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MultiBlockSelection {
    pub(crate) anchor: DocPoint,
    pub(crate) focus: DocPoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TableCellSelection {
    pub(crate) block_id: u64,
    pub(crate) anchor: (usize, usize),
    pub(crate) focus: (usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TableVisualSelection {
    None,
    WholeBlock,
    CellRange {
        min_r: usize,
        max_r: usize,
        min_c: usize,
        max_c: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewSelection {
    Blocks(MultiBlockSelection),
    TableCells(TableCellSelection),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum SelectionDrag {
    Rich {
        anchor: DocPoint,
        start_window: [f32; 2],
        active_multi: bool,
    },
    TableCell {
        block_id: u64,
        anchor_cell: (usize, usize),
        anchor_offset: usize,
        start_window: [f32; 2],
        crossed_cell: bool,
    },
    AtomicBlock {
        block_id: u64,
        start_window: [f32; 2],
        active_multi: bool,
    },
}

impl TableCellSelection {
    pub(crate) fn bounds(&self) -> ((usize, usize), (usize, usize)) {
        (
            (
                self.anchor.0.min(self.focus.0),
                self.anchor.1.min(self.focus.1),
            ),
            (
                self.anchor.0.max(self.focus.0),
                self.anchor.1.max(self.focus.1),
            ),
        )
    }

    pub(crate) fn is_single_cell(&self) -> bool {
        self.anchor == self.focus
    }

    pub(crate) fn is_whole_table(&self, table: &TableEditState) -> bool {
        let ((min_r, min_c), (max_r, max_c)) = self.bounds();
        min_r == 0
            && min_c == 0
            && max_r + 1 >= table.total_rows()
            && max_c + 1 >= table.col_count()
    }

    pub(crate) fn visual(&self) -> TableVisualSelection {
        let ((min_r, min_c), (max_r, max_c)) = self.bounds();
        TableVisualSelection::CellRange {
            min_r,
            max_r,
            min_c,
            max_c,
        }
    }
}

impl PreviewSelection {
    pub(crate) fn blocks_sel(&self) -> Option<MultiBlockSelection> {
        match self {
            Self::Blocks(sel) => Some(*sel),
            Self::TableCells(_) => None,
        }
    }

    pub(crate) fn table_visual_for(
        &self,
        blocks: &BlockStore,
        idx: usize,
        block_id: u64,
    ) -> TableVisualSelection {
        match self {
            Self::Blocks(sel) => {
                if sel.covers_non_rich(blocks, idx) {
                    TableVisualSelection::WholeBlock
                } else {
                    TableVisualSelection::None
                }
            }
            Self::TableCells(sel) if sel.block_id == block_id => sel.visual(),
            Self::TableCells(_) => TableVisualSelection::None,
        }
    }
}

impl MultiBlockSelection {
    pub(crate) fn ordered(
        &self,
        blocks: &BlockStore,
    ) -> Option<((usize, DocPoint), (usize, DocPoint))> {
        let a_idx = blocks.position_by_id(self.anchor.block_id)?;
        let f_idx = blocks.position_by_id(self.focus.block_id)?;
        if (a_idx, self.anchor.offset) <= (f_idx, self.focus.offset) {
            Some(((a_idx, self.anchor), (f_idx, self.focus)))
        } else {
            Some(((f_idx, self.focus), (a_idx, self.anchor)))
        }
    }

    pub(crate) fn is_multi_block(&self, blocks: &BlockStore) -> bool {
        self.ordered(blocks).is_some_and(|((s, _), (e, _))| s != e)
    }

    pub(crate) fn rich_range_for(
        &self,
        blocks: &BlockStore,
        idx: usize,
        text_len: usize,
    ) -> Option<(usize, usize)> {
        let ((start_idx, start), (end_idx, end)) = self.ordered(blocks)?;
        if idx < start_idx || idx > end_idx {
            return None;
        }
        if start_idx == end_idx {
            let a = start.offset.min(text_len);
            let b = end.offset.min(text_len);
            return (a < b).then_some((a, b));
        }
        if idx == start_idx {
            let a = start.offset.min(text_len);
            Some((a, text_len))
        } else if idx == end_idx {
            let b = end.offset.min(text_len);
            Some((0, b))
        } else {
            Some((0, text_len))
        }
    }

    pub(crate) fn covers_non_rich(&self, blocks: &BlockStore, idx: usize) -> bool {
        let Some(((start_idx, start), (end_idx, end))) = self.ordered(blocks) else {
            return false;
        };
        ordered_covers_non_rich(start_idx, start.offset, end_idx, end.offset, idx)
    }
}

fn ordered_covers_non_rich(
    start_idx: usize,
    start_offset: usize,
    end_idx: usize,
    end_offset: usize,
    idx: usize,
) -> bool {
    if idx < start_idx || idx > end_idx {
        return false;
    }
    if start_idx == end_idx {
        return start_offset != end_offset || start_offset == 1;
    }
    if idx == start_idx && start_offset == usize::MAX {
        return false;
    }
    if idx == end_idx && end_offset == 0 {
        return false;
    }
    true
}

pub(crate) fn slice_rich_edit(edit: &TextEdit, start: usize, end: usize) -> TextEdit {
    let s = edit.text.floor_char_boundary(start);
    let e = edit.text.floor_char_boundary(end);
    if s >= e {
        return new_rich_edit("", Vec::new());
    }
    let sliced = edit.text[s..e].to_owned();
    let mut marks = Vec::new();
    for m in edit.marks() {
        let ms = m.start.max(s);
        let me = m.end.min(e);
        if ms < me {
            marks.push(MarkRange::new((ms - s)..(me - s), m.mark.clone()));
        }
    }
    new_rich_edit(sliced, marks)
}

fn push_escaped_html(out: &mut String, raw: &str) {
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("<br>"),
            _ => out.push(ch),
        }
    }
}

fn push_escaped_attr(out: &mut String, raw: &str) {
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

pub(crate) fn sanitize_html_link_href(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if matches!(trimmed.as_bytes(), [b'\\', ..] | [b'/', b'/' | b'\\', ..]) {
        return None;
    }
    let prefix = match trimmed.find(['/', '?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if let Some(colon_idx) = prefix.find(':') {
        let scheme = &prefix[..colon_idx];
        if !(scheme.eq_ignore_ascii_case("http")
            || scheme.eq_ignore_ascii_case("https")
            || scheme.eq_ignore_ascii_case("mailto"))
        {
            return None;
        }
    }
    Some(trimmed)
}

pub(crate) fn sanitize_html_image_src(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    if matches!(trimmed.as_bytes(), [b'\\', ..] | [b'/', b'/' | b'\\', ..]) {
        return None;
    }
    if crate::export::is_safe_raster_data_image_uri(trimmed) {
        return Some(trimmed);
    }
    let prefix = match trimmed.find(['/', '?', '#']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    if let Some(colon_idx) = prefix.find(':') {
        let scheme = &prefix[..colon_idx];
        if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
            return None;
        }
    }
    Some(trimmed)
}

pub(crate) fn inline_edit_to_html(edit: &TextEdit) -> String {
    if edit.text.is_empty() {
        return String::new();
    }
    if edit.marks().is_empty() {
        let mut out = String::with_capacity(edit.text.len());
        push_escaped_html(&mut out, &edit.text);
        return out;
    }

    let mut out = String::with_capacity(edit.text.len() + 32);
    let mut prev = ActiveSpanFlags::default();

    let close_flags =
        |cur: &ActiveSpanFlags<'_>, target: &ActiveSpanFlags<'_>, buf: &mut String| {
            if cur.code {
                buf.push_str("</code>");
            }
            let close_link = cur.link != target.link;
            let close_bold = cur.bold && (!target.bold || close_link);
            let close_italic = cur.italic && (!target.italic || close_bold);
            let close_strike = cur.strike && (!target.strike || close_italic);
            if close_strike {
                buf.push_str("</del>");
            }
            if close_italic {
                buf.push_str("</em>");
            }
            if close_bold {
                buf.push_str("</strong>");
            }
            if cur.link.is_some() && close_link {
                buf.push_str("</a>");
            }
        };

    for_each_marked_segment(edit, |seg, flags| {
        let next = ActiveSpanFlags {
            link: flags.link.and_then(sanitize_html_link_href),
            ..flags
        };

        close_flags(&prev, &next, &mut out);

        let same_link = prev.link == next.link;
        let still_bold = prev.bold && same_link;
        let still_italic = prev.italic && still_bold;
        let still_strike = prev.strike && still_italic;

        if let Some(url) = next.link
            && !same_link
        {
            out.push_str("<a href=\"");
            push_escaped_attr(&mut out, url);
            out.push_str("\">");
        }
        if next.bold && !still_bold {
            out.push_str("<strong>");
        }
        if next.italic && !still_italic {
            out.push_str("<em>");
        }
        if next.strike && !still_strike {
            out.push_str("<del>");
        }
        if next.code {
            out.push_str("<code>");
        }

        push_escaped_html(&mut out, seg);
        prev = ActiveSpanFlags {
            code: false,
            ..next
        };
        if next.code {
            out.push_str("</code>");
        }
    });

    close_flags(&prev, &ActiveSpanFlags::default(), &mut out);
    out
}

pub(crate) fn rich_selection_clipboard(
    edit: &TextEdit,
    start: usize,
    end: usize,
) -> Option<ClipboardContent> {
    let sa = edit.text.floor_char_boundary(start);
    let sb = edit.text.floor_char_boundary(end);
    let (a, b) = if sa <= sb { (sa, sb) } else { (sb, sa) };
    if a >= b {
        return None;
    }
    let slice = slice_rich_edit(edit, a, b);
    let md = serialize_inline_markdown(&slice);
    let html = inline_edit_to_html(&slice);
    Some(ClipboardContent::new(md).with_html(html))
}

fn table_slice_html(
    table: &TableEditState,
    min_r: usize,
    max_r: usize,
    min_c: usize,
    max_c: usize,
) -> String {
    let cols = table.col_count();
    let total = table.total_rows();
    if cols == 0 || total == 0 || min_c > max_c || min_r > max_r {
        return String::new();
    }
    let c0 = min_c.min(cols - 1);
    let c1 = max_c.min(cols - 1);
    let r0 = min_r.min(total - 1);
    let r1 = max_r.min(total - 1);

    let mut out = String::from("<table>");
    if r0 == 0 {
        out.push_str("<thead><tr>");
        for c in c0..=c1 {
            out.push_str("<th>");
            if let Some(cell) = table.cell(0, c) {
                out.push_str(&inline_edit_to_html(cell));
            }
            out.push_str("</th>");
        }
        out.push_str("</tr></thead>");
    }
    let body_start = if r0 == 0 { 1 } else { r0 };
    if body_start <= r1 {
        out.push_str("<tbody>");
        for r in body_start..=r1 {
            out.push_str("<tr>");
            for c in c0..=c1 {
                out.push_str("<td>");
                if let Some(cell) = table.cell(r, c) {
                    out.push_str(&inline_edit_to_html(cell));
                }
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</tbody>");
    }
    out.push_str("</table>");
    out
}

pub(crate) fn table_slice_clipboard(
    table: &TableEditState,
    min_r: usize,
    max_r: usize,
    min_c: usize,
    max_c: usize,
) -> ClipboardContent {
    let md = serialize_table_slice(table, min_r, max_r, min_c, max_c);
    let html = table_slice_html(table, min_r, max_r, min_c, max_c);
    ClipboardContent::new(md).with_html(html)
}

fn editor_block_to_html(block: &EditorBlock) -> String {
    match block {
        EditorBlock::Rich { kind, edit, .. } => {
            let inner = inline_edit_to_html(edit);
            match *kind {
                RichBlockKind::Paragraph => format!("<p>{inner}</p>"),
                RichBlockKind::Heading(lvl) => {
                    let h = lvl.clamp(1, 6);
                    format!("<h{h}>{inner}</h{h}>")
                }
                RichBlockKind::Quote { heading, alert, .. } => {
                    let body = match heading {
                        Some(lvl) => {
                            let h = lvl.clamp(1, 6);
                            format!("<h{h}>{inner}</h{h}>")
                        }
                        None => format!("<p>{inner}</p>"),
                    };
                    if let Some(alert_kind) = alert {
                        let slug = alert_kind.css_slug();
                        let title = alert_kind.label(crate::i18n::Language::En);
                        format!(
                            "<div class=\"mdx-alert mdx-alert-{slug}\" role=\"note\"><p class=\"mdx-alert-title\">{title}</p>{body}</div>"
                        )
                    } else {
                        format!("<blockquote>{body}</blockquote>")
                    }
                }
                RichBlockKind::Bullet { heading, .. } => match heading {
                    Some(lvl) => {
                        let h = lvl.clamp(1, 6);
                        format!("<li><h{h}>{inner}</h{h}></li>")
                    }
                    None => format!("<li>{inner}</li>"),
                },
                RichBlockKind::Numbered { heading, .. } => match heading {
                    Some(lvl) => {
                        let h = lvl.clamp(1, 6);
                        format!("<li><h{h}>{inner}</h{h}></li>")
                    }
                    None => format!("<li>{inner}</li>"),
                },
                RichBlockKind::Task { checked, .. } => {
                    let attr = if checked { " checked" } else { "" };
                    format!("<li><input type=\"checkbox\" disabled{attr}> {inner}</li>")
                }
            }
        }
        EditorBlock::Code { language, edit, .. } => {
            let mut out = String::from("<pre><code");
            if let Some(lang) = language.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
                out.push_str(" class=\"language-");
                push_escaped_attr(&mut out, lang);
                out.push('"');
            }
            out.push('>');
            for ch in edit.text.chars() {
                match ch {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '"' => out.push_str("&quot;"),
                    _ => out.push(ch),
                }
            }
            out.push_str("</code></pre>");
            out
        }
        EditorBlock::Table { table, .. } => {
            table_slice_html(table, 0, table.total_rows() - 1, 0, table.col_count() - 1)
        }
        EditorBlock::Rule { .. } => "<hr>".to_owned(),
        EditorBlock::Toc { .. } => "<p>[TOC]</p>".to_owned(),
        EditorBlock::Html { raw, .. } => {
            let mut out = String::with_capacity(raw.len() + 24);
            out.push_str("<pre><code>");
            push_escaped_html(&mut out, raw);
            out.push_str("</code></pre>");
            out
        }
        EditorBlock::Frontmatter { edit, .. } => {
            let mut out = String::with_capacity(edit.text.len() + 40);
            out.push_str("<pre><code class=\"language-yaml\">");
            push_escaped_html(&mut out, &edit.text);
            out.push_str("</code></pre>");
            out
        }
        EditorBlock::MathBlock { edit, .. } => {
            let mut out = String::with_capacity(edit.text.len() + 40);
            out.push_str("<pre><code class=\"language-math\">");
            push_escaped_html(&mut out, &edit.text);
            out.push_str("</code></pre>");
            out
        }
        EditorBlock::FootnoteDef { label, edit, .. } => {
            let mut out = String::with_capacity(edit.text.len() + label.len() + 32);
            out.push_str("<p><sup>");
            push_escaped_html(&mut out, label);
            out.push_str("</sup> ");
            push_escaped_html(&mut out, &edit.text);
            out.push_str("</p>");
            out
        }
        EditorBlock::Image {
            alt, url, title, ..
        } => {
            let Some(safe_url) = sanitize_html_image_src(url) else {
                if alt.is_empty() {
                    return String::new();
                }
                let mut out = String::with_capacity(alt.len());
                push_escaped_html(&mut out, alt);
                return out;
            };
            let mut out = String::with_capacity(alt.len() + safe_url.len() + 32);
            out.push_str("<img src=\"");
            push_escaped_attr(&mut out, safe_url);
            out.push_str("\" alt=\"");
            push_escaped_attr(&mut out, alt);
            out.push('"');
            if let Some(title) = title.as_deref().filter(|t| !t.is_empty()) {
                out.push_str(" title=\"");
                push_escaped_attr(&mut out, title);
                out.push('"');
            }
            out.push('>');
            out
        }
    }
}

pub(crate) fn extract_block_clipboard(block: &EditorBlock) -> ClipboardContent {
    let mut md = String::new();
    let mut counters = [0usize; 4];
    let _ = write_editor_block_markdown(&mut md, block, &mut counters);
    let html = editor_block_to_html(block);
    ClipboardContent::new(md).with_html(html)
}

#[cfg(test)]
pub(crate) fn extract_selected_markdown(
    blocks: &BlockStore,
    sel: MultiBlockSelection,
) -> Option<String> {
    let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(blocks)?;
    let mut out = String::new();
    let mut ordered_counters = [0usize; 4];
    let mut prev_is_list = false;
    let mut prev_alert: Option<crate::rich_md::AlertKind> = None;
    let mut wrote_any = false;

    let push_md_sep = |out: &mut String,
                       wrote_any: bool,
                       prev_is_list: bool,
                       cur_is_list: bool,
                       joins_alert: bool| {
        if wrote_any {
            if joins_alert {
                out.push_str("\n>\n");
            } else if prev_is_list && cur_is_list {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }
    };

    for idx in start_idx..=end_idx {
        let covered_non_rich =
            ordered_covers_non_rich(start_idx, start_pt.offset, end_idx, end_pt.offset, idx);
        blocks.with_block_uncached(idx, |block| match block {
            EditorBlock::Rich { kind, edit, .. } => {
                let len = edit.text.len();
                let sa = if idx == start_idx {
                    edit.text.floor_char_boundary(start_pt.offset)
                } else {
                    0
                };
                let sb = if idx == end_idx {
                    edit.text.floor_char_boundary(end_pt.offset)
                } else {
                    len
                };
                if start_idx == end_idx && sa >= sb {
                    return;
                }
                let cur_is_list = kind.is_list();
                let cur_alert = kind.alert_kind();
                let joins_alert =
                    kind.is_alert_continuation() && cur_alert.is_some() && prev_alert == cur_alert;
                push_md_sep(&mut out, wrote_any, prev_is_list, cur_is_list, joins_alert);
                if sa == 0 && sb == len {
                    let _ = write_editor_block_markdown(&mut out, block, &mut ordered_counters);
                } else {
                    let slice = slice_rich_edit(edit, sa, sb);
                    if (idx == start_idx && sa > 0) || (start_idx == end_idx && sb < len) {
                        if !cur_is_list {
                            ordered_counters = [0; 4];
                        }
                        out.push_str(&serialize_inline_markdown(&slice));
                    } else {
                        let tmp = EditorBlock::Rich {
                            id: 0,
                            kind: *kind,
                            edit: slice,
                        };
                        let _ = write_editor_block_markdown(&mut out, &tmp, &mut ordered_counters);
                    }
                }
                prev_is_list = cur_is_list;
                prev_alert = cur_alert;
                wrote_any = true;
            }
            _ => {
                if !covered_non_rich {
                    return;
                }
                push_md_sep(&mut out, wrote_any, prev_is_list, false, false);
                let _ = write_editor_block_markdown(&mut out, block, &mut ordered_counters);
                prev_is_list = false;
                prev_alert = None;
                wrote_any = true;
            }
        });
    }

    wrote_any.then_some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlListKind {
    Ordered,
    Unordered,
}

fn list_kind_for_rich(kind: RichBlockKind) -> Option<HtmlListKind> {
    match kind {
        RichBlockKind::Numbered { .. } => Some(HtmlListKind::Ordered),
        RichBlockKind::Bullet { .. } | RichBlockKind::Task { .. } => Some(HtmlListKind::Unordered),
        _ => None,
    }
}

pub(crate) fn extract_preview_selection_clipboard(
    blocks: &BlockStore,
    sel: PreviewSelection,
) -> Option<ClipboardContent> {
    match sel {
        PreviewSelection::TableCells(cell_sel) => {
            let idx = blocks.position_by_id(cell_sel.block_id)?;
            let ((min_r, min_c), (max_r, max_c)) = cell_sel.bounds();
            blocks
                .with_block(idx, None, |b| match b {
                    EditorBlock::Table { table, .. } => {
                        Some(table_slice_clipboard(table, min_r, max_r, min_c, max_c))
                    }
                    _ => None,
                })
                .flatten()
        }
        PreviewSelection::Blocks(block_sel) => {
            let ((start_idx, start_pt), (end_idx, end_pt)) = block_sel.ordered(blocks)?;
            let mut md = String::new();
            let mut ordered_counters = [0usize; 4];
            let mut prev_is_list = false;
            let mut prev_alert: Option<crate::rich_md::AlertKind> = None;
            let mut wrote_any = false;

            let mut html = String::new();
            let mut open_list: Option<HtmlListKind> = None;

            let push_md_sep = |out: &mut String,
                               wrote_any: bool,
                               prev_is_list: bool,
                               cur_is_list: bool,
                               joins_alert: bool| {
                if wrote_any {
                    if joins_alert {
                        out.push_str("\n>\n");
                    } else if prev_is_list && cur_is_list {
                        out.push('\n');
                    } else {
                        out.push_str("\n\n");
                    }
                }
            };

            let close_list = |open: &mut Option<HtmlListKind>, out: &mut String| match open.take() {
                Some(HtmlListKind::Ordered) => out.push_str("</ol>"),
                Some(HtmlListKind::Unordered) => out.push_str("</ul>"),
                None => {}
            };

            let push_html_piece = |open: &mut Option<HtmlListKind>,
                                   out: &mut String,
                                   list_kind: Option<HtmlListKind>,
                                   piece: &str| {
                if *open != list_kind {
                    close_list(open, out);
                    match list_kind {
                        Some(HtmlListKind::Ordered) => {
                            out.push_str("<ol>");
                            *open = list_kind;
                        }
                        Some(HtmlListKind::Unordered) => {
                            out.push_str("<ul>");
                            *open = list_kind;
                        }
                        None => {}
                    }
                }
                let _ = write!(out, "{piece}");
            };

            for idx in start_idx..=end_idx {
                let covered_non_rich = ordered_covers_non_rich(
                    start_idx,
                    start_pt.offset,
                    end_idx,
                    end_pt.offset,
                    idx,
                );
                blocks.with_block_uncached(idx, |block| match block {
                    EditorBlock::Rich { kind, edit, .. } => {
                        let len = edit.text.len();
                        let sa = if idx == start_idx {
                            edit.text.floor_char_boundary(start_pt.offset)
                        } else {
                            0
                        };
                        let sb = if idx == end_idx {
                            edit.text.floor_char_boundary(end_pt.offset)
                        } else {
                            len
                        };
                        if start_idx == end_idx && sa >= sb {
                            return;
                        }
                        let cur_is_list = kind.is_list();
                        let cur_alert = kind.alert_kind();
                        let joins_alert = kind.is_alert_continuation()
                            && cur_alert.is_some()
                            && prev_alert == cur_alert;
                        push_md_sep(&mut md, wrote_any, prev_is_list, cur_is_list, joins_alert);

                        if sa == 0 && sb == len {
                            let _ =
                                write_editor_block_markdown(&mut md, block, &mut ordered_counters);
                            let piece = editor_block_to_html(block);
                            push_html_piece(
                                &mut open_list,
                                &mut html,
                                list_kind_for_rich(*kind),
                                &piece,
                            );
                        } else {
                            let slice = slice_rich_edit(edit, sa, sb);
                            if (idx == start_idx && sa > 0) || (start_idx == end_idx && sb < len) {
                                if !cur_is_list {
                                    ordered_counters = [0; 4];
                                }
                                md.push_str(&serialize_inline_markdown(&slice));
                                let inline = inline_edit_to_html(&slice);
                                let fragment = if start_idx == end_idx {
                                    inline
                                } else {
                                    format!("<p>{inline}</p>")
                                };
                                push_html_piece(&mut open_list, &mut html, None, &fragment);
                            } else {
                                let tmp = EditorBlock::Rich {
                                    id: 0,
                                    kind: *kind,
                                    edit: slice,
                                };
                                let _ = write_editor_block_markdown(
                                    &mut md,
                                    &tmp,
                                    &mut ordered_counters,
                                );
                                let piece = editor_block_to_html(&tmp);
                                push_html_piece(
                                    &mut open_list,
                                    &mut html,
                                    list_kind_for_rich(*kind),
                                    &piece,
                                );
                            }
                        }

                        prev_is_list = cur_is_list;
                        prev_alert = cur_alert;
                        wrote_any = true;
                    }
                    _ => {
                        if !covered_non_rich {
                            return;
                        }
                        push_md_sep(&mut md, wrote_any, prev_is_list, false, false);
                        let _ = write_editor_block_markdown(&mut md, block, &mut ordered_counters);
                        let piece = editor_block_to_html(block);
                        push_html_piece(&mut open_list, &mut html, None, &piece);
                        prev_is_list = false;
                        prev_alert = None;
                        wrote_any = true;
                    }
                });
            }

            if !wrote_any {
                return None;
            }
            close_list(&mut open_list, &mut html);
            Some(ClipboardContent::new(md).with_html(html))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mark;

    #[test]
    fn ordered_and_rich_range_handle_forward_and_backward_selection() {
        let mut next_id = 1;
        let blocks = BlockStore::from_markdown(
            "First paragraph\n\nSecond paragraph\n\nThird paragraph\n".to_owned(),
            &mut next_id,
        );
        let id0 = blocks.id_at(0).unwrap();
        let id1 = blocks.id_at(1).unwrap();
        let id2 = blocks.id_at(2).unwrap();

        let sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id2,
                offset: 5,
            },
            focus: DocPoint {
                block_id: id0,
                offset: 6,
            },
        };
        assert!(sel.is_multi_block(&blocks));
        assert_eq!(sel.rich_range_for(&blocks, 0, 15), Some((6, 15)));
        assert_eq!(sel.rich_range_for(&blocks, 1, 16), Some((0, 16)));
        assert_eq!(sel.rich_range_for(&blocks, 2, 15), Some((0, 5)));

        let same_block = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id1,
                offset: 12,
            },
            focus: DocPoint {
                block_id: id1,
                offset: 2,
            },
        };
        assert!(!same_block.is_multi_block(&blocks));
        assert_eq!(same_block.rich_range_for(&blocks, 1, 16), Some((2, 12)));
        assert_eq!(same_block.rich_range_for(&blocks, 0, 15), None);
    }

    #[test]
    fn slice_rich_edit_preserves_clipped_marks_with_cjk_boundaries() {
        let raw = new_rich_edit(
            "中文加粗后缀",
            vec![MarkRange::new("中文".len().."中文加粗".len(), Mark::Bold)],
        );
        let sliced = slice_rich_edit(&raw, "中".len(), "中文加".len());
        assert_eq!(sliced.text, "文加");
        assert_eq!(
            sliced.marks(),
            &[MarkRange::new("文".len().."文加".len(), Mark::Bold)]
        );
        assert_eq!(serialize_inline_markdown(&sliced), "文**加**");
    }

    #[test]
    fn extract_selected_markdown_handles_partial_edges_lists_and_code() {
        let mut next_id = 1;
        let md = concat!(
            "# 标题\n\n",
            "第一段前面 `code` **加粗** 后面\n\n",
            "1. 列表一\n",
            "2. 列表二\n\n",
            "```rust\nfn main() {}\n```\n\n",
            "末尾段落内容\n"
        );
        let blocks = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        let id1 = blocks.id_at(1).unwrap();
        let id5 = blocks.id_at(5).unwrap();
        let start_off = "第一段前面 ".len();
        let end_off = "末尾段落".len();

        let sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id1,
                offset: start_off,
            },
            focus: DocPoint {
                block_id: id5,
                offset: end_off,
            },
        };
        let extracted = extract_selected_markdown(&blocks, sel).expect("extracted markdown");
        assert_eq!(
            extracted,
            "`code` **加粗** 后面\n\n1. 列表一\n2. 列表二\n\n```rust\nfn main() {}\n```\n\n末尾段落"
        );
    }

    #[test]
    fn covers_non_rich_handles_before_inside_and_after_offsets_symmetrically() {
        let mut next_id = 1;
        let md = "Before\n\n| A | B |\n|:--|:--|\n| 1 | 2 |\n\nAfter\n";
        let blocks = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        let id0 = blocks.id_at(0).unwrap();
        let id_tbl = blocks.id_at(1).unwrap();
        let id2 = blocks.id_at(2).unwrap();

        // Ending anywhere *inside* the table (offset = 1) covers the table.
        let into_table = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id0,
                offset: 0,
            },
            focus: DocPoint {
                block_id: id_tbl,
                offset: 1,
            },
        };
        assert!(into_table.covers_non_rich(&blocks, 1));

        // Ending strictly in the gap before the table (offset = 0) does not cover it.
        let before_table = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id0,
                offset: 0,
            },
            focus: DocPoint {
                block_id: id_tbl,
                offset: 0,
            },
        };
        assert!(!before_table.covers_non_rich(&blocks, 1));

        // Starting from bottom gap after table (usize::MAX) downward does not cover table.
        let after_table_down = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id_tbl,
                offset: usize::MAX,
            },
            focus: DocPoint {
                block_id: id2,
                offset: 5,
            },
        };
        assert!(!after_table_down.covers_non_rich(&blocks, 1));

        // Same-block hit (offset = 1..1) on the table itself covers it; backward drag (1..usize::MAX) covers it.
        let self_table = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id_tbl,
                offset: 1,
            },
            focus: DocPoint {
                block_id: id_tbl,
                offset: 1,
            },
        };
        assert!(self_table.covers_non_rich(&blocks, 1));
    }

    #[test]
    fn rich_and_table_clipboard_include_both_markdown_and_semantic_html() {
        let edit = new_rich_edit(
            "bold link code",
            vec![
                MarkRange::new(0..4, Mark::Bold),
                MarkRange::new(5..9, Mark::Link("https://example.com".to_owned())),
                MarkRange::new(10..14, Mark::Code),
            ],
        );
        let clip = rich_selection_clipboard(&edit, 0, edit.text.len()).unwrap();
        assert_eq!(clip.text(), "**bold** [link](https://example.com) `code`");
        let html = clip.html().expect("rich html");
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<a href=\"https://example.com\">link</a>"));
        assert!(html.contains("<code>code</code>"));

        let mut next_id = 1;
        let md = "Intro\n\n| H1 | H2 |\n|:--|:--|\n| **a** | `b` |\n| c | d |\n\nOutro\n";
        let blocks = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        let id_tbl = blocks.id_at(1).unwrap();
        let sub_sel = PreviewSelection::TableCells(TableCellSelection {
            block_id: id_tbl,
            anchor: (1, 0),
            focus: (2, 1),
        });
        let sub_clip = extract_preview_selection_clipboard(&blocks, sub_sel).unwrap();
        assert_eq!(sub_clip.text(), "| **a** | `b` |\n|:--|:--|\n| c | d |");
        let sub_html = sub_clip.html().unwrap();
        assert!(sub_html.contains("<table><tbody><tr><td><strong>a</strong></td><td><code>b</code></td></tr><tr><td>c</td><td>d</td></tr></tbody></table>"));
    }

    #[test]
    fn inline_edit_to_html_blocks_disallowed_link_schemes_and_keeps_tags_balanced() {
        let disallowed = [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "  javascript:alert(1)  ",
            "java\tscript:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "DATA:text/html,hi",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "   ",
            "",
            ":missing-scheme",
        ];

        for url in disallowed {
            let edit = new_rich_edit(
                "click <here>",
                vec![
                    MarkRange::new(0..12, Mark::Link(url.to_owned())),
                    MarkRange::new(0..5, Mark::Bold),
                ],
            );
            let html = inline_edit_to_html(&edit);
            assert!(
                !html.contains("<a "),
                "disallowed URL {url:?} emitted anchor tag: {html}"
            );
            assert!(
                !html.contains("</a>"),
                "disallowed URL {url:?} emitted unbalanced closing anchor: {html}"
            );
            assert_eq!(html, "<strong>click</strong> &lt;here&gt;");
        }

        // Adjacent valid and disallowed links must keep <a> and nested marks balanced.
        let mixed = new_rich_edit(
            "safe bad ok",
            vec![
                MarkRange::new(0..4, Mark::Link("https://example.com".to_owned())),
                MarkRange::new(5..8, Mark::Link("javascript:alert(1)".to_owned())),
                MarkRange::new(5..8, Mark::Bold),
                MarkRange::new(9..11, Mark::Link("mailto:hi@example.com".to_owned())),
            ],
        );
        assert_eq!(
            inline_edit_to_html(&mixed),
            "<a href=\"https://example.com\">safe</a> <strong>bad</strong> <a href=\"mailto:hi@example.com\">ok</a>"
        );
    }

    #[test]
    fn inline_edit_to_html_allows_safe_schemes_and_relative_links() {
        let allowed = [
            (
                "https://example.com/a?x=1&y=2",
                "https://example.com/a?x=1&amp;y=2",
            ),
            ("  HTTPS://example.com/path  ", "HTTPS://example.com/path"),
            ("http://example.com", "http://example.com"),
            ("mailto:user@example.com", "mailto:user@example.com"),
            ("MAILTO:user@example.com", "MAILTO:user@example.com"),
            ("/docs/guide", "/docs/guide"),
            ("./dir/a:b", "./dir/a:b"),
            ("../dir/a:b", "../dir/a:b"),
            ("#section:1", "#section:1"),
            ("?q=a:b", "?q=a:b"),
            ("page.md", "page.md"),
        ];

        for (raw_url, expected_href) in allowed {
            let edit = new_rich_edit(
                "link",
                vec![MarkRange::new(0..4, Mark::Link(raw_url.to_owned()))],
            );
            let html = inline_edit_to_html(&edit);
            assert_eq!(
                html,
                format!("<a href=\"{expected_href}\">link</a>"),
                "allowed URL {raw_url:?} failed"
            );
        }
    }

    #[test]
    fn sanitize_html_link_href_rejects_protocol_relative_and_unc_urls() {
        let disallowed = [
            "//example.invalid/mdx-marker",
            r"\\example.invalid\mdx-marker",
            r"/\example.invalid/mdx-marker",
            r"\/example.invalid/mdx-marker",
            r"\example.invalid\mdx-marker",
            "  //example.invalid/mdx-marker  ",
            r"  \\example.invalid\mdx-marker  ",
            r"  /\example.invalid/mdx-marker  ",
            r"  \/example.invalid/mdx-marker  ",
        ];

        for url in disallowed {
            assert_eq!(
                sanitize_html_link_href(url),
                None,
                "disallowed URL {url:?} should be rejected"
            );

            let edit = new_rich_edit(
                "click here",
                vec![
                    MarkRange::new(0..10, Mark::Link(url.to_owned())),
                    MarkRange::new(0..5, Mark::Bold),
                ],
            );
            let html = inline_edit_to_html(&edit);
            assert!(
                !html.contains("<a "),
                "disallowed URL {url:?} emitted anchor tag: {html}"
            );
            assert!(
                !html.contains("</a>"),
                "disallowed URL {url:?} emitted closing anchor tag: {html}"
            );
            assert_eq!(html, "<strong>click</strong> here");
        }

        assert_eq!(sanitize_html_link_href("/docs/guide"), Some("/docs/guide"));
        assert_eq!(sanitize_html_link_href("./page.md"), Some("./page.md"));
    }

    #[test]
    fn sanitize_html_image_src_rejects_protocol_relative_and_unc_urls() {
        let disallowed = [
            "//example.invalid/mdx-marker.png",
            r"\\example.invalid\share\mdx-marker.png",
            r"/\example.invalid/mdx-marker.png",
            r"\/example.invalid/mdx-marker.png",
            r"\example.invalid\share\mdx-marker.png",
            "  //example.invalid/mdx-marker.png  ",
            r"  \\example.invalid\share\mdx-marker.png  ",
            r"  /\example.invalid/mdx-marker.png  ",
            r"  \/example.invalid/mdx-marker.png  ",
            r"  \example.invalid\share\mdx-marker.png  ",
        ];

        for url in disallowed {
            assert_eq!(
                sanitize_html_image_src(url),
                None,
                "disallowed image URL {url:?} should be rejected"
            );

            let block = EditorBlock::Image {
                id: 1,
                alt: "<alt> & \"img\"".to_owned(),
                url: url.to_owned(),
                title: Some("ignored".to_owned()),
            };
            let clip = extract_block_clipboard(&block);
            let html = clip.html().expect("image block html");
            assert!(
                !html.contains("<img"),
                "disallowed image URL {url:?} emitted img tag: {html}"
            );
            assert_eq!(html, "&lt;alt&gt; &amp; &quot;img&quot;");

            let empty_alt_block = EditorBlock::Image {
                id: 2,
                alt: String::new(),
                url: url.to_owned(),
                title: None,
            };
            assert_eq!(extract_block_clipboard(&empty_alt_block).html(), Some(""));
        }

        let md = concat!(
            "![proto-rel](//example.invalid/mdx-marker.png)\n\n",
            "![slash-backslash](/\\example.invalid/mdx-marker.png)\n\n",
            "![unc-share](<\\\\\\\\example.invalid\\share\\mdx-marker.png>)\n\n",
            "![leading-backslash](\\\\example.invalid\\share\\mdx-marker.png)\n",
        );
        let mut next_id = 1;
        let blocks = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        let expected_alts = [
            "proto-rel",
            "slash-backslash",
            "unc-share",
            "leading-backslash",
        ];
        assert_eq!(blocks.len(), expected_alts.len());

        for (idx, expected_alt) in expected_alts.iter().enumerate() {
            let clip = blocks
                .with_block(idx, None, extract_block_clipboard)
                .expect("block clipboard");
            let html = clip.html().expect("block html");
            assert!(
                !html.contains("<img src="),
                "block {idx} emitted img src: {html}"
            );
            assert!(
                !html.contains("<img"),
                "block {idx} emitted img tag: {html}"
            );
            assert_eq!(html, *expected_alt);
        }

        let sel = PreviewSelection::Blocks(MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(0).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: blocks.id_at(expected_alts.len() - 1).unwrap(),
                offset: usize::MAX,
            },
        });
        let sel_clip =
            extract_preview_selection_clipboard(&blocks, sel).expect("preview selection clipboard");
        let sel_html = sel_clip.html().expect("preview selection html");
        assert!(
            !sel_html.contains("<img src="),
            "preview selection emitted img src: {sel_html}"
        );
        assert!(
            !sel_html.contains("<img"),
            "preview selection emitted img tag: {sel_html}"
        );
        for expected_alt in expected_alts {
            assert!(
                sel_html.contains(expected_alt),
                "preview selection html missing fallback alt {expected_alt:?}: {sel_html}"
            );
        }

        assert_eq!(
            sanitize_html_image_src("https://example.com/pic.png"),
            Some("https://example.com/pic.png")
        );
        assert_eq!(
            sanitize_html_image_src("http://example.com/pic.png"),
            Some("http://example.com/pic.png")
        );
        assert_eq!(
            sanitize_html_image_src("data:image/png;base64,iVBORw0KGgo="),
            Some("data:image/png;base64,iVBORw0KGgo=")
        );
        assert_eq!(
            sanitize_html_image_src("/docs/img.png"),
            Some("/docs/img.png")
        );
        assert_eq!(sanitize_html_image_src("./img.png"), Some("./img.png"));
    }

    #[test]
    fn editor_block_and_extract_block_clipboard_escape_raw_html_blocks() {
        let raw_html = "<div>\n<script>alert(\"xss\")</script>\n</div>";
        let block = EditorBlock::Html {
            id: 1,
            raw: raw_html.to_owned(),
        };

        let html = editor_block_to_html(&block);
        assert_eq!(
            html,
            "<pre><code>&lt;div&gt;<br>&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt;<br>&lt;/div&gt;</code></pre>"
        );
        assert!(!html.contains("<script>"));

        let clip = extract_block_clipboard(&block);
        assert_eq!(clip.text(), raw_html);
        assert_eq!(clip.html(), Some(html.as_str()));
    }

    #[test]
    fn rich_table_and_preview_clipboard_sanitize_links_and_html_blocks() {
        // rich_selection_clipboard preserves Markdown link while stripping unsafe href in HTML.
        let edit = new_rich_edit(
            "bad and good",
            vec![
                MarkRange::new(0..3, Mark::Link("  JaVaScRiPt:alert(1) ".to_owned())),
                MarkRange::new(8..12, Mark::Link("https://example.com".to_owned())),
            ],
        );
        let rich_clip = rich_selection_clipboard(&edit, 0, edit.text.len()).unwrap();
        assert!(rich_clip.text().contains("JaVaScRiPt:alert(1)"));
        let rich_html = rich_clip.html().unwrap();
        assert!(!rich_html.contains("javascript:"));
        assert!(!rich_html.contains("JaVaScRiPt:"));
        assert_eq!(
            rich_html,
            "bad and <a href=\"https://example.com\">good</a>"
        );

        // table_slice_clipboard strips unsafe schemes in cell HTML while allowing safe links.
        let mut next_id = 1;
        let table_md =
            "| Bad | Good |\n|:--|:--|\n| [x](javascript:alert(1)) | [y](https://example.com) |\n";
        let table_blocks = BlockStore::from_markdown(table_md.to_owned(), &mut next_id);
        let table_clip = table_blocks
            .with_block(0, None, |b| match b {
                EditorBlock::Table { table, .. } => Some(table_slice_clipboard(table, 0, 1, 0, 1)),
                _ => None,
            })
            .flatten()
            .expect("table clipboard");
        assert!(table_clip.text().contains("javascript:alert(1)"));
        let table_html = table_clip.html().unwrap();
        assert!(!table_html.contains("javascript:"));
        assert!(table_html.contains("<td>x</td>"));
        assert!(table_html.contains("<td><a href=\"https://example.com\">y</a></td>"));

        // extract_preview_selection_clipboard escapes raw HTML blocks and strips unsafe links.
        let mut next_id = 1;
        let doc_md = concat!(
            "<div onclick=\"alert(1)\"><script>evil()</script></div>\n\n",
            "See [bad](data:text/html,boom) and [rel](./dir/a:b).\n"
        );
        let blocks = BlockStore::from_markdown(doc_md.to_owned(), &mut next_id);
        let id0 = blocks.id_at(0).unwrap();
        let id1 = blocks.id_at(1).unwrap();
        let sel = PreviewSelection::Blocks(MultiBlockSelection {
            anchor: DocPoint {
                block_id: id0,
                offset: 0,
            },
            focus: DocPoint {
                block_id: id1,
                offset: usize::MAX,
            },
        });
        let clip = extract_preview_selection_clipboard(&blocks, sel).expect("preview clipboard");
        assert!(clip.text().contains("<script>evil()</script>"));
        assert!(clip.text().contains("data:text/html,boom"));
        let html = clip.html().unwrap();
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<div onclick"));
        assert!(!html.contains("data:text/html"));
        assert!(html.contains(
            "<pre><code>&lt;div onclick=&quot;alert(1)&quot;&gt;&lt;script&gt;evil()&lt;/script&gt;&lt;/div&gt;</code></pre>"
        ));
        assert!(html.contains("<p>See bad and <a href=\"./dir/a:b\">rel</a>.</p>"));

        // extract_block_clipboard and extract_preview_selection_clipboard sanitize image URLs.
        let mut next_id = 1;
        let unsafe_img_md = concat!(
            "![marker](invalid-scheme:mdx-img-marker)\n\n",
            "![svg-marker](data:image/svg+xml,mdx-svg-marker)\n\n",
            "![file-marker](file:///tmp/mdx-file-marker)\n"
        );
        let unsafe_img_blocks = BlockStore::from_markdown(unsafe_img_md.to_owned(), &mut next_id);
        let block0_clip = unsafe_img_blocks
            .with_block(0, None, extract_block_clipboard)
            .expect("block 0 clipboard");
        assert!(block0_clip.text().contains("invalid-scheme:mdx-img-marker"));
        let block0_html = block0_clip.html().expect("block 0 html");
        assert!(!block0_html.contains("src=\"invalid-scheme:mdx-img-marker\""));
        assert!(!block0_html.contains("<img"));
        assert_eq!(block0_html, "marker");

        let img_sel = PreviewSelection::Blocks(MultiBlockSelection {
            anchor: DocPoint {
                block_id: unsafe_img_blocks.id_at(0).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: unsafe_img_blocks.id_at(2).unwrap(),
                offset: usize::MAX,
            },
        });
        let img_sel_clip = extract_preview_selection_clipboard(&unsafe_img_blocks, img_sel)
            .expect("image selection clipboard");
        assert!(
            img_sel_clip
                .text()
                .contains("invalid-scheme:mdx-img-marker")
        );
        assert!(
            img_sel_clip
                .text()
                .contains("data:image/svg+xml,mdx-svg-marker")
        );
        assert!(img_sel_clip.text().contains("file:///tmp/mdx-file-marker"));
        let img_sel_html = img_sel_clip.html().expect("image selection html");
        assert!(!img_sel_html.contains("src=\"invalid-scheme:mdx-img-marker\""));
        assert!(!img_sel_html.contains("src=\"data:image/svg+xml,mdx-svg-marker\""));
        assert!(!img_sel_html.contains("src=\"file:///tmp/mdx-file-marker\""));
        assert!(!img_sel_html.contains("<img"));
        assert!(img_sel_html.contains("marker"));
        assert!(img_sel_html.contains("svg-marker"));
        assert!(img_sel_html.contains("file-marker"));

        // Rejected URL with empty alt emits no <img> tag; unsafe alt text is escaped.
        let empty_alt_unsafe = EditorBlock::Image {
            id: 100,
            alt: String::new(),
            url: "  JaVaScRiPt:alert(1) ".to_owned(),
            title: Some("ignored".to_owned()),
        };
        let empty_alt_clip = extract_block_clipboard(&empty_alt_unsafe);
        assert!(empty_alt_clip.text().contains("JaVaScRiPt:alert(1)"));
        assert_eq!(empty_alt_clip.html(), Some(""));

        let html_alt_unsafe = EditorBlock::Image {
            id: 101,
            alt: "<script>evil()</script>".to_owned(),
            url: "data:image/svg+xml;base64,PHN2Zz4=".to_owned(),
            title: None,
        };
        let html_alt_clip = extract_block_clipboard(&html_alt_unsafe);
        assert_eq!(
            html_alt_clip.html(),
            Some("&lt;script&gt;evil()&lt;/script&gt;")
        );

        let ctrl_char_unsafe = EditorBlock::Image {
            id: 102,
            alt: "ctrl".to_owned(),
            url: "https://example.com/a\nb.png".to_owned(),
            title: None,
        };
        assert_eq!(
            extract_block_clipboard(&ctrl_char_unsafe).html(),
            Some("ctrl")
        );

        // Safe https:, relative (with colon after path separator), and raster data:image/png URIs
        // are preserved, and multiline alt/title attributes use push_escaped_attr without <br>.
        let mut next_id = 1;
        let safe_img_md = concat!(
            "![https-pic](https://example.com/pic.png)\n\n",
            "![rel-pic](./dir/a:b.png)\n\n",
            "![data-pic](data:image/png;base64,iVBORw0KGgo=)\n"
        );
        let safe_img_blocks = BlockStore::from_markdown(safe_img_md.to_owned(), &mut next_id);
        let safe_sel = PreviewSelection::Blocks(MultiBlockSelection {
            anchor: DocPoint {
                block_id: safe_img_blocks.id_at(0).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: safe_img_blocks.id_at(2).unwrap(),
                offset: usize::MAX,
            },
        });
        let safe_clip = extract_preview_selection_clipboard(&safe_img_blocks, safe_sel)
            .expect("safe image selection clipboard");
        let safe_html = safe_clip.html().expect("safe image html");
        assert!(safe_html.contains("<img src=\"https://example.com/pic.png\" alt=\"https-pic\">"));
        assert!(safe_html.contains("<img src=\"./dir/a:b.png\" alt=\"rel-pic\">"));
        assert!(
            safe_html.contains("<img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"data-pic\">")
        );

        let multiline_attr_img = EditorBlock::Image {
            id: 103,
            alt: "line1\nline2 \"q\" <x>".to_owned(),
            url: "  HTTPS://example.com/a&b.png ".to_owned(),
            title: Some("t1\nt2 \"q\" & <y>".to_owned()),
        };
        let multiline_clip = extract_block_clipboard(&multiline_attr_img);
        let multiline_html = multiline_clip.html().expect("multiline image html");
        assert!(!multiline_html.contains("<br>"));
        assert_eq!(
            multiline_html,
            "<img src=\"HTTPS://example.com/a&amp;b.png\" alt=\"line1\nline2 &quot;q&quot; &lt;x&gt;\" title=\"t1\nt2 &quot;q&quot; &amp; &lt;y&gt;\">"
        );
    }

    fn build_mixed_raw_markdown(target_blocks: usize) -> String {
        use std::fmt::Write as _;
        assert_eq!(target_blocks % 5, 0);
        let mut md = String::with_capacity(target_blocks * 120);
        for i in 0..(target_blocks / 5) {
            let _ = writeln!(
                md,
                "Paragraph {i} with **bold**, *italic*, `code`, and [docs][ref].\n"
            );
            let _ = writeln!(
                md,
                "- Bullet item {i} with **emphasis** and [link](https://example.com/{i})"
            );
            let _ = writeln!(md, "1. Numbered item {i} with `inline_code`\n");
            let _ = writeln!(
                md,
                "```rust\nfn item_{i}(x: usize) -> usize {{\n    x + {i}\n}}\n```\n"
            );
            let _ = writeln!(
                md,
                "| Col A | Col B |\n|:--|:--|\n| **r{i}** | `v{i}` |\n| c1 | c2 |\n"
            );
        }
        md.push_str("[ref]: https://example.com/docs\n");
        md
    }

    #[test]
    fn extract_preview_selection_clipboard_preserves_viewport_live_cache_and_parses_once() {
        let md = build_mixed_raw_markdown(450);
        let mut next_id = 1;
        let blocks = BlockStore::from_markdown(md, &mut next_id);
        assert_eq!(blocks.len(), 450);

        // Pre-populate live_cache with 20 viewport blocks (0..20).
        let mut viewport_ids = Vec::with_capacity(20);
        for idx in 0..20 {
            let id = blocks.id_at(idx).unwrap();
            viewport_ids.push(id);
            blocks.with_block(idx, None, |_| ()).unwrap();
        }
        assert_eq!(blocks.live_cache_len(), 20);
        for &id in &viewport_ids {
            assert!(blocks.live_cache_contains(id));
        }

        // Copy 400 uncached raw blocks (30..430): must parse each block once and never evict viewport blocks.
        let sel_uncached = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(30).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: blocks.id_at(429).unwrap(),
                offset: usize::MAX,
            },
        };
        blocks.reset_raw_materialization_count();
        let clip =
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(sel_uncached))
                .expect("clipboard");
        assert!(!clip.text().is_empty());
        assert!(clip.html().is_some_and(|h| !h.is_empty()));
        assert_eq!(
            blocks.raw_materialization_count(),
            400,
            "single-pass copy must materialize each uncached raw block at most once"
        );
        assert_eq!(
            blocks.live_cache_len(),
            20,
            "live_cache size must remain unchanged"
        );
        for &id in &viewport_ids {
            assert!(
                blocks.live_cache_contains(id),
                "pre-cached viewport block {id} must not be evicted"
            );
        }

        // Overlapping selection (10..410) reuses the 10 cached blocks without re-materializing them.
        let sel_overlap = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(10).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: blocks.id_at(409).unwrap(),
                offset: usize::MAX,
            },
        };
        blocks.reset_raw_materialization_count();
        let clip_overlap =
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(sel_overlap))
                .expect("overlapping clipboard");
        assert!(!clip_overlap.text().is_empty());
        assert_eq!(blocks.raw_materialization_count(), 390);
        assert_eq!(blocks.live_cache_len(), 20);
        for &id in &viewport_ids {
            assert!(blocks.live_cache_contains(id));
        }

        // extract_selected_markdown also preserves live_cache and parses once.
        blocks.reset_raw_materialization_count();
        let md_only = extract_selected_markdown(&blocks, sel_uncached).expect("markdown");
        assert_eq!(md_only, clip.text());
        assert_eq!(blocks.raw_materialization_count(), 400);
        assert_eq!(blocks.live_cache_len(), 20);
        for &id in &viewport_ids {
            assert!(blocks.live_cache_contains(id));
        }
    }

    #[test]
    fn extract_preview_selection_clipboard_exact_output_all_block_types_and_boundaries() {
        let doc_md = concat!(
            "# Heading **One**\n\n",
            "> Quote line 1\n> Quote line 2\n\n",
            "> ### Quoted Heading\n\n",
            "- Bullet A\n",
            "    - Nested Bullet\n",
            "1. First\n",
            "2. Second\n",
            "    1. Sub One\n",
            "    2. Sub Two\n",
            "3. Third\n",
            "- [ ] Todo item\n",
            "- [x] Done item\n\n",
            "```rust\nlet x = 1 < 2;\n```\n\n",
            "| H1 | H2 |\n|:--|:--|\n| **a** | `b` |\n| c | d |\n\n",
            "---\n\n",
            "<div onclick=\"x\"><script>bad()</script></div>\n\n",
            "Tail with [ref][docs] and [bad](javascript:alert(1)) end.\n\n",
            "[docs]: https://example.com/docs\n"
        );
        let mut next_id = 1;
        let blocks = BlockStore::from_markdown(doc_md.to_owned(), &mut next_id);
        let last_idx = blocks.len() - 1;

        // 1. Full selection across every block type.
        let full_sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(0).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: blocks.id_at(last_idx).unwrap(),
                offset: usize::MAX,
            },
        };
        let full_clip =
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(full_sel))
                .expect("full clip");
        let full_md = extract_selected_markdown(&blocks, full_sel).expect("full md");
        assert_eq!(full_clip.text(), full_md);
        assert_eq!(
            full_clip.text(),
            concat!(
                "# Heading **One**\n\n",
                "> Quote line 1\n> Quote line 2\n\n",
                "> ### Quoted Heading\n\n",
                "- Bullet A\n",
                "    - Nested Bullet\n",
                "1. First\n",
                "2. Second\n",
                "    1. Sub One\n",
                "    2. Sub Two\n",
                "3. Third\n",
                "- [ ] Todo item\n",
                "- [x] Done item\n\n",
                "```rust\nlet x = 1 < 2;\n```\n\n",
                "| H1 | H2 |\n|:--|:--|\n| **a** | `b` |\n| c | d |\n\n",
                "---\n\n",
                "<div onclick=\"x\"><script>bad()</script></div>\n\n",
                "Tail with [ref](https://example.com/docs) and [bad](javascript:alert(1)) end."
            )
        );
        assert_eq!(
            full_clip.html(),
            Some(concat!(
                "<h1>Heading <strong>One</strong></h1>",
                "<blockquote><p>Quote line 1<br>Quote line 2</p></blockquote>",
                "<blockquote><h3>Quoted Heading</h3></blockquote>",
                "<ul><li>Bullet A</li><li>Nested Bullet</li></ul>",
                "<ol><li>First</li><li>Second</li><li>Sub One</li><li>Sub Two</li><li>Third</li></ol>",
                "<ul><li><input type=\"checkbox\" disabled> Todo item</li><li><input type=\"checkbox\" disabled checked> Done item</li></ul>",
                "<pre><code class=\"language-rust\">let x = 1 &lt; 2;</code></pre>",
                "<table><thead><tr><th>H1</th><th>H2</th></tr></thead><tbody><tr><td><strong>a</strong></td><td><code>b</code></td></tr><tr><td>c</td><td>d</td></tr></tbody></table>",
                "<hr>",
                "<pre><code>&lt;div onclick=&quot;x&quot;&gt;&lt;script&gt;bad()&lt;/script&gt;&lt;/div&gt;</code></pre>",
                "<p>Tail with <a href=\"https://example.com/docs\">ref</a> and bad end.</p>"
            ))
        );

        // 2. Partial start offset in heading to partial end offset in tail paragraph.
        let partial_sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(0).unwrap(),
                offset: "Head".len(),
            },
            focus: DocPoint {
                block_id: blocks.id_at(last_idx).unwrap(),
                offset: "Tail with ref".len(),
            },
        };
        let partial_clip =
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(partial_sel))
                .expect("partial clip");
        let partial_md = extract_selected_markdown(&blocks, partial_sel).expect("partial md");
        assert_eq!(partial_clip.text(), partial_md);
        assert!(
            partial_clip
                .text()
                .starts_with("ing **One**\n\n> Quote line 1")
        );
        assert!(
            partial_clip
                .text()
                .ends_with("Tail with [ref](https://example.com/docs)")
        );
        let partial_html = partial_clip.html().unwrap();
        assert!(partial_html.starts_with("<p>ing <strong>One</strong></p><blockquote>"));
        assert!(
            partial_html.ends_with("<p>Tail with <a href=\"https://example.com/docs\">ref</a></p>")
        );

        // 3. Single-block partial selection emits inline fragment without wrapping <p>.
        let single_partial = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(last_idx).unwrap(),
                offset: "Tail ".len(),
            },
            focus: DocPoint {
                block_id: blocks.id_at(last_idx).unwrap(),
                offset: "Tail with ref".len(),
            },
        };
        let single_clip =
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(single_partial))
                .expect("single clip");
        assert_eq!(single_clip.text(), "with [ref](https://example.com/docs)");
        assert_eq!(
            single_clip.html(),
            Some("with <a href=\"https://example.com/docs\">ref</a>")
        );

        // 4. Empty same-block selection returns None.
        let empty_sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(0).unwrap(),
                offset: 3,
            },
            focus: DocPoint {
                block_id: blocks.id_at(0).unwrap(),
                offset: 3,
            },
        };
        assert!(
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(empty_sel))
                .is_none()
        );
        assert!(extract_selected_markdown(&blocks, empty_sel).is_none());

        // 5. Non-rich boundary offsets: ending at offset 0 before code block excludes code block.
        let code_idx = (0..blocks.len())
            .find(|&i| {
                blocks
                    .with_block_uncached(i, |b| matches!(b, EditorBlock::Code { .. }))
                    .unwrap_or(false)
            })
            .expect("code block index");
        let before_code = MultiBlockSelection {
            anchor: DocPoint {
                block_id: blocks.id_at(code_idx - 1).unwrap(),
                offset: 0,
            },
            focus: DocPoint {
                block_id: blocks.id_at(code_idx).unwrap(),
                offset: 0,
            },
        };
        let before_code_clip =
            extract_preview_selection_clipboard(&blocks, PreviewSelection::Blocks(before_code))
                .expect("before code");
        assert_eq!(before_code_clip.text(), "- [x] Done item");
        assert_eq!(
            before_code_clip.html(),
            Some("<ul><li><input type=\"checkbox\" disabled checked> Done item</li></ul>")
        );
    }

    #[test]
    #[ignore = "benchmark harness; run with cargo test --release -- --ignored --nocapture"]
    fn bench_extract_preview_selection_clipboard_large_raw() {
        for &block_count in &[500usize, 2000usize] {
            let md = build_mixed_raw_markdown(block_count);
            let mut next_id = 1;
            let probe = BlockStore::from_markdown(md.clone(), &mut next_id);
            assert_eq!(probe.len(), block_count);
            let first_id = probe.id_at(0).unwrap();
            let last_id = probe.id_at(block_count - 1).unwrap();
            let sel = PreviewSelection::Blocks(MultiBlockSelection {
                anchor: DocPoint {
                    block_id: first_id,
                    offset: 0,
                },
                focus: DocPoint {
                    block_id: last_id,
                    offset: usize::MAX,
                },
            });

            let mut timings_us = Vec::with_capacity(7);
            let mut last_mats = 0usize;
            for _ in 0..7 {
                let mut nid = 1;
                let blocks = BlockStore::from_markdown(md.clone(), &mut nid);
                blocks.reset_raw_materialization_count();
                let start = std::time::Instant::now();
                let clip = extract_preview_selection_clipboard(&blocks, sel).expect("clipboard");
                let elapsed = start.elapsed();
                assert!(!clip.text().is_empty());
                assert!(clip.html().is_some_and(|h| !h.is_empty()));
                last_mats = blocks.raw_materialization_count();
                timings_us.push(elapsed.as_micros());
            }
            timings_us.sort_unstable();
            let median_us = timings_us[timings_us.len() / 2];
            println!(
                "BENCH blocks={block_count} median_us={median_us} raw_materializations={last_mats} all_us={timings_us:?}"
            );
        }
    }

    fn reference_inline_edit_to_html(edit: &TextEdit) -> String {
        if edit.text.is_empty() {
            return String::new();
        }
        if edit.marks().is_empty() {
            let mut out = String::with_capacity(edit.text.len());
            push_escaped_html(&mut out, &edit.text);
            return out;
        }
        let len = edit.text.len();
        let marks = edit.marks();
        let mut boundaries = Vec::with_capacity(marks.len() * 2 + 2);
        boundaries.push(0);
        boundaries.push(len);
        for m in marks {
            let s = edit.text.floor_char_boundary(m.start);
            let e = edit.text.floor_char_boundary(m.end);
            if s < e {
                boundaries.push(s);
                boundaries.push(e);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        let mut out = String::with_capacity(len + 32);
        let mut prev = ActiveSpanFlags::default();
        let close_flags =
            |cur: &ActiveSpanFlags<'_>, target: &ActiveSpanFlags<'_>, buf: &mut String| {
                if cur.code {
                    buf.push_str("</code>");
                }
                let close_link = cur.link != target.link;
                let close_bold = cur.bold && (!target.bold || close_link);
                let close_italic = cur.italic && (!target.italic || close_bold);
                let close_strike = cur.strike && (!target.strike || close_italic);
                if close_strike {
                    buf.push_str("</del>");
                }
                if close_italic {
                    buf.push_str("</em>");
                }
                if close_bold {
                    buf.push_str("</strong>");
                }
                if cur.link.is_some() && close_link {
                    buf.push_str("</a>");
                }
            };

        for &[s, e] in boundaries.array_windows() {
            if s >= e {
                continue;
            }
            let mut next = ActiveSpanFlags::default();
            for m in marks {
                let ms = edit.text.floor_char_boundary(m.start);
                let me = edit.text.floor_char_boundary(m.end);
                if ms < me && ms <= s && me >= e {
                    match &m.mark {
                        Mark::Link(url) => next.link = sanitize_html_link_href(url.as_str()),
                        Mark::Bold => next.bold = true,
                        Mark::Italic => next.italic = true,
                        Mark::Strike => next.strike = true,
                        Mark::Code => next.code = true,
                        _ => {}
                    }
                }
            }

            close_flags(&prev, &next, &mut out);

            let same_link = prev.link == next.link;
            let still_bold = prev.bold && same_link;
            let still_italic = prev.italic && still_bold;
            let still_strike = prev.strike && still_italic;

            if let Some(url) = next.link
                && !same_link
            {
                out.push_str("<a href=\"");
                push_escaped_attr(&mut out, url);
                out.push_str("\">");
            }
            if next.bold && !still_bold {
                out.push_str("<strong>");
            }
            if next.italic && !still_italic {
                out.push_str("<em>");
            }
            if next.strike && !still_strike {
                out.push_str("<del>");
            }
            if next.code {
                out.push_str("<code>");
            }

            push_escaped_html(&mut out, &edit.text[s..e]);
            prev = ActiveSpanFlags {
                code: false,
                ..next
            };
            if next.code {
                out.push_str("</code>");
            }
        }

        close_flags(&prev, &ActiveSpanFlags::default(), &mut out);
        out
    }

    #[test]
    fn sweep_line_html_matches_reference_for_overlaps_links_and_disallowed_schemes() {
        // 1. Overlapping marks + HTML escaping + newlines.
        let overlap = new_rich_edit(
            "a < b\nc & \"d\"",
            vec![
                MarkRange::new(0..8, Mark::Bold),
                MarkRange::new(2..11, Mark::Italic),
                MarkRange::new(4..13, Mark::Strike),
                MarkRange::new(6..9, Mark::Code),
                MarkRange::new(5..5, Mark::Bold), // degenerate
            ],
        );
        assert_eq!(
            inline_edit_to_html(&overlap),
            reference_inline_edit_to_html(&overlap)
        );

        // 2. Later disallowed link clears active link to None while overlapping an earlier allowed link.
        let disallowed_over_allowed = new_rich_edit(
            "hello world!",
            vec![
                MarkRange::new(0..12, Mark::Link("https://example.com?a=1&b=2".to_owned())),
                MarkRange::new(3..9, Mark::Link("javascript:alert(1)".to_owned())),
                MarkRange::new(0..12, Mark::Bold),
            ],
        );
        let html = inline_edit_to_html(&disallowed_over_allowed);
        assert_eq!(
            html,
            reference_inline_edit_to_html(&disallowed_over_allowed)
        );
        assert_eq!(
            html,
            "<a href=\"https://example.com?a=1&amp;b=2\"><strong>hel</strong></a><strong>lo wor</strong><a href=\"https://example.com?a=1&amp;b=2\"><strong>ld!</strong></a>"
        );

        // 3. Later allowed link overrides earlier disallowed link and earlier allowed link.
        let allowed_over_disallowed = new_rich_edit(
            "hello world!",
            vec![
                MarkRange::new(0..12, Mark::Link("javascript:alert(1)".to_owned())),
                MarkRange::new(3..9, Mark::Link("https://safe.example".to_owned())),
            ],
        );
        assert_eq!(
            inline_edit_to_html(&allowed_over_disallowed),
            "hel<a href=\"https://safe.example\">lo wor</a>ld!"
        );
        assert_eq!(
            inline_edit_to_html(&allowed_over_disallowed),
            reference_inline_edit_to_html(&allowed_over_disallowed)
        );

        // 4. Overlapping allowed links preserve highest-index precedence.
        let overlapping_links = new_rich_edit(
            "abcdef",
            vec![
                MarkRange::new(0..6, Mark::Link("https://first.example".to_owned())),
                MarkRange::new(2..4, Mark::Link("https://second.example".to_owned())),
            ],
        );
        assert_eq!(
            inline_edit_to_html(&overlapping_links),
            "<a href=\"https://first.example\">ab</a><a href=\"https://second.example\">cd</a><a href=\"https://first.example\">ef</a>"
        );
        assert_eq!(
            inline_edit_to_html(&overlapping_links),
            reference_inline_edit_to_html(&overlapping_links)
        );
    }

    #[test]
    fn sweep_line_html_scales_linearly_past_2500_marks() {
        let mut text = String::new();
        let mut marks = Vec::with_capacity(2600);
        for i in 0..2500usize {
            if i > 0 {
                text.push(' ');
            }
            let start = text.len();
            text.push_str("item");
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

        let edit = new_rich_edit(text, marks);
        let html = inline_edit_to_html(&edit);

        assert!(html.contains("<code>item</code>"));
        assert!(html.contains("<a href=\"https://example.com/4\">"));
    }

    #[test]
    #[ignore = "benchmark harness; run with cargo test -- --ignored --nocapture"]
    fn bench_sweep_line_html_vs_reference_2500_marks() {
        let mut text = String::new();
        let mut marks = Vec::with_capacity(2600);
        for i in 0..2500usize {
            if i > 0 {
                text.push(' ');
            }
            let start = text.len();
            text.push_str("item");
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
        let edit = new_rich_edit(text, marks);

        let ref_start = std::time::Instant::now();
        let ref_out = reference_inline_edit_to_html(&edit);
        let ref_elapsed = ref_start.elapsed();

        let sweep_start = std::time::Instant::now();
        let sweep_out = inline_edit_to_html(&edit);
        let sweep_elapsed = sweep_start.elapsed();

        assert_eq!(sweep_out, ref_out);
        println!(
            "BENCH html 2501 marks: reference={ref_elapsed:?} sweep_line={sweep_elapsed:?} speedup={:.1}x",
            ref_elapsed.as_secs_f64() / sweep_elapsed.as_secs_f64().max(1e-9)
        );
    }

    #[test]
    fn clipboard_html_serializes_alert_blocks_and_plain_quotes() {
        let alert_block = EditorBlock::Rich {
            id: 1,
            kind: RichBlockKind::Quote {
                heading: None,
                alert: Some(crate::rich_md::AlertKind::Warning),
                continuation: false,
            },
            edit: new_rich_edit("Be careful here.", Vec::new()),
        };
        let alert_html = editor_block_to_html(&alert_block);
        assert_eq!(
            alert_html,
            "<div class=\"mdx-alert mdx-alert-warning\" role=\"note\"><p class=\"mdx-alert-title\">Warning</p><p>Be careful here.</p></div>"
        );

        let plain_block = EditorBlock::Rich {
            id: 2,
            kind: RichBlockKind::Quote {
                heading: None,
                alert: None,
                continuation: false,
            },
            edit: new_rich_edit("Just a quote.", Vec::new()),
        };
        assert_eq!(
            editor_block_to_html(&plain_block),
            "<blockquote><p>Just a quote.</p></blockquote>"
        );
    }
}
