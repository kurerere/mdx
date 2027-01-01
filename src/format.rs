use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rune::{
    Align, Block, ClipboardContent, Cx, El, Icon, Key, KeyEvent, Mark, MarkRange, Orientation,
    ScrollSpec, Side, TextEdit, Tx, col, el, icon, row, text, text_input,
};
use rune_kit::{Kit, ScrollBar};

use crate::app::{OverlayKind, PendingImageSave};
use crate::doc_store::BlockStore;
use crate::document::{OpenDocument, PreviewPasteOutcome};
use crate::i18n::{Language, strings};
use crate::rich_md::{EditorBlock, RichBlockKind};
use crate::settings::{AttachmentFolderMode, AttachmentSettings, sanitize_attachment_subfolder};
use crate::table::{cell_key, subtle_scrollbar_style};
use crate::{DocumentMode, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineFormat {
    Bold,
    Italic,
    Strike,
    Code,
    Link,
}

#[derive(Clone, Debug)]
struct CachedLinkOpen {
    raw_url: String,
    active_doc_path: Option<PathBuf>,
    error: Option<crate::document::LinkTargetError>,
}

#[derive(Clone, Debug)]
pub(crate) struct LinkPopoverState {
    pub(crate) block_id: u64,
    pub(crate) table_cell: Option<(usize, usize)>,
    pub(crate) range: Range<usize>,
    pub(crate) url_edit: TextEdit,
    pub(crate) has_existing_link: bool,
    cached_can_open: RefCell<Option<CachedLinkOpen>>,
}

impl LinkPopoverState {
    pub(crate) fn new(
        block_id: u64,
        table_cell: Option<(usize, usize)>,
        range: Range<usize>,
        url_edit: TextEdit,
        has_existing_link: bool,
    ) -> Self {
        Self {
            block_id,
            table_cell,
            range,
            url_edit,
            has_existing_link,
            cached_can_open: RefCell::new(None),
        }
    }

    pub(crate) fn effective_url(&self) -> String {
        self.url_edit.text.trim().to_owned()
    }

    pub(crate) fn link_error(
        &self,
        active_doc_path: Option<&Path>,
    ) -> Option<crate::document::LinkTargetError> {
        let effective = self.effective_url();
        if let Some(cached) = self.cached_can_open.borrow().as_ref()
            && cached.raw_url == effective
            && cached.active_doc_path.as_deref() == active_doc_path
        {
            return cached.error.clone();
        }
        let error = crate::document::resolve_link_target_result(&effective, active_doc_path).err();
        *self.cached_can_open.borrow_mut() = Some(CachedLinkOpen {
            raw_url: effective,
            active_doc_path: active_doc_path.map(Path::to_path_buf),
            error: error.clone(),
        });
        error
    }
}

static BOLD_ICON: Icon = Icon {
    name: "mdx-fmt-bold",
    view: 16.0,
    body: concat!(
        r#"<path d="M4.5 3.5H8.8C10.5 3.5 11.7 4.5 11.7 6C11.7 7.1 11 7.9 10 8.2C11.3 8.5 12.2 9.4 12.2 10.8C12.2 12.4 10.9 13.5 9 13.5H4.5V3.5Z" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/>"#,
        r#"<path d="M4.5 8.2H9.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
    ),
};

static ITALIC_ICON: Icon = Icon {
    name: "mdx-fmt-italic",
    view: 16.0,
    body: r#"<path d="M9.8 3.5L6.2 13.5M7 3.5H12M4 13.5H9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};

static STRIKE_ICON: Icon = Icon {
    name: "mdx-fmt-strike",
    view: 16.0,
    body: concat!(
        r#"<path d="M2.8 8.2H13.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
        r#"<path d="M11.2 4.8C10.5 3.9 9.4 3.4 8 3.4C6.2 3.4 5 4.3 5 5.6C5 6.4 5.5 7 6.3 7.3M4.8 11.4C5.5 12.4 6.6 12.9 8.1 12.9C10 12.9 11.2 12 11.2 10.6C11.2 10.1 11 9.6 10.6 9.3" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
    ),
};

static INLINE_CODE_ICON: Icon = Icon {
    name: "mdx-fmt-code",
    view: 16.0,
    body: r#"<path d="M5.5 5L2.5 8L5.5 11M10.5 5L13.5 8L10.5 11M9 3.8L7 12.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static LINK_ICON: Icon = Icon {
    name: "mdx-fmt-link",
    view: 16.0,
    body: concat!(
        r#"<path d="M6.8 9.2L9.2 6.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
        r#"<path d="M9.5 10.2L8.3 11.4C7.2 12.5 5.4 12.5 4.3 11.4C3.2 10.3 3.2 8.5 4.3 7.4L5.5 6.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
        r#"<path d="M6.5 5.8L7.7 4.6C8.8 3.5 10.6 3.5 11.7 4.6C12.8 5.7 12.8 7.5 11.7 8.6L10.5 9.8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
    ),
};

pub(crate) fn selection_range(edit: &TextEdit) -> Option<Range<usize>> {
    let lo = edit.anchor.min(edit.focus).min(edit.text.len());
    let hi = edit.anchor.max(edit.focus).min(edit.text.len());
    (lo < hi && edit.text.is_char_boundary(lo) && edit.text.is_char_boundary(hi)).then_some(lo..hi)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoPairOutcome {
    NotHandled,
    InsertedPair,
    WrappedSelection,
    SkippedClosing(char),
}

pub(crate) fn single_char_text(txt: &str) -> Option<char> {
    let mut chars = txt.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some(ch)
}

pub(crate) fn closing_delimiter_for(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '*' => Some('*'),
        '_' => Some('_'),
        '`' => Some('`'),
        '$' => Some('$'),
        '~' => Some('~'),
        _ => None,
    }
}

pub(crate) fn is_auto_pair_closing(ch: char) -> bool {
    matches!(
        ch,
        ')' | ']' | '}' | '"' | '\'' | '*' | '_' | '`' | '$' | '~'
    )
}

pub(crate) fn is_auto_pair_char(ch: char) -> bool {
    closing_delimiter_for(ch).is_some() || is_auto_pair_closing(ch)
}

pub(crate) fn is_markdown_delimiter(ch: char) -> bool {
    matches!(ch, '*' | '_' | '`' | '$' | '~')
}

fn remap_marks_for_insert(edit: &mut TextEdit, pos: usize, delta: usize) {
    if delta == 0 || edit.marks().is_empty() {
        return;
    }
    let mut marks = Vec::with_capacity(edit.marks().len());
    for m in edit.marks() {
        let s = if m.start >= pos {
            m.start + delta
        } else {
            m.start
        };
        let e = if m.end > pos { m.end + delta } else { m.end };
        if s < e {
            marks.push(MarkRange::new(s..e, m.mark.clone()));
        }
    }
    edit.set_marks(marks);
}

fn remap_marks_for_wrap(
    edit: &mut TextEdit,
    lo: usize,
    hi: usize,
    open_len: usize,
    close_len: usize,
) {
    if edit.marks().is_empty() {
        return;
    }
    let total = open_len + close_len;
    let mut marks = Vec::with_capacity(edit.marks().len());
    for m in edit.marks() {
        let s = if m.start < lo {
            m.start
        } else if m.start < hi {
            m.start + open_len
        } else {
            m.start + total
        };
        let e = if m.end <= lo {
            m.end
        } else if m.end <= hi {
            m.end + open_len
        } else {
            m.end + total
        };
        if s < e {
            marks.push(MarkRange::new(s..e, m.mark.clone()));
        }
    }
    edit.set_marks(marks);
}

fn remap_marks_for_delete(edit: &mut TextEdit, del_start: usize, del_end: usize) {
    if del_start >= del_end || edit.marks().is_empty() {
        return;
    }
    let del_len = del_end - del_start;
    let map_pos = |p: usize| -> usize {
        if p <= del_start {
            p
        } else if p <= del_end {
            del_start
        } else {
            p - del_len
        }
    };
    let mut marks = Vec::with_capacity(edit.marks().len());
    for m in edit.marks() {
        let s = map_pos(m.start);
        let e = map_pos(m.end);
        if s < e {
            marks.push(MarkRange::new(s..e, m.mark.clone()));
        }
    }
    edit.set_marks(marks);
}

pub(crate) fn apply_auto_pair_text(edit: &mut TextEdit, ch: char) -> AutoPairOutcome {
    if edit.is_composing() {
        return AutoPairOutcome::NotHandled;
    }
    let len = edit.text.len();
    let reversed = edit.anchor > edit.focus;
    let lo = edit
        .text
        .floor_char_boundary(edit.anchor.min(edit.focus).min(len));
    let hi = edit
        .text
        .ceil_char_boundary(edit.anchor.max(edit.focus).min(len));

    if lo < hi {
        let Some(close) = closing_delimiter_for(ch) else {
            return AutoPairOutcome::NotHandled;
        };
        let open_len = ch.len_utf8();
        let close_len = close.len_utf8();
        let selected = edit.text[lo..hi].to_owned();
        let mut replacement = String::with_capacity(open_len + selected.len() + close_len);
        replacement.push(ch);
        replacement.push_str(&selected);
        replacement.push(close);
        edit.text.replace_range(lo..hi, &replacement);
        remap_marks_for_wrap(edit, lo, hi, open_len, close_len);
        let new_lo = lo + open_len;
        let new_hi = hi + open_len;
        if reversed {
            edit.set_selection(new_hi, new_lo);
        } else {
            edit.set_selection(new_lo, new_hi);
        }
        return AutoPairOutcome::WrappedSelection;
    }

    let pos = lo;
    if is_auto_pair_closing(ch) && edit.text[pos..].starts_with(ch) {
        edit.set_caret(pos + ch.len_utf8());
        return AutoPairOutcome::SkippedClosing(ch);
    }

    let Some(close) = closing_delimiter_for(ch) else {
        return AutoPairOutcome::NotHandled;
    };

    if close == ch && edit.text[..pos].ends_with(ch) {
        return AutoPairOutcome::NotHandled;
    }

    if matches!(ch, '\'' | '_')
        && edit.text[..pos]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    {
        return AutoPairOutcome::NotHandled;
    }

    let open_len = ch.len_utf8();
    let mut pair = String::with_capacity(open_len + close.len_utf8());
    pair.push(ch);
    pair.push(close);
    edit.text.replace_range(pos..pos, &pair);
    remap_marks_for_insert(edit, pos, pair.len());
    edit.set_caret(pos + open_len);
    AutoPairOutcome::InsertedPair
}

pub(crate) fn apply_auto_pair_backspace(edit: &mut TextEdit) -> bool {
    if edit.is_composing() {
        return false;
    }
    let len = edit.text.len();
    let lo = edit
        .text
        .floor_char_boundary(edit.anchor.min(edit.focus).min(len));
    let hi = edit
        .text
        .ceil_char_boundary(edit.anchor.max(edit.focus).min(len));
    if lo != hi || lo == 0 || lo >= len {
        return false;
    }
    let pos = lo;
    let Some(prev_ch) = edit.text[..pos].chars().next_back() else {
        return false;
    };
    let Some(next_ch) = edit.text[pos..].chars().next() else {
        return false;
    };
    if closing_delimiter_for(prev_ch) != Some(next_ch) {
        return false;
    }
    let del_start = pos - prev_ch.len_utf8();
    let del_end = pos + next_ch.len_utf8();
    edit.text.replace_range(del_start..del_end, "");
    remap_marks_for_delete(edit, del_start, del_end);
    edit.set_caret(del_start);
    true
}

pub(crate) fn apply_rich_format(edit: &mut TextEdit, fmt: InlineFormat) -> bool {
    match fmt {
        InlineFormat::Bold => {
            edit.toggle_mark(Mark::Bold);
            true
        }
        InlineFormat::Italic => {
            edit.toggle_mark(Mark::Italic);
            true
        }
        InlineFormat::Strike => {
            edit.toggle_mark(Mark::Strike);
            true
        }
        InlineFormat::Code => {
            edit.toggle_mark(Mark::Code);
            true
        }
        InlineFormat::Link => false,
    }
}

fn has_surrounding_delim(text: &str, lo: usize, hi: usize, delim: &str) -> bool {
    if delim == "*" {
        let before_stars = text[..lo].bytes().rev().take_while(|&b| b == b'*').count();
        let after_stars = text[hi..].bytes().take_while(|&b| b == b'*').count();
        before_stars % 2 == 1 && after_stars % 2 == 1
    } else if delim == "**" {
        let before_stars = text[..lo].bytes().rev().take_while(|&b| b == b'*').count();
        let after_stars = text[hi..].bytes().take_while(|&b| b == b'*').count();
        before_stars >= 2 && after_stars >= 2
    } else {
        text[..lo].ends_with(delim) && text[hi..].starts_with(delim)
    }
}

fn is_wrapped_inside(selected: &str, delim: &str) -> bool {
    let dlen = delim.len();
    if selected.len() < 2 * dlen || !selected.starts_with(delim) || !selected.ends_with(delim) {
        return false;
    }
    let inner = &selected[dlen..selected.len() - dlen];
    if delim == "*" {
        let leading = selected.bytes().take_while(|&b| b == b'*').count();
        let trailing = selected.bytes().rev().take_while(|&b| b == b'*').count();
        if leading % 2 != 1 || trailing % 2 != 1 {
            return false;
        }
        if leading == 1 && trailing == 1 && inner.contains('*') {
            return false;
        }
        true
    } else if delim == "**" {
        let leading = selected.bytes().take_while(|&b| b == b'*').count();
        let trailing = selected.bytes().rev().take_while(|&b| b == b'*').count();
        leading >= 2 && trailing >= 2 && !inner.contains("**")
    } else {
        !inner.contains(delim)
    }
}

pub(crate) fn apply_source_format(edit: &mut TextEdit, fmt: InlineFormat) -> bool {
    let reversed = edit.anchor > edit.focus;
    let lo = edit.text.floor_char_boundary(edit.anchor.min(edit.focus));
    let hi = edit.text.ceil_char_boundary(edit.anchor.max(edit.focus));

    if fmt == InlineFormat::Link {
        if lo < hi {
            let selected = edit.text[lo..hi].to_owned();
            let replacement = format!("[{selected}](url)");
            let url_start = lo + 1 + selected.len() + 2;
            let url_end = url_start + 3;
            edit.text.replace_range(lo..hi, &replacement);
            edit.set_selection(url_start, url_end);
        } else {
            edit.text.replace_range(lo..lo, "[](url)");
            edit.set_caret(lo + 1);
        }
        return true;
    }

    let delim = match fmt {
        InlineFormat::Bold => "**",
        InlineFormat::Italic => "*",
        InlineFormat::Code => "`",
        InlineFormat::Strike => "~~",
        InlineFormat::Link => unreachable!(),
    };
    let dlen = delim.len();

    if lo == hi {
        if has_surrounding_delim(&edit.text, lo, hi, delim) {
            edit.text.replace_range(lo - dlen..hi + dlen, "");
            edit.set_caret(lo - dlen);
        } else {
            let inserted = format!("{delim}{delim}");
            edit.text.replace_range(lo..lo, &inserted);
            edit.set_caret(lo + dlen);
        }
        return true;
    }

    if has_surrounding_delim(&edit.text, lo, hi, delim) {
        let inner = edit.text[lo..hi].to_owned();
        edit.text.replace_range(lo - dlen..hi + dlen, &inner);
        let new_lo = lo - dlen;
        let new_hi = hi - dlen;
        if reversed {
            edit.set_selection(new_hi, new_lo);
        } else {
            edit.set_selection(new_lo, new_hi);
        }
    } else if is_wrapped_inside(&edit.text[lo..hi], delim) {
        let inner = edit.text[lo + dlen..hi - dlen].to_owned();
        edit.text.replace_range(lo..hi, &inner);
        let new_lo = lo;
        let new_hi = hi - 2 * dlen;
        if reversed {
            edit.set_selection(new_hi, new_lo);
        } else {
            edit.set_selection(new_lo, new_hi);
        }
    } else {
        let selected = edit.text[lo..hi].to_owned();
        let replacement = format!("{delim}{selected}{delim}");
        edit.text.replace_range(lo..hi, &replacement);
        let new_lo = lo + dlen;
        let new_hi = hi + dlen;
        if reversed {
            edit.set_selection(new_hi, new_lo);
        } else {
            edit.set_selection(new_lo, new_hi);
        }
    }
    true
}

pub(crate) fn indent_source_lines(edit: &mut TextEdit, outdent: bool) -> bool {
    let len = edit.text.len();
    let anchor_pos = edit.text.floor_char_boundary(edit.anchor);
    let focus_pos = edit.text.floor_char_boundary(edit.focus);
    let lo = anchor_pos.min(focus_pos);
    let hi = if anchor_pos == focus_pos {
        lo
    } else {
        edit.text.ceil_char_boundary(edit.anchor.max(edit.focus))
    };

    let block_start = edit.text[..lo].rfind('\n').map_or(0, |nl| nl + 1);
    let effective_hi = if lo < hi && edit.text[..hi].ends_with('\n') {
        hi - 1
    } else {
        hi
    };
    let block_end = edit.text[effective_hi..]
        .find('\n')
        .map_or(len, |rel| effective_hi + rel);

    let slice = &edit.text[block_start..block_end];
    let mut new_block = String::with_capacity(slice.len() + 16);
    let mut new_anchor = if anchor_pos <= focus_pos { lo } else { hi };
    let mut new_focus = if anchor_pos <= focus_pos { hi } else { lo };
    let orig_anchor = new_anchor;
    let orig_focus = new_focus;
    let mut changed = false;
    let mut line_start = block_start;

    for (idx, line) in slice.split('\n').enumerate() {
        if idx > 0 {
            new_block.push('\n');
        }
        if outdent {
            let remove_len = if line.starts_with('\t') {
                1
            } else {
                line.bytes().take(2).take_while(|&b| b == b' ').count()
            };
            if remove_len > 0 {
                changed = true;
                let adjust = |orig: usize, cur: &mut usize| {
                    if orig >= line_start + remove_len {
                        *cur -= remove_len;
                    } else if orig > line_start {
                        *cur -= orig - line_start;
                    }
                };
                adjust(orig_anchor, &mut new_anchor);
                adjust(orig_focus, &mut new_focus);
                new_block.push_str(&line[remove_len..]);
            } else {
                new_block.push_str(line);
            }
        } else {
            changed = true;
            if orig_anchor >= line_start {
                new_anchor += 2;
            }
            if orig_focus >= line_start {
                new_focus += 2;
            }
            new_block.push_str("  ");
            new_block.push_str(line);
        }
        line_start += line.len() + 1;
    }

    if !changed {
        return false;
    }

    edit.text.replace_range(block_start..block_end, &new_block);
    edit.set_selection(new_anchor, new_focus);
    true
}

pub(crate) fn command_char(key: &Key) -> Option<char> {
    match key {
        Key::Command(c) => Some(c.to_ascii_lowercase()),
        Key::Text(s) if s.chars().count() == 1 => s.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    }
}

pub(crate) fn format_shortcut_for_key(ev: &KeyEvent) -> Option<InlineFormat> {
    if !ev.mods.cmd || ev.mods.alt {
        return None;
    }
    let ch = command_char(&ev.key)?;
    if ev.mods.shift {
        return match ch {
            'x' => Some(InlineFormat::Strike),
            _ => None,
        };
    }
    match ch {
        'b' => Some(InlineFormat::Bold),
        'i' => Some(InlineFormat::Italic),
        'e' | '`' => Some(InlineFormat::Code),
        'k' => Some(InlineFormat::Link),
        _ => None,
    }
}

pub(crate) fn is_http_url(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return false;
    }
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    !rest.is_empty() && !rest.starts_with('/')
}

pub(crate) fn is_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "avif"
    )
}

fn normalize_components(path: &Path) -> Vec<Component<'_>> {
    let mut stack = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(stack.last(), Some(Component::Normal(_))) {
                    stack.pop();
                } else if !matches!(
                    stack.last(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    stack.push(comp);
                }
            }
            _ => stack.push(comp),
        }
    }
    stack
}

fn relative_path_from_dir(target: &Path, base_dir: &Path) -> Option<PathBuf> {
    let t = normalize_components(target);
    let b = normalize_components(base_dir);
    if t.is_empty() || b.is_empty() {
        return None;
    }
    let mut common = 0usize;
    while common < t.len() && common < b.len() && t[common] == b[common] {
        common += 1;
    }
    if target.is_absolute() && base_dir.is_absolute() && common == 0 {
        return None;
    }
    let mut rel = PathBuf::new();
    for _ in common..b.len() {
        rel.push("..");
    }
    for comp in &t[common..] {
        rel.push(comp.as_os_str());
    }
    if rel.as_os_str().is_empty() {
        rel.push(".");
    }
    Some(rel)
}

pub(crate) fn format_markdown_destination(url: &str) -> String {
    if url.chars().any(char::is_whitespace) || url.contains('(') || url.contains(')') {
        format!("<{url}>")
    } else {
        url.to_owned()
    }
}

fn relative_image_url_for_doc(path: &Path, doc_path: Option<&Path>) -> String {
    let resolved = doc_path
        .and_then(|p| p.parent())
        .filter(|dir| !dir.as_os_str().is_empty())
        .and_then(|dir| {
            let abs_dir = if dir.is_absolute() {
                dir.to_path_buf()
            } else {
                std::env::current_dir().ok()?.join(dir)
            };
            let abs_target = if path.is_absolute() {
                path.to_path_buf()
            } else {
                abs_dir.join(path)
            };
            relative_path_from_dir(&abs_target, &abs_dir)
        })
        .unwrap_or_else(|| path.to_path_buf());
    resolved.to_string_lossy().replace('\\', "/")
}

pub(crate) fn markdown_image_for_path(path: &Path, doc_path: Option<&Path>) -> String {
    let alt = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("image");

    let url = relative_image_url_for_doc(path, doc_path);
    let dest = format_markdown_destination(&url);
    format!("![{alt}]({dest})")
}

fn decode_percent_spaces(s: &str) -> String {
    s.replace("%20", " ")
}

pub(crate) fn parse_local_image_text(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return None;
    }
    let unquoted = if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let candidate = if let Some(rest) = unquoted.strip_prefix("file:///") {
        if rest.as_bytes().get(1) == Some(&b':') {
            decode_percent_spaces(rest)
        } else {
            format!("/{}", decode_percent_spaces(rest))
        }
    } else if let Some(rest) = unquoted.strip_prefix("file://") {
        decode_percent_spaces(rest)
    } else {
        unquoted.to_owned()
    };
    let path = PathBuf::from(candidate);
    is_image_path(&path).then_some(path)
}

pub(crate) fn resolve_attachment_dir(
    doc_path: &Path,
    workspace_root: Option<&Path>,
    settings: &AttachmentSettings,
) -> PathBuf {
    let doc_parent = doc_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match settings.folder_mode {
        AttachmentFolderMode::SameFolder => doc_parent.to_path_buf(),
        AttachmentFolderMode::Subfolder => {
            let pattern = sanitize_attachment_subfolder(&settings.subfolder);
            let stem = doc_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("untitled");
            let expanded = pattern.replace("${filename}", stem);
            let safe_rel = sanitize_attachment_subfolder(&expanded);
            doc_parent.join(safe_rel)
        }
        AttachmentFolderMode::CustomFolder => {
            let Some(custom) = settings
                .custom_folder
                .as_deref()
                .filter(|p| !p.as_os_str().is_empty())
            else {
                return doc_parent.to_path_buf();
            };
            if custom.is_absolute() {
                custom.to_path_buf()
            } else if let Some(root) = workspace_root.filter(|p| !p.as_os_str().is_empty()) {
                root.join(custom)
            } else {
                doc_parent.to_path_buf()
            }
        }
    }
}

fn is_in_directory(file_path: &Path, dir: &Path) -> bool {
    let Some(parent) = file_path.parent() else {
        return false;
    };
    if let (Ok(canon_parent), Ok(canon_dir)) =
        (std::fs::canonicalize(parent), std::fs::canonicalize(dir))
    {
        return canon_parent == canon_dir;
    }
    let abs_parent = if parent.is_absolute() {
        parent.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(parent)
    } else {
        parent.to_path_buf()
    };
    let abs_dir = if dir.is_absolute() {
        dir.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(dir)
    } else {
        dir.to_path_buf()
    };
    normalize_components(&abs_parent) == normalize_components(&abs_dir)
}

pub(crate) fn copy_image_into_dir(src_path: &Path, target_dir: &Path) -> std::io::Result<PathBuf> {
    if is_in_directory(src_path, target_dir) {
        return Ok(src_path.to_path_buf());
    }
    std::fs::create_dir_all(target_dir)?;
    let fname = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("image.png");
    let dst_path = allocate_unique_asset_target(target_dir, fname)?;
    std::fs::copy(src_path, &dst_path)?;
    Ok(dst_path)
}

pub(crate) fn save_pasted_png(
    png: &[u8],
    doc_path: &Path,
    workspace_root: Option<&Path>,
    attachments: &AttachmentSettings,
) -> std::io::Result<PathBuf> {
    let dir = resolve_attachment_dir(doc_path, workspace_root, attachments);
    save_pasted_png_in_dir(png, &dir)
}

pub(crate) fn save_pasted_png_in_dir(png: &[u8], dir: &Path) -> std::io::Result<PathBuf> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    save_pasted_png_in_dir_with_millis(png, dir, millis)
}

#[cfg(test)]
fn save_pasted_png_with_millis(
    png: &[u8],
    doc_path: &Path,
    millis: u128,
) -> std::io::Result<PathBuf> {
    let dir = resolve_attachment_dir(doc_path, None, &AttachmentSettings::default());
    save_pasted_png_in_dir_with_millis(png, &dir, millis)
}

fn save_pasted_png_in_dir_with_millis(
    png: &[u8],
    dir: &Path,
    millis: u128,
) -> std::io::Result<PathBuf> {
    const MAX_PASTE_ATTEMPTS: usize = 10_000;

    std::fs::create_dir_all(dir)?;

    for seq in 0..MAX_PASTE_ATTEMPTS {
        let name = if seq == 0 {
            format!("paste-{millis}.png")
        } else {
            format!("paste-{millis}-{seq}.png")
        };
        let target = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(png) {
                    drop(file);
                    let _ = std::fs::remove_file(&target);
                    return Err(err);
                }
                return Ok(target);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique pasted image filename",
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MigratedImage {
    pub(crate) old_urls: Vec<String>,
    pub(crate) new_url: String,
    pub(crate) old_path: PathBuf,
    pub(crate) new_path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextReplacementSpan {
    pub(crate) old_start: usize,
    pub(crate) old_end: usize,
    pub(crate) new_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemapBias {
    Start,
    End,
}

fn build_url_replacement_patterns(
    replacements: &[(String, String)],
    format_dest: bool,
) -> Vec<(String, String)> {
    let mut raw: Vec<(usize, String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (idx, (old, new)) in replacements.iter().enumerate() {
        if old.is_empty() {
            continue;
        }
        if format_dest {
            let dest = format_markdown_destination(new);
            let wrapped = format!("<{old}>");
            if wrapped != dest && seen.insert(wrapped.clone()) {
                raw.push((idx * 2, wrapped, dest.clone()));
            }
            if *old != dest && seen.insert(old.clone()) {
                raw.push((idx * 2 + 1, old.clone(), dest));
            }
        } else if old != new && seen.insert(old.clone()) {
            raw.push((idx, old.clone(), new.clone()));
        }
    }
    raw.sort_by_key(|(idx, pat, _)| (Reverse(pat.len()), *idx));
    raw.into_iter().map(|(_, pat, repl)| (pat, repl)).collect()
}

pub(crate) fn rewrite_urls_with_spans(
    text: &str,
    replacements: &[(String, String)],
    format_dest: bool,
) -> Option<(String, Vec<TextReplacementSpan>)> {
    if text.is_empty() || replacements.is_empty() {
        return None;
    }
    let patterns = build_url_replacement_patterns(replacements, format_dest);
    if patterns.is_empty() {
        return None;
    }
    let mut next_pos: Vec<Option<usize>> = patterns.iter().map(|(pat, _)| text.find(pat)).collect();
    if next_pos.iter().all(Option::is_none) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut spans = Vec::new();
    let mut cursor = 0usize;
    loop {
        let mut best: Option<(usize, usize)> = None;
        for (i, pos_opt) in next_pos.iter().enumerate() {
            let Some(pos) = *pos_opt else {
                continue;
            };
            if best.is_none_or(|(best_pos, _)| pos < best_pos) {
                best = Some((pos, i));
            }
        }
        let Some((match_start, pat_idx)) = best else {
            break;
        };
        let (pat, repl) = &patterns[pat_idx];
        let match_end = match_start + pat.len();
        out.push_str(&text[cursor..match_start]);
        out.push_str(repl);
        spans.push(TextReplacementSpan {
            old_start: match_start,
            old_end: match_end,
            new_len: repl.len(),
        });
        cursor = match_end;
        for (j, pos_opt) in next_pos.iter_mut().enumerate() {
            if pos_opt.is_some_and(|p| p < cursor) {
                *pos_opt = text[cursor..].find(&patterns[j].0).map(|rel| cursor + rel);
            }
        }
    }
    if spans.is_empty() {
        return None;
    }
    out.push_str(&text[cursor..]);
    Some((out, spans))
}

pub(crate) fn remap_offset(pos: usize, spans: &[TextReplacementSpan], bias: RemapBias) -> usize {
    let mut delta: isize = 0;
    for span in spans {
        if pos <= span.old_start {
            break;
        }
        if pos >= span.old_end {
            delta += span.new_len as isize - (span.old_end - span.old_start) as isize;
        } else {
            let new_start = (span.old_start as isize + delta).max(0) as usize;
            return match bias {
                RemapBias::Start => new_start,
                RemapBias::End => new_start + span.new_len,
            };
        }
    }
    (pos as isize + delta).max(0) as usize
}

pub(crate) fn remap_selection_offsets(
    anchor: usize,
    focus: usize,
    spans: &[TextReplacementSpan],
) -> (usize, usize) {
    if anchor == focus {
        let p = remap_offset(focus, spans, RemapBias::End);
        (p, p)
    } else if anchor < focus {
        (
            remap_offset(anchor, spans, RemapBias::Start),
            remap_offset(focus, spans, RemapBias::End),
        )
    } else {
        (
            remap_offset(anchor, spans, RemapBias::End),
            remap_offset(focus, spans, RemapBias::Start),
        )
    }
}

pub(crate) fn remap_mark_ranges(
    marks: &[MarkRange],
    spans: &[TextReplacementSpan],
    replacements: &[(String, String)],
    new_text: Option<&str>,
) -> (Vec<MarkRange>, bool) {
    let mut out = Vec::with_capacity(marks.len());
    let mut changed = false;
    for m in marks {
        let mut start = remap_offset(m.start, spans, RemapBias::Start);
        let mut end = remap_offset(m.end, spans, RemapBias::End);
        if let Some(text) = new_text {
            start = text.floor_char_boundary(start);
            end = text.floor_char_boundary(end);
        }
        if start != m.start || end != m.end {
            changed = true;
        }
        if start >= end {
            changed = true;
            continue;
        }
        let mark = match &m.mark {
            Mark::Link(url) => {
                if let Some((new_url, _)) = rewrite_urls_with_spans(url, replacements, false) {
                    changed = true;
                    Mark::Link(new_url)
                } else {
                    m.mark.clone()
                }
            }
            other => other.clone(),
        };
        out.push(MarkRange::new(start..end, mark));
    }
    (out, changed)
}

pub(crate) fn apply_rewritten_text_edit(
    edit: &mut TextEdit,
    new_text: String,
    spans: &[TextReplacementSpan],
    replacements: &[(String, String)],
) {
    let (raw_anchor, raw_focus) = remap_selection_offsets(edit.anchor, edit.focus, spans);
    let new_anchor = new_text.floor_char_boundary(raw_anchor);
    let new_focus = new_text.floor_char_boundary(raw_focus);
    let (new_marks, _) = remap_mark_ranges(edit.marks(), spans, replacements, Some(&new_text));
    let soft_breaks = edit.soft_breaks().to_vec();
    let blocks = if edit.blocks().iter().any(|b| *b != Block::Paragraph) {
        edit.blocks().to_vec()
    } else {
        Vec::new()
    };
    edit.replace_text(new_text);
    if !blocks.is_empty() {
        edit.set_blocks(blocks);
    }
    if !soft_breaks.is_empty() {
        edit.set_soft_breaks(soft_breaks);
    }
    if !new_marks.is_empty() {
        edit.set_marks(new_marks);
    }
    edit.set_selection(new_anchor, new_focus);
}

pub(crate) fn rewrite_text_edit_urls(
    edit: &mut TextEdit,
    replacements: &[(String, String)],
    format_dest: bool,
) -> Option<Vec<TextReplacementSpan>> {
    if let Some((new_text, spans)) = rewrite_urls_with_spans(&edit.text, replacements, format_dest)
    {
        apply_rewritten_text_edit(edit, new_text, &spans, replacements);
        return Some(spans);
    }
    if !edit.marks().is_empty() {
        let (new_marks, marks_changed) =
            remap_mark_ranges(edit.marks(), &[], replacements, Some(&edit.text));
        if marks_changed {
            edit.set_marks(new_marks);
            return Some(Vec::new());
        }
    }
    None
}

fn move_file_cross_device(src: &Path, dst: &Path) -> std::io::Result<()> {
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        }
    }
}

fn allocate_unique_asset_target(assets_dir: &Path, file_name: &str) -> std::io::Result<PathBuf> {
    const MAX_ATTEMPTS: usize = 10_000;
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image");
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("png");

    for seq in 0..MAX_ATTEMPTS {
        let candidate_name = if seq == 0 {
            file_name.to_owned()
        } else {
            format!("{stem}-{seq}.{ext}")
        };
        let candidate = assets_dir.join(candidate_name);
        if std::fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique migrated asset filename",
    ))
}

pub(crate) fn migrate_staged_images_in_markdown(
    md: &str,
    staged_dirs: &[std::sync::Arc<tempfile::TempDir>],
    target_doc_path: &Path,
    workspace_root: Option<&Path>,
    attachments: &AttachmentSettings,
) -> std::io::Result<(String, Vec<MigratedImage>)> {
    if staged_dirs.is_empty() {
        return Ok((md.to_owned(), Vec::new()));
    }
    let assets_dir = resolve_attachment_dir(target_doc_path, workspace_root, attachments);

    let mut rewritten = md.to_owned();
    let mut migrated = Vec::new();
    let mut assets_created = false;

    for dir in staged_dirs {
        let entries = match std::fs::read_dir(dir.path()) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let src_path = entry.path();
            if !src_path.is_file() {
                continue;
            }
            let old_url = src_path.to_string_lossy().replace('\\', "/");
            let canon_url = std::fs::canonicalize(&src_path)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .filter(|u| u != &old_url);
            let mut candidate_urls = vec![old_url.clone()];
            if let Some(canon) = canon_url {
                candidate_urls.push(canon);
            }
            let has_match = candidate_urls
                .iter()
                .any(|u| rewritten.contains(u.as_str()) || rewritten.contains(&format!("<{u}>")));
            if !has_match {
                continue;
            }
            if !assets_created {
                std::fs::create_dir_all(&assets_dir)?;
                assets_created = true;
            }
            let fname = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("paste.png");
            let dst_path = allocate_unique_asset_target(&assets_dir, fname)?;
            move_file_cross_device(&src_path, &dst_path)?;

            let new_url = relative_image_url_for_doc(&dst_path, Some(target_doc_path));
            let pairs: Vec<(String, String)> = candidate_urls
                .iter()
                .map(|c| (c.clone(), new_url.clone()))
                .collect();
            if let Some((next_rewritten, _)) = rewrite_urls_with_spans(&rewritten, &pairs, true) {
                rewritten = next_rewritten;
            }
            migrated.push(MigratedImage {
                old_urls: candidate_urls,
                new_url,
                old_path: src_path,
                new_path: dst_path,
            });
        }
    }

    Ok((rewritten, migrated))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SmartPasteOutcome {
    NotHandled,
    Applied,
    DeferredImageSave {
        image: rune::clipboard::ClipboardImage,
        doc_path: Option<PathBuf>,
    },
}

#[cfg(test)]
pub(crate) fn handle_smart_paste(
    edit: &mut TextEdit,
    content: &ClipboardContent,
    doc_path: Option<&Path>,
) -> SmartPasteOutcome {
    if !content.files().is_empty() {
        let imgs: Vec<String> = content
            .files()
            .iter()
            .filter(|p| is_image_path(p))
            .map(|p| markdown_image_for_path(p, doc_path))
            .collect();
        if !imgs.is_empty() {
            edit.insert(&imgs.join("\n"));
            return SmartPasteOutcome::Applied;
        }
    }

    if let Some(image) = content.image()
        && content.text().trim().is_empty()
    {
        return SmartPasteOutcome::DeferredImageSave {
            image: image.clone(),
            doc_path: doc_path.map(Path::to_path_buf),
        };
    }

    let raw = content.text();
    if !raw.is_empty() {
        if selection_range(edit).is_some() && is_http_url(raw) {
            let trimmed = raw.trim();
            edit.set_link(Some(trimmed));
            let end = edit.anchor.max(edit.focus);
            edit.set_caret(end);
            return SmartPasteOutcome::Applied;
        }
        if let Some(img_path) = parse_local_image_text(raw) {
            let md = markdown_image_for_path(&img_path, doc_path);
            edit.insert(&md);
            return SmartPasteOutcome::Applied;
        }
    }

    if let Some(html) = content.html()
        && !html.trim().is_empty()
        && edit.is_rich()
    {
        edit.paste_html(html, raw);
        return SmartPasteOutcome::Applied;
    }

    SmartPasteOutcome::NotHandled
}

pub(crate) fn handle_source_smart_paste(
    edit: &mut TextEdit,
    content: &ClipboardContent,
    doc_path: Option<&Path>,
) -> SmartPasteOutcome {
    if !content.files().is_empty() {
        let imgs: Vec<String> = content
            .files()
            .iter()
            .filter(|p| is_image_path(p))
            .map(|p| markdown_image_for_path(p, doc_path))
            .collect();
        if !imgs.is_empty() {
            edit.insert(&imgs.join("\n"));
            return SmartPasteOutcome::Applied;
        }
    }

    if let Some(image) = content.image()
        && content.text().trim().is_empty()
    {
        return SmartPasteOutcome::DeferredImageSave {
            image: image.clone(),
            doc_path: doc_path.map(Path::to_path_buf),
        };
    }

    let raw = content.text();
    if !raw.is_empty() {
        let lo = edit.text.floor_char_boundary(edit.anchor.min(edit.focus));
        let hi = edit.text.ceil_char_boundary(edit.anchor.max(edit.focus));
        if lo < hi && is_http_url(raw) {
            let trimmed = raw.trim();
            let selected = &edit.text[lo..hi];
            let replacement = format!("[{selected}]({trimmed})");
            let caret = lo + replacement.len();
            edit.text.replace_range(lo..hi, &replacement);
            edit.set_caret(caret);
            return SmartPasteOutcome::Applied;
        }
        if let Some(img_path) = parse_local_image_text(raw) {
            let md = markdown_image_for_path(&img_path, doc_path);
            edit.insert(&md);
            return SmartPasteOutcome::Applied;
        }
    }

    SmartPasteOutcome::NotHandled
}

fn format_shortcut_hint(fmt: InlineFormat, lang: Language) -> String {
    let t = strings(lang);
    let name = match fmt {
        InlineFormat::Bold => t.bold,
        InlineFormat::Italic => t.italic,
        InlineFormat::Strike => t.strike,
        InlineFormat::Code => t.inline_code,
        InlineFormat::Link => t.link,
    };
    let shortcut = if cfg!(target_os = "macos") {
        match fmt {
            InlineFormat::Bold => "⌘B",
            InlineFormat::Italic => "⌘I",
            InlineFormat::Strike => "⌘⇧X",
            InlineFormat::Code => "⌘E",
            InlineFormat::Link => "⌘K",
        }
    } else {
        match fmt {
            InlineFormat::Bold => "Ctrl+B",
            InlineFormat::Italic => "Ctrl+I",
            InlineFormat::Strike => "Ctrl+Shift+X",
            InlineFormat::Code => "Ctrl+E",
            InlineFormat::Link => "Ctrl+K",
        }
    };
    format!("{name} ({shortcut})")
}

struct FormatToolbarSnapshot {
    rich_kind: Option<RichBlockKind>,
    has_bold: bool,
    has_italic: bool,
    has_strike: bool,
    has_code: bool,
    has_link: bool,
}

pub(crate) fn rich_target_edit(
    block: &EditorBlock,
    table_cell: Option<(usize, usize)>,
) -> Option<&TextEdit> {
    match (block, table_cell) {
        (EditorBlock::Rich { edit, .. } | EditorBlock::FootnoteDef { edit, .. }, None) => {
            Some(edit)
        }
        (EditorBlock::Table { table, .. }, Some((r, c))) => table.cell(r, c),
        _ => None,
    }
}

pub(crate) fn rich_target_edit_mut(
    blocks: &mut BlockStore,
    block_id: u64,
    table_cell: Option<(usize, usize)>,
) -> Option<&mut TextEdit> {
    let block = blocks.materialize_by_id_mut(block_id)?;
    match (block, table_cell) {
        (EditorBlock::Rich { edit, .. } | EditorBlock::FootnoteDef { edit, .. }, None) => {
            Some(edit)
        }
        (EditorBlock::Table { table, .. }, Some((r, c))) => {
            table.mark_cell_dirty(r, c);
            table.cell_mut(r, c)
        }
        _ => None,
    }
}

pub(crate) fn target_widget_key(
    blocks: &BlockStore,
    block_id: u64,
    table_cell: Option<(usize, usize)>,
) -> String {
    match table_cell {
        Some((r, c)) => cell_key(block_id, r, c),
        None if blocks.is_footnote_def_id(block_id) => format!("footnote-block-{block_id}"),
        None => format!("rich-block-{block_id}"),
    }
}

pub(crate) fn copy_rich_target(
    s: &State,
    block_id: u64,
    table_cell: Option<(usize, usize)>,
) -> Option<ClipboardContent> {
    let doc = s.active_document()?;
    doc.blocks
        .with_block_by_id(block_id, doc.focused_block, |b| {
            let edit = rich_target_edit(b, table_cell)?;
            crate::selection::rich_selection_clipboard(edit, edit.anchor, edit.focus)
        })
        .flatten()
}

pub(crate) fn handle_rich_format_shortcut_with_state(
    s: &mut State,
    block_id: u64,
    table_cell: Option<(usize, usize)>,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    let Some(fmt) = format_shortcut_for_key(ev) else {
        return false;
    };
    if matches!(fmt, InlineFormat::Link) {
        let return_key = {
            let Some(doc) = s.active_document_mut() else {
                return false;
            };
            let key = target_widget_key(&doc.blocks, block_id, table_cell);
            doc.open_link_popover(block_id, table_cell, tx);
            doc.link_popover.is_some().then_some(key)
        };
        if let Some(key) = return_key {
            s.push_overlay_focus(OverlayKind::LinkPopover, key, false);
        }
        return true;
    }
    let Some(doc) = s.active_document_mut() else {
        return false;
    };
    handle_rich_format_shortcut(doc, block_id, table_cell, ev, tx)
}

pub(crate) fn handle_rich_format_shortcut(
    doc: &mut OpenDocument,
    block_id: u64,
    table_cell: Option<(usize, usize)>,
    ev: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    let Some(fmt) = format_shortcut_for_key(ev) else {
        return false;
    };
    if matches!(fmt, InlineFormat::Link) {
        doc.open_link_popover(block_id, table_cell, tx);
        return true;
    }
    doc.ensure_edit_snapshot(block_id, table_cell);
    let applied = rich_target_edit_mut(&mut doc.blocks, block_id, table_cell)
        .is_some_and(|edit| apply_rich_format(edit, fmt));
    if applied {
        doc.bump_block_rev(block_id);
        doc.refresh_single_block_metadata(block_id);
        doc.mark_block_modified(block_id);
        doc.commit_edit_snapshot(block_id, table_cell, false);
        return true;
    }
    false
}

pub(crate) fn handle_rich_target_paste(
    s: &mut State,
    block_id: u64,
    table_cell: Option<(usize, usize)>,
    content: &ClipboardContent,
    tx: &mut Tx,
) -> bool {
    let tab_id = s.active_tab().id;
    let doc_path = s
        .active_document()
        .and_then(|d| d.path().map(ToOwned::to_owned));
    let outcome = {
        let Some(doc) = s.active_document_mut() else {
            return false;
        };
        doc.paste_clipboard_at_target(block_id, table_cell, content, doc_path.as_deref(), tx)
    };
    match outcome {
        PreviewPasteOutcome::NotHandled => false,
        PreviewPasteOutcome::Applied => {
            s.errors.clear_for_clipboard_image(tab_id);
            true
        }
        PreviewPasteOutcome::DeferredImageSave {
            target,
            insert_offset,
            doc_path,
            image,
        } => {
            s.enqueue_pasted_image_save(
                PendingImageSave {
                    tab_id,
                    target,
                    insert_offset,
                    doc_path,
                    image,
                },
                tx,
            );
            true
        }
    }
}

fn block_type_choice_label(id_suffix: &str, lang: Language) -> &'static str {
    let t = strings(lang);
    match id_suffix {
        "para" => t.convert_paragraph,
        "h1" => t.slash_heading1,
        "h2" => t.slash_heading2,
        "h3" => t.slash_heading3,
        "bullet" => t.slash_bullet_list,
        "numbered" => t.slash_ordered_list,
        "task" => t.task_item,
        "quote" => t.convert_quote,
        "alert-note" => t.slash_alert_note,
        "alert-tip" => t.slash_alert_tip,
        "alert-important" => t.slash_alert_important,
        "alert-warning" => t.slash_alert_warning,
        "alert-caution" => t.slash_alert_caution,
        _ => t.convert_paragraph,
    }
}

pub(crate) const BLOCK_TYPE_CHOICES: &[(&str, &str, RichBlockKind)] = &[
    ("para", "T", RichBlockKind::Paragraph),
    ("h1", "H1", RichBlockKind::Heading(1)),
    ("h2", "H2", RichBlockKind::Heading(2)),
    ("h3", "H3", RichBlockKind::Heading(3)),
    (
        "bullet",
        "•",
        RichBlockKind::Bullet {
            level: 0,
            heading: None,
        },
    ),
    (
        "numbered",
        "1.",
        RichBlockKind::Numbered {
            level: 0,
            heading: None,
        },
    ),
    (
        "task",
        "☑",
        RichBlockKind::Task {
            level: 0,
            checked: false,
        },
    ),
    (
        "quote",
        "❝",
        RichBlockKind::Quote {
            heading: None,
            alert: None,
            continuation: false,
        },
    ),
    (
        "alert-note",
        crate::rich_md::AlertKind::Note.badge(),
        RichBlockKind::Quote {
            heading: None,
            alert: Some(crate::rich_md::AlertKind::Note),
            continuation: false,
        },
    ),
    (
        "alert-tip",
        crate::rich_md::AlertKind::Tip.badge(),
        RichBlockKind::Quote {
            heading: None,
            alert: Some(crate::rich_md::AlertKind::Tip),
            continuation: false,
        },
    ),
    (
        "alert-important",
        crate::rich_md::AlertKind::Important.badge(),
        RichBlockKind::Quote {
            heading: None,
            alert: Some(crate::rich_md::AlertKind::Important),
            continuation: false,
        },
    ),
    (
        "alert-warning",
        crate::rich_md::AlertKind::Warning.badge(),
        RichBlockKind::Quote {
            heading: None,
            alert: Some(crate::rich_md::AlertKind::Warning),
            continuation: false,
        },
    ),
    (
        "alert-caution",
        crate::rich_md::AlertKind::Caution.badge(),
        RichBlockKind::Quote {
            heading: None,
            alert: Some(crate::rich_md::AlertKind::Caution),
            continuation: false,
        },
    ),
];

pub(crate) fn format_block_choice_key_for_kind(rich_kind: RichBlockKind) -> &'static str {
    BLOCK_TYPE_CHOICES
        .iter()
        .find_map(|&(id_suffix, _, target_kind)| {
            rich_kind.same_family(target_kind).then_some(id_suffix)
        })
        .unwrap_or(BLOCK_TYPE_CHOICES[0].0)
}

pub(crate) fn format_toolbar_overlay(s: &State, k: &Kit, cx: &Cx<State>, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    if doc.mode != DocumentMode::Preview {
        return;
    }
    let lang = s.appearance.language;
    let t = strings(lang);

    let (block_id, table_cell, snapshot) = if let Some(lp) = &doc.link_popover {
        let snap = doc
            .blocks
            .with_block_by_id(lp.block_id, doc.focused_block, |b| {
                let edit = rich_target_edit(b, lp.table_cell)?;
                let rich_kind = match b {
                    EditorBlock::Rich { kind, .. } => Some(*kind),
                    _ => None,
                };
                Some(FormatToolbarSnapshot {
                    rich_kind,
                    has_bold: edit.has_mark(&Mark::Bold),
                    has_italic: edit.has_mark(&Mark::Italic),
                    has_strike: edit.has_mark(&Mark::Strike),
                    has_code: edit.has_mark(&Mark::Code),
                    has_link: edit.active_link().is_some(),
                })
            })
            .flatten();
        let Some(snap) = snap else {
            return;
        };
        (lp.block_id, lp.table_cell, snap)
    } else if let Some(fid) = doc.focused_block {
        let Some(Some((tc, snap))) =
            doc.blocks
                .with_block_by_id(fid, doc.focused_block, |b| match b {
                    EditorBlock::Rich { kind, edit, .. } => {
                        if crate::slash::active_slash_query(b, doc.slash_dismissed_block).is_some()
                        {
                            return None;
                        }
                        selection_range(edit)?;
                        Some((
                            None,
                            FormatToolbarSnapshot {
                                rich_kind: Some(*kind),
                                has_bold: edit.has_mark(&Mark::Bold),
                                has_italic: edit.has_mark(&Mark::Italic),
                                has_strike: edit.has_mark(&Mark::Strike),
                                has_code: edit.has_mark(&Mark::Code),
                                has_link: edit.active_link().is_some(),
                            },
                        ))
                    }
                    EditorBlock::Table { table, .. } => {
                        let tc = table.active_cell;
                        let edit = table.cell(tc.0, tc.1)?;
                        selection_range(edit)?;
                        Some((
                            Some(tc),
                            FormatToolbarSnapshot {
                                rich_kind: None,
                                has_bold: edit.has_mark(&Mark::Bold),
                                has_italic: edit.has_mark(&Mark::Italic),
                                has_strike: edit.has_mark(&Mark::Strike),
                                has_code: edit.has_mark(&Mark::Code),
                                has_link: edit.active_link().is_some(),
                            },
                        ))
                    }
                    EditorBlock::FootnoteDef { edit, .. } => {
                        selection_range(edit)?;
                        Some((
                            None,
                            FormatToolbarSnapshot {
                                rich_kind: None,
                                has_bold: edit.has_mark(&Mark::Bold),
                                has_italic: edit.has_mark(&Mark::Italic),
                                has_strike: edit.has_mark(&Mark::Strike),
                                has_code: edit.has_mark(&Mark::Code),
                                has_link: edit.active_link().is_some(),
                            },
                        ))
                    }
                    _ => None,
                })
        else {
            return;
        };
        (fid, tc, snap)
    } else {
        return;
    };

    let rich_kind = snapshot.rich_kind;
    let anchor_key = target_widget_key(&doc.blocks, block_id, table_cell);
    let c = &k.c;
    let surface = crate::ui::surface::surface_tokens(k);

    let mut bar = crate::ui::accessible_toolbar(
        row().key("format-toolbar").padding(4.0).gap(2.0).center_y(),
        t.format_toolbar_label,
        Orientation::Horizontal,
    );

    if let Some(kind) = rich_kind {
        let badge = kind.badge();
        let type_btn = crate::ui::accessible_disclosure_button(
            crate::ui::accessible_button(
                crate::ui::scaled_row_height(
                    row().key("format-block-type").help(t.turn_into),
                    k,
                    26.0,
                    3.0,
                )
                .px(7.0)
                .gap(3.0)
                .center_y()
                .radius(6.0)
                .fill(if doc.format_block_picker {
                    c.layer_02
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(c.hover)
                .press(c.pressed)
                .child(
                    text(badge)
                        .font(crate::ui::scaled_text_style(k, 12.0, 600.0, 14.0))
                        .color(c.text_base)
                        .a11y_hidden(),
                )
                .child(
                    text("▾")
                        .font(crate::ui::scaled_text_style(k, 10.0, 500.0, 12.0))
                        .color(c.text_faint)
                        .a11y_hidden(),
                ),
                t.change_block_type,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    let mut opened_target = None;
                    let mut closed = false;
                    if let Some(doc) = s.active_document_mut() {
                        if doc.format_block_picker {
                            doc.format_block_picker = false;
                            closed = true;
                        } else {
                            opened_target = doc.open_format_block_picker(block_id);
                        }
                    }
                    if let Some(target) = opened_target {
                        s.push_overlay_focus(
                            OverlayKind::FormatBlockPicker,
                            "format-block-type",
                            true,
                        );
                        tx.focus(target, true);
                    } else if closed {
                        s.restore_overlay_focus(
                            OverlayKind::FormatBlockPicker,
                            Some("format-block-type"),
                            tx,
                        );
                    }
                },
            ),
            doc.format_block_picker,
            Some("format-block-menu"),
        );
        bar = bar
            .child(type_btn)
            .child(el().w(1.0).h(16.0).mx(2.0).fill(surface.subtle_divider));
    }

    let items = [
        (
            "format-bold",
            t.bold,
            &BOLD_ICON,
            InlineFormat::Bold,
            snapshot.has_bold,
        ),
        (
            "format-italic",
            t.italic,
            &ITALIC_ICON,
            InlineFormat::Italic,
            snapshot.has_italic,
        ),
        (
            "format-strike",
            t.strike,
            &STRIKE_ICON,
            InlineFormat::Strike,
            snapshot.has_strike,
        ),
        (
            "format-code",
            t.inline_code,
            &INLINE_CODE_ICON,
            InlineFormat::Code,
            snapshot.has_code,
        ),
        (
            "format-link",
            t.link,
            &LINK_ICON,
            InlineFormat::Link,
            doc.link_popover.is_some() || snapshot.has_link,
        ),
    ];

    for (key, label, glyph, fmt, active_mark) in items {
        let bg = if active_mark {
            c.layer_02
        } else {
            rune::Color::TRANSPARENT
        };
        let fg = if active_mark {
            c.text_base
        } else {
            c.icon_muted
        };
        let btn_shell = row()
            .key(key)
            .help(format_shortcut_hint(fmt, lang))
            .w(crate::ui::scaled_width(k, 28.0))
            .h(crate::ui::scaled_height(k, 26.0))
            .center()
            .radius(6.0)
            .fill(bg)
            .hover(c.hover)
            .press(c.pressed)
            .child(icon(glyph, 14.0).color(fg).a11y_hidden());
        let on_press = move |s: &mut State, tx: &mut Tx| {
            let Some(doc) = s.active_document_mut() else {
                return;
            };
            if matches!(fmt, InlineFormat::Link) {
                if doc.link_popover.is_some() {
                    s.dismiss_link_popover(tx);
                } else {
                    let return_key = target_widget_key(&doc.blocks, block_id, table_cell);
                    doc.open_link_popover(block_id, table_cell, tx);
                    s.push_overlay_focus(OverlayKind::LinkPopover, return_key, false);
                }
                return;
            }
            doc.format_block_picker = false;
            doc.ensure_edit_snapshot(block_id, table_cell);
            let applied = if let Some((r, c)) = table_cell {
                if let Some(EditorBlock::Table { table, .. }) =
                    doc.blocks.materialize_by_id_mut(block_id)
                {
                    let ok = table
                        .cell_mut(r, c)
                        .is_some_and(|edit| apply_rich_format(edit, fmt));
                    if ok {
                        table.active_cell = (r, c);
                        if let Some(edit) = table.cell_mut(r, c) {
                            edit.focused = true;
                        }
                        table.mark_cell_dirty(r, c);
                    }
                    ok
                } else {
                    false
                }
            } else {
                rich_target_edit_mut(&mut doc.blocks, block_id, None).is_some_and(|edit| {
                    let ok = apply_rich_format(edit, fmt);
                    if ok {
                        edit.focused = true;
                    }
                    ok
                })
            };
            if applied {
                doc.focused_block = Some(block_id);
                let focus_key = target_widget_key(&doc.blocks, block_id, table_cell);
                doc.bump_block_rev(block_id);
                doc.refresh_single_block_metadata(block_id);
                doc.mark_block_modified(block_id);
                doc.commit_edit_snapshot(block_id, table_cell, false);
                s.clear_overlay_focus(OverlayKind::FormatBlockPicker);
                tx.focus(focus_key, false);
            }
        };
        let btn = if matches!(fmt, InlineFormat::Link) {
            crate::ui::accessible_disclosure_button(
                crate::ui::accessible_button(btn_shell, label, true, k, on_press),
                doc.link_popover.is_some(),
                Some("link-popover"),
            )
        } else {
            crate::ui::accessible_toggle_button(btn_shell, label, active_mark, true, k, on_press)
        };
        bar = bar.child(btn);
    }

    let toolbar_card = row().radius(10.0).fill(surface.card).child(bar);

    let mut stack = col()
        .gap(6.0)
        .child(crate::ui::surface::apply_floating_shadows(
            toolbar_card,
            surface,
        ));

    if doc.format_block_picker && rich_kind.is_some() {
        let mut picker_list = col().w_full().padding(4.0).gap(2.0);
        for &(id_suffix, badge, target_kind) in BLOCK_TYPE_CHOICES {
            let label = block_type_choice_label(id_suffix, lang);
            let is_cur = rich_kind.is_some_and(|k| k.same_family(target_kind));
            picker_list = picker_list.child(crate::ui::accessible_option_button(
                crate::ui::scaled_row_height(
                    row().key(format!("format-block-{id_suffix}")).w_full(),
                    k,
                    28.0,
                    3.0,
                )
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(if is_cur {
                    c.layer_02
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(c.hover)
                .press(c.pressed)
                .child(
                    text(badge)
                        .font(crate::ui::scaled_text_style(k, 11.0, 600.0, 14.0))
                        .color(c.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    text(label)
                        .font(k.ty.ui_compact)
                        .color(c.text_base)
                        .a11y_hidden(),
                ),
                label,
                is_cur,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.convert_rich_block_or_alert_group(block_id, target_kind);
                        doc.format_block_picker = false;
                        let focus_key = target_widget_key(&doc.blocks, block_id, None);
                        s.clear_overlay_focus(OverlayKind::FormatBlockPicker);
                        tx.focus(focus_key, false);
                    }
                },
            ));
        }
        let [_, win_h_for_picker] = cx
            .layout_size("app")
            .unwrap_or([crate::DEFAULT_WINDOW_WIDTH, crate::DEFAULT_WINDOW_HEIGHT]);
        let picker_w = crate::ui::scaled_width(k, 152.0);
        let row_h = crate::ui::scaled_height(k, 28.0).max(k.ty.ui_compact.line_height + 6.0);
        let max_budget = (win_h_for_picker * 0.42).clamp(160.0, 320.0);
        let visible_rows =
            (((max_budget - 8.0 + 2.0) / (row_h + 2.0)).floor() as usize).clamp(2, 8);
        let picker_max_h =
            (visible_rows as f32 * row_h + (visible_rows.saturating_sub(1)) as f32 * 2.0 + 8.0)
                .round();
        let picker_scroll = col()
            .w_full()
            .max_h(picker_max_h)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(picker_list);
        let picker_scrolled =
            ScrollBar::scroll_bar_styled(picker_scroll, subtle_scrollbar_style(k));
        let picker_inner = col()
            .w_full()
            .radius(10.0)
            .clip_rounded(10.0)
            .child(picker_scrolled);
        let picker = col()
            .key("format-block-menu")
            .role("menu")
            .label(t.change_block_type)
            .w(picker_w)
            .radius(10.0)
            .fill(surface.card)
            .child(picker_inner);
        stack = stack.child(crate::ui::surface::apply_floating_shadows(picker, surface));
    }

    let [win_w, win_h] = cx
        .layout_size("app")
        .unwrap_or([crate::DEFAULT_WINDOW_WIDTH, crate::DEFAULT_WINDOW_HEIGHT]);
    let link_input_w = {
        let reserved_w = crate::ui::scaled_width(k, 210.0) + 48.0;
        crate::ui::scaled_width(k, 210.0).min((win_w - reserved_w).max(160.0))
    };

    let max_overlay_w = (win_w - 32.0).max(180.0);
    let link_max_w = (win_w - crate::ui::scaled_width(k, 80.0) - 16.0)
        .max(180.0)
        .min(max_overlay_w);
    let link_controls_stacked = link_input_w < crate::ui::scaled_width(k, 210.0) - 0.01;
    let link_field_w = if link_controls_stacked {
        (link_max_w - 12.0).max(160.0)
    } else {
        link_input_w
    };
    let mut link_hint_visible = false;

    if let Some(lp) = &doc.link_popover {
        let input_bg = surface.recessed;
        let url_field = crate::ui::scaled_row_height(
            text_input(&lp.url_edit, k.ty.ui_compact)
                .single_line()
                .key("link-url-input")
                .label(t.link_url)
                .w(link_field_w),
            k,
            26.0,
            3.0,
        )
        .px(8.0)
        .radius(6.0)
        .fill(input_bg)
        .border(
            1.0,
            crate::ui::focus_border_color(lp.url_edit.focused, crate::ui::control_border(k), k),
        )
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .placeholder("https://", c.text_faint)
        .on_edit(|s: &mut State| {
            &mut s
                .active_document_mut()
                .expect("link popover requires active document")
                .link_popover
                .as_mut()
                .expect("link popover missing")
                .url_edit
        })
        .on_focus_change(|s: &mut State, focused, _| {
            if let Some(doc) = s.active_document_mut()
                && let Some(lp) = &mut doc.link_popover
            {
                lp.url_edit.focused = focused;
            }
        })
        .on_input_key(|s: &mut State, ev, tx| {
            if ev.key == Key::Escape {
                s.dismiss_link_popover(tx);
                return true;
            }
            false
        })
        .on_submit(|s: &mut State, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.apply_link_popover(tx);
            }
            s.clear_overlay_focus(OverlayKind::LinkPopover);
        });

        let apply_btn = crate::ui::accessible_button(
            crate::ui::scaled_row_height(row().key("link-apply"), k, 26.0, 3.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .fill(surface.primary_bg)
                .hover(k.on(c.contrast_hover, surface.primary_bg))
                .press(k.on(c.contrast_pressed, surface.primary_bg))
                .child(
                    text(t.apply)
                        .font(crate::ui::scaled_text_style(k, 12.0, 600.0, 14.0))
                        .color(surface.primary_fg)
                        .a11y_hidden(),
                ),
            t.apply,
            true,
            k,
            |s: &mut State, tx: &mut Tx| {
                if let Some(doc) = s.active_document_mut() {
                    doc.apply_link_popover(tx);
                }
                s.clear_overlay_focus(OverlayKind::LinkPopover);
            },
        );

        let link_error = lp.link_error(doc.path());
        let can_open = link_error.is_none();
        let mut open_row = crate::ui::scaled_row_height(row().key("link-open"), k, 26.0, 3.0)
            .px(8.0)
            .center()
            .radius(6.0);
        if can_open {
            open_row = open_row
                .fill(crate::ui::surface::secondary_fill(k, surface.card))
                .hover(c.hover)
                .press(c.pressed);
        }
        let open_btn = crate::ui::accessible_button(
            open_row.child(
                text(t.open_link)
                    .font(k.ty.ui_compact)
                    .color(if can_open { c.text_base } else { c.text_faint })
                    .a11y_hidden(),
            ),
            t.open_link,
            can_open,
            k,
            |s: &mut State, tx: &mut Tx| {
                let url = s
                    .active_document()
                    .and_then(|doc| doc.link_popover.as_ref())
                    .map(LinkPopoverState::effective_url);
                if let Some(url) = url {
                    let _ = crate::document::open_link(s, &url, tx);
                }
            },
        );

        let mut action_items = vec![apply_btn, open_btn];

        if lp.has_existing_link {
            let remove_btn = crate::ui::accessible_button(
                crate::ui::scaled_row_height(row().key("link-remove"), k, 26.0, 3.0)
                    .px(8.0)
                    .center()
                    .radius(6.0)
                    .hover(c.hover)
                    .press(c.pressed)
                    .child(
                        text(t.remove)
                            .font(k.ty.ui_compact)
                            .color(c.text_muted)
                            .a11y_hidden(),
                    ),
                t.remove,
                true,
                k,
                |s: &mut State, tx: &mut Tx| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.remove_link_popover(tx);
                    }
                    s.clear_overlay_focus(OverlayKind::LinkPopover);
                },
            );
            action_items.push(remove_btn);
        }

        let controls_row = if link_controls_stacked {
            let mut actions = row()
                .gap(6.0)
                .center_y()
                .flex_wrap()
                .min_w(0.0)
                .max_w(link_field_w);
            for item in action_items {
                actions = actions.child(item);
            }
            col().gap(6.0).child(url_field).child(actions)
        } else {
            let mut row = row().gap(6.0).center_y().child(url_field);
            for item in action_items {
                row = row.child(item);
            }
            row
        };

        let mut pop_card = col()
            .key("link-popover")
            .max_w(link_max_w)
            .padding(6.0)
            .gap(4.0)
            .radius(10.0)
            .fill(surface.card)
            .child(controls_row);

        if let Some(err) = link_error
            && err != crate::document::LinkTargetError::Empty
        {
            link_hint_visible = true;
            let hint_msg = crate::i18n::link_target_error_message(s.appearance.language, &err);
            let hint_max_w = (link_field_w + crate::ui::scaled_width(k, 160.0))
                .min((link_max_w - 12.0).max(160.0));
            pop_card = pop_card.child(crate::ui::status_region(
                row()
                    .key("link-url-hint")
                    .label(hint_msg.clone())
                    .max_w(hint_max_w)
                    .px(2.0)
                    .child(
                        text(hint_msg)
                            .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 15.0))
                            .color(c.warning.fg)
                            .wrap()
                            .max_w(hint_max_w - 4.0)
                            .a11y_hidden(),
                    ),
            ));
        }

        stack = stack.child(crate::ui::surface::apply_floating_shadows(
            pop_card, surface,
        ));
    }

    let has_dismissible_popover =
        (doc.format_block_picker && rich_kind.is_some()) || doc.link_popover.is_some();
    let overlay = if let Some(caret) = cx.caret(&anchor_key)
        && caret[2] >= 0.0
        && caret[3] > 0.0
    {
        let bar_h = crate::ui::scaled_height(k, 26.0) + 12.0;
        let bar_w: f32 =
            crate::ui::scaled_width(k, if rich_kind.is_some() { 230.0 } else { 180.0 })
                .min(max_overlay_w);
        let est_w = if doc.link_popover.is_some() {
            let popover_w = if link_controls_stacked {
                link_max_w
            } else {
                (link_input_w + crate::ui::scaled_width(k, 194.0)).min(link_max_w)
            };
            bar_w.max(popover_w)
        } else {
            bar_w
        };
        let row_h = crate::ui::scaled_height(k, 28.0).max(k.ty.ui_compact.line_height + 6.0);
        let max_budget = (win_h * 0.42).clamp(160.0, 320.0);
        let visible_rows =
            (((max_budget - 8.0 + 2.0) / (row_h + 2.0)).floor() as usize).clamp(2, 8);
        let picker_est_h =
            (visible_rows as f32 * row_h + (visible_rows.saturating_sub(1)) as f32 * 2.0 + 8.0)
                .round();
        let est_h = if doc.format_block_picker && rich_kind.is_some() {
            bar_h + 6.0 + picker_est_h + 4.0
        } else if doc.link_popover.is_some() {
            let hint_h = if link_hint_visible {
                crate::ui::scaled_height(k, 20.0) + 4.0
            } else {
                0.0
            };
            let extra_row = if link_controls_stacked {
                crate::ui::scaled_height(k, 26.0) + 6.0
            } else {
                0.0
            };
            bar_h + 6.0 + crate::ui::scaled_height(k, 26.0) + 14.0 + extra_row + hint_h
        } else {
            bar_h
        };
        let left = (caret[0] - bar_w * 0.4).clamp(16.0, (win_w - est_w - 20.0).max(16.0));
        let top = format_toolbar_top(
            caret,
            bar_h,
            est_h,
            win_h,
            k.text_scale(),
            doc.format_block_picker,
        );
        stack.pin(Some(left), Some(top), None, None)
    } else {
        stack.anchored_fit(anchor_key, Side::Top, Align::Start, 6.0)
    };
    let overlay = if has_dismissible_popover {
        overlay.modal_tx(true, |s: &mut State, tx: &mut Tx| {
            if s.active_document()
                .is_some_and(|d| d.link_popover.is_some())
            {
                s.dismiss_link_popover(tx);
            } else if s.active_document().is_some_and(|d| d.format_block_picker) {
                s.dismiss_format_block_picker(tx);
            }
        })
    } else {
        overlay
    };
    overlays.push(overlay);
}

pub(crate) fn format_toolbar_top(
    caret: [f32; 4],
    bar_h: f32,
    est_h: f32,
    win_h: f32,
    text_scale: f32,
    format_block_picker: bool,
) -> f32 {
    let top_clamp = crate::app::scaled_titlebar_height(text_scale) + 8.0;
    let above_y = caret[1] - (bar_h + 6.0);
    let below_y = caret[1] + caret[3] + 6.0;
    let prefer_above = above_y >= top_clamp && !(format_block_picker && caret[1] < 320.0);
    let raw_top = if prefer_above { above_y } else { below_y };
    let max_top = (win_h - est_h - 12.0).max(top_clamp);
    raw_top.clamp(top_clamp, max_top)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_md::{new_rich_edit, serialize_inline_markdown};

    fn edit_with_selection(text: &str, range: Range<usize>) -> TextEdit {
        let mut edit = new_rich_edit(text, Vec::new());
        edit.set_selection(range.start, range.end);
        edit.focused = true;
        edit
    }

    #[test]
    fn apply_rich_format_toggles_marks_without_raw_markdown_syntax() {
        let mut edit = edit_with_selection("hello world", 6..11);
        assert!(apply_rich_format(&mut edit, InlineFormat::Bold));
        assert_eq!(edit.text, "hello world");
        assert!(edit.has_mark(&Mark::Bold));
        assert_eq!(serialize_inline_markdown(&edit), "hello **world**");

        assert!(apply_rich_format(&mut edit, InlineFormat::Italic));
        assert!(edit.has_mark(&Mark::Italic));
        assert_eq!(serialize_inline_markdown(&edit), "hello ***world***");

        assert!(apply_rich_format(&mut edit, InlineFormat::Bold));
        assert!(!edit.has_mark(&Mark::Bold));
        assert_eq!(serialize_inline_markdown(&edit), "hello *world*");

        assert!(apply_rich_format(&mut edit, InlineFormat::Code));
        assert_eq!(serialize_inline_markdown(&edit), "hello *`world`*");
    }

    #[test]
    fn smart_paste_converts_url_to_rich_link_and_formats_local_image_paths() {
        let mut link_edit = edit_with_selection("read docs here", 5..9);
        let outcome = handle_smart_paste(
            &mut link_edit,
            &ClipboardContent::new("https://docs.rs/mdx"),
            None,
        );
        assert_eq!(outcome, SmartPasteOutcome::Applied);
        assert_eq!(link_edit.text, "read docs here");
        assert_eq!(
            serialize_inline_markdown(&link_edit),
            "read [docs](https://docs.rs/mdx) here"
        );

        let mut img_edit = edit_with_selection("see ", 4..4);
        let doc_path = std::env::temp_dir().join("mdx_notes/sub/guide.md");
        let img_path = std::env::temp_dir().join("mdx_notes/assets/arch diagram.png");
        let pasted_text = format!("\"{}\"", img_path.display());
        let outcome = handle_smart_paste(
            &mut img_edit,
            &ClipboardContent::new(pasted_text),
            Some(&doc_path),
        );
        assert_eq!(outcome, SmartPasteOutcome::Applied);
        assert_eq!(
            img_edit.text,
            "see ![arch diagram](<../assets/arch diagram.png>)"
        );

        let mut html_edit = edit_with_selection("", 0..0);
        let html_clip = ClipboardContent::new("hi bold").with_html("<p>hi <b>bold</b></p>");
        let outcome = handle_smart_paste(&mut html_edit, &html_clip, None);
        assert_eq!(outcome, SmartPasteOutcome::Applied);
        assert_eq!(serialize_inline_markdown(&html_edit), "hi **bold**");
    }

    #[test]
    fn smart_paste_requires_saved_path_for_raw_clipboard_image_or_accepts_files() {
        let png = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..],
            &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0],
            &[0x1f, 0x15, 0xc4, 0x89],
        ]
        .concat();
        let clip_img = rune::clipboard::ClipboardImage::from_png(png).unwrap();
        let mut edit = edit_with_selection("", 0..0);
        let outcome = handle_smart_paste(
            &mut edit,
            &ClipboardContent::new("").with_image(clip_img.clone()),
            None,
        );
        assert_eq!(
            outcome,
            SmartPasteOutcome::DeferredImageSave {
                image: clip_img,
                doc_path: None,
            }
        );

        let doc_path = std::env::temp_dir().join("mdx_notes/readme.md");
        let file_img = std::env::temp_dir().join("mdx_notes/img/logo.svg");
        let outcome = handle_smart_paste(
            &mut edit,
            &ClipboardContent::new("").with_files([file_img]),
            Some(&doc_path),
        );
        assert_eq!(outcome, SmartPasteOutcome::Applied);
        assert_eq!(edit.text, "![logo](img/logo.svg)");
    }

    #[test]
    fn smart_paste_defers_clipboard_image_save_without_writing_or_mutating_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("note.md");
        let png = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..],
            &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0],
            &[0x1f, 0x15, 0xc4, 0x89],
        ]
        .concat();
        let clip_img = rune::clipboard::ClipboardImage::from_png(png).unwrap();
        let mut edit = edit_with_selection("hello ", 6..6);
        let outcome = handle_smart_paste(
            &mut edit,
            &ClipboardContent::new("").with_image(clip_img.clone()),
            Some(&doc_path),
        );
        assert_eq!(
            outcome,
            SmartPasteOutcome::DeferredImageSave {
                image: clip_img,
                doc_path: Some(doc_path.clone()),
            }
        );
        assert_eq!(edit.text, "hello ");
        assert!(
            !dir.path().join("assets").exists(),
            "handle_smart_paste must not perform synchronous disk I/O"
        );
    }

    #[test]
    fn save_pasted_png_skips_existing_regular_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("note.md");
        let assets = dir.path().join("assets");
        std::fs::create_dir_all(&assets).expect("create assets");
        let existing = assets.join("paste-999.png");
        std::fs::write(&existing, b"existing").expect("seed existing image");

        let saved = save_pasted_png_with_millis(b"new-png", &doc_path, 999).expect("save png");
        assert_eq!(saved, assets.join("paste-999-1.png"));
        assert_eq!(
            std::fs::read(&existing).expect("read existing"),
            b"existing"
        );
        assert_eq!(std::fs::read(&saved).expect("read saved"), b"new-png");
    }

    #[cfg(unix)]
    #[test]
    fn save_pasted_png_skips_dangling_and_live_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let doc_path = dir.path().join("note.md");
        let assets = dir.path().join("assets");
        std::fs::create_dir_all(&assets).expect("create assets");

        let canary_missing = dir.path().join("canary-missing.png");
        symlink(&canary_missing, assets.join("paste-123456.png")).expect("plant dangling symlink");

        let canary_existing = dir.path().join("canary-existing.png");
        std::fs::write(&canary_existing, b"do-not-overwrite").expect("seed canary");
        symlink(&canary_existing, assets.join("paste-123456-1.png")).expect("plant live symlink");

        let saved =
            save_pasted_png_with_millis(b"pasted-bytes", &doc_path, 123_456).expect("save png");
        assert_eq!(saved, assets.join("paste-123456-2.png"));
        assert_eq!(std::fs::read(&saved).expect("read saved"), b"pasted-bytes");
        assert!(
            !canary_missing.exists(),
            "dangling symlink target must not be created"
        );
        assert_eq!(
            std::fs::read(&canary_existing).expect("read canary"),
            b"do-not-overwrite",
            "live symlink target must not be overwritten"
        );
    }

    fn source_edit_with_selection(text: &str, anchor: usize, focus: usize) -> TextEdit {
        let mut edit = TextEdit::new(text);
        edit.set_selection(anchor, focus);
        edit.focused = true;
        edit
    }

    #[test]
    fn apply_source_format_toggles_delimiters_and_links() {
        let mut edit = source_edit_with_selection("hello world", 6, 11);
        assert!(apply_source_format(&mut edit, InlineFormat::Bold));
        assert_eq!(edit.text, "hello **world**");
        assert_eq!((edit.anchor, edit.focus), (8, 13));

        assert!(apply_source_format(&mut edit, InlineFormat::Italic));
        assert_eq!(edit.text, "hello ***world***");
        assert_eq!((edit.anchor, edit.focus), (9, 14));

        assert!(apply_source_format(&mut edit, InlineFormat::Bold));
        assert_eq!(edit.text, "hello *world*");
        assert_eq!((edit.anchor, edit.focus), (7, 12));

        assert!(apply_source_format(&mut edit, InlineFormat::Italic));
        assert_eq!(edit.text, "hello world");
        assert_eq!((edit.anchor, edit.focus), (6, 11));

        assert!(apply_source_format(&mut edit, InlineFormat::Code));
        assert_eq!(edit.text, "hello `world`");
        assert_eq!((edit.anchor, edit.focus), (7, 12));

        assert!(apply_source_format(&mut edit, InlineFormat::Strike));
        assert_eq!(edit.text, "hello `~~world~~`");
        assert!(apply_source_format(&mut edit, InlineFormat::Strike));
        assert_eq!(edit.text, "hello `world`");
        assert!(apply_source_format(&mut edit, InlineFormat::Code));
        assert_eq!(edit.text, "hello world");

        // Unwrapping when delimiters are included in selection
        edit.text = "hello **world**".to_owned();
        edit.set_selection(6, 15);
        assert!(apply_source_format(&mut edit, InlineFormat::Bold));
        assert_eq!(edit.text, "hello world");
        assert_eq!((edit.anchor, edit.focus), (6, 11));

        // Empty selection inserts balanced delimiters with caret inside and toggles off
        let mut empty = source_edit_with_selection("hi ", 3, 3);
        assert!(apply_source_format(&mut empty, InlineFormat::Bold));
        assert_eq!(empty.text, "hi ****");
        assert_eq!((empty.anchor, empty.focus), (5, 5));
        assert!(apply_source_format(&mut empty, InlineFormat::Bold));
        assert_eq!(empty.text, "hi ");
        assert_eq!((empty.anchor, empty.focus), (3, 3));

        // Link with selection wraps as [selection](url) with url selected
        let mut link = source_edit_with_selection("visit docs now", 6, 10);
        assert!(apply_source_format(&mut link, InlineFormat::Link));
        assert_eq!(link.text, "visit [docs](url) now");
        assert_eq!(&link.text[link.anchor..link.focus], "url");

        // Link with empty selection inserts [](url) with caret inside brackets
        let mut empty_link = source_edit_with_selection("go ", 3, 3);
        assert!(apply_source_format(&mut empty_link, InlineFormat::Link));
        assert_eq!(empty_link.text, "go [](url)");
        assert_eq!((empty_link.anchor, empty_link.focus), (4, 4));
    }

    #[test]
    fn apply_source_format_handles_multibyte_utf8() {
        let mut edit = source_edit_with_selection("你好 世界", 7, 13);
        assert!(apply_source_format(&mut edit, InlineFormat::Bold));
        assert_eq!(edit.text, "你好 **世界**");
        assert_eq!(&edit.text[edit.anchor..edit.focus], "世界");
        assert!(apply_source_format(&mut edit, InlineFormat::Bold));
        assert_eq!(edit.text, "你好 世界");
        assert_eq!(&edit.text[edit.anchor..edit.focus], "世界");
    }

    #[test]
    fn indent_source_lines_handles_single_and_multiline_with_spaces_and_tabs() {
        let mut single = source_edit_with_selection("- item", 6, 6);
        assert!(indent_source_lines(&mut single, false));
        assert_eq!(single.text, "  - item");
        assert_eq!((single.anchor, single.focus), (8, 8));
        assert!(indent_source_lines(&mut single, true));
        assert_eq!(single.text, "- item");
        assert_eq!((single.anchor, single.focus), (6, 6));
        assert!(!indent_source_lines(&mut single, true));

        let mut multi = source_edit_with_selection("- a\n- b\n- c", 0, 7);
        assert!(indent_source_lines(&mut multi, false));
        assert_eq!(multi.text, "  - a\n  - b\n- c");
        assert_eq!((multi.anchor, multi.focus), (2, 11));
        assert!(indent_source_lines(&mut multi, true));
        assert_eq!(multi.text, "- a\n- b\n- c");
        assert_eq!((multi.anchor, multi.focus), (0, 7));

        let mut mixed = source_edit_with_selection("\ta\n b\n  c\nd", 0, 11);
        assert!(indent_source_lines(&mut mixed, true));
        assert_eq!(mixed.text, "a\nb\nc\nd");
        assert_eq!((mixed.anchor, mixed.focus), (0, 7));
    }

    #[test]
    fn handle_source_smart_paste_handles_urls_images_and_ignores_html() {
        let mut url_edit = source_edit_with_selection("read docs here", 5, 9);
        let outcome = handle_source_smart_paste(
            &mut url_edit,
            &ClipboardContent::new("https://docs.rs/mdx"),
            None,
        );
        assert_eq!(outcome, SmartPasteOutcome::Applied);
        assert_eq!(url_edit.text, "read [docs](https://docs.rs/mdx) here");
        let expected_caret = "read [docs](https://docs.rs/mdx)".len();
        assert_eq!(
            (url_edit.anchor, url_edit.focus),
            (expected_caret, expected_caret)
        );

        let mut html_edit = source_edit_with_selection("", 0, 0);
        let html_clip = ClipboardContent::new("hi bold").with_html("<p>hi <b>bold</b></p>");
        assert_eq!(
            handle_source_smart_paste(&mut html_edit, &html_clip, None),
            SmartPasteOutcome::NotHandled
        );
        assert_eq!(html_edit.text, "");

        let doc_path = std::env::temp_dir().join("mdx_notes/readme.md");
        let file_img = std::env::temp_dir().join("mdx_notes/img/logo.svg");
        let mut img_edit = source_edit_with_selection("", 0, 0);
        assert_eq!(
            handle_source_smart_paste(
                &mut img_edit,
                &ClipboardContent::new("").with_files([file_img]),
                Some(&doc_path),
            ),
            SmartPasteOutcome::Applied
        );
        assert_eq!(img_edit.text, "![logo](img/logo.svg)");
    }

    #[test]
    fn auto_pair_inserts_pairs_skips_closing_and_deletes_empty_pairs() {
        for (open, close) in [
            ('(', ')'),
            ('[', ']'),
            ('{', '}'),
            ('"', '"'),
            ('\'', '\''),
            ('*', '*'),
            ('_', '_'),
            ('`', '`'),
            ('$', '$'),
            ('~', '~'),
        ] {
            let mut edit = source_edit_with_selection("", 0, 0);
            assert_eq!(
                apply_auto_pair_text(&mut edit, open),
                AutoPairOutcome::InsertedPair
            );
            assert_eq!(edit.text, format!("{open}{close}"));
            assert_eq!((edit.anchor, edit.focus), (1, 1));

            // Backspace inside empty pair deletes both characters.
            assert!(apply_auto_pair_backspace(&mut edit));
            assert_eq!(edit.text, "");
            assert_eq!((edit.anchor, edit.focus), (0, 0));

            // Re-insert pair, type inner text, then skip over closing delimiter.
            assert_eq!(
                apply_auto_pair_text(&mut edit, open),
                AutoPairOutcome::InsertedPair
            );
            edit.text.insert_str(1, "abc");
            edit.set_caret(4);
            assert_eq!(
                apply_auto_pair_text(&mut edit, close),
                AutoPairOutcome::SkippedClosing(close)
            );
            assert_eq!(edit.text, format!("{open}abc{close}"));
            assert_eq!((edit.anchor, edit.focus), (5, 5));
        }

        // Backspace does not delete mismatched or non-empty pairs.
        let mut mismatched = source_edit_with_selection("(]", 1, 1);
        assert!(!apply_auto_pair_backspace(&mut mismatched));
        assert_eq!(mismatched.text, "(]");

        let mut at_start = source_edit_with_selection("()", 0, 0);
        assert!(!apply_auto_pair_backspace(&mut at_start));
        let mut at_end = source_edit_with_selection("()", 2, 2);
        assert!(!apply_auto_pair_backspace(&mut at_end));
    }

    #[test]
    fn auto_pair_wraps_selection_and_handles_multibyte_utf8() {
        let mut forward = source_edit_with_selection("hello world!", 6, 11);
        assert_eq!(
            apply_auto_pair_text(&mut forward, '('),
            AutoPairOutcome::WrappedSelection
        );
        assert_eq!(forward.text, "hello (world)!");
        assert_eq!((forward.anchor, forward.focus), (7, 12));
        assert_eq!(&forward.text[forward.anchor..forward.focus], "world");

        // Reversed selection preserves direction and works on multibyte UTF-8.
        let mut utf8 = source_edit_with_selection("你好 世界！", 13, 7);
        assert_eq!(
            apply_auto_pair_text(&mut utf8, '['),
            AutoPairOutcome::WrappedSelection
        );
        assert_eq!(utf8.text, "你好 [世界]！");
        assert_eq!((utf8.anchor, utf8.focus), (14, 8));
        assert_eq!(&utf8.text[utf8.focus..utf8.anchor], "世界");

        // Non-opening character over selection is not handled.
        let mut non_open = source_edit_with_selection("hello", 0, 5);
        assert_eq!(
            apply_auto_pair_text(&mut non_open, ')'),
            AutoPairOutcome::NotHandled
        );
        assert_eq!(non_open.text, "hello");
    }

    #[test]
    fn auto_pair_guards_apostrophe_and_underscore_after_alphanumeric() {
        let mut contraction = source_edit_with_selection("don", 3, 3);
        assert_eq!(
            apply_auto_pair_text(&mut contraction, '\''),
            AutoPairOutcome::NotHandled
        );
        assert_eq!(contraction.text, "don");

        let mut snake = source_edit_with_selection("snake", 5, 5);
        assert_eq!(
            apply_auto_pair_text(&mut snake, '_'),
            AutoPairOutcome::NotHandled
        );
        assert_eq!(snake.text, "snake");

        // Closing skip-over still works after alphanumeric when closing delimiter is adjacent.
        let mut quoted = source_edit_with_selection("'don'", 4, 4);
        assert_eq!(
            apply_auto_pair_text(&mut quoted, '\''),
            AutoPairOutcome::SkippedClosing('\'')
        );
        assert_eq!((quoted.anchor, quoted.focus), (5, 5));

        let mut italic_under = source_edit_with_selection("_word_", 5, 5);
        assert_eq!(
            apply_auto_pair_text(&mut italic_under, '_'),
            AutoPairOutcome::SkippedClosing('_')
        );
        assert_eq!((italic_under.anchor, italic_under.focus), (6, 6));
    }

    #[test]
    fn auto_pair_preserves_rich_marks_on_insert_wrap_and_backspace() {
        let mut edit = TextEdit::new("aa bb cc");
        edit.set_marks(vec![
            MarkRange::new(0..2, Mark::Bold),
            MarkRange::new(3..5, Mark::Italic),
            MarkRange::new(6..8, Mark::Strike),
        ]);

        // Wrap middle marked word "bb".
        edit.set_selection(3, 5);
        assert_eq!(
            apply_auto_pair_text(&mut edit, '('),
            AutoPairOutcome::WrappedSelection
        );
        assert_eq!(edit.text, "aa (bb) cc");
        assert_eq!(
            edit.marks(),
            &[
                MarkRange::new(0..2, Mark::Bold),
                MarkRange::new(4..6, Mark::Italic),
                MarkRange::new(8..10, Mark::Strike),
            ]
        );

        // Insert an empty pair between "aa" and "(bb)" at offset 3.
        edit.set_caret(3);
        assert_eq!(
            apply_auto_pair_text(&mut edit, '['),
            AutoPairOutcome::InsertedPair
        );
        assert_eq!(edit.text, "aa [](bb) cc");
        assert_eq!(
            edit.marks(),
            &[
                MarkRange::new(0..2, Mark::Bold),
                MarkRange::new(6..8, Mark::Italic),
                MarkRange::new(10..12, Mark::Strike),
            ]
        );

        // Backspace deletes the empty "[]" pair and shifts marks back.
        assert!(apply_auto_pair_backspace(&mut edit));
        assert_eq!(edit.text, "aa (bb) cc");
        assert_eq!(
            edit.marks(),
            &[
                MarkRange::new(0..2, Mark::Bold),
                MarkRange::new(4..6, Mark::Italic),
                MarkRange::new(8..10, Mark::Strike),
            ]
        );
    }

    #[test]
    fn auto_pair_bypasses_when_ime_preedit_is_active() {
        let mut edit = source_edit_with_selection("()", 1, 1);
        edit.ime(&rune::Ime::Preedit("ni".into(), None, Vec::new()));
        assert!(edit.is_composing());
        assert_eq!(
            apply_auto_pair_text(&mut edit, '('),
            AutoPairOutcome::NotHandled
        );
        assert!(!apply_auto_pair_backspace(&mut edit));
        assert_eq!(edit.text, "()");
    }

    #[test]
    fn resolve_attachment_dir_supports_all_modes_and_fallbacks() {
        let doc_path = Path::new("/workspace/notes/my note.md");
        let workspace = Path::new("/workspace");

        let same = AttachmentSettings {
            folder_mode: AttachmentFolderMode::SameFolder,
            ..AttachmentSettings::default()
        };
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &same),
            PathBuf::from("/workspace/notes")
        );

        let default_sub = AttachmentSettings::default();
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &default_sub),
            PathBuf::from("/workspace/notes/assets")
        );

        let filename_sub = AttachmentSettings {
            folder_mode: AttachmentFolderMode::Subfolder,
            subfolder: "${filename}.assets".to_owned(),
            ..AttachmentSettings::default()
        };
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &filename_sub),
            PathBuf::from("/workspace/notes/my note.assets")
        );

        let escaping_sub = AttachmentSettings {
            folder_mode: AttachmentFolderMode::Subfolder,
            subfolder: "../escape".to_owned(),
            ..AttachmentSettings::default()
        };
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &escaping_sub),
            PathBuf::from("/workspace/notes/assets")
        );

        let custom_abs = AttachmentSettings {
            folder_mode: AttachmentFolderMode::CustomFolder,
            custom_folder: Some(PathBuf::from("/shared/media")),
            ..AttachmentSettings::default()
        };
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &custom_abs),
            PathBuf::from("/shared/media")
        );

        let custom_rel = AttachmentSettings {
            folder_mode: AttachmentFolderMode::CustomFolder,
            custom_folder: Some(PathBuf::from("attachments")),
            ..AttachmentSettings::default()
        };
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &custom_rel),
            PathBuf::from("/workspace/attachments")
        );
        // Without a workspace root, relative custom folder falls back to doc parent.
        assert_eq!(
            resolve_attachment_dir(doc_path, None, &custom_rel),
            PathBuf::from("/workspace/notes")
        );

        // Unset custom folder falls back to doc parent.
        let custom_unset = AttachmentSettings {
            folder_mode: AttachmentFolderMode::CustomFolder,
            custom_folder: None,
            ..AttachmentSettings::default()
        };
        assert_eq!(
            resolve_attachment_dir(doc_path, Some(workspace), &custom_unset),
            PathBuf::from("/workspace/notes")
        );
    }

    #[test]
    fn migrate_staged_images_uses_resolved_attachment_dir_and_relative_links() {
        let root = tempfile::tempdir().expect("tempdir");
        let notes_dir = root.path().join("notes");
        std::fs::create_dir_all(&notes_dir).expect("create notes dir");

        // 1. Subfolder with ${filename}.assets on a note whose name contains spaces.
        let staged1 = std::sync::Arc::new(tempfile::tempdir().expect("staged1"));
        let staged_img1 = staged1.path().join("paste-1.png");
        std::fs::write(&staged_img1, b"png-1").expect("write staged1");
        let md1 = format!(
            "![paste-1]({})",
            staged_img1.to_string_lossy().replace('\\', "/")
        );
        let doc1 = notes_dir.join("my note.md");
        let settings1 = AttachmentSettings {
            folder_mode: AttachmentFolderMode::Subfolder,
            subfolder: "${filename}.assets".to_owned(),
            ..AttachmentSettings::default()
        };
        let (rewritten1, migrated1) = migrate_staged_images_in_markdown(
            &md1,
            &[staged1],
            &doc1,
            Some(root.path()),
            &settings1,
        )
        .expect("migrate1");
        assert_eq!(migrated1.len(), 1);
        assert_eq!(migrated1[0].new_url, "my note.assets/paste-1.png");
        assert_eq!(rewritten1, "![paste-1](<my note.assets/paste-1.png>)");
        assert!(notes_dir.join("my note.assets/paste-1.png").is_file());

        // 2. CustomFolder relative to workspace root computes relative ../ link.
        let staged2 = std::sync::Arc::new(tempfile::tempdir().expect("staged2"));
        let staged_img2 = staged2.path().join("paste-2.png");
        std::fs::write(&staged_img2, b"png-2").expect("write staged2");
        let md2 = format!(
            "![paste-2]({})",
            staged_img2.to_string_lossy().replace('\\', "/")
        );
        let doc2 = notes_dir.join("other.md");
        let settings2 = AttachmentSettings {
            folder_mode: AttachmentFolderMode::CustomFolder,
            custom_folder: Some(PathBuf::from("shared")),
            ..AttachmentSettings::default()
        };
        let (rewritten2, migrated2) = migrate_staged_images_in_markdown(
            &md2,
            &[staged2],
            &doc2,
            Some(root.path()),
            &settings2,
        )
        .expect("migrate2");
        assert_eq!(migrated2.len(), 1);
        assert_eq!(migrated2[0].new_url, "../shared/paste-2.png");
        assert_eq!(rewritten2, "![paste-2](../shared/paste-2.png)");
        assert!(root.path().join("shared/paste-2.png").is_file());
    }

    #[test]
    fn copy_image_into_dir_copies_deduplicates_and_skips_same_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_dir = dir.path().join("incoming");
        let target_dir = dir.path().join("assets");
        std::fs::create_dir_all(&src_dir).expect("create src");
        let src_img = src_dir.join("photo.png");
        std::fs::write(&src_img, b"img-a").expect("write src");

        let copied1 = copy_image_into_dir(&src_img, &target_dir).expect("copy 1");
        assert_eq!(copied1, target_dir.join("photo.png"));
        assert_eq!(std::fs::read(&copied1).expect("read"), b"img-a");

        // Second copy from outside avoids overwriting existing file.
        let copied2 = copy_image_into_dir(&src_img, &target_dir).expect("copy 2");
        assert_eq!(copied2, target_dir.join("photo-1.png"));

        // Dropping an image already in target_dir skips copying and returns original path.
        let same = copy_image_into_dir(&copied1, &target_dir).expect("same dir");
        assert_eq!(same, copied1);
        let count = std::fs::read_dir(&target_dir).expect("read dir").count();
        assert_eq!(
            count, 2,
            "must not create duplicate when already in target dir"
        );
    }

    #[test]
    fn format_toolbar_top_clears_caret_and_scaled_titlebar_at_100_and_200_percent() {
        for scale in [1.0_f32, 1.5, 2.0] {
            let k = crate::ui::kit_with_scale(false, scale);
            let bar_h = crate::ui::scaled_height(&k, 26.0) + 12.0;
            let top_clamp = crate::app::scaled_titlebar_height(scale) + 8.0;

            // Caret with ample room above: toolbar sits above caret with 6px clearance.
            let caret_mid = [120.0, 300.0, 2.0, 24.0 * scale];
            let top_above = format_toolbar_top(caret_mid, bar_h, bar_h, 800.0, scale, false);
            assert!(
                top_above >= top_clamp - 0.01,
                "scale={scale}: top {top_above} must stay >= top_clamp {top_clamp}"
            );
            assert!(
                top_above + bar_h <= caret_mid[1] - 5.5,
                "scale={scale}: toolbar bottom {} must stay above caret top {}",
                top_above + bar_h,
                caret_mid[1]
            );

            // Caret close to top: space above is too small, so toolbar flips below caret.
            let caret_near_top = [120.0, top_clamp + bar_h * 0.5, 2.0, 24.0 * scale];
            let top_below = format_toolbar_top(caret_near_top, bar_h, bar_h, 800.0, scale, false);
            assert!(
                top_below >= top_clamp - 0.01,
                "scale={scale}: top {top_below} must stay >= top_clamp {top_clamp}"
            );
            assert!(
                top_below >= caret_near_top[1] + caret_near_top[3] + 5.5,
                "scale={scale}: toolbar top {top_below} must clear caret bottom {}",
                caret_near_top[1] + caret_near_top[3]
            );
        }
    }

    fn type_char_with_auto_pair(edit: &mut TextEdit, ch: char) -> AutoPairOutcome {
        let outcome = apply_auto_pair_text(edit, ch);
        if outcome == AutoPairOutcome::NotHandled {
            let pos = edit
                .text
                .floor_char_boundary(edit.anchor.min(edit.focus).min(edit.text.len()));
            edit.text.insert(pos, ch);
            edit.set_caret(pos + ch.len_utf8());
        }
        outcome
    }

    #[test]
    fn auto_pair_skips_pairing_after_matching_symmetric_delimiter() {
        for ch in ['`', '*', '~', '_', '"', '\'', '$'] {
            let mut edit = source_edit_with_selection("", 0, 0);
            assert_eq!(
                type_char_with_auto_pair(&mut edit, ch),
                AutoPairOutcome::InsertedPair
            );
            assert_eq!(edit.text, format!("{ch}{ch}"));
            assert_eq!((edit.anchor, edit.focus), (1, 1));

            assert_eq!(
                type_char_with_auto_pair(&mut edit, ch),
                AutoPairOutcome::SkippedClosing(ch)
            );
            assert_eq!(edit.text, format!("{ch}{ch}"));
            assert_eq!((edit.anchor, edit.focus), (2, 2));

            assert_eq!(
                type_char_with_auto_pair(&mut edit, ch),
                AutoPairOutcome::NotHandled
            );
            assert_eq!(edit.text, format!("{ch}{ch}{ch}"));
            assert_eq!((edit.anchor, edit.focus), (3, 3));
        }

        // Four-backtick fences also avoid inserting an extra trailing backtick.
        let mut fence4 = source_edit_with_selection("", 0, 0);
        for _ in 0..4 {
            type_char_with_auto_pair(&mut fence4, '`');
        }
        assert_eq!(fence4.text, "````");
        assert_eq!((fence4.anchor, fence4.focus), (4, 4));

        // Typing a symmetric delimiter right after a closed span inserts a single literal char.
        let mut after_span = source_edit_with_selection("`code`", 6, 6);
        assert_eq!(
            type_char_with_auto_pair(&mut after_span, '`'),
            AutoPairOutcome::NotHandled
        );
        assert_eq!(after_span.text, "`code``");
        assert_eq!((after_span.anchor, after_span.focus), (7, 7));
    }

    #[test]
    fn auto_pair_keeps_nested_asymmetric_delimiters_and_inline_double_delimiters() {
        // Nested asymmetric delimiters still auto-pair.
        for (open, expected) in [('(', "(())"), ('[', "[[]]"), ('{', "{{}}")] {
            let mut edit = source_edit_with_selection("", 0, 0);
            assert_eq!(
                type_char_with_auto_pair(&mut edit, open),
                AutoPairOutcome::InsertedPair
            );
            assert_eq!(
                type_char_with_auto_pair(&mut edit, open),
                AutoPairOutcome::InsertedPair
            );
            assert_eq!(edit.text, expected);
            assert_eq!((edit.anchor, edit.focus), (2, 2));
        }

        // Inline **bold** and ~~strike~~ still pair and skip over on closing delimiters.
        for (delim, word, expected) in [('*', "bold", "**bold**"), ('~', "strike", "~~strike~~")] {
            let mut edit = source_edit_with_selection("", 0, 0);
            assert_eq!(
                type_char_with_auto_pair(&mut edit, delim),
                AutoPairOutcome::InsertedPair
            );
            assert_eq!(
                type_char_with_auto_pair(&mut edit, delim),
                AutoPairOutcome::SkippedClosing(delim)
            );
            for c in word.chars() {
                assert_eq!(
                    type_char_with_auto_pair(&mut edit, c),
                    AutoPairOutcome::NotHandled
                );
            }
            assert_eq!(
                type_char_with_auto_pair(&mut edit, delim),
                AutoPairOutcome::InsertedPair
            );
            assert_eq!(
                type_char_with_auto_pair(&mut edit, delim),
                AutoPairOutcome::SkippedClosing(delim)
            );
            assert_eq!(edit.text, expected);
            assert_eq!((edit.anchor, edit.focus), (expected.len(), expected.len()));
        }
    }
}
