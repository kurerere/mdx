use std::collections::HashMap;
use std::ops::Range;

use rune::{
    El, Icon, Key, TextEdit, TextHighlight, TextStyle, Tx, col, el, icon, row, text, text_input,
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
    Frontmatter {
        block_id: u64,
        block_index: usize,
        range: Range<usize>,
    },
    MathBlock {
        block_id: u64,
        block_index: usize,
        range: Range<usize>,
    },
    FootnoteDef {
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
            | Self::Html { block_id, .. }
            | Self::Frontmatter { block_id, .. }
            | Self::MathBlock { block_id, .. }
            | Self::FootnoteDef { block_id, .. } => Some(*block_id),
        }
    }

    pub(crate) fn block_index(&self) -> Option<usize> {
        match self {
            Self::Source { .. } => None,
            Self::Rich { block_index, .. }
            | Self::Code { block_index, .. }
            | Self::TableCell { block_index, .. }
            | Self::Html { block_index, .. }
            | Self::Frontmatter { block_index, .. }
            | Self::MathBlock { block_index, .. }
            | Self::FootnoteDef { block_index, .. } => Some(*block_index),
        }
    }

    pub(crate) fn range(&self) -> Range<usize> {
        match self {
            Self::Source { range }
            | Self::Rich { range, .. }
            | Self::Code { range, .. }
            | Self::TableCell { range, .. }
            | Self::Html { range, .. }
            | Self::Frontmatter { range, .. }
            | Self::MathBlock { range, .. }
            | Self::FootnoteDef { range, .. } => range.clone(),
        }
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn fnv1a_mix(h: u64, val: u64) -> u64 {
    (h ^ val).wrapping_mul(FNV_PRIME)
}

#[inline]
fn match_sig_step(mut h: u64, loc: &MatchLocation) -> u64 {
    let (tag, r, c, range) = match loc {
        MatchLocation::Rich { range, .. } => (1u64, 0usize, 0usize, range),
        MatchLocation::Code { range, .. } => (2u64, 0usize, 0usize, range),
        MatchLocation::TableCell {
            row, col, range, ..
        } => (3u64, *row, *col, range),
        MatchLocation::Html { range, .. } => (4u64, 0usize, 0usize, range),
        MatchLocation::Frontmatter { range, .. } => (5u64, 0usize, 0usize, range),
        MatchLocation::MathBlock { range, .. } => (6u64, 0usize, 0usize, range),
        MatchLocation::FootnoteDef { range, .. } => (7u64, 0usize, 0usize, range),
        MatchLocation::Source { .. } => unreachable!(),
    };
    for val in [
        tag,
        r as u64,
        c as u64,
        range.start as u64,
        range.end as u64,
    ] {
        h = fnv1a_mix(h, val);
    }
    h
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BlockMatchIndex {
    range: Range<usize>,
    base_sig: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FindReplaceState {
    pub(crate) open: bool,
    pub(crate) replace_open: bool,
    pub(crate) query: TextEdit,
    pub(crate) replacement: TextEdit,
    pub(crate) case_sensitive: bool,
    pub(crate) whole_word: bool,
    pub(crate) use_regex: bool,
    pub(crate) regex_error: Option<String>,
    pub(crate) matches: Vec<MatchLocation>,
    block_index: HashMap<u64, BlockMatchIndex>,
    cached_query: Option<PreparedQuery>,
    #[cfg(test)]
    prepared_query_build_count: usize,
    pub(crate) current: usize,
    pub(crate) search_rev: u64,
}

impl FindReplaceState {
    pub(crate) fn has_matching_cached_query(&self) -> bool {
        self.cached_query.as_ref().is_some_and(|cached| {
            cached.matches_config(
                &self.query.text,
                self.case_sensitive,
                self.whole_word,
                self.use_regex,
            )
        })
    }

    pub(crate) fn ensure_prepared_query(&mut self) -> &PreparedQuery {
        let needs_rebuild = !self.has_matching_cached_query();
        if needs_rebuild {
            #[cfg(test)]
            {
                self.prepared_query_build_count += 1;
            }
            let prepared = PreparedQuery::new(
                &self.query.text,
                self.case_sensitive,
                self.whole_word,
                self.use_regex,
            );
            self.regex_error = prepared.regex_error().map(str::to_owned);
            self.cached_query = Some(prepared);
        }
        self.cached_query
            .as_ref()
            .expect("cached_query must be populated")
    }

    #[cfg(test)]
    pub(crate) fn prepared_query_build_count(&self) -> usize {
        self.prepared_query_build_count
    }

    #[cfg(test)]
    pub(crate) fn reset_prepared_query_build_count(&mut self) {
        self.prepared_query_build_count = 0;
    }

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

    pub(crate) fn set_matches(&mut self, matches: Vec<MatchLocation>) {
        self.current = if matches.is_empty() {
            0
        } else {
            self.current.min(matches.len() - 1)
        };
        self.block_index.clear();

        let mut active_run: Option<(u64, usize, u64)> = None;
        for (idx, loc) in matches.iter().enumerate() {
            let Some(block_id) = loc.block_id() else {
                if let Some((run_block_id, run_start, run_sig)) = active_run.take() {
                    let prev = self.block_index.insert(
                        run_block_id,
                        BlockMatchIndex {
                            range: run_start..idx,
                            base_sig: run_sig,
                        },
                    );
                    debug_assert!(
                        prev.is_none(),
                        "non-contiguous block_id {run_block_id} in FindReplaceState::set_matches"
                    );
                }
                continue;
            };

            let run = match active_run {
                Some((run_block_id, run_start, run_sig)) if run_block_id == block_id => {
                    (run_block_id, run_start, run_sig)
                }
                Some((run_block_id, run_start, run_sig)) => {
                    let prev = self.block_index.insert(
                        run_block_id,
                        BlockMatchIndex {
                            range: run_start..idx,
                            base_sig: run_sig,
                        },
                    );
                    debug_assert!(
                        prev.is_none(),
                        "non-contiguous block_id {run_block_id} in FindReplaceState::set_matches"
                    );
                    (block_id, idx, FNV_OFFSET_BASIS)
                }
                None => (block_id, idx, FNV_OFFSET_BASIS),
            };

            let h = match_sig_step(run.2, loc);
            active_run = Some((run.0, run.1, h));
        }

        if let Some((run_block_id, run_start, run_sig)) = active_run {
            let prev = self.block_index.insert(
                run_block_id,
                BlockMatchIndex {
                    range: run_start..matches.len(),
                    base_sig: run_sig,
                },
            );
            debug_assert!(
                prev.is_none(),
                "non-contiguous block_id {run_block_id} in FindReplaceState::set_matches"
            );
        }

        self.matches = matches;
    }

    pub(crate) fn splice_block_matches(
        &mut self,
        block_id: u64,
        block_index: usize,
        block_matches: Vec<MatchLocation>,
    ) {
        let start = self
            .matches
            .partition_point(|m| m.block_index().is_some_and(|bi| bi < block_index));
        let end = self
            .matches
            .partition_point(|m| m.block_index().is_some_and(|bi| bi <= block_index));
        let old_len = end - start;
        let new_len = block_matches.len();

        let base_sig = if new_len > 0 {
            let mut h = FNV_OFFSET_BASIS;
            for loc in &block_matches {
                debug_assert_eq!(loc.block_id(), Some(block_id));
                debug_assert_eq!(loc.block_index(), Some(block_index));
                h = match_sig_step(h, loc);
            }
            Some(h)
        } else {
            None
        };

        self.matches.splice(start..end, block_matches);

        if new_len != old_len {
            let delta = new_len as isize - old_len as isize;
            for entry in self.block_index.values_mut() {
                if entry.range.start >= end {
                    entry.range.start = (entry.range.start as isize + delta) as usize;
                    entry.range.end = (entry.range.end as isize + delta) as usize;
                }
            }
        }

        if let Some(base_sig) = base_sig {
            self.block_index.insert(
                block_id,
                BlockMatchIndex {
                    range: start..start + new_len,
                    base_sig,
                },
            );
        } else {
            self.block_index.remove(&block_id);
        }

        self.current = if self.matches.is_empty() {
            0
        } else {
            self.current.min(self.matches.len() - 1)
        };
    }

    pub(crate) fn splice_source_matches(
        &mut self,
        window_start: usize,
        old_window_end: usize,
        delta: isize,
        window_matches: Vec<Range<usize>>,
    ) {
        let start_idx = self.matches.partition_point(|m| match m {
            MatchLocation::Source { range } => range.start < window_start,
            _ => false,
        });
        let end_idx = self.matches.partition_point(|m| match m {
            MatchLocation::Source { range } => range.start < old_window_end,
            _ => false,
        });
        let new_count = window_matches.len();
        let replacement = window_matches.into_iter().map(|r| MatchLocation::Source {
            range: (r.start + window_start)..(r.end + window_start),
        });
        self.matches.splice(start_idx..end_idx, replacement);

        if delta != 0 {
            for loc in &mut self.matches[start_idx + new_count..] {
                if let MatchLocation::Source { range } = loc {
                    range.start = range
                        .start
                        .checked_add_signed(delta)
                        .expect("source match start offset overflow");
                    range.end = range
                        .end
                        .checked_add_signed(delta)
                        .expect("source match end offset overflow");
                }
            }
        }

        self.current = if self.matches.is_empty() {
            0
        } else {
            self.current.min(self.matches.len() - 1)
        };
    }

    pub(crate) fn clear_matches(&mut self) {
        self.matches.clear();
        self.block_index.clear();
        self.cached_query = None;
        self.current = 0;
    }

    pub(crate) fn block_find_sig(&self, block_id: u64) -> u64 {
        if !self.open || self.matches.is_empty() {
            return 0;
        }
        let Some(entry) = self.block_index.get(&block_id) else {
            return 0;
        };
        let mut h = entry.base_sig;
        if entry.range.contains(&self.current) {
            let rel = (self.current - entry.range.start) as u64;
            h = fnv1a_mix(h, 1);
            h = fnv1a_mix(h, rel);
        } else {
            h = fnv1a_mix(h, 0);
        }
        if h == 0 { 1 } else { h }
    }

    pub(crate) fn rich_or_code_ranges_for(&self, block_id: u64) -> Vec<(usize, usize, bool)> {
        if !self.open || self.matches.is_empty() {
            return Vec::new();
        }
        let Some(entry) = self.block_index.get(&block_id) else {
            return Vec::new();
        };
        let base = entry.range.start;
        self.matches[entry.range.clone()]
            .iter()
            .enumerate()
            .filter_map(|(offset, loc)| match loc {
                MatchLocation::Rich { range, .. }
                | MatchLocation::Code { range, .. }
                | MatchLocation::Frontmatter { range, .. }
                | MatchLocation::MathBlock { range, .. }
                | MatchLocation::FootnoteDef { range, .. } => {
                    Some((range.start, range.end, base + offset == self.current))
                }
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
        let Some(entry) = self.block_index.get(&block_id) else {
            return Vec::new();
        };
        let base = entry.range.start;
        self.matches[entry.range.clone()]
            .iter()
            .enumerate()
            .filter_map(|(offset, loc)| match loc {
                MatchLocation::TableCell {
                    row, col, range, ..
                } => Some((
                    *row,
                    *col,
                    range.start,
                    range.end,
                    base + offset == self.current,
                )),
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

fn build_kmp_lps<T: PartialEq>(pattern: &[T]) -> Vec<usize> {
    let mut lps = vec![0usize; pattern.len()];
    let mut len = 0usize;
    let mut i = 1usize;
    while i < pattern.len() {
        if pattern[i] == pattern[len] {
            len += 1;
            lps[i] = len;
            i += 1;
        } else if len > 0 {
            len = lps[len - 1];
        } else {
            lps[i] = 0;
            i += 1;
        }
    }
    lps
}

/// Returns `true` for characters that are invariant under `char::to_lowercase()`
/// and never appear in the `to_lowercase()` output of any other Unicode scalar value.
#[inline]
fn is_caseless_unique_char(ch: char) -> bool {
    (ch.is_ascii() && !ch.is_ascii_alphabetic()) || ('\u{3000}'..='\u{9FFF}').contains(&ch)
}

#[inline]
fn contains_html_entity(raw: &str) -> bool {
    raw.find('&').is_some_and(|i| raw[i + 1..].contains(';'))
}

#[inline]
fn contains_html_br_tag(raw: &str) -> bool {
    raw.as_bytes().windows(3).any(|w| {
        w[0] == b'<' && w[1].eq_ignore_ascii_case(&b'b') && w[2].eq_ignore_ascii_case(&b'r')
    })
}

#[inline]
fn contains_inline_formatting_byte(raw: &str) -> bool {
    raw.bytes()
        .any(|b| matches!(b, b'*' | b'_' | b'`' | b'[' | b'~' | b'\\'))
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedQuery {
    query: String,
    query_lower: String,
    query_chars: Vec<char>,
    lps: Vec<usize>,
    query_is_ascii: bool,
    caseless_exact_fast_path: bool,
    ascii_byte_fast_path: bool,
    is_single_char: bool,
    has_newline: bool,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
    regex: Option<regex::Regex>,
    regex_error: Option<String>,
}

impl PreparedQuery {
    pub(crate) fn new(
        query: &str,
        case_sensitive: bool,
        whole_word: bool,
        use_regex: bool,
    ) -> Self {
        if use_regex {
            let (regex, regex_error) = if query.is_empty() {
                (None, None)
            } else {
                match regex::RegexBuilder::new(query)
                    .case_insensitive(!case_sensitive)
                    .build()
                {
                    Ok(re) => (Some(re), None),
                    Err(err) => (None, Some(err.to_string())),
                }
            };
            return Self {
                query: query.to_owned(),
                query_lower: String::new(),
                query_chars: Vec::new(),
                lps: Vec::new(),
                query_is_ascii: false,
                caseless_exact_fast_path: false,
                ascii_byte_fast_path: false,
                is_single_char: false,
                has_newline: false,
                case_sensitive,
                whole_word,
                use_regex: true,
                regex,
                regex_error,
            };
        }
        let query_is_ascii = query.is_ascii();
        let has_newline = query.contains('\n');
        let caseless_exact_fast_path =
            !case_sensitive && !query.is_empty() && query.chars().all(is_caseless_unique_char);
        let (query_lower, query_chars, lps, ascii_byte_fast_path) =
            if case_sensitive || query.is_empty() {
                (String::new(), Vec::new(), Vec::new(), false)
            } else if caseless_exact_fast_path {
                // Every character in `query` is strictly caseless and never produced by
                // folding any other Unicode scalar value, so exact UTF-8 matching is identical
                // to Unicode case-insensitive matching.
                (String::new(), Vec::new(), Vec::new(), false)
            } else if query_is_ascii {
                let lower = query.to_ascii_lowercase();
                // UTF-8 guarantees ASCII bytes never appear inside multi-byte sequences,
                // and U+212A (KELVIN SIGN) is the only non-ASCII char whose `to_lowercase()`
                // produces an all-ASCII expansion ('k').
                let fast_path = !lower.contains('k');
                let lps = build_kmp_lps(lower.as_bytes());
                let chars = if fast_path {
                    Vec::new()
                } else {
                    lower.chars().collect()
                };
                (lower, chars, lps, fast_path)
            } else {
                let lower = query.to_lowercase();
                let chars: Vec<char> = lower.chars().collect();
                let lps = build_kmp_lps(&chars);
                (lower, chars, lps, false)
            };
        let is_single_char = if case_sensitive || caseless_exact_fast_path {
            if query_is_ascii {
                query.len() == 1
            } else {
                query.chars().count() == 1
            }
        } else if ascii_byte_fast_path {
            query_lower.len() == 1
        } else {
            query_chars.len() == 1
        };
        Self {
            query: query.to_owned(),
            query_lower,
            query_chars,
            lps,
            query_is_ascii,
            caseless_exact_fast_path,
            ascii_byte_fast_path,
            is_single_char,
            has_newline,
            case_sensitive,
            whole_word,
            use_regex: false,
            regex: None,
            regex_error: None,
        }
    }

    pub(crate) fn has_newline(&self) -> bool {
        self.has_newline
    }

    pub(crate) fn matches_config(
        &self,
        query: &str,
        case_sensitive: bool,
        whole_word: bool,
        use_regex: bool,
    ) -> bool {
        self.case_sensitive == case_sensitive
            && self.whole_word == whole_word
            && self.use_regex == use_regex
            && self.query == query
    }

    pub(crate) fn regex_error(&self) -> Option<&str> {
        self.regex_error.as_deref()
    }

    pub(crate) fn is_empty(&self) -> bool {
        if self.use_regex {
            return self.regex.is_none();
        }
        self.query.is_empty()
            || (!self.case_sensitive
                && !self.caseless_exact_fast_path
                && self.query_lower.is_empty())
    }

    pub(crate) fn expand_replacement(
        &self,
        haystack: &str,
        range: Range<usize>,
        replacement: &str,
    ) -> String {
        let Some(re) = &self.regex else {
            return replacement.to_owned();
        };
        if range.start > range.end
            || range.end > haystack.len()
            || !haystack.is_char_boundary(range.start)
            || !haystack.is_char_boundary(range.end)
        {
            return replacement.to_owned();
        }
        let caps = re
            .captures_at(haystack, range.start)
            .filter(|c| c.get(0).is_some_and(|m| m.range() == range))
            .or_else(|| re.captures(&haystack[range]));
        let Some(caps) = caps else {
            return replacement.to_owned();
        };
        let mut out = String::new();
        caps.expand(replacement, &mut out);
        out
    }

    fn scan_ascii_bytes(
        &self,
        haystack: &str,
        mut on_match: impl FnMut(usize, usize) -> bool,
    ) -> bool {
        let hay_bytes = haystack.as_bytes();
        let q_bytes = self.query_lower.as_bytes();
        let q_len = q_bytes.len();
        if hay_bytes.len() < q_len {
            return false;
        }
        let lps = &self.lps;
        let first = q_bytes[0];
        let mut matched = 0usize;
        let mut i = 0usize;
        while i < hay_bytes.len() {
            if matched == 0 {
                while i < hay_bytes.len() && hay_bytes[i].to_ascii_lowercase() != first {
                    i += 1;
                }
                if i == hay_bytes.len() {
                    break;
                }
                if q_len == 1 {
                    if on_match(i, i + 1) {
                        return true;
                    }
                    matched = 0;
                } else {
                    matched = 1;
                }
                i += 1;
                continue;
            }
            let b = hay_bytes[i].to_ascii_lowercase();
            while matched > 0 && b != q_bytes[matched] {
                matched = lps[matched - 1];
            }
            if b == q_bytes[matched] {
                matched += 1;
                if matched == q_len {
                    let e = i + 1;
                    let s = e - q_len;
                    if on_match(s, e) {
                        return true;
                    }
                    matched = 0;
                }
            }
            i += 1;
        }
        false
    }

    fn scan_unicode_case_insensitive(
        &self,
        haystack: &str,
        mut on_match: impl FnMut(usize, usize) -> bool,
    ) -> bool {
        const STACK_RING_CAP: usize = 64;
        let pattern = &self.query_chars;
        let m = pattern.len();
        debug_assert!(m > 0);
        let lps = &self.lps;
        let first = pattern[0];

        let mut stack_ring = [None; STACK_RING_CAP];
        let mut heap_ring = if m > STACK_RING_CAP {
            vec![None; m]
        } else {
            Vec::new()
        };
        let start_ring: &mut [Option<usize>] = if m <= STACK_RING_CAP {
            &mut stack_ring[..m]
        } else {
            &mut heap_ring[..m]
        };

        let mut ring_idx = 0usize;
        let mut matched = 0usize;

        macro_rules! feed_char {
            ($lc:expr, $is_first:expr, $is_last:expr, $orig_start:expr, $orig_end:expr) => {{
                let lc: char = $lc;
                if matched == 0 {
                    if lc == first {
                        start_ring[ring_idx] = if $is_first { Some($orig_start) } else { None };
                        ring_idx += 1;
                        if ring_idx == m {
                            ring_idx = 0;
                        }
                        if m == 1 {
                            if $is_last {
                                if let Some(orig_s) = start_ring[ring_idx] {
                                    if on_match(orig_s, $orig_end) {
                                        return true;
                                    }
                                }
                            }
                            matched = 0;
                        } else {
                            matched = 1;
                        }
                    }
                } else {
                    start_ring[ring_idx] = if $is_first { Some($orig_start) } else { None };
                    ring_idx += 1;
                    if ring_idx == m {
                        ring_idx = 0;
                    }
                    while matched > 0 && lc != pattern[matched] {
                        matched = lps[matched - 1];
                    }
                    if lc == pattern[matched] {
                        matched += 1;
                        if matched == m {
                            if $is_last {
                                if let Some(orig_s) = start_ring[ring_idx] {
                                    if on_match(orig_s, $orig_end) {
                                        return true;
                                    }
                                    matched = 0;
                                } else {
                                    matched = lps[matched - 1];
                                }
                            } else {
                                matched = lps[matched - 1];
                            }
                        }
                    }
                }
            }};
        }

        for (orig_start, ch) in haystack.char_indices() {
            if ch.is_ascii() {
                let lc = ch.to_ascii_lowercase();
                if matched == 0 && lc != first {
                    continue;
                }
                feed_char!(lc, true, true, orig_start, orig_start + 1);
            } else if ('\u{3000}'..='\u{9FFF}').contains(&ch) {
                if matched == 0 && ch != first {
                    continue;
                }
                // CJK symbols, kana, hangul jamo, and unified ideographs are caseless
                // and always encode to 3 UTF-8 bytes.
                feed_char!(ch, true, true, orig_start, orig_start + 3);
            } else {
                let orig_end = orig_start + ch.len_utf8();
                let mut lower = ch.to_lowercase();
                let mut is_first = true;
                while let Some(lc) = lower.next() {
                    let is_last = lower.len() == 0;
                    feed_char!(lc, is_first, is_last, orig_start, orig_end);
                    is_first = false;
                }
            }
        }
        false
    }

    pub(crate) fn find_matches(&self, haystack: &str) -> Vec<Range<usize>> {
        if self.is_empty() || haystack.is_empty() {
            return Vec::new();
        }

        if let Some(re) = &self.regex {
            let mut matches = Vec::new();
            for m in re.find_iter(haystack) {
                let s = m.start();
                let e = m.end();
                if s == e {
                    continue;
                }
                if !self.whole_word || passes_whole_word(haystack, s, e) {
                    matches.push(s..e);
                }
            }
            return matches;
        }

        let mut matches = Vec::new();
        if self.case_sensitive || self.caseless_exact_fast_path {
            for (s, part) in haystack.match_indices(&self.query) {
                let e = s + part.len();
                if !self.whole_word || passes_whole_word(haystack, s, e) {
                    matches.push(s..e);
                }
            }
            return matches;
        }

        if self.ascii_byte_fast_path || (self.query_is_ascii && haystack.is_ascii()) {
            self.scan_ascii_bytes(haystack, |s, e| {
                if !self.whole_word || passes_whole_word(haystack, s, e) {
                    matches.push(s..e);
                }
                false
            });
            return matches;
        }

        self.scan_unicode_case_insensitive(haystack, |orig_s, orig_e| {
            if !self.whole_word || passes_whole_word(haystack, orig_s, orig_e) {
                matches.push(orig_s..orig_e);
            }
            false
        });
        matches
    }

    pub(crate) fn contains_match(&self, haystack: &str) -> bool {
        if self.is_empty() || haystack.is_empty() {
            return false;
        }

        if let Some(re) = &self.regex {
            return re.find_iter(haystack).any(|m| m.start() < m.end());
        }

        if self.case_sensitive || self.caseless_exact_fast_path {
            return haystack.contains(&self.query);
        }

        if self.ascii_byte_fast_path || (self.query_is_ascii && haystack.is_ascii()) {
            return self.scan_ascii_bytes(haystack, |_, _| true);
        }

        self.scan_unicode_case_insensitive(haystack, |_, _| true)
    }

    fn contains_ordered_subsequence(&self, haystack: &str) -> bool {
        if self.is_empty() || haystack.is_empty() {
            return false;
        }

        if self.case_sensitive || self.caseless_exact_fast_path {
            if self.query_is_ascii {
                let q_bytes = self.query.as_bytes();
                let mut matched = 0usize;
                for &b in haystack.as_bytes() {
                    if b == q_bytes[matched] {
                        matched += 1;
                        if matched == q_bytes.len() {
                            return true;
                        }
                    }
                }
                return false;
            }
            let mut q_chars = self.query.chars();
            let Some(mut target) = q_chars.next() else {
                return false;
            };
            for ch in haystack.chars() {
                if ch == target {
                    match q_chars.next() {
                        Some(next) => target = next,
                        None => return true,
                    }
                }
            }
            return false;
        }

        if self.ascii_byte_fast_path || (self.query_is_ascii && haystack.is_ascii()) {
            let q_bytes = self.query_lower.as_bytes();
            let mut matched = 0usize;
            for &b in haystack.as_bytes() {
                if b.to_ascii_lowercase() == q_bytes[matched] {
                    matched += 1;
                    if matched == q_bytes.len() {
                        return true;
                    }
                }
            }
            return false;
        }

        let pattern = &self.query_chars;
        let mut matched = 0usize;
        for ch in haystack.chars() {
            if ch.is_ascii() {
                if ch.to_ascii_lowercase() == pattern[matched] {
                    matched += 1;
                    if matched == pattern.len() {
                        return true;
                    }
                }
            } else if ('\u{3000}'..='\u{9FFF}').contains(&ch) {
                if ch == pattern[matched] {
                    matched += 1;
                    if matched == pattern.len() {
                        return true;
                    }
                }
            } else {
                for lc in ch.to_lowercase() {
                    if lc == pattern[matched] {
                        matched += 1;
                        if matched == pattern.len() {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    pub(crate) fn raw_slice_might_match(&self, raw: &str, allow_inline_fallback: bool) -> bool {
        if self.is_empty() {
            return false;
        }
        if self.use_regex {
            return true;
        }
        if self.contains_match(raw) {
            return true;
        }
        if !allow_inline_fallback {
            return false;
        }
        if contains_html_entity(raw)
            || raw.contains("![")
            || (self.has_newline && contains_html_br_tag(raw))
        {
            return true;
        }
        if self.is_single_char {
            return false;
        }
        if contains_inline_formatting_byte(raw) {
            return self.contains_ordered_subsequence(raw);
        }
        false
    }
}

#[cfg(test)]
fn find_matches_in_str(
    haystack: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<Range<usize>> {
    PreparedQuery::new(query, case_sensitive, whole_word, false).find_matches(haystack)
}

#[cfg(test)]
fn raw_slice_might_match(
    raw: &str,
    query: &str,
    case_sensitive: bool,
    allow_inline_fallback: bool,
) -> bool {
    PreparedQuery::new(query, case_sensitive, false, false)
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
    let scaled_glyph = k.text_size(glyph_size).min(24.0);
    let btn_size = (24.0 + (scaled_glyph - glyph_size).max(0.0)).round();
    let mut btn = row()
        .key(key)
        .help(label)
        .min_w(btn_size)
        .min_h(btn_size)
        .center()
        .radius(6.0)
        .child(icon(glyph, scaled_glyph).color(fg).a11y_hidden());
    if enabled {
        btn = btn.hover(c.hover).press(c.pressed);
    }
    crate::ui::accessible_button(btn, label, enabled, k, on_press)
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
    let min_size = crate::ui::MIN_TARGET_SIZE;
    let mut btn = crate::ui::hit_target(content)
        .key(key)
        .help(label)
        .min_w(min_size)
        .min_h(min_size)
        .px(4.0)
        .py(2.0)
        .radius(5.0)
        .hover(c.hover)
        .press(c.pressed);
    if active {
        btn = btn.fill(active_bg).border(1.0, active_border);
    }
    crate::ui::accessible_toggle_button(btn, label, active, true, k, on_press)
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
        .help(tooltip)
        .min_h(k.text_size(24.0).round())
        .px(8.0)
        .py(3.0)
        .center()
        .radius(6.0)
        .fill(fill)
        .child(text(label).font(k.ty.small_medium).color(ink).a11y_hidden());
    if enabled {
        btn = btn.hover(c.hover).press(c.pressed);
    }
    crate::ui::accessible_button(btn, tooltip, enabled, k, on_press)
}

pub(crate) fn find_replace_bar(
    document: &OpenDocument,
    pane_w: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let fr = &document.find_replace;
    let t = strings(lang);
    let c = &k.c;
    let hairline = crate::ui::control_border(k);
    let input_bg = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.04 });
    let find_border = if fr.regex_error.is_some() {
        c.danger.fg
    } else if fr.query.focused {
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
    let toggle_replace_btn = crate::ui::with_expanded_state(
        bar_icon_button(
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
        ),
        fr.replace_open,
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
            .font(k.text(TextStyle::new(11.0, 600.0).lh(13.0)))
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
        icon(&WHOLE_WORD_ICON, k.text_size(14.0).min(18.0))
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

    let regex_btn = option_toggle_button(
        "find-regex-toggle",
        t.use_regex,
        fr.use_regex,
        text(".*")
            .font(k.text(TextStyle::new(11.0, 600.0).lh(13.0)))
            .color(if fr.use_regex {
                c.text_base
            } else {
                c.text_muted
            })
            .a11y_hidden(),
        k,
        |s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.find_replace.use_regex = !doc.find_replace.use_regex;
                doc.refresh_find_matches();
                doc.scroll_to_current_find_match(tx);
            }
        },
    );

    let row_min_h = k.text_size(28.0).round();
    let toggle_spacer_w = (24.0 + (k.text_size(14.0).min(24.0) - 14.0).max(0.0)).round();
    let count_min_w = k.text_size(38.0).min(44.0).round();
    let max_bar_w = (pane_w - 54.0 - 12.0).max(0.0);
    let base_shell_w = (244.0 * k.text_scale().clamp(1.0, 1.25)).round();
    let find_chrome_w = toggle_spacer_w * 4.0 + count_min_w + 20.0 + 18.0;
    let replace_chrome_w = toggle_spacer_w + k.text_size(98.0).round() + 12.0 + 18.0;
    let row_chrome_w = if fr.replace_open {
        find_chrome_w.max(replace_chrome_w)
    } else {
        find_chrome_w
    };
    let available_shell_w = (max_bar_w - row_chrome_w).max(0.0);
    let shell_w = base_shell_w.min(available_shell_w);

    let find_shell = row()
        .w(shell_w)
        .min_h(row_min_h)
        .pl(8.0)
        .pr(3.0)
        .py(2.0)
        .gap(3.0)
        .center_y()
        .radius(6.0)
        .fill(input_bg)
        .border(1.0, find_border)
        .child(find_input)
        .child(case_btn)
        .child(word_btn)
        .child(regex_btn);

    let mut count_row = row()
        .key("find-count")
        .min_w(count_min_w)
        .px(4.0)
        .center()
        .child(text(count_text).font(k.ty.small_medium).color(count_color));
    if has_query {
        let current = if has_matches { fr.current + 1 } else { 0 };
        count_row = count_row.label(crate::i18n::find_match_status(lang, current, match_count));
    }
    let count_label = crate::ui::status_region(count_row);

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
        .min_h(row_min_h)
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
            .w(shell_w)
            .min_h(row_min_h)
            .px(8.0)
            .py(2.0)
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
            .min_h(row_min_h)
            .gap(4.0)
            .center_y()
            .child(el().w(toggle_spacer_w).h(1.0))
            .child(replace_shell)
            .child(replace_one_btn)
            .child(replace_all_btn);

        card_col = card_col.child(replace_row);
    }

    let card = col()
        .key("find-replace-bar")
        .pin(None, Some(10.0), Some(54.0), None)
        .max_w(max_bar_w)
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
    fn raw_slice_prefilter_is_query_aware_and_handles_synthesizing_constructs() {
        // Split inline formatting matches
        assert!(raw_slice_might_match("**foo**bar", "foobar", false, true));
        assert!(raw_slice_might_match("**foo**bar", "foobar", true, true));
        assert!(raw_slice_might_match("**Foo**bar", "foobar", false, true));
        assert!(!raw_slice_might_match("**Foo**bar", "foobar", true, true));
        assert!(raw_slice_might_match("`foo`bar", "foobar", false, true));
        assert!(raw_slice_might_match("_foo_bar", "foobar", false, true));
        assert!(raw_slice_might_match("~~foo~~bar", "foobar", false, true));
        assert!(raw_slice_might_match(
            "[foo](https://example.com)bar",
            "foobar",
            false,
            true
        ));

        // Backslash escapes
        assert!(raw_slice_might_match(r"foo\*bar", "foo*bar", false, true));
        assert!(raw_slice_might_match(r"foo\*bar", "foo*bar", true, true));
        assert!(!raw_slice_might_match(r"foo\*bar", "xyz", false, true));

        // HTML entities
        assert!(raw_slice_might_match("&copy; 2026", "©", false, true));
        assert!(raw_slice_might_match("&#65;BC", "ABC", true, true));
        assert!(!raw_slice_might_match("foo & bar", "zzz", false, true));

        // Reference images (synthesized URL from link reference definitions)
        assert!(raw_slice_might_match(
            "![alt][img]",
            "https://example.com/logo.png",
            false,
            true
        ));

        // <br> tags only synthesize newlines
        assert!(raw_slice_might_match(
            "line1<br>line2",
            "line1\nline2",
            false,
            true
        ));
        assert!(raw_slice_might_match(
            "line1<BR />line2",
            "line1\nline2",
            false,
            true
        ));
        assert!(!raw_slice_might_match("line1<br>line2", "zzz", false, true));

        // Single-character queries without text-synthesizing constructs
        assert!(!raw_slice_might_match("**foo**bar", "z", false, true));
        assert!(raw_slice_might_match("**foo**bar", "f", false, true));
        assert!(raw_slice_might_match("**foo**bar", "F", false, true));
        assert!(!raw_slice_might_match("**foo**bar", "F", true, true));

        // Unicode case folding and CJK split across delimiters
        assert!(raw_slice_might_match("**K**elvin", "kelvin", false, true));
        assert!(raw_slice_might_match("**k**elvin", "Kelvin", false, true));
        assert!(raw_slice_might_match(
            "**搜索**测试",
            "搜索测试",
            false,
            true
        ));
        assert!(!raw_slice_might_match(
            "**搜索**测试",
            "不存在",
            false,
            true
        ));
        assert!(raw_slice_might_match("**i**\u{0307}", "İ", false, true));

        // Non-matching queries on formatted paragraphs and tables return false
        let formatted_para = "Paragraph with **bold**, *italic*, `code`, ~~strike~~, and [link](https://example.com).";
        assert!(!raw_slice_might_match(
            formatted_para,
            "nonexistent",
            false,
            true
        ));
        assert!(!raw_slice_might_match("**bar**foo", "foobar", false, true));

        let formatted_table =
            "| **Col1** | `Col2` |\n| --- | --- |\n| *val1* | [val2](https://example.com) |";
        assert!(!raw_slice_might_match(formatted_table, "zzz", false, true));
        assert!(raw_slice_might_match(formatted_table, "Col1", false, true));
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
                    let prepared = PreparedQuery::new(query, case_sensitive, whole_word, false);
                    let expected = find_matches_in_str(haystack, query, case_sensitive, whole_word);
                    assert_eq!(
                        prepared.find_matches(haystack),
                        expected,
                        "mismatch for haystack={haystack:?} query={query:?} cs={case_sensitive} ww={whole_word}"
                    );
                }
                let prepared_prefilter = PreparedQuery::new(query, case_sensitive, false, false);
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

    #[test]
    fn splice_block_matches_keeps_block_index_in_sync_with_set_matches() {
        let assert_matches_rebuilt = |fr: &FindReplaceState, all_blocks: &[u64]| {
            let mut rebuilt = FindReplaceState {
                open: fr.open,
                current: fr.current,
                ..Default::default()
            };
            rebuilt.set_matches(fr.matches.clone());
            assert_eq!(fr.current, rebuilt.current);
            for &bid in all_blocks {
                assert_eq!(
                    fr.block_find_sig(bid),
                    rebuilt.block_find_sig(bid),
                    "block_find_sig mismatch for block {bid}"
                );
                assert_eq!(
                    fr.rich_or_code_ranges_for(bid),
                    rebuilt.rich_or_code_ranges_for(bid),
                    "rich_or_code_ranges_for mismatch for block {bid}"
                );
                assert_eq!(
                    fr.table_ranges_for(bid),
                    rebuilt.table_ranges_for(bid),
                    "table_ranges_for mismatch for block {bid}"
                );
            }
        };

        let all_blocks = [10u64, 20, 30, 40];
        let mut fr = FindReplaceState {
            open: true,
            ..Default::default()
        };
        fr.set_matches(vec![
            MatchLocation::Rich {
                block_id: 10,
                block_index: 0,
                range: 0..3,
            },
            MatchLocation::Code {
                block_id: 30,
                block_index: 2,
                range: 4..7,
            },
            MatchLocation::TableCell {
                block_id: 40,
                block_index: 3,
                row: 0,
                col: 1,
                range: 2..5,
            },
        ]);
        fr.current = 2;

        // Insert matches into a previously empty middle block (0 -> 2 matches).
        fr.splice_block_matches(
            20,
            1,
            vec![
                MatchLocation::Rich {
                    block_id: 20,
                    block_index: 1,
                    range: 1..4,
                },
                MatchLocation::Rich {
                    block_id: 20,
                    block_index: 1,
                    range: 9..12,
                },
            ],
        );
        assert_matches_rebuilt(&fr, &all_blocks);

        // Replace with same count (2 -> 2 matches, updated ranges).
        fr.splice_block_matches(
            20,
            1,
            vec![
                MatchLocation::Rich {
                    block_id: 20,
                    block_index: 1,
                    range: 2..5,
                },
                MatchLocation::Rich {
                    block_id: 20,
                    block_index: 1,
                    range: 10..13,
                },
            ],
        );
        assert_matches_rebuilt(&fr, &all_blocks);

        // Remove all matches from block 20 (2 -> 0 matches).
        fr.splice_block_matches(20, 1, Vec::new());
        assert_matches_rebuilt(&fr, &all_blocks);

        // Remove all matches from remaining blocks.
        fr.splice_block_matches(10, 0, Vec::new());
        fr.splice_block_matches(30, 2, Vec::new());
        fr.splice_block_matches(40, 3, Vec::new());
        assert!(fr.matches.is_empty());
        assert_eq!(fr.current, 0);
        assert_matches_rebuilt(&fr, &all_blocks);
    }

    fn brute_force_rich_or_code_ranges(
        fr: &FindReplaceState,
        block_id: u64,
    ) -> Vec<(usize, usize, bool)> {
        if !fr.open || fr.matches.is_empty() {
            return Vec::new();
        }
        fr.matches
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
                } if *bid == block_id => Some((range.start, range.end, idx == fr.current)),
                _ => None,
            })
            .collect()
    }

    fn brute_force_table_ranges(
        fr: &FindReplaceState,
        block_id: u64,
    ) -> Vec<(usize, usize, usize, usize, bool)> {
        if !fr.open || fr.matches.is_empty() {
            return Vec::new();
        }
        fr.matches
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
                    Some((*row, *col, range.start, range.end, idx == fr.current))
                }
                _ => None,
            })
            .collect()
    }

    fn brute_force_block_find_sig(fr: &FindReplaceState, block_id: u64) -> u64 {
        if !fr.open || fr.matches.is_empty() {
            return 0;
        }
        let mut h = FNV_OFFSET_BASIS;
        let mut any = false;
        for (idx, loc) in fr.matches.iter().enumerate() {
            if loc.block_id() != Some(block_id) {
                continue;
            }
            any = true;
            let active = idx == fr.current;
            let (tag, r, c, range) = match loc {
                MatchLocation::Rich { range, .. } => (1u64, 0usize, 0usize, range),
                MatchLocation::Code { range, .. } => (2u64, 0usize, 0usize, range),
                MatchLocation::TableCell {
                    row, col, range, ..
                } => (3u64, *row, *col, range),
                MatchLocation::Html { range, .. } => (4u64, 0usize, 0usize, range),
                MatchLocation::Frontmatter { range, .. } => (5u64, 0usize, 0usize, range),
                MatchLocation::MathBlock { range, .. } => (6u64, 0usize, 0usize, range),
                MatchLocation::FootnoteDef { range, .. } => (7u64, 0usize, 0usize, range),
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
                h = fnv1a_mix(h, val);
            }
        }
        if any { h } else { 0 }
    }

    #[test]
    fn block_index_matches_brute_force_and_invalidates_only_active_blocks() {
        let matches = vec![
            MatchLocation::Rich {
                block_id: 10,
                block_index: 0,
                range: 0..3,
            },
            MatchLocation::Rich {
                block_id: 10,
                block_index: 0,
                range: 8..11,
            },
            MatchLocation::Code {
                block_id: 20,
                block_index: 1,
                range: 4..7,
            },
            MatchLocation::TableCell {
                block_id: 30,
                block_index: 2,
                row: 0,
                col: 1,
                range: 1..4,
            },
            MatchLocation::TableCell {
                block_id: 30,
                block_index: 2,
                row: 2,
                col: 0,
                range: 5..8,
            },
            MatchLocation::Html {
                block_id: 40,
                block_index: 3,
                range: 2..5,
            },
        ];
        let all_blocks = [10u64, 20, 30, 40, 50, 99];

        let mut fr = FindReplaceState {
            open: true,
            ..Default::default()
        };
        fr.set_matches(matches);

        let mut prev_sigs: Option<(u64, Vec<(u64, u64)>)> = None;
        for cur in 0..fr.matches.len() {
            fr.current = cur;
            let active_bid = fr.matches[cur].block_id().unwrap();
            let mut cur_sigs = Vec::new();
            for &bid in &all_blocks {
                let sig = fr.block_find_sig(bid);
                let bf_sig = brute_force_block_find_sig(&fr, bid);
                assert_eq!(sig == 0, bf_sig == 0, "zero-ness mismatch for block {bid}");
                assert_eq!(
                    fr.rich_or_code_ranges_for(bid),
                    brute_force_rich_or_code_ranges(&fr, bid),
                    "rich/code ranges mismatch for block {bid} at current={cur}"
                );
                assert_eq!(
                    fr.table_ranges_for(bid),
                    brute_force_table_ranges(&fr, bid),
                    "table ranges mismatch for block {bid} at current={cur}"
                );
                cur_sigs.push((bid, sig));
            }

            // Empty blocks always stay 0.
            assert_eq!(fr.block_find_sig(50), 0);
            assert_eq!(fr.block_find_sig(99), 0);

            // Stepping `current` only changes signatures for the old and new active blocks.
            if let Some((prev_bid, prev_map)) = &prev_sigs {
                for (&(bid, prev_sig), &(_, new_sig)) in prev_map.iter().zip(cur_sigs.iter()) {
                    if bid == *prev_bid || bid == active_bid {
                        assert_ne!(
                            prev_sig, new_sig,
                            "active block {bid} sig must change when current moves to {cur}"
                        );
                    } else {
                        assert_eq!(
                            prev_sig, new_sig,
                            "unrelated block {bid} sig must not change when current moves to {cur}"
                        );
                    }
                }
            }
            prev_sigs = Some((active_bid, cur_sigs));
        }

        // Toggling `open` off zeros signatures and empties range queries.
        fr.open = false;
        for &bid in &all_blocks {
            assert_eq!(fr.block_find_sig(bid), 0);
            assert!(fr.rich_or_code_ranges_for(bid).is_empty());
            assert!(fr.table_ranges_for(bid).is_empty());
            assert!(!fr.html_is_active_match(bid));
        }

        // Re-opening restores signatures, and `clear_matches` clears the index.
        fr.open = true;
        assert_ne!(fr.block_find_sig(10), 0);
        fr.clear_matches();
        assert!(fr.matches.is_empty());
        assert_eq!(fr.current, 0);
        for &bid in &all_blocks {
            assert_eq!(fr.block_find_sig(bid), 0);
        }
    }

    #[test]
    fn block_find_sig_scales_sublinearly_with_match_count() {
        use std::hint::black_box;
        use std::time::Instant;

        fn build_state(block_count: usize, matches_per_block: usize) -> FindReplaceState {
            let mut matches = Vec::with_capacity(block_count * matches_per_block);
            for b in 0..block_count {
                for m in 0..matches_per_block {
                    matches.push(MatchLocation::Rich {
                        block_id: b as u64,
                        block_index: b,
                        range: (m * 4)..(m * 4 + 3),
                    });
                }
            }
            let mut fr = FindReplaceState {
                open: true,
                ..Default::default()
            };
            fr.set_matches(matches);
            fr
        }

        // 100 matches vs 10,000 matches (100x larger).
        let small = build_state(50, 2);
        let large = build_state(5_000, 2);

        let measure = |fr: &FindReplaceState, visible_start: u64| -> u128 {
            let mut samples = [0u128; 5];
            for sample in &mut samples {
                let t0 = Instant::now();
                let mut acc = 0u64;
                for _ in 0..200 {
                    for offset in 0..60u64 {
                        acc ^= fr.block_find_sig(black_box(visible_start + offset));
                    }
                }
                black_box(acc);
                *sample = t0.elapsed().as_nanos();
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        };

        let small_ns = measure(&small, 0).max(1);
        let large_ns = measure(&large, 2_500).max(1);

        // With O(1) indexing, 100x more matches stays well under 15x wall time
        // (an O(M) linear scan scales ~100x).
        assert!(
            large_ns < small_ns * 15,
            "block_find_sig scaled poorly: small={small_ns}ns, large={large_ns}ns (ratio={:.1}x)",
            large_ns as f64 / small_ns as f64
        );
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test -- --ignored --nocapture"]
    fn bench_preview_find_index_and_table_grouping() {
        use std::hint::black_box;
        use std::time::Instant;

        // Build a 2,000-block Preview match set with 5,000 matches total,
        // including a 100-row x 10-column table (block_id = 1000) with 500 matches.
        let mut matches = Vec::with_capacity(5_000);
        let table_block_id = 1_000u64;
        for b in 0..2_000usize {
            let bid = b as u64;
            if bid == table_block_id {
                for r in 0..100usize {
                    for c in (0..10usize).step_by(2) {
                        matches.push(MatchLocation::TableCell {
                            block_id: bid,
                            block_index: b,
                            row: r,
                            col: c,
                            range: 0..4,
                        });
                    }
                }
            } else {
                // 4,500 remaining matches distributed across 1,999 blocks (~2-3 each).
                let count = if b < 502 { 3 } else { 2 };
                for m in 0..count {
                    matches.push(MatchLocation::Rich {
                        block_id: bid,
                        block_index: b,
                        range: (m * 5)..(m * 5 + 4),
                    });
                }
            }
        }
        assert_eq!(matches.len(), 5_000);

        let mut fr = FindReplaceState {
            open: true,
            ..Default::default()
        };
        fr.set_matches(matches);

        fn median_ns(mut f: impl FnMut()) -> u128 {
            let mut samples = [0u128; 5];
            for s in &mut samples {
                let t0 = Instant::now();
                f();
                *s = t0.elapsed().as_nanos();
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        }

        // Workload 1: 1,000 simulated frames calling block_find_sig on 60 visible rows.
        let baseline_frames_ns = median_ns(|| {
            let mut acc = 0u64;
            for _ in 0..1_000 {
                for bid in 970..1_030u64 {
                    acc ^= brute_force_block_find_sig(&fr, black_box(bid));
                }
            }
            black_box(acc);
        });
        let indexed_frames_ns = median_ns(|| {
            let mut acc = 0u64;
            for _ in 0..1_000 {
                for bid in 970..1_030u64 {
                    acc ^= fr.block_find_sig(black_box(bid));
                }
            }
            black_box(acc);
        });
        let frames_speedup = baseline_frames_ns as f64 / indexed_frames_ns.max(1) as f64;
        eprintln!(
            "block_find_sig (1000 frames x 60 rows, 5000 matches): baseline={:.2}ms indexed={:.2}ms speedup={:.1}x",
            baseline_frames_ns as f64 / 1e6,
            indexed_frames_ns as f64 / 1e6,
            frames_speedup,
        );

        // Workload 2: 100 calls to table match grouping over 1,000 cells (100x10) with 500 matches.
        let table_ranges = fr.table_ranges_for(table_block_id);
        assert_eq!(table_ranges.len(), 500);

        let baseline_table_ns = median_ns(|| {
            let mut acc = 0usize;
            for _ in 0..100 {
                for r in 0..100usize {
                    for c in 0..10usize {
                        let cell_ranges: Vec<(usize, usize, bool)> = table_ranges
                            .iter()
                            .filter(|(mr, mc, _, _, _)| *mr == r && *mc == c)
                            .map(|(_, _, a, b, active)| (*a, *b, *active))
                            .collect();
                        acc += black_box(cell_ranges.len());
                    }
                }
            }
            black_box(acc);
        });
        let grouped_table_ns = median_ns(|| {
            let mut acc = 0usize;
            for _ in 0..100 {
                let grouped = crate::table::group_table_find_ranges(black_box(&table_ranges));
                for r in 0..100usize {
                    for c in 0..10usize {
                        let slice = grouped.get(&(r, c)).map_or(&[][..], Vec::as_slice);
                        acc += black_box(slice.len());
                    }
                }
            }
            black_box(acc);
        });
        let table_speedup = baseline_table_ns as f64 / grouped_table_ns.max(1) as f64;
        eprintln!(
            "table cell grouping (100 renders x 1000 cells, 500 matches): baseline={:.2}ms grouped={:.2}ms speedup={:.1}x",
            baseline_table_ns as f64 / 1e6,
            grouped_table_ns as f64 / 1e6,
            table_speedup,
        );

        assert!(
            frames_speedup >= 10.0,
            "expected >=10x speedup on block_find_sig, got {frames_speedup:.1}x"
        );
        assert!(
            table_speedup >= 2.0,
            "expected >=2x speedup on table cell grouping, got {table_speedup:.1}x"
        );
    }

    fn legacy_find_matches_non_ascii(
        haystack: &str,
        query: &str,
        case_sensitive: bool,
        whole_word: bool,
    ) -> Vec<Range<usize>> {
        if query.is_empty() || haystack.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        if case_sensitive {
            for (s, part) in haystack.match_indices(query) {
                let e = s + part.len();
                if !whole_word || passes_whole_word(haystack, s, e) {
                    matches.push(s..e);
                }
            }
            return matches;
        }

        let query_lower = query.to_lowercase();
        if query_lower.is_empty() {
            return matches;
        }
        let mut hay_lower = String::with_capacity(haystack.len());
        for ch in haystack.chars() {
            for lc in ch.to_lowercase() {
                hay_lower.push(lc);
            }
        }
        if !hay_lower.contains(&query_lower) {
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
            let Some(rel) = hay_lower[pos..].find(&query_lower) else {
                break;
            };
            let m_start = pos + rel;
            let m_end = m_start + query_lower.len();
            if let (Some(orig_s), Some(orig_e)) = (
                lower_starts.get(m_start).copied().flatten(),
                lower_ends.get(m_end).copied().flatten(),
            ) {
                if !whole_word || passes_whole_word(haystack, orig_s, orig_e) {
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

    fn legacy_contains_match_non_ascii(haystack: &str, query: &str, case_sensitive: bool) -> bool {
        if query.is_empty() || haystack.is_empty() {
            return false;
        }
        if case_sensitive {
            return haystack.contains(query);
        }
        let query_lower = query.to_lowercase();
        if query_lower.is_empty() {
            return false;
        }
        let mut hay_lower = String::with_capacity(haystack.len());
        for ch in haystack.chars() {
            for lc in ch.to_lowercase() {
                hay_lower.push(lc);
            }
        }
        if !hay_lower.contains(&query_lower) {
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
            let Some(rel) = hay_lower[pos..].find(&query_lower) else {
                return false;
            };
            let m_start = pos + rel;
            let m_end = m_start + query_lower.len();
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

    #[test]
    fn unicode_fast_path_invariants_hold() {
        for cp in 0u32..=0x10FFFF {
            let Some(ch) = char::from_u32(cp) else {
                continue;
            };
            let lower: Vec<char> = ch.to_lowercase().collect();
            assert!(!lower.is_empty(), "to_lowercase is never empty");

            if !ch.is_ascii() && lower.iter().all(|c| c.is_ascii()) {
                assert_eq!(
                    ch, '\u{212A}',
                    "unexpected non-ASCII char {ch:?} (U+{cp:04X}) folds to all-ASCII"
                );
                assert_eq!(lower, vec!['k']);
            }

            if is_caseless_unique_char(ch) {
                assert_eq!(
                    lower,
                    vec![ch],
                    "caseless-unique char U+{cp:04X} changed under to_lowercase"
                );
                if !ch.is_ascii() {
                    assert_eq!(
                        ch.len_utf8(),
                        3,
                        "non-ASCII CJK fast-path char U+{cp:04X} must be 3 UTF-8 bytes"
                    );
                }
            }

            for &lc in &lower {
                if is_caseless_unique_char(lc) {
                    assert_eq!(
                        ch, lc,
                        "other char U+{cp:04X} lowercased to caseless-unique char {lc:?}"
                    );
                    assert_eq!(
                        lower.len(),
                        1,
                        "char U+{cp:04X} expanded while containing caseless-unique char {lc:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn streaming_unicode_matcher_matches_reference_across_edge_cases() {
        let long_query = "搜索".repeat(40); // 80 chars > STACK_RING_CAP (64)
        let long_haystack = format!("前缀{long_query}中间{long_query}后缀");
        let repetitive_ascii = format!("{}b", "a".repeat(256));
        let repetitive_ascii_q = format!("{}b", "a".repeat(64));
        let repetitive_cjk = format!("{}终", "中".repeat(256));
        let repetitive_cjk_q = format!("{}终", "中".repeat(64));

        let cases: Vec<(&str, &str)> = vec![
            // Turkish dotted capital I (İ -> "i\u{307}")
            ("AİB i C", "İ"),
            ("AİB i C", "i"),
            ("AİB i C", "\u{0307}"),
            ("AİB i C", "i\u{0307}"),
            ("İİ", "i\u{0307}i"),
            ("İi", "\u{0307}i"),
            ("İi\u{0307}i", "i\u{0307}i"),
            ("İİİ", "İİ"),
            ("aİb i\u{0307}b İB", "ib"),
            ("aİb i\u{0307}b İB", "İb"),
            // Kelvin sign U+212A (K -> 'k')
            ("100K 100k 100K", "k"),
            ("100K 100k 100K", "K"),
            ("100K 100k 100K", "K"),
            ("中文Kelvin kelvin KELVIN", "kelvin"),
            ("中文Kelvin kelvin KELVIN", "KELVIN"),
            ("KKK", "kk"),
            // CJK & mixed Unicode with ASCII fast path
            ("中文搜索与替换，再次搜索", "搜索"),
            ("中文Hello世界HELLO测试hello", "hello"),
            ("中文foo中文 foo FOO_bar bar", "foo"),
            ("中文中文中文", "中文中文"),
            ("日本語カタカナひらがな", "カタカナ"),
            // Single-char & non-overlapping & whole_word edge cases
            ("aaaa", "aa"),
            ("aaa", "aa"),
            ("xa a a", "a a"),
            ("foo foobar bar_foo foo", "foo"),
            ("ß ẞ ss", "ß"),
            ("Ω ω Ω", "ω"),
            // Query longer than stack ring buffer
            (long_haystack.as_str(), long_query.as_str()),
            // Repetitive worst-case KMP patterns
            (repetitive_ascii.as_str(), repetitive_ascii_q.as_str()),
            (repetitive_cjk.as_str(), repetitive_cjk_q.as_str()),
        ];

        for (haystack, query) in cases {
            for case_sensitive in [false, true] {
                for whole_word in [false, true] {
                    let prepared = PreparedQuery::new(query, case_sensitive, whole_word, false);
                    let actual = prepared.find_matches(haystack);
                    let expected =
                        legacy_find_matches_non_ascii(haystack, query, case_sensitive, whole_word);
                    assert_eq!(
                        actual, expected,
                        "find_matches mismatch for haystack={haystack:?} query={query:?} cs={case_sensitive} ww={whole_word}"
                    );
                }
                let prepared = PreparedQuery::new(query, case_sensitive, false, false);
                let actual_contains = prepared.contains_match(haystack);
                let expected_contains =
                    legacy_contains_match_non_ascii(haystack, query, case_sensitive);
                assert_eq!(
                    actual_contains, expected_contains,
                    "contains_match mismatch for haystack={haystack:?} query={query:?} cs={case_sensitive}"
                );
            }
        }
    }

    #[test]
    fn streaming_search_scales_linearly_on_repetitive_patterns() {
        use std::hint::black_box;
        use std::time::Instant;

        // Worst-case repetitive patterns for naive O(N*M) matchers:
        // both streaming Unicode KMP path (mixed CJK + Turkish İ) and ASCII-on-Unicode byte KMP path.
        let pattern_len = 512usize;
        let query_unicode = format!("{}İ", "中".repeat(pattern_len));
        let query_ascii = format!("{}z", "a".repeat(pattern_len));

        let hay_small_unicode = format!("{}İ", "中".repeat(4_096));
        let hay_large_unicode = format!("{}İ", "中".repeat(32_768));
        let hay_small_ascii = format!("文{}z", "a".repeat(4_096));
        let hay_large_ascii = format!("文{}z", "a".repeat(32_768));

        let q_unicode = PreparedQuery::new(&query_unicode, false, false, false);
        let q_ascii = PreparedQuery::new(&query_ascii, false, false, false);
        assert!(
            !q_unicode.caseless_exact_fast_path && !q_unicode.ascii_byte_fast_path,
            "query_unicode must exercise scan_unicode_case_insensitive"
        );
        assert!(
            q_ascii.ascii_byte_fast_path,
            "query_ascii must exercise scan_ascii_bytes"
        );

        assert_eq!(q_unicode.find_matches(&hay_small_unicode).len(), 1);
        assert_eq!(q_unicode.find_matches(&hay_large_unicode).len(), 1);
        assert_eq!(q_ascii.find_matches(&hay_small_ascii).len(), 1);
        assert_eq!(q_ascii.find_matches(&hay_large_ascii).len(), 1);

        let measure = |f: &dyn Fn()| -> u128 {
            f();
            let mut samples = [0u128; 5];
            for slot in &mut samples {
                let t0 = Instant::now();
                f();
                *slot = t0.elapsed().as_nanos();
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        };

        let small_unicode_ns = measure(&|| {
            black_box(q_unicode.find_matches(black_box(&hay_small_unicode)));
        });
        let large_unicode_ns = measure(&|| {
            black_box(q_unicode.find_matches(black_box(&hay_large_unicode)));
        });
        let small_ascii_ns = measure(&|| {
            black_box(q_ascii.find_matches(black_box(&hay_small_ascii)));
        });
        let large_ascii_ns = measure(&|| {
            black_box(q_ascii.find_matches(black_box(&hay_large_ascii)));
        });

        // 8x larger haystack should stay well under quadratic (64x) scaling.
        let unicode_ratio = large_unicode_ns as f64 / small_unicode_ns.max(1) as f64;
        let ascii_ratio = large_ascii_ns as f64 / small_ascii_ns.max(1) as f64;
        assert!(
            unicode_ratio < 24.0,
            "expected linear scaling for 8x Unicode repetitive haystack, got ratio={unicode_ratio:.1}x"
        );
        assert!(
            ascii_ratio < 24.0,
            "expected linear scaling for 8x ASCII-on-Unicode repetitive haystack, got ratio={ascii_ratio:.1}x"
        );
    }

    #[test]
    #[ignore = "microbenchmark for streaming Unicode case-insensitive search"]
    fn bench_non_ascii_find_matches_and_contains() {
        use std::hint::black_box;
        use std::time::Instant;

        fn median_ns(mut f: impl FnMut()) -> u128 {
            f();
            let mut samples = [0u128; 7];
            for slot in &mut samples {
                let t0 = Instant::now();
                f();
                *slot = t0.elapsed().as_nanos();
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        }

        // Build ~1 MB Chinese haystack and ~1 MB mixed-Unicode haystack.
        let cjk_chunk = "这是一段用于性能测试的中文文档内容，包含段落标题与常见词语，用于验证大文档搜索延迟。\n";
        let mut cjk_haystack = String::with_capacity(1_050_000);
        while cjk_haystack.len() < 1_000_000 {
            cjk_haystack.push_str(cjk_chunk);
        }
        cjk_haystack.push_str("尾部匹配目标词\n");

        let mixed_chunk =
            "Markdown 性能基准测试 with Turkish İ, Greek Ω, Kelvin K, and English prose.\n";
        let mut mixed_haystack = String::with_capacity(1_050_000);
        while mixed_haystack.len() < 1_000_000 {
            mixed_haystack.push_str(mixed_chunk);
        }
        mixed_haystack.push_str("FinalNeedleTarget\n");

        let cjk_query = "目标词";
        let mixed_query = "finalneedletarget";
        let missing_cjk_query = "不存在的查询";
        let missing_mixed_query = "nonexistentneedle";

        let q_cjk = PreparedQuery::new(cjk_query, false, false, false);
        let q_mixed = PreparedQuery::new(mixed_query, false, false, false);
        let q_missing_cjk = PreparedQuery::new(missing_cjk_query, false, false, false);
        let q_missing_mixed = PreparedQuery::new(missing_mixed_query, false, false, false);

        // Sanity-check parity before timing.
        assert_eq!(
            q_cjk.find_matches(&cjk_haystack),
            legacy_find_matches_non_ascii(&cjk_haystack, cjk_query, false, false)
        );
        assert_eq!(
            q_mixed.find_matches(&mixed_haystack),
            legacy_find_matches_non_ascii(&mixed_haystack, mixed_query, false, false)
        );
        assert!(!q_missing_cjk.contains_match(&cjk_haystack));
        assert!(!q_missing_mixed.contains_match(&mixed_haystack));

        let cjk_find_before = median_ns(|| {
            black_box(legacy_find_matches_non_ascii(
                black_box(&cjk_haystack),
                black_box(cjk_query),
                false,
                false,
            ));
        });
        let cjk_find_after = median_ns(|| {
            black_box(q_cjk.find_matches(black_box(&cjk_haystack)));
        });
        let cjk_find_speedup = cjk_find_before as f64 / cjk_find_after.max(1) as f64;

        let mixed_find_before = median_ns(|| {
            black_box(legacy_find_matches_non_ascii(
                black_box(&mixed_haystack),
                black_box(mixed_query),
                false,
                false,
            ));
        });
        let mixed_find_after = median_ns(|| {
            black_box(q_mixed.find_matches(black_box(&mixed_haystack)));
        });
        let mixed_find_speedup = mixed_find_before as f64 / mixed_find_after.max(1) as f64;

        let cjk_contains_before = median_ns(|| {
            black_box(legacy_contains_match_non_ascii(
                black_box(&cjk_haystack),
                black_box(missing_cjk_query),
                false,
            ));
        });
        let cjk_contains_after = median_ns(|| {
            black_box(q_missing_cjk.contains_match(black_box(&cjk_haystack)));
        });
        let cjk_contains_speedup = cjk_contains_before as f64 / cjk_contains_after.max(1) as f64;

        let mixed_contains_before = median_ns(|| {
            black_box(legacy_contains_match_non_ascii(
                black_box(&mixed_haystack),
                black_box(missing_mixed_query),
                false,
            ));
        });
        let mixed_contains_after = median_ns(|| {
            black_box(q_missing_mixed.contains_match(black_box(&mixed_haystack)));
        });
        let mixed_contains_speedup =
            mixed_contains_before as f64 / mixed_contains_after.max(1) as f64;

        eprintln!(
            "1MB CJK find_matches: before={:.2}ms after={:.2}ms speedup={:.1}x",
            cjk_find_before as f64 / 1e6,
            cjk_find_after as f64 / 1e6,
            cjk_find_speedup,
        );
        eprintln!(
            "1MB Mixed find_matches: before={:.2}ms after={:.2}ms speedup={:.1}x",
            mixed_find_before as f64 / 1e6,
            mixed_find_after as f64 / 1e6,
            mixed_find_speedup,
        );
        eprintln!(
            "1MB CJK contains_match: before={:.2}ms after={:.2}ms speedup={:.1}x",
            cjk_contains_before as f64 / 1e6,
            cjk_contains_after as f64 / 1e6,
            cjk_contains_speedup,
        );
        eprintln!(
            "1MB Mixed contains_match: before={:.2}ms after={:.2}ms speedup={:.1}x",
            mixed_contains_before as f64 / 1e6,
            mixed_contains_after as f64 / 1e6,
            mixed_contains_speedup,
        );

        assert!(
            cjk_find_speedup >= 5.0,
            "expected >=5x speedup on 1MB CJK find_matches, got {cjk_find_speedup:.1}x"
        );
        assert!(
            mixed_find_speedup >= 5.0,
            "expected >=5x speedup on 1MB mixed find_matches, got {mixed_find_speedup:.1}x"
        );
        assert!(
            cjk_contains_speedup >= 5.0,
            "expected >=5x speedup on 1MB CJK contains_match, got {cjk_contains_speedup:.1}x"
        );
        assert!(
            mixed_contains_speedup >= 5.0,
            "expected >=5x speedup on 1MB mixed contains_match, got {mixed_contains_speedup:.1}x"
        );
    }

    #[test]
    fn regex_find_matches_respects_case_whole_word_and_skips_zero_length() {
        let q_ci = PreparedQuery::new(r"foo\d+", false, false, true);
        assert!(q_ci.regex_error().is_none());
        assert_eq!(
            q_ci.find_matches("Foo1 foo22 bar_foo3"),
            vec![0..4, 5..10, 15..19]
        );

        let q_cs = PreparedQuery::new(r"foo\d+", true, false, true);
        assert_eq!(
            q_cs.find_matches("Foo1 foo22 bar_foo3"),
            vec![5..10, 15..19]
        );

        let q_ww = PreparedQuery::new(r"foo\d+", false, true, true);
        assert_eq!(q_ww.find_matches("Foo1 foo22 bar_foo3"), vec![0..4, 5..10]);

        // Zero-length matches must be skipped while non-empty matches from the same regex are kept.
        let q_anchor = PreparedQuery::new("^", false, false, true);
        assert!(q_anchor.regex_error().is_none());
        assert!(q_anchor.find_matches("hello\nworld").is_empty());
        assert!(!q_anchor.contains_match("hello\nworld"));

        let q_star = PreparedQuery::new("a*", false, false, true);
        assert!(q_star.regex_error().is_none());
        assert_eq!(q_star.find_matches("baaab"), vec![1..4]);
        assert!(q_star.contains_match("baaab"));
        assert!(!q_star.contains_match("bbb"));
    }

    #[test]
    fn regex_invalid_pattern_sets_error_and_returns_no_matches() {
        let q = PreparedQuery::new("(unclosed", false, false, true);
        assert!(q.regex_error().is_some());
        assert!(q.is_empty());
        assert!(q.find_matches("unclosed").is_empty());
        assert!(!q.contains_match("unclosed"));
        assert!(!q.raw_slice_might_match("unclosed", true));

        let empty = PreparedQuery::new("", false, false, true);
        assert!(empty.regex_error().is_none());
        assert!(empty.is_empty());
        assert!(empty.find_matches("anything").is_empty());
    }

    #[test]
    fn regex_expand_replacement_supports_capture_groups_and_literal_dollar() {
        let q = PreparedQuery::new(r"(\w+)-(\d+)", false, false, true);
        let haystack = "prefix item-42 suffix";
        let ranges = q.find_matches(haystack);
        assert_eq!(ranges, vec![7..14]);
        assert_eq!(
            q.expand_replacement(haystack, ranges[0].clone(), "[$0 => $1#$2 $$]"),
            "[item-42 => item#42 $]"
        );

        let literal = PreparedQuery::new("item-42", false, false, false);
        assert_eq!(
            literal.expand_replacement(haystack, 7..14, "$0-$1"),
            "$0-$1"
        );
    }

    #[test]
    fn regex_raw_slice_prefilter_bypasses_literal_subsequence_checks() {
        let q = PreparedQuery::new(r"^Heading", false, false, true);
        assert!(q.raw_slice_might_match("# Heading", true));
        assert!(q.raw_slice_might_match("```rs\nHeading\n```", false));
    }
}
