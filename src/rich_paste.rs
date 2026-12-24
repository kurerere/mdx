use rune::{ClipboardContent, MAX_LIST_LEVEL, Mark, MarkRange, TextEdit};

use crate::blocks::FenceKind;
use crate::doc_store::BlockStore;
use crate::rich_md::{AlertKind, EditorBlock, RichBlockKind, new_rich_edit, parse_inline_markdown};
use crate::selection::sanitize_html_link_href;
use crate::table::{TableEditState, new_cell_edit, parse_gfm_table};

pub(crate) fn looks_like_markdown(text: &str) -> bool {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() {
        return false;
    }
    if parse_gfm_table(&normalized).is_some() {
        return true;
    }
    for line in normalized.lines() {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() {
            continue;
        }
        // ATX headings: `# ` through `###### `
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes)
            && trimmed
                .as_bytes()
                .get(hashes)
                .is_some_and(|&b| b == b' ' || b == b'\t')
        {
            return true;
        }
        // Bullet / task list items
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
            return true;
        }
        // Numbered list items: `1. ` or `1) `
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0
            && digits <= 9
            && let Some(rest) = trimmed.get(digits..)
            && (rest.starts_with(". ") || rest.starts_with(") "))
        {
            return true;
        }
        // Blockquote
        if trimmed == ">" || trimmed.starts_with("> ") {
            return true;
        }
        // Code fence
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            return true;
        }
        // Display math block
        if trimmed == "$$" || trimmed.starts_with("$$") {
            return true;
        }
        // Footnote definition
        if trimmed.starts_with("[^") && trimmed.contains("]:") {
            return true;
        }
        // Thematic break (`---`, `***`, `___`)
        let no_spaces: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        if no_spaces.len() >= 3
            && (no_spaces.bytes().all(|b| b == b'-')
                || no_spaces.bytes().all(|b| b == b'*')
                || no_spaces.bytes().all(|b| b == b'_'))
        {
            return true;
        }
    }

    // Inline image syntax
    if normalized.contains("![") && normalized.contains("](") {
        return true;
    }

    // Inline formatting marks (bold, italic, code, strike, links)
    let inline = parse_inline_markdown(&normalized);
    !inline.marks().is_empty()
}

pub(crate) fn parse_clipboard_blocks(
    content: &ClipboardContent,
    next_id: &mut u64,
) -> Vec<EditorBlock> {
    let normalized = content.text().replace("\r\n", "\n").replace('\r', "\n");
    if let Some(html) = content.html()
        && !html.trim().is_empty()
        && !looks_like_markdown(&normalized)
    {
        let blocks = parse_html_to_blocks(html, next_id);
        if !blocks.is_empty() {
            return blocks;
        }
    }
    if normalized.is_empty() {
        return Vec::new();
    }
    BlockStore::from_markdown(normalized, next_id).into_blocks()
}

pub(crate) fn parse_clipboard_table_grid(content: &ClipboardContent) -> Option<Vec<Vec<TextEdit>>> {
    let normalized = content.text().replace("\r\n", "\n").replace('\r', "\n");

    // 1. GFM Markdown table
    if let Some(table) = parse_gfm_table(&normalized) {
        let mut grid = Vec::with_capacity(table.total_rows());
        grid.push(table.headers);
        grid.extend(table.rows);
        if !grid.is_empty() {
            return Some(grid);
        }
    }

    // 2. HTML <table>
    if let Some(html) = content.html()
        && let Some(grid) = parse_html_table_grid(html)
        && !grid.is_empty()
    {
        return Some(grid);
    }

    // 3. Tab-separated or multi-line plain text
    let trimmed_trailing_nl = normalized.strip_suffix('\n').unwrap_or(&normalized);
    if !trimmed_trailing_nl.is_empty()
        && (trimmed_trailing_nl.contains('\t') || trimmed_trailing_nl.contains('\n'))
    {
        let mut grid: Vec<Vec<TextEdit>> = trimmed_trailing_nl
            .split('\n')
            .map(|line| {
                line.split('\t')
                    .map(|cell| new_cell_edit(cell.trim(), false))
                    .collect()
            })
            .collect();
        let max_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
        if max_cols > 0 {
            for row in &mut grid {
                while row.len() < max_cols {
                    row.push(new_cell_edit("", false));
                }
            }
            return Some(grid);
        }
    }

    // 4. Single-cell HTML inline or Markdown inline
    if let Some(html) = content.html()
        && !html.trim().is_empty()
        && !looks_like_markdown(&normalized)
        && let Some(edit) = parse_html_inline(html)
    {
        return Some(vec![vec![edit]]);
    }

    if !trimmed_trailing_nl.is_empty() {
        return Some(vec![vec![new_cell_edit(trimmed_trailing_nl, false)]]);
    }

    None
}

// ---------------------------------------------------------------------------
// Lightweight HTML tokenizer & block/inline/table converter
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum HtmlToken {
    OpenTag {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    CloseTag(String),
    Text(String),
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(semi_rel) = input[i + 1..].find(';')
            && semi_rel <= 12
        {
            let entity = &input[i + 1..i + 1 + semi_rel];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                i += semi_rel + 2;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_tag_attrs(raw: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'/' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = raw[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let v = decode_html_entities(&raw[v_start..i]);
                if i < bytes.len() {
                    i += 1;
                }
                v
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                decode_html_entities(&raw[v_start..i])
            }
        } else {
            String::new()
        };
        attrs.push((name, val));
    }
    attrs
}

fn attr_value<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn has_attr(attrs: &[(String, String)], key: &str) -> bool {
    attrs.iter().any(|(k, _)| k == key)
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn tokenize_html(html: &str) -> Vec<HtmlToken> {
    let mut tokens = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut skip_until_close: Option<&'static str> = None;

    while i < bytes.len() {
        if let Some(skip_tag) = skip_until_close {
            if let Some(lt_rel) = html[i..].find('<') {
                let pos = i + lt_rel;
                if let Some(gt_rel) = html[pos..].find('>') {
                    let inner = html[pos + 1..pos + gt_rel].trim();
                    if let Some(rest) = inner.strip_prefix('/')
                        && rest.trim().eq_ignore_ascii_case(skip_tag)
                    {
                        skip_until_close = None;
                    }
                    i = pos + gt_rel + 1;
                    continue;
                }
            }
            break;
        }

        if bytes[i] == b'<' {
            // HTML comment <!-- ... -->
            if html[i..].starts_with("<!--") {
                if let Some(end_rel) = html[i + 4..].find("-->") {
                    i += 4 + end_rel + 3;
                    continue;
                }
                break;
            }
            // Doctype / processing instruction
            if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
                if let Some(end_rel) = html[i + 2..].find('>') {
                    i += 2 + end_rel + 1;
                    continue;
                }
                break;
            }
            if let Some(end_rel) = find_tag_end(html, i + 1) {
                let raw_tag = html[i + 1..i + 1 + end_rel].trim();
                i = i + 1 + end_rel + 1;
                if raw_tag.is_empty() {
                    continue;
                }
                if let Some(rest) = raw_tag.strip_prefix('/') {
                    let name = rest
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !name.is_empty() {
                        tokens.push(HtmlToken::CloseTag(name));
                    }
                } else {
                    let self_closing_slash = raw_tag.ends_with('/');
                    let trimmed = raw_tag.strip_suffix('/').unwrap_or(raw_tag).trim();
                    let name_end = trimmed
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(trimmed.len());
                    let name = trimmed[..name_end].to_ascii_lowercase();
                    if name.is_empty() {
                        continue;
                    }
                    let attrs = parse_tag_attrs(&trimmed[name_end..]);
                    let self_closing = self_closing_slash || is_void_tag(&name);
                    if !self_closing {
                        match name.as_str() {
                            "script" => {
                                skip_until_close = Some("script");
                                continue;
                            }
                            "style" => {
                                skip_until_close = Some("style");
                                continue;
                            }
                            "head" => {
                                skip_until_close = Some("head");
                                continue;
                            }
                            "title" => {
                                skip_until_close = Some("title");
                                continue;
                            }
                            "noscript" => {
                                skip_until_close = Some("noscript");
                                continue;
                            }
                            _ => {}
                        }
                    }
                    tokens.push(HtmlToken::OpenTag {
                        name,
                        attrs,
                        self_closing,
                    });
                }
                continue;
            }
        }

        let start = i;
        while i < bytes.len() && bytes[i] != b'<' {
            i += 1;
        }
        if i == start {
            // Stray '<' with no closing '>'
            i += 1;
        }
        let decoded = decode_html_entities(&html[start..i]);
        if !decoded.is_empty() {
            tokens.push(HtmlToken::Text(decoded));
        }
    }

    tokens
}

fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start;
    let mut in_quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            in_quote = Some(b);
        } else if b == b'>' {
            return Some(i - start);
        }
        i += 1;
    }
    None
}

#[derive(Default)]
struct InlineBuilder {
    text: String,
    marks: Vec<MarkRange>,
    open_marks: Vec<(Mark, usize)>,
    pending_space: bool,
}

impl InlineBuilder {
    fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn push_mark(&mut self, mark: Mark) {
        let start = self.text.len();
        self.open_marks.push((mark, start));
    }

    fn pop_mark(&mut self, pred: impl Fn(&Mark) -> bool) {
        if let Some(pos) = self.open_marks.iter().rposition(|(m, _)| pred(m)) {
            let (mark, start) = self.open_marks.remove(pos);
            let end = self.text.len();
            if start < end {
                self.marks.push(MarkRange { start, end, mark });
            }
        }
    }

    fn push_text(&mut self, s: &str) {
        for ch in s.chars() {
            if ch.is_ascii_whitespace() {
                if !self.text.is_empty() && !self.text.ends_with('\n') {
                    self.pending_space = true;
                }
            } else {
                if self.pending_space {
                    // Insert separator space before advancing open marks that started at current end
                    let before = self.text.len();
                    self.text.push(' ');
                    for (_, start) in &mut self.open_marks {
                        if *start == before {
                            *start = self.text.len();
                        }
                    }
                    self.pending_space = false;
                }
                self.text.push(ch);
            }
        }
    }

    fn push_newline(&mut self) {
        self.pending_space = false;
        if !self.text.is_empty() {
            self.text.push('\n');
        }
    }

    fn finish(mut self) -> TextEdit {
        let end = self.text.len();
        for (mark, start) in self.open_marks.drain(..) {
            if start < end {
                self.marks.push(MarkRange { start, end, mark });
            }
        }
        let trimmed_end = self.text.trim_end().len();
        if trimmed_end < self.text.len() {
            self.text.truncate(trimmed_end);
            for mr in &mut self.marks {
                mr.start = mr.start.min(trimmed_end);
                mr.end = mr.end.min(trimmed_end);
            }
            self.marks.retain(|mr| mr.start < mr.end);
        }
        new_rich_edit(self.text, self.marks)
    }
}

fn push_inline_open_tag(
    inline: &mut InlineBuilder,
    name: &str,
    attrs: &[(String, String)],
    br_as_space: bool,
) {
    match name {
        "strong" | "b" => inline.push_mark(Mark::Bold),
        "em" | "i" => inline.push_mark(Mark::Italic),
        "del" | "s" | "strike" => inline.push_mark(Mark::Strike),
        "code" => inline.push_mark(Mark::Code),
        "a" => {
            if let Some(href) = attr_value(attrs, "href")
                && let Some(safe) = sanitize_html_link_href(href)
            {
                inline.push_mark(Mark::Link(safe.to_owned()));
            }
        }
        "br" => {
            if br_as_space {
                inline.push_text(" ");
            } else {
                inline.push_newline();
            }
        }
        _ => {}
    }
}

fn push_inline_close_tag(inline: &mut InlineBuilder, name: &str) {
    match name {
        "strong" | "b" => inline.pop_mark(|m| matches!(m, Mark::Bold)),
        "em" | "i" => inline.pop_mark(|m| matches!(m, Mark::Italic)),
        "del" | "s" | "strike" => inline.pop_mark(|m| matches!(m, Mark::Strike)),
        "code" => inline.pop_mark(|m| matches!(m, Mark::Code)),
        "a" => inline.pop_mark(|m| matches!(m, Mark::Link(_))),
        _ => {}
    }
}

fn parse_html_inline(html: &str) -> Option<TextEdit> {
    let tokens = tokenize_html(html);
    let mut inline = InlineBuilder::default();
    for tok in tokens {
        match tok {
            HtmlToken::OpenTag { name, attrs, .. } => {
                push_inline_open_tag(&mut inline, &name, &attrs, true);
            }
            HtmlToken::CloseTag(name) => {
                push_inline_close_tag(&mut inline, &name);
            }
            HtmlToken::Text(t) => inline.push_text(&t),
        }
    }
    let edit = inline.finish();
    (!edit.text.is_empty()).then_some(edit)
}

pub(crate) fn parse_html_table_grid(html: &str) -> Option<Vec<Vec<TextEdit>>> {
    let tokens = tokenize_html(html);
    let mut in_table = false;
    let mut table_depth = 0usize;
    let mut rows: Vec<Vec<TextEdit>> = Vec::new();
    let mut cur_row: Vec<TextEdit> = Vec::new();
    let mut in_cell = false;
    let mut cell_inline = InlineBuilder::default();

    for tok in tokens {
        match tok {
            HtmlToken::OpenTag {
                name,
                attrs,
                self_closing,
            } => match name.as_str() {
                "table" => {
                    if !in_table {
                        in_table = true;
                        table_depth = 1;
                    } else if !self_closing {
                        table_depth += 1;
                    }
                }
                "tr" if in_table && table_depth == 1 => {
                    if in_cell {
                        cur_row.push(std::mem::take(&mut cell_inline).finish());
                        in_cell = false;
                    }
                    if !cur_row.is_empty() {
                        rows.push(std::mem::take(&mut cur_row));
                    }
                }
                "td" | "th" if in_table && table_depth == 1 => {
                    if in_cell {
                        cur_row.push(std::mem::take(&mut cell_inline).finish());
                    }
                    in_cell = true;
                    cell_inline = InlineBuilder::default();
                }
                _ if in_cell => {
                    push_inline_open_tag(&mut cell_inline, &name, &attrs, true);
                }
                _ => {}
            },
            HtmlToken::CloseTag(name) => match name.as_str() {
                "table" if in_table => {
                    table_depth = table_depth.saturating_sub(1);
                    if table_depth == 0 {
                        if in_cell {
                            cur_row.push(std::mem::take(&mut cell_inline).finish());
                        }
                        if !cur_row.is_empty() {
                            rows.push(std::mem::take(&mut cur_row));
                        }
                        break;
                    }
                }
                "td" | "th" if in_cell && table_depth == 1 => {
                    cur_row.push(std::mem::take(&mut cell_inline).finish());
                    in_cell = false;
                }
                "tr" if in_table && table_depth == 1 => {
                    if in_cell {
                        cur_row.push(std::mem::take(&mut cell_inline).finish());
                        in_cell = false;
                    }
                    if !cur_row.is_empty() {
                        rows.push(std::mem::take(&mut cur_row));
                    }
                }
                _ if in_cell => {
                    push_inline_close_tag(&mut cell_inline, &name);
                }
                _ => {}
            },
            HtmlToken::Text(t) if in_cell => {
                cell_inline.push_text(&t);
            }
            HtmlToken::Text(_) => {}
        }
    }

    let max_cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if rows.is_empty() || max_cols == 0 {
        return None;
    }
    for row in &mut rows {
        while row.len() < max_cols {
            row.push(new_cell_edit("", false));
        }
    }
    Some(rows)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlListKind {
    Ordered,
    Unordered,
}

fn extract_code_lang_from_attrs(attrs: &[(String, String)]) -> Option<String> {
    let class = attr_value(attrs, "class")?;
    for token in class.split_whitespace() {
        if let Some(lang) = token
            .strip_prefix("language-")
            .or_else(|| token.strip_prefix("lang-"))
        {
            let trimmed = lang.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn heading_level_from_tag(name: &str) -> Option<u8> {
    match name {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

fn detect_alert_kind_from_attrs(attrs: &[(String, String)]) -> Option<AlertKind> {
    let class_attr = attr_value(attrs, "class")?;
    for token in class_attr.split_ascii_whitespace() {
        let lower = token.to_ascii_lowercase();
        let slug = lower
            .strip_prefix("markdown-alert-")
            .or_else(|| lower.strip_prefix("mdx-alert-"));
        if let Some(slug) = slug
            && let Some(alert) = AlertKind::from_marker(slug)
        {
            return Some(alert);
        }
    }
    None
}

fn is_alert_title_tag(attrs: &[(String, String)]) -> bool {
    let Some(class_attr) = attr_value(attrs, "class") else {
        return false;
    };
    class_attr.split_ascii_whitespace().any(|tok| {
        tok.eq_ignore_ascii_case("markdown-alert-title")
            || tok.eq_ignore_ascii_case("mdx-alert-title")
    })
}

fn strip_leading_alert_marker(edit: &mut TextEdit) -> Option<AlertKind> {
    let leading_ws = edit
        .text
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    let rest = &edit.text[leading_ws..];
    let after_open = rest.strip_prefix("[!")?;
    let close_idx = after_open.find(']')?;
    let marker = &after_open[..close_idx];
    let alert = AlertKind::from_marker(marker)?;
    let mut strip_len = leading_ws + 2 + close_idx + 1;
    let tail = &edit.text[strip_len..];
    if tail.is_empty() {
        // Exact `[!TYPE]` line.
    } else if tail.starts_with("\r\n") {
        strip_len += 2;
    } else if tail.starts_with('\n') || tail.starts_with(' ') || tail.starts_with('\t') {
        strip_len += 1;
    } else {
        return None;
    }
    let remaining = edit.text[strip_len..].to_owned();
    let mut shifted_marks = Vec::new();
    for m in edit.marks() {
        if m.end <= strip_len {
            continue;
        }
        let start = m.start.saturating_sub(strip_len);
        let end = m.end.saturating_sub(strip_len);
        if start < end && end <= remaining.len() {
            shifted_marks.push(MarkRange {
                start,
                end,
                mark: m.mark.clone(),
            });
        }
    }
    *edit = new_rich_edit(remaining, shifted_marks);
    Some(alert)
}

#[derive(Clone, Copy, Debug)]
struct HtmlQuoteFrame {
    is_div: bool,
    alert: Option<AlertKind>,
    emitted: bool,
    nested_divs: usize,
}

pub(crate) fn parse_html_to_blocks(html: &str, next_id: &mut u64) -> Vec<EditorBlock> {
    let tokens = tokenize_html(html);
    let mut blocks: Vec<EditorBlock> = Vec::new();
    let mut alloc_id = || {
        let id = *next_id;
        *next_id += 1;
        id
    };

    let mut list_stack: Vec<HtmlListKind> = Vec::new();
    let mut quote_stack: Vec<HtmlQuoteFrame> = Vec::new();
    let mut skip_alert_title_depth = 0usize;
    let mut active_heading: Option<u8> = None;
    let mut in_li = false;
    let mut li_task: Option<bool> = None;
    let mut inline = InlineBuilder::default();

    let mut in_pre = false;
    let mut pre_lang: Option<String> = None;
    let mut pre_buf = String::new();

    let mut in_table = false;
    let mut table_depth = 0usize;
    let mut table_rows: Vec<Vec<TextEdit>> = Vec::new();
    let mut cur_row: Vec<TextEdit> = Vec::new();
    let mut in_cell = false;
    let mut cell_inline = InlineBuilder::default();

    let flush_inline = |inline: &mut InlineBuilder,
                        blocks: &mut Vec<EditorBlock>,
                        list_stack: &[HtmlListKind],
                        quote_stack: &mut [HtmlQuoteFrame],
                        active_heading: Option<u8>,
                        in_li: bool,
                        li_task: Option<bool>,
                        alloc_id: &mut dyn FnMut() -> u64| {
        if inline.is_empty() {
            return;
        }
        let mut edit = std::mem::take(inline).finish();
        if edit.text.is_empty() {
            return;
        }
        let kind = if in_li && let Some(&list_kind) = list_stack.last() {
            let level = (list_stack.len().saturating_sub(1)).min(MAX_LIST_LEVEL as usize) as u8;
            if let Some(checked) = li_task {
                RichBlockKind::Task { level, checked }
            } else {
                match list_kind {
                    HtmlListKind::Ordered => RichBlockKind::Numbered {
                        level,
                        heading: active_heading,
                    },
                    HtmlListKind::Unordered => RichBlockKind::Bullet {
                        level,
                        heading: active_heading,
                    },
                }
            }
        } else if let Some(frame) = quote_stack.last_mut() {
            if frame.alert.is_none()
                && !frame.emitted
                && let Some(detected) = strip_leading_alert_marker(&mut edit)
            {
                frame.alert = Some(detected);
                if edit.text.trim().is_empty() {
                    return;
                }
            }
            let continuation = frame.alert.is_some() && frame.emitted;
            frame.emitted = true;
            RichBlockKind::Quote {
                heading: active_heading,
                alert: frame.alert,
                continuation,
            }
        } else if let Some(h) = active_heading {
            RichBlockKind::Heading(h)
        } else {
            RichBlockKind::Paragraph
        };
        blocks.push(EditorBlock::Rich {
            id: alloc_id(),
            kind,
            edit,
        });
    };

    for tok in tokens {
        if in_table {
            match tok {
                HtmlToken::OpenTag {
                    name,
                    attrs,
                    self_closing,
                } => match name.as_str() {
                    "table" if !self_closing => {
                        table_depth += 1;
                    }
                    "tr" if table_depth == 1 => {
                        if in_cell {
                            cur_row.push(std::mem::take(&mut cell_inline).finish());
                            in_cell = false;
                        }
                        if !cur_row.is_empty() {
                            table_rows.push(std::mem::take(&mut cur_row));
                        }
                    }
                    "td" | "th" if table_depth == 1 => {
                        if in_cell {
                            cur_row.push(std::mem::take(&mut cell_inline).finish());
                        }
                        in_cell = true;
                        cell_inline = InlineBuilder::default();
                    }
                    _ if in_cell => {
                        push_inline_open_tag(&mut cell_inline, &name, &attrs, true);
                    }
                    _ => {}
                },
                HtmlToken::CloseTag(name) => match name.as_str() {
                    "table" => {
                        table_depth = table_depth.saturating_sub(1);
                        if table_depth == 0 {
                            if in_cell {
                                cur_row.push(std::mem::take(&mut cell_inline).finish());
                                in_cell = false;
                            }
                            if !cur_row.is_empty() {
                                table_rows.push(std::mem::take(&mut cur_row));
                            }
                            if let Some(table) =
                                TableEditState::from_grid(std::mem::take(&mut table_rows))
                            {
                                blocks.push(EditorBlock::Table {
                                    id: alloc_id(),
                                    table: Box::new(table),
                                });
                            }
                            in_table = false;
                        }
                    }
                    "td" | "th" if in_cell && table_depth == 1 => {
                        cur_row.push(std::mem::take(&mut cell_inline).finish());
                        in_cell = false;
                    }
                    "tr" if table_depth == 1 => {
                        if in_cell {
                            cur_row.push(std::mem::take(&mut cell_inline).finish());
                            in_cell = false;
                        }
                        if !cur_row.is_empty() {
                            table_rows.push(std::mem::take(&mut cur_row));
                        }
                    }
                    _ if in_cell => {
                        push_inline_close_tag(&mut cell_inline, &name);
                    }
                    _ => {}
                },
                HtmlToken::Text(t) if in_cell => cell_inline.push_text(&t),
                HtmlToken::Text(_) => {}
            }
            continue;
        }

        if in_pre {
            match tok {
                HtmlToken::OpenTag { name, attrs, .. } => {
                    if name == "code" && pre_lang.is_none() {
                        pre_lang = extract_code_lang_from_attrs(&attrs);
                    } else if name == "br" {
                        pre_buf.push('\n');
                    }
                }
                HtmlToken::CloseTag(name) if name == "pre" => {
                    let body = pre_buf.replace("\r\n", "\n").replace('\r', "\n");
                    let body = body.strip_suffix('\n').unwrap_or(&body).to_owned();
                    let lang = pre_lang.take();
                    let info = lang.clone().unwrap_or_default();
                    let mut edit = TextEdit::new(body);
                    let len = edit.text.len();
                    edit.anchor = len;
                    edit.focus = len;
                    blocks.push(EditorBlock::Code {
                        id: alloc_id(),
                        language: lang,
                        fence: FenceKind::Fenced {
                            marker: '`',
                            len: 3,
                            info,
                            indent: String::new(),
                        },
                        edit,
                    });
                    pre_buf.clear();
                    in_pre = false;
                }
                HtmlToken::Text(t) => pre_buf.push_str(&t),
                HtmlToken::CloseTag(_) => {}
            }
            continue;
        }

        if skip_alert_title_depth > 0 {
            match tok {
                HtmlToken::OpenTag { self_closing, .. } if !self_closing => {
                    skip_alert_title_depth += 1;
                }
                HtmlToken::CloseTag(_) => {
                    skip_alert_title_depth = skip_alert_title_depth.saturating_sub(1);
                }
                _ => {}
            }
            continue;
        }

        match tok {
            HtmlToken::OpenTag {
                name,
                attrs,
                self_closing,
            } => {
                if let Some(h) = heading_level_from_tag(&name) {
                    flush_inline(
                        &mut inline,
                        &mut blocks,
                        &list_stack,
                        &mut quote_stack,
                        active_heading,
                        in_li,
                        li_task,
                        &mut alloc_id,
                    );
                    active_heading = Some(h);
                } else {
                    match name.as_str() {
                        "div" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if !self_closing {
                                if quote_stack.last().is_some_and(|f| f.alert.is_some())
                                    && is_alert_title_tag(&attrs)
                                {
                                    skip_alert_title_depth = 1;
                                } else if let Some(alert) = detect_alert_kind_from_attrs(&attrs) {
                                    quote_stack.push(HtmlQuoteFrame {
                                        is_div: true,
                                        alert: Some(alert),
                                        emitted: false,
                                        nested_divs: 0,
                                    });
                                } else if let Some(frame) = quote_stack.last_mut()
                                    && frame.is_div
                                {
                                    frame.nested_divs += 1;
                                }
                            }
                        }
                        "p" | "section" | "article" | "header" | "footer" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if !self_closing
                                && quote_stack.last().is_some_and(|f| f.alert.is_some())
                                && is_alert_title_tag(&attrs)
                            {
                                skip_alert_title_depth = 1;
                            }
                        }
                        "blockquote" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if !self_closing {
                                quote_stack.push(HtmlQuoteFrame {
                                    is_div: false,
                                    alert: detect_alert_kind_from_attrs(&attrs),
                                    emitted: false,
                                    nested_divs: 0,
                                });
                            }
                        }
                        "ul" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if !self_closing {
                                list_stack.push(HtmlListKind::Unordered);
                            }
                        }
                        "ol" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if !self_closing {
                                list_stack.push(HtmlListKind::Ordered);
                            }
                        }
                        "li" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            in_li = true;
                            li_task = None;
                            active_heading = None;
                        }
                        "input"
                            if in_li
                                && inline.is_empty()
                                && attr_value(&attrs, "type")
                                    .is_some_and(|t| t.eq_ignore_ascii_case("checkbox")) =>
                        {
                            li_task = Some(has_attr(&attrs, "checked"));
                        }
                        "pre" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            in_pre = true;
                            pre_lang = extract_code_lang_from_attrs(&attrs);
                            pre_buf.clear();
                        }
                        "hr" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            blocks.push(EditorBlock::Rule { id: alloc_id() });
                        }
                        "table" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            in_table = true;
                            table_depth = 1;
                            table_rows.clear();
                            cur_row.clear();
                            in_cell = false;
                        }
                        "img" => {
                            if let Some(src) = attr_value(&attrs, "src")
                                && let Some(safe_src) = sanitize_html_link_href(src)
                            {
                                let alt = attr_value(&attrs, "alt").unwrap_or("").to_owned();
                                let title = attr_value(&attrs, "title")
                                    .filter(|t| !t.is_empty())
                                    .map(ToOwned::to_owned);
                                if inline.is_empty() && !in_li && quote_stack.is_empty() {
                                    blocks.push(EditorBlock::Image {
                                        id: alloc_id(),
                                        alt,
                                        url: safe_src.to_owned(),
                                        title,
                                    });
                                } else {
                                    let md = format!("![{alt}]({safe_src})");
                                    inline.push_text(&md);
                                }
                            }
                        }
                        _ => {
                            push_inline_open_tag(&mut inline, &name, &attrs, false);
                        }
                    }
                }
            }
            HtmlToken::CloseTag(name) => {
                if heading_level_from_tag(&name).is_some() {
                    flush_inline(
                        &mut inline,
                        &mut blocks,
                        &list_stack,
                        &mut quote_stack,
                        active_heading,
                        in_li,
                        li_task,
                        &mut alloc_id,
                    );
                    active_heading = None;
                } else {
                    match name.as_str() {
                        "div" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if let Some(frame) = quote_stack.last_mut()
                                && frame.is_div
                            {
                                if frame.nested_divs > 0 {
                                    frame.nested_divs -= 1;
                                } else {
                                    quote_stack.pop();
                                }
                            }
                        }
                        "p" | "section" | "article" | "header" | "footer" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                        }
                        "blockquote" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            if quote_stack.last().is_some_and(|f| !f.is_div) {
                                quote_stack.pop();
                            }
                        }
                        "li" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            in_li = false;
                            li_task = None;
                            active_heading = None;
                        }
                        "ul" | "ol" => {
                            flush_inline(
                                &mut inline,
                                &mut blocks,
                                &list_stack,
                                &mut quote_stack,
                                active_heading,
                                in_li,
                                li_task,
                                &mut alloc_id,
                            );
                            list_stack.pop();
                            in_li = !list_stack.is_empty();
                            li_task = None;
                        }
                        _ => {
                            push_inline_close_tag(&mut inline, &name);
                        }
                    }
                }
            }
            HtmlToken::Text(t) => {
                inline.push_text(&t);
            }
        }
    }

    flush_inline(
        &mut inline,
        &mut blocks,
        &list_stack,
        &mut quote_stack,
        active_heading,
        in_li,
        li_task,
        &mut alloc_id,
    );

    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_html_to_blocks_drops_protocol_relative_and_unc_urls() {
        let disallowed = [
            "//example.invalid/mdx-marker",
            r"\\example.invalid\mdx-marker",
            r"/\example.invalid/mdx-marker",
            r"\/example.invalid/mdx-marker",
            r"\example.invalid\mdx-marker",
        ];

        for url in disallowed {
            let html = format!(
                "<p><a href=\"{url}\">link</a></p><img src=\"{url}\" alt=\"blockimg\"><p>before <img src=\"{url}\" alt=\"inlineimg\"> after</p>"
            );
            let mut next_id = 1;
            let blocks = parse_html_to_blocks(&html, &mut next_id);

            assert!(
                !blocks
                    .iter()
                    .any(|b| matches!(b, EditorBlock::Image { .. })),
                "disallowed image URL {url:?} created an Image block: {blocks:?}"
            );

            for block in &blocks {
                if let EditorBlock::Rich { edit, .. } = block {
                    assert!(
                        !edit.marks().iter().any(|m| matches!(m.mark, Mark::Link(_))),
                        "disallowed link URL {url:?} created a Link mark: {:?}",
                        edit.marks()
                    );
                    assert!(
                        !edit.text.contains("example.invalid"),
                        "disallowed inline image URL {url:?} leaked into text: {:?}",
                        edit.text
                    );
                }
            }
        }

        let safe_html = concat!(
            "<p><a href=\"/docs/guide\">root</a> <a href=\"./page.md\">rel</a> <a href=\"https://example.com\">ext</a></p>",
            "<img src=\"/docs/diagram.png\" alt=\"diagram\">",
        );
        let mut next_id = 1;
        let blocks = parse_html_to_blocks(safe_html, &mut next_id);
        assert!(blocks.iter().any(|b| matches!(
            b,
            EditorBlock::Image { url, .. } if url == "/docs/diagram.png"
        )));
        let links: Vec<&str> = blocks
            .iter()
            .filter_map(|b| match b {
                EditorBlock::Rich { edit, .. } => Some(edit.marks()),
                _ => None,
            })
            .flatten()
            .filter_map(|m| match &m.mark {
                Mark::Link(url) => Some(url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            links,
            vec!["/docs/guide", "./page.md", "https://example.com"]
        );
    }

    #[test]
    fn parse_html_preserves_github_mdx_and_marker_gfm_alerts() {
        // 1. GitHub rendered alert HTML
        let gh_html = concat!(
            "<div class=\"markdown-alert markdown-alert-warning\">",
            "<p class=\"markdown-alert-title\"><svg><path d=\"M0 0\"></path></svg>Warning</p>",
            "<p>First warning paragraph.</p>",
            "<p>Second warning paragraph.</p>",
            "</div>",
        );
        let mut next_id = 1u64;
        let gh_blocks = parse_html_to_blocks(gh_html, &mut next_id);
        assert_eq!(gh_blocks.len(), 2);
        match (&gh_blocks[0], &gh_blocks[1]) {
            (
                EditorBlock::Rich {
                    kind: k0, edit: e0, ..
                },
                EditorBlock::Rich {
                    kind: k1, edit: e1, ..
                },
            ) => {
                assert_eq!(
                    *k0,
                    RichBlockKind::Quote {
                        heading: None,
                        alert: Some(AlertKind::Warning),
                        continuation: false,
                    }
                );
                assert_eq!(e0.text, "First warning paragraph.");
                assert_eq!(
                    *k1,
                    RichBlockKind::Quote {
                        heading: None,
                        alert: Some(AlertKind::Warning),
                        continuation: true,
                    }
                );
                assert_eq!(e1.text, "Second warning paragraph.");
            }
            other => panic!("expected two alert blocks from GitHub HTML, got {other:?}"),
        }

        // 2. mdx exported alert HTML
        let mdx_html = concat!(
            "<div class=\"mdx-alert mdx-alert-tip\" role=\"note\">",
            "<p class=\"mdx-alert-title\"><svg class=\"mdx-alert-icon\"></svg>Tip</p>",
            "<p>Helpful advice.</p>",
            "<p>Extra detail.</p>",
            "</div>",
        );
        let mdx_blocks = parse_html_to_blocks(mdx_html, &mut next_id);
        assert_eq!(mdx_blocks.len(), 2);
        match (&mdx_blocks[0], &mdx_blocks[1]) {
            (
                EditorBlock::Rich {
                    kind: k0, edit: e0, ..
                },
                EditorBlock::Rich {
                    kind: k1, edit: e1, ..
                },
            ) => {
                assert_eq!(
                    *k0,
                    RichBlockKind::Quote {
                        heading: None,
                        alert: Some(AlertKind::Tip),
                        continuation: false,
                    }
                );
                assert_eq!(e0.text, "Helpful advice.");
                assert_eq!(
                    *k1,
                    RichBlockKind::Quote {
                        heading: None,
                        alert: Some(AlertKind::Tip),
                        continuation: true,
                    }
                );
                assert_eq!(e1.text, "Extra detail.");
            }
            other => panic!("expected two alert blocks from mdx HTML, got {other:?}"),
        }

        // 3. Plain blockquote carrying a leading [!TYPE] marker
        let marker_html =
            "<blockquote><p>[!IMPORTANT] Key detail.</p><p>Follow up.</p></blockquote>";
        let marker_blocks = parse_html_to_blocks(marker_html, &mut next_id);
        assert_eq!(marker_blocks.len(), 2);
        match (&marker_blocks[0], &marker_blocks[1]) {
            (
                EditorBlock::Rich {
                    kind: k0, edit: e0, ..
                },
                EditorBlock::Rich {
                    kind: k1, edit: e1, ..
                },
            ) => {
                assert_eq!(
                    *k0,
                    RichBlockKind::Quote {
                        heading: None,
                        alert: Some(AlertKind::Important),
                        continuation: false,
                    }
                );
                assert_eq!(e0.text, "Key detail.");
                assert_eq!(
                    *k1,
                    RichBlockKind::Quote {
                        heading: None,
                        alert: Some(AlertKind::Important),
                        continuation: true,
                    }
                );
                assert_eq!(e1.text, "Follow up.");
            }
            other => panic!("expected two alert blocks from marker blockquote, got {other:?}"),
        }
    }
}
