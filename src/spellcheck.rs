use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use rune::{AppHandle, Mark, MarkRange, TextHighlight};
use rune_kit::Kit;

use crate::app::State;
use crate::math::{RichInlineToken, scan_rich_inline_tokens};
use crate::worker::{SingleThreadWorker, WorkerPolicy, WorkerQueue};

pub(crate) const DEFAULT_SPELLCHECK_LANGUAGE: &str = "en_US";
pub(crate) const MAX_SPELLCHECK_SUGGESTIONS: usize = 5;
pub(crate) const SPELLCHECK_DEBOUNCE_SECS: f64 = 0.250;
pub(crate) const MAX_SOURCE_SPELL_HIGHLIGHTS: usize = 512;

const BUNDLED_EN_US_AFF: &str = include_str!("../assets/dictionaries/en_US.aff");
const BUNDLED_EN_US_DIC_GZ: &[u8] = include_bytes!("../assets/dictionaries/en_US.dic.gz");

pub(crate) fn dictionaries_dir_from_config(config_path: Option<&Path>) -> Option<PathBuf> {
    config_path
        .and_then(Path::parent)
        .filter(|p| !p.as_os_str().is_empty())
        .map(|dir| dir.join("dictionaries"))
}

pub(crate) fn sanitize_spellcheck_language(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.bytes().any(|b| b.is_ascii_control())
    {
        DEFAULT_SPELLCHECK_LANGUAGE.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn discover_available_languages(config_path: Option<&Path>) -> Vec<String> {
    let mut extra = Vec::new();
    if let Some(dir) = dictionaries_dir_from_config(config_path)
        && let Ok(entries) = std::fs::read_dir(&dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_aff = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("aff"));
            if !is_aff || !path.is_file() {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let dic_path = dir.join(format!("{stem}.dic"));
            if !dic_path.is_file() {
                continue;
            }
            let lang = sanitize_spellcheck_language(stem);
            if lang != DEFAULT_SPELLCHECK_LANGUAGE && !extra.contains(&lang) {
                extra.push(lang);
            }
        }
    }
    extra.sort_by_key(|s| s.to_ascii_lowercase());
    let mut out = Vec::with_capacity(extra.len() + 1);
    out.push(DEFAULT_SPELLCHECK_LANGUAGE.to_owned());
    out.extend(extra);
    out
}

pub(crate) fn normalize_custom_word(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn normalize_custom_words(words: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in words {
        if let Some(word) = normalize_custom_word(&raw) {
            let key = word.to_lowercase();
            if seen.insert(key) {
                out.push(word);
            }
        }
    }
    out.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    out
}

fn load_bundled_en_us_dic() -> Option<String> {
    let mut decoder = GzDecoder::new(BUNDLED_EN_US_DIC_GZ);
    let mut dic = String::with_capacity(900 * 1024);
    decoder.read_to_string(&mut dic).ok()?;
    Some(dic)
}

pub(crate) fn load_dictionary(
    language: &str,
    dicts_dir: Option<&Path>,
    custom_words: &[String],
) -> Option<spellbook::Dictionary> {
    let lang = sanitize_spellcheck_language(language);
    let mut dict = if let Some(dir) = dicts_dir {
        let aff_path = dir.join(format!("{lang}.aff"));
        let dic_path = dir.join(format!("{lang}.dic"));
        if aff_path.is_file() && dic_path.is_file() {
            match (
                std::fs::read_to_string(&aff_path),
                std::fs::read_to_string(&dic_path),
            ) {
                (Ok(aff), Ok(dic)) => spellbook::Dictionary::new(&aff, &dic).ok(),
                _ => None,
            }
        } else {
            None
        }
    } else {
        None
    };

    if dict.is_none() {
        let dic = load_bundled_en_us_dic()?;
        dict = spellbook::Dictionary::new(BUNDLED_EN_US_AFF, &dic).ok();
    }

    let mut dict = dict?;
    for word in custom_words {
        if let Some(clean) = normalize_custom_word(word) {
            let _ = dict.add(&clean);
        }
    }
    Some(dict)
}

struct CachedDictionary {
    language: String,
    dicts_dir: Option<PathBuf>,
    custom_words_epoch: u64,
    custom_lower: HashSet<String>,
    dict: spellbook::Dictionary,
}

thread_local! {
    static WORKER_DICT_CACHE: RefCell<Option<CachedDictionary>> = const { RefCell::new(None) };
}

fn with_cached_dictionary<R>(
    language: &str,
    dicts_dir: Option<&Path>,
    custom_words_epoch: u64,
    custom_words: &[String],
    f: impl FnOnce(&spellbook::Dictionary, &HashSet<String>) -> R,
) -> Option<R> {
    WORKER_DICT_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let needs_reload = match slot.as_ref() {
            Some(cached) => {
                cached.language != language
                    || cached.dicts_dir.as_deref() != dicts_dir
                    || cached.custom_words_epoch != custom_words_epoch
            }
            None => true,
        };
        if needs_reload {
            let dict = load_dictionary(language, dicts_dir, custom_words)?;
            let custom_lower = custom_words
                .iter()
                .filter_map(|w| normalize_custom_word(w))
                .map(|w| w.to_lowercase())
                .collect();
            *slot = Some(CachedDictionary {
                language: language.to_owned(),
                dicts_dir: dicts_dir.map(Path::to_path_buf),
                custom_words_epoch,
                custom_lower,
                dict,
            });
        }
        let cached = slot.as_ref()?;
        Some(f(&cached.dict, &cached.custom_lower))
    })
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            if r.end > last.end {
                last.end = r.end;
            }
        } else {
            merged.push(r);
        }
    }
    merged
}

fn is_url_char(b: u8) -> bool {
    !b.is_ascii_whitespace() && !matches!(b, b'<' | b'>' | b'"' | b'\'' | b'`')
}

fn trim_trailing_url_punct(slice: &str) -> usize {
    let mut end = slice.len();
    while end > 0 {
        let last = slice.as_bytes()[end - 1];
        if matches!(
            last,
            b'.' | b',' | b';' | b':' | b'!' | b'?' | b')' | b']' | b'}'
        ) {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

fn collect_url_and_email_ranges(text: &str, out: &mut Vec<Range<usize>>) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        if !bytes[i].is_ascii() {
            i += 1;
            continue;
        }
        let rest = &text[i..];
        let starts_url = rest.starts_with("https://")
            || rest.starts_with("http://")
            || rest.starts_with("mailto:")
            || (rest.starts_with("www.") && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()));
        if starts_url {
            let mut j = i;
            while j < len && is_url_char(bytes[j]) {
                j += 1;
            }
            let trimmed_len = trim_trailing_url_punct(&text[i..j]);
            if trimmed_len > 0 {
                out.push(i..i + trimmed_len);
                i += trimmed_len;
                continue;
            }
        }
        if bytes[i] == b'@' && i > 0 && i + 1 < len {
            let mut start = i;
            while start > 0
                && matches!(
                    bytes[start - 1],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'+'
                )
            {
                start -= 1;
            }
            let mut end = i + 1;
            while end < len
                && matches!(
                    bytes[end],
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-'
                )
            {
                end += 1;
            }
            let domain = &text[i + 1..end];
            if start < i
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
            {
                out.push(start..end);
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

pub(crate) fn collect_rich_skip_ranges(text: &str, marks: &[MarkRange]) -> Vec<Range<usize>> {
    let len = text.len();
    let mut ranges = Vec::new();
    for m in marks {
        if matches!(m.mark, Mark::Code) {
            let start = m.start.min(len);
            let end = m.end.min(len);
            if start < end {
                ranges.push(start..end);
            }
        }
    }
    if let Some(tokens) = scan_rich_inline_tokens(text, marks) {
        for token in tokens {
            match token {
                RichInlineToken::InlineMath { start, end, .. }
                | RichInlineToken::FootnoteRef { start, end, .. } => {
                    let s = start.min(len);
                    let e = end.min(len);
                    if s < e {
                        ranges.push(s..e);
                    }
                }
                RichInlineToken::Text { .. } => {}
            }
        }
    }
    collect_url_and_email_ranges(text, &mut ranges);
    merge_ranges(ranges)
}

fn parse_fence_opener(line: &str) -> Option<(u8, usize)> {
    let trimmed = line
        .strip_prefix("   ")
        .or_else(|| line.strip_prefix("  "))
        .or_else(|| line.strip_prefix(' '))
        .unwrap_or(line);
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count < 3 {
        return None;
    }
    if first == b'`' && trimmed[count..].contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_fence_closer(line: &str, fence_char: u8, fence_len: usize) -> bool {
    let trimmed = line
        .strip_prefix("   ")
        .or_else(|| line.strip_prefix("  "))
        .or_else(|| line.strip_prefix(' '))
        .unwrap_or(line);
    let count = trimmed.bytes().take_while(|&b| b == fence_char).count();
    count >= fence_len && trimmed[count..].trim().is_empty()
}

pub(crate) fn collect_source_skip_ranges(markdown: &str) -> Vec<Range<usize>> {
    let bytes = markdown.as_bytes();
    let len = bytes.len();
    let mut ranges: Vec<Range<usize>> = Vec::new();

    // 1. Block-level pass: frontmatter, fenced code blocks, display math blocks, reference defs.
    let mut line_starts = Vec::new();
    let mut offset = 0usize;
    for raw_line in markdown.split_inclusive('\n') {
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        line_starts.push((offset, offset + raw_line.len(), line_no_nl));
        offset += raw_line.len();
    }
    if offset < len {
        let tail = &markdown[offset..];
        line_starts.push((offset, len, tail.trim_end_matches(['\r', '\n'])));
    }

    let mut idx = 0usize;
    // Leading YAML frontmatter
    if let Some(&(first_start, _, first_line)) = line_starts.first()
        && first_line.trim() == "---"
    {
        for (j, &(_, end_j, line_j)) in line_starts.iter().enumerate().skip(1) {
            let t = line_j.trim();
            if t == "---" || t == "..." {
                ranges.push(first_start..end_j);
                idx = j + 1;
                break;
            }
        }
    }

    let mut active_fence: Option<(u8, usize, usize)> = None;
    let mut active_math_start: Option<usize> = None;

    while idx < line_starts.len() {
        let (l_start, l_end, line) = line_starts[idx];
        if let Some((f_ch, f_len, block_start)) = active_fence {
            if is_fence_closer(line, f_ch, f_len) {
                ranges.push(block_start..l_end);
                active_fence = None;
            }
            idx += 1;
            continue;
        }
        if let Some(m_start) = active_math_start {
            if line.trim() == "$$" {
                ranges.push(m_start..l_end);
                active_math_start = None;
            }
            idx += 1;
            continue;
        }

        if let Some((f_ch, f_len)) = parse_fence_opener(line) {
            active_fence = Some((f_ch, f_len, l_start));
            idx += 1;
            continue;
        }

        let trimmed = line.trim();
        if trimmed == "$$" {
            active_math_start = Some(l_start);
            idx += 1;
            continue;
        }
        if trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() >= 4 {
            ranges.push(l_start..l_end);
            idx += 1;
            continue;
        }

        // Reference link definition `[label]: url`
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        if leading_spaces <= 3
            && line[leading_spaces..].starts_with('[')
            && let Some(close_rel) = line[leading_spaces + 1..].find("]:")
        {
            let colon_pos = l_start + leading_spaces + 1 + close_rel + 2;
            if line[leading_spaces..].starts_with("[^") {
                // Footnote definition label `[^label]:` — skip only the label marker, keep prose body
                ranges.push(l_start..colon_pos);
            } else {
                // Reference link definition — skip the entire line
                ranges.push(l_start..l_end);
            }
        }

        idx += 1;
    }

    if let Some((_, _, block_start)) = active_fence {
        ranges.push(block_start..len);
    }
    if let Some(m_start) = active_math_start {
        ranges.push(m_start..len);
    }

    // 2. Inline pass over non-skipped regions.
    let block_skips = merge_ranges(ranges.clone());
    let mut skip_idx = 0usize;
    let mut i = 0usize;
    while i < len {
        while skip_idx < block_skips.len() && block_skips[skip_idx].end <= i {
            skip_idx += 1;
        }
        if skip_idx < block_skips.len() && block_skips[skip_idx].start <= i {
            i = block_skips[skip_idx].end;
            continue;
        }

        let region_end = block_skips.get(skip_idx).map_or(len, |r| r.start);

        // Inline code spans: `` `...` ``
        if bytes[i] == b'`' {
            let tick_count = bytes[i..region_end]
                .iter()
                .take_while(|&&b| b == b'`')
                .count();
            let mut j = i + tick_count;
            let mut closed = None;
            while j < region_end {
                if bytes[j] == b'`' {
                    let run = bytes[j..region_end]
                        .iter()
                        .take_while(|&&b| b == b'`')
                        .count();
                    if run == tick_count {
                        closed = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    j += 1;
                }
            }
            if let Some(end) = closed {
                ranges.push(i..end);
                i = end;
                continue;
            }
            i += tick_count;
            continue;
        }

        // Inline math `$...$` (not escaped `\$` and not `$$`)
        if bytes[i] == b'$'
            && (i == 0 || bytes[i - 1] != b'\\')
            && i + 1 < region_end
            && bytes[i + 1] != b'$'
            && !bytes[i + 1].is_ascii_whitespace()
        {
            let mut j = i + 1;
            let mut closed = None;
            while j < region_end && bytes[j] != b'\n' {
                if bytes[j] == b'\\' && j + 1 < region_end {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'$' && !bytes[j - 1].is_ascii_whitespace() {
                    closed = Some(j + 1);
                    break;
                }
                j += 1;
            }
            if let Some(end) = closed {
                ranges.push(i..end);
                i = end;
                continue;
            }
        }

        // Wikilinks `[[target]]` or `[[target|alias]]`
        if bytes[i] == b'['
            && i + 1 < region_end
            && bytes[i + 1] == b'['
            && let Some(close_rel) = markdown[i + 2..region_end].find("]]")
        {
            let inner_start = i + 2;
            let inner_end = inner_start + close_rel;
            if !markdown[inner_start..inner_end].contains('\n') {
                if let Some(pipe_rel) = markdown[inner_start..inner_end].find('|') {
                    // Skip target part `[[target|` and closing `]]`, check alias prose
                    ranges.push(i..inner_start + pipe_rel + 1);
                    ranges.push(inner_end..inner_end + 2);
                } else {
                    ranges.push(i..inner_end + 2);
                }
                i = inner_end + 2;
                continue;
            }
        }

        // Footnote reference `[^label]`
        if bytes[i] == b'[' && i + 2 < region_end && bytes[i + 1] == b'^' {
            let mut j = i + 2;
            let mut valid = true;
            while j < region_end && bytes[j] != b']' {
                if bytes[j].is_ascii_whitespace() || bytes[j] == b'[' {
                    valid = false;
                    break;
                }
                j += 1;
            }
            if valid && j > i + 2 && j < region_end && bytes[j] == b']' {
                ranges.push(i..j + 1);
                i = j + 1;
                continue;
            }
        }

        // Markdown link/image destination `](...)`
        if bytes[i] == b']' && i + 1 < region_end && bytes[i + 1] == b'(' {
            let mut j = i + 2;
            let mut depth = 1usize;
            while j < region_end && bytes[j] != b'\n' && depth > 0 {
                if bytes[j] == b'\\' && j + 1 < region_end {
                    j += 2;
                    continue;
                }
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            if depth == 0 {
                ranges.push(i + 1..j);
                i = j;
                continue;
            }
        }

        // HTML comments, HTML tags, and autolinks `<...>`
        if bytes[i] == b'<' {
            if markdown[i..region_end].starts_with("<!--") {
                if let Some(end_rel) = markdown[i + 4..region_end].find("-->") {
                    let end = i + 4 + end_rel + 3;
                    ranges.push(i..end);
                    i = end;
                    continue;
                }
            } else if i + 1 < region_end
                && (bytes[i + 1].is_ascii_alphabetic()
                    || bytes[i + 1] == b'/'
                    || bytes[i + 1] == b'!')
                && let Some(end_rel) = markdown[i + 1..region_end].find('>')
            {
                let end = i + 1 + end_rel + 1;
                if !markdown[i..end].contains('\n') {
                    ranges.push(i..end);
                    i = end;
                    continue;
                }
            }
        }

        i += 1;
    }

    collect_url_and_email_ranges(markdown, &mut ranges);
    merge_ranges(ranges)
}

#[inline]
fn is_cjk_or_non_latin_script(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2FA1F // CJK Extensions B..F
    )
}

#[inline]
fn is_spellcheck_letter(c: char) -> bool {
    c.is_alphabetic() && !is_cjk_or_non_latin_script(c)
}

#[inline]
fn is_apostrophe(c: char) -> bool {
    c == '\'' || c == '\u{2019}'
}

#[inline]
fn is_identifier_neighbor(c: char) -> bool {
    c.is_ascii_digit() || c == '_'
}

pub(crate) fn extract_prose_words(text: &str, skip_ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut words = Vec::new();
    let mut skip_idx = 0usize;
    let len = text.len();
    let mut i = 0usize;

    while i < len {
        while skip_idx < skip_ranges.len() && skip_ranges[skip_idx].end <= i {
            skip_idx += 1;
        }
        if skip_idx < skip_ranges.len() && skip_ranges[skip_idx].start <= i {
            let next = text.ceil_char_boundary(skip_ranges[skip_idx].end);
            i = next.max(text.ceil_char_boundary(i + 1));
            continue;
        }

        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        if !is_spellcheck_letter(ch) {
            i += ch.len_utf8();
            continue;
        }

        let start = i;
        let prev_char = text[..start].chars().next_back();
        i += ch.len_utf8();
        let mut end = i;

        while i < len {
            if skip_idx < skip_ranges.len() && i >= skip_ranges[skip_idx].start {
                break;
            }
            let Some(c) = text[i..].chars().next() else {
                break;
            };
            if is_spellcheck_letter(c) {
                i += c.len_utf8();
                end = i;
            } else if is_apostrophe(c) {
                let after = i + c.len_utf8();
                if after < len
                    && (skip_idx >= skip_ranges.len() || after < skip_ranges[skip_idx].start)
                    && text[after..]
                        .chars()
                        .next()
                        .is_some_and(is_spellcheck_letter)
                {
                    i = after;
                } else {
                    break;
                }
            } else {
                break;
            }
        }

        let next_char = text[end..].chars().next();
        if prev_char.is_some_and(is_identifier_neighbor)
            || next_char.is_some_and(is_identifier_neighbor)
        {
            continue;
        }

        let word = &text[start..end];
        let char_count = word.chars().count();
        if char_count < 2 {
            continue;
        }
        // Skip ALL-CAPS acronyms (e.g. API, URL, HTTP, JSON)
        if word
            .chars()
            .all(|c| c.is_ascii_uppercase() || is_apostrophe(c))
            && word.chars().filter(|c| c.is_ascii_uppercase()).count() >= 2
        {
            continue;
        }

        words.push(start..end);
    }

    words
}

fn check_word_with_dict(
    dict: &spellbook::Dictionary,
    custom_lower: &HashSet<String>,
    ignored_lower: &HashSet<String>,
    word: &str,
) -> bool {
    let lower = word.to_lowercase();
    if custom_lower.contains(&lower) || ignored_lower.contains(&lower) {
        return true;
    }
    if dict.check(word) {
        return true;
    }
    // Normalize typographic apostrophe for dictionaries expecting ASCII `'`
    if word.contains('\u{2019}') {
        let ascii_word = word.replace('\u{2019}', "'");
        if dict.check(&ascii_word) {
            return true;
        }
    }
    false
}

pub(crate) fn check_text_ranges_with_dict(
    dict: &spellbook::Dictionary,
    custom_lower: &HashSet<String>,
    ignored_lower: &HashSet<String>,
    text: &str,
    skip_ranges: &[Range<usize>],
) -> Vec<Range<usize>> {
    let words = extract_prose_words(text, skip_ranges);
    let mut errors = Vec::new();
    for range in words {
        let word = &text[range.clone()];
        if !check_word_with_dict(dict, custom_lower, ignored_lower, word) {
            errors.push(range);
        }
    }
    errors
}

pub(crate) fn suggest_with_dict(dict: &spellbook::Dictionary, word: &str) -> Vec<String> {
    let mut raw = Vec::new();
    let query = if word.contains('\u{2019}') {
        std::borrow::Cow::Owned(word.replace('\u{2019}', "'"))
    } else {
        std::borrow::Cow::Borrowed(word)
    };
    dict.suggest(&query, &mut raw);
    let mut out = Vec::with_capacity(MAX_SPELLCHECK_SUGGESTIONS);
    for candidate in raw {
        if !candidate.is_empty() && candidate != word && !out.contains(&candidate) {
            out.push(candidate);
            if out.len() >= MAX_SPELLCHECK_SUGGESTIONS {
                break;
            }
        }
    }
    out
}

pub(crate) const SPELLCHECK_RING_WIDTH: f32 = 2.0;
pub(crate) const SPELLCHECK_CORNER_RADIUS: f32 = 0.0;
pub(crate) const SPELLCHECK_PAD: f32 = 1.5;
pub(crate) const SPELLCHECK_VPAD: f32 = 0.5;
pub(crate) const MAX_A11Y_MISSPELLED_PREVIEW: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SpellcheckStatusEvent {
    SuggestionsReady {
        word: String,
        count: usize,
    },
    NoSuggestions {
        word: String,
    },
    Replaced {
        original: String,
        replacement: String,
    },
    AddedToDictionary {
        word: String,
    },
    RemovedFromDictionary {
        word: String,
    },
    IgnoredInDocument {
        word: String,
    },
}

impl SpellcheckStatusEvent {
    pub(crate) fn format(&self, lang: crate::i18n::Language) -> String {
        match self {
            Self::SuggestionsReady { word, count } => {
                crate::i18n::spellcheck_suggestions_ready_status(lang, word, *count)
            }
            Self::NoSuggestions { word } => {
                crate::i18n::spellcheck_no_suggestions_status(lang, word)
            }
            Self::Replaced {
                original,
                replacement,
            } => crate::i18n::spellcheck_replaced_status(lang, original, replacement),
            Self::AddedToDictionary { word } => {
                crate::i18n::spellcheck_added_to_dictionary_status(lang, word)
            }
            Self::RemovedFromDictionary { word } => {
                crate::i18n::spellcheck_removed_from_dictionary_status(lang, word)
            }
            Self::IgnoredInDocument { word } => {
                crate::i18n::spellcheck_ignored_in_document_status(lang, word)
            }
        }
    }

    pub(crate) fn is_dictionary_event(&self) -> bool {
        matches!(
            self,
            Self::AddedToDictionary { .. } | Self::RemovedFromDictionary { .. }
        )
    }
}

pub(crate) fn spellcheck_highlight_colors(k: &Kit) -> (rune::Color, rune::Color) {
    use crate::settings::ThemePreset;
    match ThemePreset::from_kit(k) {
        ThemePreset::Light => (
            rune::oklch(0.60, 0.20, 22.0).alpha(0.12),
            rune::oklch(0.50, 0.21, 22.0).alpha(0.95),
        ),
        ThemePreset::Sepia => (
            rune::oklch(0.58, 0.19, 22.0).alpha(0.12),
            rune::oklch(0.46, 0.20, 22.0).alpha(0.95),
        ),
        ThemePreset::SolarizedLight => (
            rune::oklch(0.58, 0.20, 22.0).alpha(0.12),
            rune::oklch(0.47, 0.20, 22.0).alpha(0.95),
        ),
        ThemePreset::Dark => (
            rune::oklch(0.66, 0.19, 22.0).alpha(0.18),
            rune::oklch(0.76, 0.18, 22.0).alpha(0.95),
        ),
        ThemePreset::Nord => (
            rune::oklch(0.66, 0.17, 22.0).alpha(0.16),
            rune::oklch(0.83, 0.15, 20.0).alpha(0.96),
        ),
        ThemePreset::SolarizedDark => (
            rune::oklch(0.66, 0.19, 22.0).alpha(0.18),
            rune::oklch(0.78, 0.18, 22.0).alpha(0.96),
        ),
    }
}

pub(crate) fn spellcheck_text_highlight(
    range: Range<usize>,
    bg: rune::Color,
    ring: rune::Color,
) -> TextHighlight {
    TextHighlight::new(range, bg)
        .ring(ring, SPELLCHECK_RING_WIDTH)
        .pad(SPELLCHECK_PAD)
        .vpad(SPELLCHECK_VPAD)
        .radius(SPELLCHECK_CORNER_RADIUS)
}

pub(crate) fn spellcheck_highlights_for_ranges(
    ranges: &[Range<usize>],
    text: &str,
    k: &Kit,
) -> Vec<TextHighlight> {
    if ranges.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let len = text.len();
    let (bg, ring) = spellcheck_highlight_colors(k);
    let mut out = Vec::with_capacity(ranges.len().min(MAX_SOURCE_SPELL_HIGHLIGHTS));
    for r in ranges.iter().take(MAX_SOURCE_SPELL_HIGHLIGHTS) {
        if r.start < r.end
            && r.end <= len
            && text.is_char_boundary(r.start)
            && text.is_char_boundary(r.end)
        {
            out.push(spellcheck_text_highlight(r.clone(), bg, ring));
        }
    }
    out
}

pub(crate) fn misspelling_summary_description(
    ranges: &[Range<usize>],
    text: &str,
    lang: crate::i18n::Language,
) -> Option<String> {
    if ranges.is_empty() || text.is_empty() {
        return None;
    }
    let len = text.len();
    let mut total = 0usize;
    let mut preview: Vec<&str> = Vec::with_capacity(MAX_A11Y_MISSPELLED_PREVIEW);
    for r in ranges {
        if r.start < r.end
            && r.end <= len
            && text.is_char_boundary(r.start)
            && text.is_char_boundary(r.end)
        {
            total += 1;
            if preview.len() < MAX_A11Y_MISSPELLED_PREVIEW {
                preview.push(&text[r.clone()]);
            }
        }
    }
    if total == 0 {
        return None;
    }
    let remainder = total.saturating_sub(preview.len());
    Some(crate::i18n::spellcheck_misspelling_summary(
        lang, total, &preview, remainder,
    ))
}

pub(crate) type SpellcheckDebounceKey = (u64, u64, u8, u64, usize, usize, Option<u64>);

#[derive(Clone, Debug, Default)]
pub(crate) struct SpellcheckDocumentState {
    pub(crate) block_errors: HashMap<u64, Vec<Range<usize>>>,
    pub(crate) checked_block_revs: HashMap<u64, u64>,
    pub(crate) in_flight_block_revs: HashMap<u64, u64>,
    pub(crate) checked_blocks_epoch: Option<u64>,
    pub(crate) in_flight_key: Option<(u64, u64, u8, u64)>,
    pub(crate) source_errors: Vec<Range<usize>>,
    pub(crate) checked_source_key: Option<(u64, u64, u64)>,
    pub(crate) in_flight_source_key: Option<(u64, u64, u64)>,
    pub(crate) ignored_words: HashSet<String>,
    pub(crate) ignored_rev: u64,
    pub(crate) pruned_structure_rev: u64,
    pub(crate) debounce_key: Option<SpellcheckDebounceKey>,
    pub(crate) debounce_at: Option<f64>,
    pub(crate) results_rev: u64,
    #[cfg(test)]
    pub(crate) last_enqueued_rich_block_ids: Vec<u64>,
}

impl SpellcheckDocumentState {
    pub(crate) fn clear_results(&mut self) -> bool {
        let had = !self.block_errors.is_empty() || !self.source_errors.is_empty();
        self.block_errors.clear();
        self.checked_block_revs.clear();
        self.in_flight_block_revs.clear();
        self.checked_blocks_epoch = None;
        self.in_flight_key = None;
        self.source_errors.clear();
        self.checked_source_key = None;
        self.in_flight_source_key = None;
        self.debounce_key = None;
        self.debounce_at = None;
        if had {
            self.results_rev = self.results_rev.wrapping_add(1);
        }
        had
    }

    pub(crate) fn invalidate(&mut self) {
        let _ = self.clear_results();
    }

    pub(crate) fn invalidate_block(&mut self, block_id: u64) {
        self.checked_block_revs.remove(&block_id);
        self.in_flight_block_revs.remove(&block_id);
        self.debounce_key = None;
        self.debounce_at = None;
    }

    pub(crate) fn invalidate_source(&mut self) {
        self.checked_source_key = None;
        self.in_flight_source_key = None;
        self.debounce_key = None;
        self.debounce_at = None;
    }

    pub(crate) fn block_ranges(&self, block_id: u64) -> &[Range<usize>] {
        self.block_errors.get(&block_id).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn block_spell_sig(&self, block_id: u64) -> u64 {
        let ranges = self.block_ranges(block_id);
        if ranges.is_empty() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        ranges.len().hash(&mut h);
        for r in ranges {
            r.start.hash(&mut h);
            r.end.hash(&mut h);
        }
        h.finish()
    }

    pub(crate) fn misspelled_range_at_block(
        &self,
        block_id: u64,
        offset: usize,
    ) -> Option<Range<usize>> {
        self.block_ranges(block_id)
            .iter()
            .find(|r| r.start <= offset && offset <= r.end)
            .cloned()
    }

    pub(crate) fn misspelled_range_at_source(&self, offset: usize) -> Option<Range<usize>> {
        self.source_errors
            .iter()
            .find(|r| r.start <= offset && offset <= r.end)
            .cloned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SpellcheckTarget {
    RichBlock { block_id: u64, range: Range<usize> },
    Source { range: Range<usize> },
}

#[derive(Clone, Debug)]
pub(crate) struct SpellcheckContextMenuState {
    pub(crate) tab_id: u64,
    pub(crate) target: SpellcheckTarget,
    pub(crate) word: String,
    pub(crate) suggestions: Vec<String>,
    pub(crate) loading_suggestions: bool,
    pub(crate) suggest_request_id: u64,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

pub(crate) struct SpellcheckRichBlockInput {
    pub(crate) block_id: u64,
    pub(crate) block_rev: u64,
    pub(crate) text: String,
    pub(crate) marks: Vec<MarkRange>,
}

pub(crate) struct CheckDocumentJob {
    pub(crate) tab_id: u64,
    pub(crate) edit_rev: u64,
    pub(crate) settings_epoch: u64,
    pub(crate) mode_tag: u8,
    pub(crate) ignored_rev: u64,
    pub(crate) language: String,
    pub(crate) dicts_dir: Option<PathBuf>,
    pub(crate) custom_words: Vec<String>,
    pub(crate) ignored_words: HashSet<String>,
    pub(crate) rich_blocks: Option<Vec<SpellcheckRichBlockInput>>,
    pub(crate) source_text: Option<String>,
    pub(crate) handle: Option<AppHandle<State>>,
}

pub(crate) struct SuggestWordJob {
    pub(crate) request_id: u64,
    pub(crate) word: String,
    pub(crate) language: String,
    pub(crate) dicts_dir: Option<PathBuf>,
    pub(crate) custom_words_epoch: u64,
    pub(crate) custom_words: Vec<String>,
    pub(crate) handle: Option<AppHandle<State>>,
}

pub(crate) enum SpellcheckJob {
    Check(CheckDocumentJob),
    Suggest(SuggestWordJob),
}

pub(crate) enum SpellcheckResult {
    Check {
        tab_id: u64,
        edit_rev: u64,
        settings_epoch: u64,
        mode_tag: u8,
        ignored_rev: u64,
        checked_blocks: Option<Vec<(u64, u64)>>,
        block_errors: Option<HashMap<u64, Vec<Range<usize>>>>,
        source_errors: Option<Vec<Range<usize>>>,
    },
    Suggest {
        request_id: u64,
        suggestions: Vec<String>,
    },
}

#[derive(Default)]
pub(crate) struct SpellcheckWorkerQueue {
    suggest: Option<SuggestWordJob>,
    checks: BTreeMap<u64, CheckDocumentJob>,
}

impl WorkerQueue<SpellcheckJob> for SpellcheckWorkerQueue {
    fn pop_next(&mut self) -> Option<SpellcheckJob> {
        if let Some(s) = self.suggest.take() {
            return Some(SpellcheckJob::Suggest(s));
        }
        self.checks
            .pop_first()
            .map(|(_, job)| SpellcheckJob::Check(job))
    }

    fn is_empty(&self) -> bool {
        self.suggest.is_none() && self.checks.is_empty()
    }

    fn clear_pending(&mut self) {
        self.suggest = None;
        self.checks.clear();
    }
}

pub(crate) struct SpellcheckWorkerPolicy;

impl WorkerPolicy for SpellcheckWorkerPolicy {
    type Queue = SpellcheckWorkerQueue;
    type Job = SpellcheckJob;
    type EnqueueOutput = ();
    type Result = SpellcheckResult;
    type Wake = Option<AppHandle<State>>;

    const THREAD_NAME: &'static str = "mdx-spellcheck";
    const CLEAR_PENDING_ON_DROP: bool = true;
    const WAKE_ON_FALLBACK: bool = false;

    fn enqueue(queue: &mut Self::Queue, job: Self::Job) -> Self::EnqueueOutput {
        match job {
            SpellcheckJob::Suggest(s) => {
                queue.suggest = Some(s);
            }
            SpellcheckJob::Check(mut c) => {
                if let Some(prev) = queue.checks.remove(&c.tab_id)
                    && prev.edit_rev == c.edit_rev
                    && prev.settings_epoch == c.settings_epoch
                    && prev.mode_tag == c.mode_tag
                    && prev.ignored_rev == c.ignored_rev
                {
                    if let Some(prev_blocks) = prev.rich_blocks {
                        match &mut c.rich_blocks {
                            Some(next_blocks) => {
                                let existing: HashSet<u64> =
                                    next_blocks.iter().map(|b| b.block_id).collect();
                                for item in prev_blocks {
                                    if !existing.contains(&item.block_id) {
                                        next_blocks.push(item);
                                    }
                                }
                            }
                            None => {
                                c.rich_blocks = Some(prev_blocks);
                            }
                        }
                    }
                    if c.source_text.is_none() {
                        c.source_text = prev.source_text;
                    }
                }
                queue.checks.insert(c.tab_id, c);
            }
        }
    }

    fn execute(job: Self::Job) -> Option<(Self::Result, Self::Wake)> {
        match job {
            SpellcheckJob::Check(c) => {
                let (checked_blocks, block_errors, source_errors) = with_cached_dictionary(
                    &c.language,
                    c.dicts_dir.as_deref(),
                    c.settings_epoch,
                    &c.custom_words,
                    |dict, custom_lower| {
                        let (checked, blocks) = match c.rich_blocks.as_ref() {
                            Some(items) => {
                                let mut checked = Vec::with_capacity(items.len());
                                let mut map = HashMap::new();
                                for item in items {
                                    checked.push((item.block_id, item.block_rev));
                                    let skips = collect_rich_skip_ranges(&item.text, &item.marks);
                                    let errs = check_text_ranges_with_dict(
                                        dict,
                                        custom_lower,
                                        &c.ignored_words,
                                        &item.text,
                                        &skips,
                                    );
                                    if !errs.is_empty() {
                                        map.insert(item.block_id, errs);
                                    }
                                }
                                (Some(checked), Some(map))
                            }
                            None => (None, None),
                        };
                        let source = c.source_text.as_deref().map(|src| {
                            let skips = collect_source_skip_ranges(src);
                            check_text_ranges_with_dict(
                                dict,
                                custom_lower,
                                &c.ignored_words,
                                src,
                                &skips,
                            )
                        });
                        (checked, blocks, source)
                    },
                )
                .unwrap_or((None, None, None));
                Some((
                    SpellcheckResult::Check {
                        tab_id: c.tab_id,
                        edit_rev: c.edit_rev,
                        settings_epoch: c.settings_epoch,
                        mode_tag: c.mode_tag,
                        ignored_rev: c.ignored_rev,
                        checked_blocks,
                        block_errors,
                        source_errors,
                    },
                    c.handle,
                ))
            }
            SpellcheckJob::Suggest(s) => {
                let suggestions = with_cached_dictionary(
                    &s.language,
                    s.dicts_dir.as_deref(),
                    s.custom_words_epoch,
                    &s.custom_words,
                    |dict, _| suggest_with_dict(dict, &s.word),
                )
                .unwrap_or_default();
                Some((
                    SpellcheckResult::Suggest {
                        request_id: s.request_id,
                        suggestions,
                    },
                    s.handle,
                ))
            }
        }
    }

    fn wake(wake: Self::Wake) {
        if let Some(handle) = wake {
            handle.wake();
        }
    }
}

#[derive(Default)]
pub(crate) struct SpellcheckWorker {
    inner: SingleThreadWorker<SpellcheckWorkerPolicy>,
}

impl SpellcheckWorker {
    pub(crate) fn enqueue_check(&mut self, job: CheckDocumentJob) {
        self.inner.enqueue(SpellcheckJob::Check(job));
    }

    pub(crate) fn enqueue_suggest(&mut self, job: SuggestWordJob) {
        self.inner.enqueue(SpellcheckJob::Suggest(job));
    }

    pub(crate) fn drain_completed(&self) -> Vec<SpellcheckResult> {
        self.inner.drain_completed()
    }

    pub(crate) fn has_pending_or_in_flight(&self) -> bool {
        self.inner.has_pending_or_in_flight()
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        self.inner.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_en_us_dictionary_checks_and_suggests() {
        let dict = load_dictionary(DEFAULT_SPELLCHECK_LANGUAGE, None, &[])
            .expect("bundled en_US dictionary must load");
        assert!(dict.check("hello"));
        assert!(dict.check("world"));
        assert!(dict.check("don't"));
        assert!(!dict.check("teh"));
        assert!(!dict.check("speling"));

        let suggestions = suggest_with_dict(&dict, "speling");
        assert!(!suggestions.is_empty());
        assert!(suggestions.len() <= MAX_SPELLCHECK_SUGGESTIONS);
        assert!(
            suggestions.iter().any(|s| s == "spelling"),
            "expected 'spelling' in suggestions: {suggestions:?}"
        );
    }

    #[test]
    fn custom_dictionary_words_are_normalized_and_accepted() {
        let normalized = normalize_custom_words(vec![
            "  MdxTerm  ".into(),
            "mdxterm".into(),
            "".into(),
            "has space".into(),
            "AlphaTerm".into(),
        ]);
        assert_eq!(normalized, vec!["AlphaTerm", "MdxTerm"]);

        let dict = load_dictionary(DEFAULT_SPELLCHECK_LANGUAGE, None, &normalized)
            .expect("bundled en_US with custom words must load");
        let custom_lower: HashSet<String> = normalized.iter().map(|w| w.to_lowercase()).collect();
        let ignored = HashSet::new();
        let errs = check_text_ranges_with_dict(
            &dict,
            &custom_lower,
            &ignored,
            "Using AlphaTerm and mdxterm with wrngword.",
            &[],
        );
        let words: Vec<&str> = errs
            .iter()
            .map(|r| &"Using AlphaTerm and mdxterm with wrngword."[r.clone()])
            .collect();
        assert_eq!(words, vec!["wrngword"]);
    }

    #[test]
    fn user_installed_hunspell_dictionary_loaded_from_config_dir() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.json");
        let dicts_dir = dir.path().join("dictionaries");
        std::fs::create_dir_all(&dicts_dir).unwrap();
        std::fs::write(dicts_dir.join("fr_FR.aff"), "SET UTF-8\n").unwrap();
        std::fs::write(dicts_dir.join("fr_FR.dic"), "2\nbonjour\nmonde\n").unwrap();

        let langs = discover_available_languages(Some(&cfg_path));
        assert_eq!(langs, vec!["en_US", "fr_FR"]);

        let dict = load_dictionary("fr_FR", Some(&dicts_dir), &[]).unwrap();
        assert!(dict.check("bonjour"));
        assert!(dict.check("monde"));
        assert!(!dict.check("hello"));
    }

    #[test]
    fn rich_skip_ranges_skip_code_math_footnotes_and_urls() {
        let text = "Check codetypo and $alphatypo + beta$ and [^fnref] and https://exampel.com/typpo and wrngword.";
        let code_start = text.find("codetypo").unwrap();
        let code_end = code_start + "codetypo".len();
        let marks = vec![MarkRange::new(code_start..code_end, Mark::Code)];

        let skips = collect_rich_skip_ranges(text, &marks);
        let dict = load_dictionary(DEFAULT_SPELLCHECK_LANGUAGE, None, &[]).unwrap();
        let errs =
            check_text_ranges_with_dict(&dict, &HashSet::new(), &HashSet::new(), text, &skips);
        let flagged: Vec<&str> = errs.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(flagged, vec!["wrngword"]);
    }

    #[test]
    fn source_skip_ranges_skip_frontmatter_fences_code_math_links_and_urls() {
        let md = "\
---
titl: frontmattertypo
---

Normal prose with a speling error.

```rust
let fn_typpo = wrngident();
```

Inline `codetypo` and math $x_{typpo}$ and $$\\frac{a}{typpo}$$ and [good link](https://exampel.com/typpo) and <https://otherexampel.org/badpath>.
";
        let skips = collect_source_skip_ranges(md);
        let dict = load_dictionary(DEFAULT_SPELLCHECK_LANGUAGE, None, &[]).unwrap();
        let errs = check_text_ranges_with_dict(&dict, &HashSet::new(), &HashSet::new(), md, &skips);
        let flagged: Vec<&str> = errs.iter().map(|r| &md[r.clone()]).collect();
        assert_eq!(flagged, vec!["speling"]);
    }

    #[test]
    fn cjk_text_is_not_flagged_by_latin_dictionary() {
        let text = "这是一段中文 mixed with speling error 和更多中文";
        let dict = load_dictionary(DEFAULT_SPELLCHECK_LANGUAGE, None, &[]).unwrap();
        let errs = check_text_ranges_with_dict(&dict, &HashSet::new(), &HashSet::new(), text, &[]);
        let flagged: Vec<&str> = errs.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(flagged, vec!["speling"]);
    }

    #[test]
    fn cjk_and_multibyte_skip_ranges_and_prose_extraction_never_panic() {
        let dict = load_dictionary(DEFAULT_SPELLCHECK_LANGUAGE, None, &[]).unwrap();

        let pure_cjk = "会议纪要";
        assert!(collect_rich_skip_ranges(pure_cjk, &[]).is_empty());
        assert!(collect_source_skip_ranges(pure_cjk).is_empty());
        assert!(
            check_text_ranges_with_dict(&dict, &HashSet::new(), &HashSet::new(), pure_cjk, &[])
                .is_empty()
        );

        let mixed = "联系alice@example.com或访问https://exampel.com/文档 和www.exampel.org 即可，🚀café 这里有个 speling 错误";
        let rich_skips = collect_rich_skip_ranges(mixed, &[]);
        let source_skips = collect_source_skip_ranges(mixed);
        for skips in [&rich_skips, &source_skips] {
            let errs =
                check_text_ranges_with_dict(&dict, &HashSet::new(), &HashSet::new(), mixed, skips);
            let flagged: Vec<&str> = errs.iter().map(|r| &mixed[r.clone()]).collect();
            assert_eq!(flagged, vec!["café", "speling"]);
        }

        let words = extract_prose_words("会议纪要 speling", &[0..0, 3..3]);
        let extracted: Vec<&str> = words
            .iter()
            .map(|r| &"会议纪要 speling"[r.clone()])
            .collect();
        assert_eq!(extracted, vec!["speling"]);
    }
}
