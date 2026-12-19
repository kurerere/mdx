use std::ops::Range;

use rune::{
    Cursor, El, Icon, Key, TextEdit, TextHighlight, TextStyle, Tx, col, el, icon, row, text,
    text_input,
};
use rune_kit::{Kit, glyphs};

use crate::State;
use crate::document::OpenDocument;
use crate::i18n::{Language, strings};

pub(crate) const MAX_SOURCE_HIGHLIGHTS: usize = 1000;

static WHOLE_WORD_ICON: Icon = Icon {
    name: "mdx-find-word",
    view: 16.0,
    body: concat!(
        r#"<path d="M2.5 11.5V13H13.5V11.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M4.2 4.2L5.6 9.8L7.2 5.4L8.8 9.8L10.2 4.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M11.6 4.2V9.8" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
    ),
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MatchLocation {
    Source {
        range: Range<usize>,
    },
    Rich {
        block_id: u64,
        block_index: usize,
        range: Range<usize>,
    },
    Code {
        block_id: u64,
        block_index: usize,
        range: Range<usize>,
    },
    TableCell {
        block_id: u64,
        block_index: usize,
        row: usize,
        col: usize,
        range: Range<usize>,
    },
    Html {
        block_id: u64,
        block_index: usize,
        range: Range<usize>,
    },
}

impl MatchLocation {
    pub(crate) fn block_id(&self) -> Option<u64> {
        match self {
            Self::Source { .. } => None,
            Self::Rich { block_id, .. }
            | Self::Code { block_id, .. }
            | Self::TableCell { block_id, .. }
            | Self::Html { block_id, .. } => Some(*block_id),
        }
    }

    pub(crate) fn block_index(&self) -> Option<usize> {
        match self {
            Self::Source { .. } => None,
            Self::Rich { block_index, .. }
            | Self::Code { block_index, .. }
            | Self::TableCell { block_index, .. }
            | Self::Html { block_index, .. } => Some(*block_index),
        }
    }

    pub(crate) fn range(&self) -> Range<usize> {
        match self {
            Self::Source { range }
            | Self::Rich { range, .. }
            | Self::Code { range, .. }
            | Self::TableCell { range, .. }
            | Self::Html { range, .. } => range.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FindReplaceState {
    pub(crate) open: bool,
    pub(crate) replace_open: bool,
    pub(crate) query: TextEdit,
    pub(crate) replacement: TextEdit,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) matches: Vec<MatchLocation>,
    pub(crate) current: usize,
    pub(crate) search_rev: u64,
}

impl FindReplaceState {
    pub(crate) fn has_input_focus(&self) -> bool {
        self.open && (self.query.focused || self.replacement.focused)
    }

    pub(crate) fn current_match(&self) -> Option<&MatchLocation> {
        if self.matches.is_empty() {
            None
        } else {
            self.matches.get(self.current.min(self.matches.len() - 1))
        }
    }

    pub(crate) fn bump_rev(&mut self) {
        self.search_rev = self.search_rev.wrapping_add(1);
    }

    pub(crate) fn block_find_sig(&self, block_id: u64) -> u64 {
        if !self.open || self.matches.is_empty() {
            return 0;
        }
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut any = false;
        for (idx, loc) in self.matches.iter().enumerate() {
            if loc.block_id() != Some(block_id) {
                continue;
            }
            any = true;
            let active = idx == self.current;
            let (tag, r, c, range) = match loc {
                MatchLocation::Rich { range, .. } => (1u64, 0usize, 0usize, range),
                MatchLocation::Code { range, .. } => (2u64, 0usize, 0usize, range),
                MatchLocation::TableCell {
                    row, col, range, ..
                } => (3u64, *row, *col, range),
                MatchLocation::Html { range, .. } => (4u64, 0usize, 0usize, range),
                MatchLocation::Source { .. } => unreachable!(),
            };
            for val in [
                tag,
                r as u64,
                c as u64,
                range.start as u64,
                range.end as u64,
                u64::from(active),
            ] {
                h ^= val;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        if any { h } else { 0 }
    }

    pub(crate) fn rich_or_code_ranges_for(&self, block_id: u64) -> Vec<(usize, usize, bool)> {
        if !self.open || self.matches.is_empty() {
            return Vec::new();
        }
        self.matches
            .iter()
            .enumerate()
            .filter_map(|(idx, loc)| match loc {
                MatchLocation::Rich {
                    block_id: bid,
                    range,
                    ..
                }
                | MatchLocation::Code {
                    block_id: bid,
                    range,
                    ..
                } if *bid == block_id => Some((range.start, range.end, idx == self.current)),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn table_ranges_for(
        &self,
        block_id: u64,
    ) -> Vec<(usize, usize, usize, usize, bool)> {
        if !self.open || self.matches.is_empty() {
            return Vec::new();
        }
        self.matches
            .iter()
            .enumerate()
            .filter_map(|(idx, loc)| match loc {
                MatchLocation::TableCell {
                    block_id: bid,
                    row,
                    col,
                    range,
                    ..
                } if *bid == block_id => {
                    Some((*row, *col, range.start, range.end, idx == self.current))
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn html_is_active_match(&self, block_id: u64) -> bool {
        self.open
            && matches!(
                self.current_match(),
                Some(MatchLocation::Html { block_id: bid, .. }) if *bid == block_id
            )
    }

    pub(crate) fn source_highlights(&self, text: &str, k: &Kit) -> Vec<TextHighlight> {
        if !self.open || self.matches.is_empty() {
            return Vec::new();
        }
        let total = self.matches.len();
        let (start_idx, end_idx) = if total <= MAX_SOURCE_HIGHLIGHTS {
            (0, total)
        } else {
            let half = MAX_SOURCE_HIGHLIGHTS / 2;
            let cur = self.current.min(total - 1);
            let s = cur.saturating_sub(half).min(total - MAX_SOURCE_HIGHLIGHTS);
            (s, s + MAX_SOURCE_HIGHLIGHTS)
        };
        let mut ranges = Vec::with_capacity(end_idx - start_idx);
        for (idx, loc) in self.matches[start_idx..end_idx].iter().enumerate() {
            if let MatchLocation::Source { range } = loc {
                ranges.push((range.start, range.end, start_idx + idx == self.current));
            }
        }
        highlights_for_ranges(&ranges, text, k)
    }
}

pub(crate) fn highlights_for_ranges(
    ranges: &[(usize, usize, bool)],
    text: &str,
    k: &Kit,
) -> Vec<TextHighlight> {
    if ranges.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let len = text.len();
    let inactive_bg = rune::oklch(0.84, 0.14, 85.0).alpha(if k.dark { 0.28 } else { 0.34 });
    let active_bg = rune::oklch(0.76, 0.17, 65.0).alpha(if k.dark { 0.50 } else { 0.48 });
    let active_ring = rune::oklch(if k.dark { 0.78 } else { 0.62 }, 0.18, 60.0).alpha(0.85);

    let mut out = Vec::with_capacity(ranges.len());
    for &(a, b, active) in ranges {
        if a < b && b <= len && text.is_char_boundary(a) && text.is_char_boundary(b) {
            let mut hl = if active {
                TextHighlight::new(a..b, active_bg)
                    .ring(active_ring, 1.0)
                    .key("find-active-match")
            } else {
                TextHighlight::new(a..b, inactive_bg)
            };
            hl = hl.pad(1.0).radius(3.0);
            out.push(hl);
        }
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn passes_whole_word(haystack: &str, start: usize, end: usize) -> bool {
    let left_ok = haystack[..start]
        .chars()
        .next_back()
        .is_none_or(|c| !is_word_char(c));
    let right_ok = haystack[end..]
        .chars()
        .next()
        .is_none_or(|c| !is_word_char(c));
    left_ok && right_ok
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedQuery<'a> {
    query: &'a str,
    query_lower: String,
    query_is_ascii: bool,
    case_sensitive: bool,
    whole_word: bool,
}

impl<'a> PreparedQuery<'a> {
    pub(crate) fn new(query: &'a str, case_sensitive: bool, whole_word: bool) -> Self {
        let query_is_ascii = query.is_ascii();
        let query_lower = if case_sensitive || query.is_empty() {
            String::new()
        } else if query_is_ascii {
            query.to_ascii_lowercase()
        } else {
            query.to_lowercase()
        };
        Self {
            query,
            query_lower,
            query_is_ascii,
            case_sensitive,
            whole_word,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.query.is_empty() || (!self.case_sensitive && self.query_lower.is_empty())
    }

    pub(crate) fn find_matches(&self, haystack: &str) -> Vec<Range<usize>> {
        if self.is_empty() || haystack.is_empty() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        if self.case_sensitive {
            for (s, part) in haystack.match_indices(self.query) {
                let e = s + part.len();
                if !self.whole_word || passes_whole_word(haystack, s, e) {
                    matches.push(s..e);
                }
            }
            return matches;
        }

        if haystack.is_ascii() && self.query_is_ascii {
            let hay_bytes = haystack.as_bytes();
            let q_bytes = self.query_lower.as_bytes();
            let q_len = q_bytes.len();
            if hay_bytes.len() >= q_len {
                let first = q_bytes[0];
                let mut pos = 0usize;
                let max_start = hay_bytes.len() - q_len;
                while pos <= max_start {
                    if hay_bytes[pos].to_ascii_lowercase() == first
                        && hay_bytes[pos..pos + q_len].eq_ignore_ascii_case(q_bytes)
                    {
                        let e = pos + q_len;
                        if !self.whole_word || passes_whole_word(haystack, pos, e) {
                            matches.push(pos..e);
                        }
                        pos = e;
                    } else {
                        pos += 1;
                    }
                }
            }
            return matches;
        }

        let mut hay_lower = String::with_capacity(haystack.len());
        for ch in haystack.chars() {
            for lc in ch.to_lowercase() {
                hay_lower.push(lc);
            }
        }
        if !hay_lower.contains(&self.query_lower) {
            return matches;
        }

        let mut lower_starts = vec![None; hay_lower.len() + 1];
        let mut lower_ends = vec![None; hay_lower.len() + 1];
        let mut l_cursor = 0usize;
        for (orig_start, ch) in haystack.char_indices() {
            let orig_end = orig_start + ch.len_utf8();
            let l_start = l_cursor;
            for lc in ch.to_lowercase() {
                l_cursor += lc.len_utf8();
            }
            let l_end = l_cursor;
            lower_starts[l_start] = Some(orig_start);
            lower_ends[l_end] = Some(orig_end);
        }

        let mut pos = 0usize;
        while pos < hay_lower.len() {
            let Some(rel) = hay_lower[pos..].find(&self.query_lower) else {
                break;
            };
            let m_start = pos + rel;
            let m_end = m_start + self.query_lower.len();
            if let (Some(orig_s), Some(orig_e)) = (
                lower_starts.get(m_start).copied().flatten(),
                lower_ends.get(m_end).copied().flatten(),
            ) {
                if !self.whole_word || passes_whole_word(haystack, orig_s, orig_e) {
                    matches.push(orig_s..orig_e);
                }
                pos = m_end;
            } else {
                let step = hay_lower[m_start..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
                pos = m_start + step;
            }
        }
        matches
    }

    pub(crate) fn contains_match(&self, haystack: &str) -> bool {
        if self.is_empty() || haystack.is_empty() {
            return false;
        }

        if self.case_sensitive {
            return haystack.contains(self.query);
        }

        if haystack.is_ascii() && self.query_is_ascii {
            let hay_bytes = haystack.as_bytes();
            let q_bytes = self.query_lower.as_bytes();
            let q_len = q_bytes.len();
            if hay_bytes.len() < q_len {
                return false;
            }
            let first = q_bytes[0];
            let max_start = hay_bytes.len() - q_len;
            for pos in 0..=max_start {
                if hay_bytes[pos].to_ascii_lowercase() == first
                    && hay_bytes[pos..pos + q_len].eq_ignore_ascii_case(q_bytes)
                {
                    return true;
                }
            }
            return false;
        }

        let mut hay_lower = String::with_capacity(haystack.len());
        for ch in haystack.chars() {
            for lc in ch.to_lowercase() {
                hay_lower.push(lc);
            }
        }
        if !hay_lower.contains(&self.query_lower) {
            return false;
        }

        let mut lower_starts = vec![false; hay_lower.len() + 1];
        let mut lower_ends = vec![false; hay_lower.len() + 1];
        let mut l_cursor = 0usize;
        for ch in haystack.chars() {
            let l_start = l_cursor;
            for lc in ch.to_lowercase() {
                l_cursor += lc.len_utf8();
            }
            lower_starts[l_start] = true;
            lower_ends[l_cursor] = true;
        }

        let mut pos = 0usize;
        while pos < hay_lower.len() {
            let Some(rel) = hay_lower[pos..].find(&self.query_lower) else {
                return false;
            };
            let m_start = pos + rel;
            let m_end = m_start + self.query_lower.len();
            if lower_starts.get(m_start).copied().unwrap_or(false)
                && lower_ends.get(m_end).copied().unwrap_or(false)
            {
                return true;
            }
            let step = hay_lower[m_start..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            pos = m_start + step;
        }
        false
    }

    pub(crate) fn raw_slice_might_match(&self, raw: &str, allow_inline_fallback: bool) -> bool {
        if self.is_empty() {
            return false;
        }
        if allow_inline_fallback
            && raw
                .bytes()
                .any(|b| matches!(b, b'*' | b'_' | b'`' | b'[' | b'~' | b'\\' | b'&' | b'<'))
        {
            return true;
        }
        self.contains_match(raw)
    }
}

#[allow(dead_code)]
pub(crate) fn find_matches_in_str(
    haystack: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<Range<usize>> {
    PreparedQuery::new(query, case_sensitive, whole_word).find_matches(haystack)
}

#[allow(dead_code)]
pub(crate) fn raw_slice_might_match(
    raw: &str,
    query: &str,
    case_sensitive: bool,
    allow_inline_fallback: bool,
) -> bool {
    PreparedQuery::new(query, case_sensitive, false)
        .raw_slice_might_match(raw, allow_inline_fallback)
}

fn bar_icon_button(
    key: &'static str,
    label: &'static str,
    glyph: &'static Icon,
    glyph_size: f32,
    enabled: bool,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let c = &k.c;
    let fg = if enabled { c.icon_muted } else { c.text_faint };
    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .w(24.0)
        .h(24.0)
        .center()
        .radius(6.0)
        .child(icon(glyph, glyph_size).color(fg).a11y_hidden());
    if enabled {
        btn = btn
            .cursor(Cursor::Pointer)
            .hover(c.hover)
            .press(c.pressed)
            .on_press(on_press);
    }
    btn
}

fn option_toggle_button(
    key: &'static str,
    label: &'static str,
    active: bool,
    content: El,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let c = &k.c;
    let active_bg = k.alpha(c.border_focus, if k.dark { 0.24 } else { 0.16 });
    let active_border = k.alpha(c.border_focus, if k.dark { 0.65 } else { 0.55 });
    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .w(22.0)
        .h(22.0)
        .center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .hover(c.hover)
        .press(c.pressed)
        .on_press(on_press)
        .child(content);
    if active {
        btn = btn.fill(active_bg).border(1.0, active_border);
    }
    btn
}

fn action_pill_button(
    key: &'static str,
    label: &'static str,
    tooltip: &'static str,
    enabled: bool,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let c = &k.c;
    let fill = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.05 });
    let ink = if enabled { c.text_base } else { c.text_faint };
    let mut btn = row()
        .key(key)
        .role("button")
        .label(tooltip)
        .help(tooltip)
        .h(24.0)
        .px(8.0)
        .center()
        .radius(6.0)
        .fill(fill)
        .child(
            text(label)
                .font(TextStyle::new(11.5, 500.0).lh(14.0))
                .color(ink)
                .a11y_hidden(),
        );
    if enabled {
        btn = btn
            .cursor(Cursor::Pointer)
            .hover(c.hover)
            .press(c.pressed)
            .on_press(on_press);
    }
    btn
}

pub(crate) fn find_replace_bar(document: &OpenDocument, lang: Language, k: &Kit) -> El {
    let fr = &document.find_replace;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });
    let input_bg = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.04 });
    let find_border = if fr.query.focused {
        c.border_focus
    } else {
        hairline
    };
    let replace_border = if fr.replacement.focused {
        c.border_focus
    } else {
        hairline
    };

    let has_query = !fr.query.text.is_empty();
    let match_count = fr.matches.len();
    let has_matches = match_count > 0;

    let count_text = if !has_query {
        String::new()
    } else if has_matches {
        format!("{}/{}", fr.current + 1, match_count)
    } else {
        "0/0".to_owned()
    };
    let count_color = if has_query && !has_matches {
        c.danger.fg
    } else {
        c.text_muted
    };

    let toggle_glyph = if fr.replace_open {
        k.glyph.chevron_down
    } else {
        &glyphs::CHEVRON_RIGHT
    };
    let toggle_replace_btn = bar_icon_button(
        "find-toggle-replace",
        t.toggle_replace,
        toggle_glyph,
        14.0,
        true,
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_replace.replace_open = !doc.find_replace.replace_open;
                if doc.find_replace.replace_open && !doc.find_replace.query.text.is_empty() {
                    doc.find_replace.query.focused = false;
                    doc.find_replace.replacement.focused = true;
                    let len = doc.find_replace.replacement.text.len();
                    doc.find_replace.replacement.set_selection(0, len);
                    tx.focus("replace-input", false);
                } else {
                    doc.find_replace.replacement.focused = false;
                    doc.find_replace.query.focused = true;
                    tx.focus("find-input", false);
                }
            }
        },
    );

    let find_input = text_input(&fr.query, k.ty.ui_compact)
        .single_line()
        .key("find-input")
        .label(t.find_placeholder)
        .grow(1.0)
        .min_w(0.0)
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .placeholder(t.find_placeholder, c.text_faint)
        .on_edit(|s: &mut State| {
            &mut s
                .active_document_mut()
                .expect("find input requires open document")
                .find_replace
                .query
        })
        .on_focus_change(|s: &mut State, focused, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_replace.query.focused = focused;
            }
        })
        .on_input_change(|s: &mut State, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.refresh_find_matches();
                doc.scroll_to_current_find_match(tx);
            }
        })
        .on_input_key(|s: &mut State, ev, tx| {
            let Some(doc) = s.active_document_mut() else {
                return false;
            };
            if ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                if ev.mods.shift {
                    doc.find_prev(tx);
                } else {
                    doc.find_next(tx);
                }
                return true;
            }
            if ev.key == Key::Tab
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && !ev.mods.shift
                && doc.find_replace.replace_open
            {
                doc.find_replace.query.focused = false;
                doc.find_replace.replacement.focused = true;
                let len = doc.find_replace.replacement.text.len();
                doc.find_replace.replacement.set_selection(0, len);
                tx.focus("replace-input", false);
                return true;
            }
            if ev.key == Key::Escape {
                doc.close_find_replace(tx);
                return true;
            }
            false
        });

    let case_btn = option_toggle_button(
        "find-case-toggle",
        t.match_case,
        fr.case_sensitive,
        text("Aa")
            .font(TextStyle::new(11.0, 600.0).lh(13.0))
            .color(if fr.case_sensitive {
                c.text_base
            } else {
                c.text_muted
            })
            .a11y_hidden(),
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_replace.case_sensitive = !doc.find_replace.case_sensitive;
                doc.refresh_find_matches();
                doc.scroll_to_current_find_match(tx);
            }
        },
    );

    let word_btn = option_toggle_button(
        "find-word-toggle",
        t.whole_word,
        fr.whole_word,
        icon(&WHOLE_WORD_ICON, 14.0)
            .color(if fr.whole_word {
                c.text_base
            } else {
                c.text_muted
            })
            .a11y_hidden(),
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_replace.whole_word = !doc.find_replace.whole_word;
                doc.refresh_find_matches();
                doc.scroll_to_current_find_match(tx);
            }
        },
    );

    let find_shell = row()
        .w(216.0)
        .h(28.0)
        .pl(8.0)
        .pr(3.0)
        .gap(3.0)
        .center_y()
        .radius(6.0)
        .fill(input_bg)
        .border(1.0, find_border)
        .child(find_input)
        .child(case_btn)
        .child(word_btn);

    let count_label = row().key("find-count").min_w(38.0).px(4.0).center().child(
        text(count_text)
            .font(TextStyle::new(11.0, 500.0).lh(14.0))
            .color(count_color),
    );

    let prev_btn = bar_icon_button(
        "find-prev",
        t.previous_match,
        k.glyph.chevron_up,
        14.0,
        has_matches,
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_prev(tx);
            }
        },
    );

    let next_btn = bar_icon_button(
        "find-next",
        t.next_match,
        k.glyph.chevron_down,
        14.0,
        has_matches,
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_next(tx);
            }
        },
    );

    let close_btn = bar_icon_button(
        "find-close",
        t.close_find,
        k.glyph.close,
        14.0,
        true,
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.close_find_replace(tx);
            }
        },
    );

    let find_row = row()
        .h(28.0)
        .gap(4.0)
        .center_y()
        .child(toggle_replace_btn)
        .child(find_shell)
        .child(count_label)
        .child(prev_btn)
        .child(next_btn)
        .child(close_btn);

    let mut card_col = col().gap(6.0).child(find_row);

    if fr.replace_open {
        let replace_input = text_input(&fr.replacement, k.ty.ui_compact)
            .single_line()
            .key("replace-input")
            .label(t.replace_placeholder)
            .grow(1.0)
            .min_w(0.0)
            .color(c.text_base)
            .caret(c.text_base, k.selection())
            .placeholder(t.replace_placeholder, c.text_faint)
            .on_edit(|s: &mut State| {
                &mut s
                    .active_document_mut()
                    .expect("replace input requires open document")
                    .find_replace
                    .replacement
            })
            .on_focus_change(|s: &mut State, focused, _| {
                if let Some(doc) = s.active_document_mut() {
                    doc.find_replace.replacement.focused = focused;
                }
            })
            .on_input_key(|s: &mut State, ev, tx| {
                let Some(doc) = s.active_document_mut() else {
                    return false;
                };
                if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.alt && !ev.mods.shift {
                    doc.replace_all_matches(tx);
                    return true;
                }
                if ev.key == Key::Enter
                    && !ev.mods.cmd
                    && !ev.mods.ctrl
                    && !ev.mods.alt
                    && !ev.mods.shift
                {
                    doc.replace_current_match(tx);
                    return true;
                }
                if ev.key == Key::Tab
                    && ev.mods.shift
                    && !ev.mods.cmd
                    && !ev.mods.ctrl
                    && !ev.mods.alt
                {
                    doc.find_replace.replacement.focused = false;
                    doc.find_replace.query.focused = true;
                    let len = doc.find_replace.query.text.len();
                    doc.find_replace.query.set_selection(0, len);
                    tx.focus("find-input", false);
                    return true;
                }
                if ev.key == Key::Escape {
                    doc.close_find_replace(tx);
                    return true;
                }
                false
            });

        let replace_shell = row()
            .w(216.0)
            .h(28.0)
            .px(8.0)
            .center_y()
            .radius(6.0)
            .fill(input_bg)
            .border(1.0, replace_border)
            .child(replace_input);

        let replace_one_btn = action_pill_button(
            "find-replace-one",
            t.replace_action,
            t.replace_action,
            has_matches,
            k,
            |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    doc.replace_current_match(tx);
                }
            },
        );

        let replace_all_btn = action_pill_button(
            "find-replace-all",
            t.replace_all_action,
            t.replace_all_tooltip,
            has_matches,
            k,
            |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    doc.replace_all_matches(tx);
                }
            },
        );

        let replace_row = row()
            .h(28.0)
            .gap(4.0)
            .center_y()
            .child(el().w(24.0).h(1.0))
            .child(replace_shell)
            .child(replace_one_btn)
            .child(replace_all_btn);

        card_col = card_col.child(replace_row);
    }

    let card = col()
        .key("find-replace-bar")
        .pin(None, Some(10.0), Some(54.0), None)
        .px(8.0)
        .py(7.0)
        .radius(10.0)
        .fill(c.bg_base)
        .border(1.0, hairline)
        .child(card_col);

    k.elevate(card, &k.elevation.floating)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_case_insensitive_ascii_cjk_and_unicode_folding() {
        let m = find_matches_in_str("Hello hello HELLO", "hello", false, false);
        assert_eq!(m, vec![0..5, 6..11, 12..17]);

        let cjk = find_matches_in_str("中文搜索与替换，再次搜索", "搜索", false, false);
        assert_eq!(cjk, vec![6..12, 30..36]);

        // Turkish dotted capital I (İ, 2 UTF-8 bytes) folds to "i\u{307}" (3 bytes).
        let text = "AİB i C";
        let m_unicode = find_matches_in_str(text, "İ", false, false);
        assert_eq!(m_unicode, vec![1..3]);
        assert_eq!(&text[m_unicode[0].clone()], "İ");

        // Plain "i" must not slice inside multi-char folded "İ", only match ASCII "i" at byte 5..6.
        let m_i = find_matches_in_str(text, "i", false, false);
        assert_eq!(m_i, vec![5..6]);
        assert_eq!(&text[m_i[0].clone()], "i");
    }

    #[test]
    fn respects_case_sensitive_whole_word_and_non_overlapping() {
        assert_eq!(
            find_matches_in_str("foo foobar bar_foo foo", "foo", true, true),
            vec![0..3, 19..22]
        );
        assert_eq!(
            find_matches_in_str("Foo foo", "foo", true, false),
            vec![4..7]
        );
        assert_eq!(
            find_matches_in_str("aaaa", "aa", false, false),
            vec![0..2, 2..4]
        );
    }

    #[test]
    fn raw_slice_prefilter_handles_inline_markdown_markup() {
        assert!(raw_slice_might_match("**foo**bar", "foobar", false, true));
        assert!(!raw_slice_might_match("plain text", "foobar", false, true));
        assert!(raw_slice_might_match("Plain Text", "text", false, false));
        assert!(!raw_slice_might_match("Plain Text", "text", true, false));
    }

    #[test]
    fn prepared_query_matches_find_matches_in_str_across_unicode_and_modes() {
        let cases = [
            ("Hello hello HELLO", "hello"),
            ("foo foobar bar_foo foo", "foo"),
            ("aaaa", "aa"),
            ("中文搜索与替换，再次搜索", "搜索"),
            ("AİB i C", "İ"),
            ("AİB i C", "i"),
            ("AİB C", "i"),
            ("Markdown **bold** text", "markdown"),
            ("", "query"),
            ("non-empty", ""),
        ];
        for (haystack, query) in cases {
            for case_sensitive in [false, true] {
                for whole_word in [false, true] {
                    let prepared = PreparedQuery::new(query, case_sensitive, whole_word);
                    let expected = find_matches_in_str(haystack, query, case_sensitive, whole_word);
                    assert_eq!(
                        prepared.find_matches(haystack),
                        expected,
                        "mismatch for haystack={haystack:?} query={query:?} cs={case_sensitive} ww={whole_word}"
                    );
                }
                let prepared_prefilter = PreparedQuery::new(query, case_sensitive, false);
                let expected_contains =
                    !find_matches_in_str(haystack, query, case_sensitive, false).is_empty();
                assert_eq!(
                    prepared_prefilter.contains_match(haystack),
                    expected_contains,
                    "contains_match mismatch for haystack={haystack:?} query={query:?} cs={case_sensitive}"
                );
            }
        }
    }
}
