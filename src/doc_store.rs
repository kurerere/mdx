use std::borrow::Cow;
#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::{self, Write as _};
use std::io;
use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{CodeBlockKind, Event, MetadataBlockKind, Parser, Tag, TagEnd};
use rune::{MAX_LIST_LEVEL, TextEdit};

use crate::blocks::{code_block_body, detect_fence_with_kind, extract_link_ref_defs};
use crate::math::estimate_math_block_height;
use crate::mermaid::{estimate_mermaid_height_lines, is_mermaid_language};
use crate::rich_md::{
    AlertKind, BlockKindTag, EditedBlockSnapshot, EditorBlock, LinkRefMap, RichBlockKind,
    collapsed_gap_for_tags, extract_display_math_body, extract_footnote_def_body,
    extract_frontmatter_body, line_start_at, markdown_options, new_rich_edit,
    parse_inline_markdown_with_refs, parse_link_ref_defs, trim_trailing_line_breaks,
    write_editor_block_markdown,
};
use crate::table::{TableEditState, parse_gfm_table, scan_gfm_table_metrics};
use crate::{COLLAPSE_LINE_COUNT, COLLAPSED_CODE_HEIGHT};

pub(crate) const MAX_CACHED_LIVE_BLOCKS: usize = 192;
pub(crate) const MAX_CACHED_SEARCH_BYTES: usize = 2 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    static RECORD_PARSE_ON_THREAD: Cell<usize> = const { Cell::new(0) };
    static RECORD_ALL_ROW_HEIGHTS_ON_THREAD: Cell<usize> = const { Cell::new(0) };
    static RECORD_CANONICAL_SERIALIZE_ON_THREAD: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn block_store_parse_count_on_current_thread() -> usize {
    RECORD_PARSE_ON_THREAD.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn block_store_all_row_heights_count_on_current_thread() -> usize {
    RECORD_ALL_ROW_HEIGHTS_ON_THREAD.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn block_store_canonical_serialize_count_on_current_thread() -> usize {
    RECORD_CANONICAL_SERIALIZE_ON_THREAD.with(Cell::get)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    pub(crate) fn detect(s: &str) -> Self {
        if s.contains("\r\n") {
            Self::CrLf
        } else {
            Self::Lf
        }
    }
}

pub(crate) fn write_str_with_ending<W: fmt::Write>(
    out: &mut W,
    text: &str,
    ending: LineEnding,
) -> fmt::Result {
    match ending {
        LineEnding::Lf => out.write_str(text),
        LineEnding::CrLf => {
            let mut crlf = CrLfFmtWriter::new(out);
            crlf.write_str(text)
        }
    }
}

pub(crate) fn write_io_str_with_ending<W: io::Write>(
    writer: W,
    text: &str,
    ending: LineEnding,
) -> io::Result<W> {
    let mut adapter = IoFmtAdapter::new(writer);
    let _ = write_str_with_ending(&mut adapter, text, ending);
    adapter.into_result()
}

pub(crate) fn fingerprint_str_with_ending(text: &str, ending: LineEnding) -> ContentFingerprint {
    let mut hasher = FingerprintHasher::new();
    let _ = write_str_with_ending(&mut hasher, text, ending);
    hasher.finish()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ContentFingerprint {
    len: usize,
    h1: u64,
    h2: u64,
}

impl Default for ContentFingerprint {
    fn default() -> Self {
        Self::of_str("")
    }
}

impl ContentFingerprint {
    pub(crate) fn of_str(s: &str) -> Self {
        Self::of_bytes(s.as_bytes())
    }

    pub(crate) fn of_bytes(bytes: &[u8]) -> Self {
        let mut hasher = FingerprintHasher::new();
        hasher.update(bytes);
        hasher.finish()
    }

    pub(crate) fn raw_parts(self) -> (usize, u64, u64) {
        (self.len, self.h1, self.h2)
    }

    pub(crate) fn from_raw_parts(len: usize, h1: u64, h2: u64) -> Self {
        Self { len, h1, h2 }
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.len
    }
}

pub(crate) struct FingerprintHasher {
    len: usize,
    h1: u64,
    h2: u64,
}

impl FingerprintHasher {
    pub(crate) fn new() -> Self {
        Self {
            len: 0,
            h1: 0xcbf2_9ce4_8422_2325,
            h2: 0x9e37_79b9_7f4a_7c15,
        }
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        self.len += bytes.len();
        for &b in bytes {
            self.h1 ^= u64::from(b);
            self.h1 = self.h1.wrapping_mul(0x0000_0100_0000_01b3);

            self.h2 ^= u64::from(b).wrapping_add(0x517c_c1b7_2722_0a95);
            self.h2 = self.h2.rotate_left(13).wrapping_mul(0x94d0_49bb_1331_11eb);
        }
    }

    pub(crate) fn finish(self) -> ContentFingerprint {
        ContentFingerprint {
            len: self.len,
            h1: self.h1,
            h2: self.h2,
        }
    }
}

impl fmt::Write for FingerprintHasher {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.update(s.as_bytes());
        Ok(())
    }
}

impl io::Write for FingerprintHasher {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct HashingIoWriter<W: io::Write> {
    inner: W,
    hasher: FingerprintHasher,
}

impl<W: io::Write> HashingIoWriter<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: FingerprintHasher::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn finish(self) -> ContentFingerprint {
        self.hasher.finish()
    }

    pub(crate) fn into_parts(self) -> (W, ContentFingerprint) {
        (self.inner, self.hasher.finish())
    }
}

impl<W: io::Write> io::Write for HashingIoWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct IoFmtAdapter<W: io::Write> {
    writer: W,
    err: Option<io::Error>,
}

impl<W: io::Write> IoFmtAdapter<W> {
    fn new(writer: W) -> Self {
        Self { writer, err: None }
    }

    fn into_result(mut self) -> io::Result<W> {
        if let Some(err) = self.err.take() {
            Err(err)
        } else {
            Ok(self.writer)
        }
    }
}

impl<W: io::Write> fmt::Write for IoFmtAdapter<W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if let Err(err) = self.writer.write_all(s.as_bytes()) {
            self.err = Some(err);
            return Err(fmt::Error);
        }
        Ok(())
    }
}

const CODE_VIEW_AVAIL_W: f32 = 760.0 - 29.0;

fn sanitize_height_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn estimate_wrapped_code_line(line: &str, eff_w: f32, scale: f32) -> usize {
    let code_size = 13.0 * sanitize_height_scale(scale);
    let ascii_w = code_size * 0.60;
    let wide_w = code_size * 1.02;
    let mut line_w = 0.0f32;
    for ch in line.chars() {
        line_w += if ch.is_ascii() { ascii_w } else { wide_w };
    }
    ((line_w / eff_w).ceil() as usize).max(1)
}

fn estimate_wrapped_code_lines(text: &str, avail_w: f32, scale: f32) -> usize {
    let scale = sanitize_height_scale(scale);
    let eff_w = avail_w.max(13.0 * scale);
    text.split('\n')
        .map(|line| estimate_wrapped_code_line(line, eff_w, scale))
        .sum::<usize>()
        .max(1)
}

#[cfg(test)]
std::thread_local! {
    static ESTIMATE_WRAPPED_LINES_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_estimate_wrapped_lines_calls() {
    ESTIMATE_WRAPPED_LINES_CALLS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn estimate_wrapped_lines_calls() -> usize {
    ESTIMATE_WRAPPED_LINES_CALLS.with(std::cell::Cell::get)
}

pub(crate) fn estimate_wrapped_lines(text: &str, font_size: f32, avail_w: f32) -> usize {
    #[cfg(test)]
    ESTIMATE_WRAPPED_LINES_CALLS.with(|c| c.set(c.get() + 1));
    let eff_w = avail_w.max(font_size);
    let ascii_w = font_size * 0.56;
    let wide_w = font_size * 1.02;
    let mut total = 0usize;
    for line in text.split('\n') {
        let mut line_w = 0.0f32;
        for ch in line.chars() {
            line_w += if ch.is_ascii() { ascii_w } else { wide_w };
        }
        total += ((line_w / eff_w).ceil() as usize).max(1);
    }
    total.max(1)
}

#[cfg(test)]
pub(crate) fn estimate_block_content_height(
    block: &EditorBlock,
    expanded_code: bool,
    scale: f32,
) -> f32 {
    estimate_block_content_height_with_layout(
        block,
        expanded_code,
        scale,
        crate::settings::ProseWidth::Standard,
        crate::settings::LINE_HEIGHT_DEFAULT,
    )
}

pub(crate) fn estimate_block_content_height_with_layout(
    block: &EditorBlock,
    expanded_code: bool,
    scale: f32,
    prose_width: crate::settings::ProseWidth,
    line_height: f32,
) -> f32 {
    let prose_w = prose_width.estimation_width();
    let code_avail_w = (prose_w - 30.0).max(200.0);
    let scale = sanitize_height_scale(scale);
    match block {
        EditorBlock::Rich { kind, edit, .. } => {
            estimate_rich_content_height_with_layout(*kind, &edit.text, prose_w, scale, line_height)
        }
        EditorBlock::Code { language, edit, .. } => {
            let full_lines = edit.text.lines().count().max(1);
            let wrapped_lines = estimate_wrapped_code_lines(&edit.text, code_avail_w, scale);
            estimate_code_content_height(
                is_mermaid_language(language.as_deref()),
                full_lines,
                wrapped_lines,
                expanded_code,
                scale,
            )
        }
        EditorBlock::Table { table, .. } => {
            let cols = table.col_count().max(1);
            let total_rows = table.total_rows();
            let scale_bits = scale.to_bits();
            let col_w =
                ((prose_w - 2.0 - cols.saturating_sub(1) as f32) / cols as f32 - 24.0).max(48.0);
            let cell_font = 13.5 * scale;
            let cell_lh = 21.0 * scale;
            let min_row_h = cell_lh + 16.0;
            let row_height = |cells: &[TextEdit]| -> f32 {
                let max_lines = cells
                    .iter()
                    .map(|c| estimate_wrapped_lines(&c.text, cell_font, col_w))
                    .max()
                    .unwrap_or(1);
                (max_lines as f32 * cell_lh + 16.0).max(min_row_h)
            };

            let mut cache_guard = table.cached_heights.borrow_mut();
            if prose_width == crate::settings::ProseWidth::Standard
                && let Some(cached) = cache_guard.as_mut()
                && cached.scale_bits == scale_bits
                && cached.col_count == cols
                && cached.row_heights.len() == total_rows
            {
                for r in cached.dirty_rows.drain(..) {
                    if r < total_rows {
                        let cells = if r == 0 {
                            &table.headers
                        } else {
                            &table.rows[r - 1]
                        };
                        let new_h = row_height(cells);
                        let old_h = cached.row_heights[r];
                        cached.row_heights[r] = new_h;
                        cached.total_row_height += f64::from(new_h) - f64::from(old_h);
                    }
                }
                return cached.total_row_height as f32 + table.rows.len() as f32 + 2.0;
            }

            let mut row_heights = Vec::with_capacity(total_rows);
            let header_h = row_height(&table.headers);
            let mut total_row_height = f64::from(header_h);
            row_heights.push(header_h);
            for row_cells in &table.rows {
                let h = row_height(row_cells);
                total_row_height += f64::from(h);
                row_heights.push(h);
            }
            if prose_width == crate::settings::ProseWidth::Standard {
                *cache_guard = Some(crate::table::CachedTableHeights {
                    scale_bits,
                    col_count: cols,
                    row_heights,
                    dirty_rows: Vec::new(),
                    total_row_height,
                });
            }
            total_row_height as f32 + table.rows.len() as f32 + 2.0
        }
        EditorBlock::Rule { .. } => 21.0,
        EditorBlock::Html { raw, .. } => raw.lines().count().max(1) as f32 * (22.0 * scale) + 12.0,
        EditorBlock::Frontmatter { edit, .. } => {
            estimate_frontmatter_content_height(edit.text.lines().count().max(1), scale)
        }
        EditorBlock::MathBlock { edit, .. } => {
            estimate_math_block_height(edit.text.lines().count().max(1), scale)
        }
        EditorBlock::FootnoteDef { edit, .. } => {
            estimate_rich_content_height_with_layout(
                RichBlockKind::Paragraph,
                &edit.text,
                (prose_w - 44.0).max(160.0),
                scale,
                line_height,
            ) + 12.0
        }
        EditorBlock::Image { .. } => crate::image_loader::DEFAULT_IMAGE_BLOCK_HEIGHT,
    }
}

pub(crate) fn estimate_frontmatter_content_height(line_count: usize, scale: f32) -> f32 {
    let scale = sanitize_height_scale(scale);
    let header_h = (32.0 * scale).round();
    let visible_lines = line_count.clamp(1, 10) as f32;
    header_h + visible_lines * (20.0 * scale) + 16.0
}

pub(crate) fn estimate_rich_content_height(
    kind: RichBlockKind,
    text: &str,
    prose_w: f32,
    scale: f32,
) -> f32 {
    estimate_rich_content_height_with_layout(
        kind,
        text,
        prose_w,
        scale,
        crate::settings::LINE_HEIGHT_DEFAULT,
    )
}

pub(crate) fn estimate_rich_content_height_with_layout(
    kind: RichBlockKind,
    text: &str,
    prose_w: f32,
    scale: f32,
    line_height: f32,
) -> f32 {
    let scale = sanitize_height_scale(scale);
    let lh_scale = crate::settings::line_height_scale(line_height);
    let (base_font, base_lh): (f32, f32) = if let Some(lvl) = kind.heading_level() {
        match lvl {
            1 => (26.0, 36.0),
            2 => (20.0, 30.0),
            3 => (16.5, 25.0),
            4 => (15.0, 22.5),
            _ => (14.0, 21.0),
        }
    } else if kind.is_quote() {
        (14.5, 23.0)
    } else {
        (15.0, 25.0)
    };
    let font_size = base_font * scale;
    let lh = base_lh * scale * lh_scale;
    let indent = if let Some(lvl) = kind.list_level() {
        let marker_w = if kind.is_numbered() {
            (font_size * 1.45).max(22.0 * scale) + 4.0
        } else if matches!(kind, RichBlockKind::Bullet { .. }) {
            (font_size * 1.1).max(16.0 * scale) + 4.0
        } else {
            24.0
        };
        ((lvl as f32) * 20.0 + marker_w).min(240.0)
    } else if kind.alert_kind().is_some() {
        31.5
    } else if kind.is_quote() {
        17.0
    } else {
        0.0
    };
    let avail_w = (prose_w - indent).max(120.0);
    let lines = estimate_wrapped_lines(text, font_size, avail_w);
    let extra = if kind.alert_kind().is_some() {
        26.0 + 20.0 * scale
    } else if kind.is_quote() {
        2.0
    } else {
        0.0
    };
    lines as f32 * lh + extra
}

fn estimate_code_content_height(
    is_mermaid: bool,
    full_lines: usize,
    wrapped_lines: usize,
    expanded_code: bool,
    scale: f32,
) -> f32 {
    let scale = sanitize_height_scale(scale);
    let header_h = (32.0 * scale).round();
    if is_mermaid {
        return header_h + estimate_mermaid_height_lines(full_lines) + 1.0;
    }
    let full_lines = full_lines.max(1);
    let collapsible = full_lines > COLLAPSE_LINE_COUNT;
    if collapsible && !expanded_code {
        header_h
            + (COLLAPSED_CODE_HEIGHT * scale)
                .round()
                .max(crate::ui::MIN_TARGET_SIZE)
            + 1.0
    } else {
        header_h + (wrapped_lines.max(1) as f32 * (20.0 * scale) + 24.0) + 1.0
    }
}

const WORDS_PER_MINUTE: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DocumentTextStats {
    pub(crate) words: usize,
    pub(crate) chars: usize,
}

impl DocumentTextStats {
    pub(crate) fn add_assign(&mut self, other: Self) {
        self.words = self.words.saturating_add(other.words);
        self.chars = self.chars.saturating_add(other.chars);
    }

    pub(crate) fn sub_assign(&mut self, other: Self) {
        self.words = self.words.saturating_sub(other.words);
        self.chars = self.chars.saturating_sub(other.chars);
    }

    pub(crate) fn estimated_reading_minutes(&self) -> usize {
        if self.words == 0 {
            0
        } else {
            self.words.div_ceil(WORDS_PER_MINUTE)
        }
    }
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309F}'
            | '\u{30A0}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{20000}'..='\u{2A6DF}'
            | '\u{2A700}'..='\u{2B73F}'
            | '\u{2B740}'..='\u{2B81F}'
            | '\u{2B820}'..='\u{2CEAF}'
            | '\u{2CEB0}'..='\u{2EBEF}'
            | '\u{30000}'..='\u{3134F}'
    )
}

pub(crate) fn count_text_stats(text: &str) -> DocumentTextStats {
    let mut words = 0usize;
    let mut chars = 0usize;
    let mut in_latin_word = false;

    for ch in text.chars() {
        if !ch.is_whitespace() {
            chars += 1;
        }
        if is_cjk_char(ch) {
            in_latin_word = false;
            words += 1;
        } else if ch.is_alphanumeric() {
            if !in_latin_word {
                words += 1;
                in_latin_word = true;
            }
        } else if ch == '\'' || ch == '\u{2019}' {
            // Keep contractions like "don't" as a single Latin word when already inside one.
        } else {
            in_latin_word = false;
        }
    }

    DocumentTextStats { words, chars }
}

fn strip_raw_fenced_code_slice(raw: &str) -> &str {
    let Some(first_nl) = raw.find('\n') else {
        return "";
    };
    let open_line = raw[..first_nl].trim_start();
    let fence_ch = open_line.chars().next();
    let fence_len = match fence_ch {
        Some(ch @ ('`' | '~')) => open_line.chars().take_while(|&c| c == ch).count(),
        _ => return raw,
    };
    let rest = &raw[first_nl + 1..];
    let rest_no_trailing_nl = rest.strip_suffix('\n').unwrap_or(rest);
    let last_line_start = rest_no_trailing_nl.rfind('\n').map_or(0, |idx| idx + 1);
    let last_line = rest_no_trailing_nl[last_line_start..].trim();
    if let Some(fc) = fence_ch
        && last_line.len() >= fence_len
        && last_line.chars().all(|c| c == fc)
    {
        if last_line_start == 0 {
            ""
        } else {
            &rest_no_trailing_nl[..last_line_start - 1]
        }
    } else {
        rest_no_trailing_nl
    }
}

fn is_table_delimiter_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.contains('-')
        && trimmed
            .chars()
            .all(|c| c == '|' || c == '-' || c == ':' || c.is_whitespace())
}

fn count_raw_table_stats(raw: &str) -> DocumentTextStats {
    let mut total = DocumentTextStats::default();
    for line in raw.lines() {
        if is_table_delimiter_line(line) {
            continue;
        }
        let trimmed = line.trim();
        let inner = trimmed
            .strip_prefix('|')
            .unwrap_or(trimmed)
            .strip_suffix('|')
            .unwrap_or(trimmed);
        for cell in inner.split('|') {
            total.add_assign(count_text_stats(cell));
        }
    }
    total
}

#[derive(Clone, Debug)]
enum RawBlockSummary {
    Rich {
        kind: RichBlockKind,
        heading_text: Option<String>,
    },
    Code {
        is_mermaid: bool,
        is_fenced: bool,
        line_count: usize,
        wrapped_lines: usize,
    },
    Table,
    Rule,
    Html,
    Frontmatter {
        line_count: usize,
    },
    MathBlock {
        line_count: usize,
    },
    FootnoteDef {
        label: String,
    },
    Image {
        alt: String,
        url: String,
        title: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct RawBlockMeta {
    id: u64,
    summary: RawBlockSummary,
    source_range: Range<usize>,
    block_range: Range<usize>,
    content_height: f32,
}

impl RawBlockMeta {
    fn kind_tag(&self) -> BlockKindTag {
        match &self.summary {
            RawBlockSummary::Rich { kind, .. } => BlockKindTag::Rich(*kind),
            RawBlockSummary::Code { .. } => BlockKindTag::Code,
            RawBlockSummary::Table => BlockKindTag::Table,
            RawBlockSummary::Rule => BlockKindTag::Rule,
            RawBlockSummary::Html => BlockKindTag::Html,
            RawBlockSummary::Frontmatter { .. } => BlockKindTag::Frontmatter,
            RawBlockSummary::MathBlock { .. } => BlockKindTag::MathBlock,
            RawBlockSummary::FootnoteDef { .. } => BlockKindTag::FootnoteDef,
            RawBlockSummary::Image { .. } => BlockKindTag::Image,
        }
    }

    #[cfg(test)]
    pub(crate) fn heap_bytes(&self) -> usize {
        match &self.summary {
            RawBlockSummary::Rich { heading_text, .. } => {
                heading_text.as_ref().map_or(0, String::len)
            }
            RawBlockSummary::FootnoteDef { label } => label.len(),
            RawBlockSummary::Image { alt, url, title } => {
                alt.len() + url.len() + title.as_ref().map_or(0, String::len)
            }
            RawBlockSummary::Code { .. }
            | RawBlockSummary::Table
            | RawBlockSummary::Rule
            | RawBlockSummary::Html
            | RawBlockSummary::Frontmatter { .. }
            | RawBlockSummary::MathBlock { .. } => 0,
        }
    }
}

#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum BlockSlotSnapshot {
    Raw(RawBlockMeta),
    Edited(EditorBlock),
}

enum BlockSlot {
    Raw(RawBlockMeta),
    Edited(Box<EditorBlock>),
}

impl BlockSlot {
    fn id(&self) -> u64 {
        match self {
            Self::Raw(meta) => meta.id,
            Self::Edited(block) => block.id(),
        }
    }

    fn kind_tag(&self) -> BlockKindTag {
        match self {
            Self::Raw(meta) => meta.kind_tag(),
            Self::Edited(block) => block.kind_tag(),
        }
    }

    fn is_list(&self) -> bool {
        matches!(self.kind_tag(), BlockKindTag::Rich(kind) if kind.is_list())
    }

    fn is_code(&self) -> bool {
        matches!(self.kind_tag(), BlockKindTag::Code)
    }

    fn is_rich(&self) -> bool {
        matches!(self.kind_tag(), BlockKindTag::Rich(_))
    }

    fn is_rule(&self) -> bool {
        matches!(self.kind_tag(), BlockKindTag::Rule)
    }

    fn is_table(&self) -> bool {
        matches!(self.kind_tag(), BlockKindTag::Table)
    }

    fn heading_info<'a>(&'a self, raw_source: &'a str) -> Option<(u64, usize, &'a str)> {
        let _ = raw_source;
        match self {
            Self::Raw(RawBlockMeta {
                id,
                summary:
                    RawBlockSummary::Rich {
                        kind,
                        heading_text: Some(text),
                    },
                ..
            }) if !kind.is_quote() && !text.trim().is_empty() => kind
                .heading_level()
                .map(|lvl| (*id, lvl as usize, text.as_str())),
            Self::Edited(block) => match block.as_ref() {
                EditorBlock::Rich { id, kind, edit }
                    if !kind.is_quote() && !edit.text.trim().is_empty() =>
                {
                    kind.heading_level()
                        .map(|lvl| (*id, lvl as usize, edit.text.as_str()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn numbered_level(&self) -> Option<u8> {
        match self.kind_tag() {
            BlockKindTag::Rich(kind) => kind.numbered_level(),
            _ => None,
        }
    }

    fn list_level(&self) -> Option<u8> {
        match self.kind_tag() {
            BlockKindTag::Rich(kind) => kind.list_level(),
            _ => None,
        }
    }

    fn content_height_with_layout(
        &self,
        raw_source: &str,
        expanded_code: bool,
        scale: f32,
        prose_width: crate::settings::ProseWidth,
        line_height: f32,
    ) -> f32 {
        let scale = sanitize_height_scale(scale);
        let unscaled = (scale - 1.0).abs() < 1e-4
            && prose_width == crate::settings::ProseWidth::Standard
            && (crate::settings::sanitize_line_height(line_height)
                - crate::settings::LINE_HEIGHT_DEFAULT)
                .abs()
                < 1e-4;
        let prose_w = prose_width.estimation_width();
        let code_avail_w = (prose_w - 30.0).max(200.0);
        match self {
            Self::Raw(meta) => {
                if unscaled {
                    match &meta.summary {
                        RawBlockSummary::Code {
                            is_mermaid,
                            line_count,
                            wrapped_lines,
                            ..
                        } if expanded_code => estimate_code_content_height(
                            *is_mermaid,
                            *line_count,
                            *wrapped_lines,
                            true,
                            1.0,
                        ),
                        _ => meta.content_height,
                    }
                } else {
                    match &meta.summary {
                        RawBlockSummary::Rich { kind, heading_text } => {
                            let measure_str = heading_text.as_deref().unwrap_or_else(|| {
                                raw_source.get(meta.source_range.clone()).unwrap_or("")
                            });
                            estimate_rich_content_height_with_layout(
                                *kind,
                                measure_str,
                                prose_w,
                                scale,
                                line_height,
                            )
                        }
                        RawBlockSummary::Code {
                            is_mermaid,
                            is_fenced,
                            line_count,
                            ..
                        } => {
                            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                            let (fence, _) = detect_fence_with_kind(
                                raw_source,
                                meta.source_range.start,
                                *is_fenced,
                            );
                            let (_, wrapped) =
                                code_block_line_metrics(raw, &fence, code_avail_w, scale);
                            estimate_code_content_height(
                                *is_mermaid,
                                *line_count,
                                wrapped,
                                expanded_code,
                                scale,
                            )
                        }
                        RawBlockSummary::Table => {
                            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                            scan_gfm_table_metrics(raw, scale, estimate_wrapped_lines)
                                .map(|(_, _, h)| h)
                                .unwrap_or(meta.content_height * scale)
                        }
                        RawBlockSummary::Rule => 21.0,
                        RawBlockSummary::Html => {
                            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                            raw.lines().count().max(1) as f32 * (22.0 * scale) + 12.0
                        }
                        RawBlockSummary::Frontmatter { line_count } => {
                            estimate_frontmatter_content_height(*line_count, scale)
                        }
                        RawBlockSummary::MathBlock { line_count } => {
                            estimate_math_block_height(*line_count, scale)
                        }
                        RawBlockSummary::FootnoteDef { .. } => {
                            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                            estimate_rich_content_height_with_layout(
                                RichBlockKind::Paragraph,
                                raw,
                                (prose_w - 44.0).max(160.0),
                                scale,
                                line_height,
                            ) + 12.0
                        }
                        RawBlockSummary::Image { .. } => meta.content_height,
                    }
                }
            }
            Self::Edited(block) => estimate_block_content_height_with_layout(
                block,
                expanded_code,
                scale,
                prose_width,
                line_height,
            ),
        }
    }

    fn text_stats(&self, raw_source: &str) -> DocumentTextStats {
        match self {
            Self::Raw(meta) => match &meta.summary {
                RawBlockSummary::Rich {
                    heading_text: Some(text),
                    ..
                } => count_text_stats(text),
                RawBlockSummary::Rich {
                    heading_text: None, ..
                } => count_text_stats(raw_source.get(meta.source_range.clone()).unwrap_or("")),
                RawBlockSummary::Code { is_fenced, .. } => {
                    let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                    let body = if *is_fenced {
                        strip_raw_fenced_code_slice(raw)
                    } else {
                        raw
                    };
                    count_text_stats(body)
                }
                RawBlockSummary::Table => {
                    let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                    count_raw_table_stats(raw)
                }
                RawBlockSummary::Rule => DocumentTextStats::default(),
                RawBlockSummary::Html => {
                    count_text_stats(raw_source.get(meta.source_range.clone()).unwrap_or(""))
                }
                RawBlockSummary::Frontmatter { .. } => {
                    let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                    count_text_stats(&extract_frontmatter_body(raw))
                }
                RawBlockSummary::MathBlock { .. } => {
                    let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                    count_text_stats(&extract_display_math_body(raw))
                }
                RawBlockSummary::FootnoteDef { label } => {
                    let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                    count_text_stats(&extract_footnote_def_body(raw, label))
                }
                RawBlockSummary::Image { alt, .. } => count_text_stats(alt),
            },
            Self::Edited(block) => match block.as_ref() {
                EditorBlock::Rich { edit, .. }
                | EditorBlock::Code { edit, .. }
                | EditorBlock::Frontmatter { edit, .. }
                | EditorBlock::MathBlock { edit, .. }
                | EditorBlock::FootnoteDef { edit, .. } => count_text_stats(&edit.text),
                EditorBlock::Table { table, .. } => {
                    let mut total = DocumentTextStats::default();
                    for cell in &table.headers {
                        total.add_assign(count_text_stats(&cell.text));
                    }
                    for row in &table.rows {
                        for cell in row {
                            total.add_assign(count_text_stats(&cell.text));
                        }
                    }
                    total
                }
                EditorBlock::Rule { .. } => DocumentTextStats::default(),
                EditorBlock::Html { raw, .. } => count_text_stats(raw),
                EditorBlock::Image { alt, .. } => count_text_stats(alt),
            },
        }
    }
}

struct CachedLiveBlock {
    block: EditorBlock,
    last_tick: u64,
}

#[derive(Default)]
struct LazyBlockCache {
    entries: HashMap<u64, CachedLiveBlock>,
    tick: u64,
}

impl LazyBlockCache {
    fn clear(&mut self) {
        self.entries.clear();
        self.tick = 0;
    }
}

#[derive(Clone, Debug)]
enum CachedSearchText {
    Rich(String),
    Code(String),
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Html(String),
    Frontmatter(String),
    MathBlock(String),
    FootnoteDef(String),
}

impl CachedSearchText {
    fn from_editor_block(block: EditorBlock) -> Option<Self> {
        match block {
            EditorBlock::Rich { mut edit, .. } => Some(Self::Rich(std::mem::take(&mut edit.text))),
            EditorBlock::Code { mut edit, .. } => Some(Self::Code(std::mem::take(&mut edit.text))),
            EditorBlock::Table { mut table, .. } => Some(Self::Table {
                headers: table
                    .headers
                    .iter_mut()
                    .map(|c| std::mem::take(&mut c.text))
                    .collect(),
                rows: table
                    .rows
                    .iter_mut()
                    .map(|row| {
                        row.iter_mut()
                            .map(|c| std::mem::take(&mut c.text))
                            .collect()
                    })
                    .collect(),
            }),
            EditorBlock::Html { raw, .. } => Some(Self::Html(raw)),
            EditorBlock::Frontmatter { mut edit, .. } => {
                Some(Self::Frontmatter(std::mem::take(&mut edit.text)))
            }
            EditorBlock::MathBlock { mut edit, .. } => {
                Some(Self::MathBlock(std::mem::take(&mut edit.text)))
            }
            EditorBlock::FootnoteDef { mut edit, .. } => {
                Some(Self::FootnoteDef(std::mem::take(&mut edit.text)))
            }
            EditorBlock::Rule { .. } | EditorBlock::Image { .. } => None,
        }
    }

    fn as_searchable(&self, id: u64) -> SearchableBlock<'_> {
        match self {
            Self::Rich(text) => SearchableBlock::Rich { id, text },
            Self::Code(text) => SearchableBlock::Code { id, text },
            Self::Table { headers, rows } => SearchableBlock::Table {
                id,
                table: SearchableTable::Cached { headers, rows },
            },
            Self::Html(text) => SearchableBlock::Html { id, text },
            Self::Frontmatter(text) => SearchableBlock::Frontmatter { id, text },
            Self::MathBlock(text) => SearchableBlock::MathBlock { id, text },
            Self::FootnoteDef(text) => SearchableBlock::FootnoteDef { id, text },
        }
    }

    fn byte_len(&self) -> usize {
        match self {
            Self::Rich(text)
            | Self::Code(text)
            | Self::Html(text)
            | Self::Frontmatter(text)
            | Self::MathBlock(text)
            | Self::FootnoteDef(text) => text.len(),
            Self::Table { headers, rows } => {
                let header_bytes: usize = headers.iter().map(String::len).sum();
                let row_bytes: usize = rows
                    .iter()
                    .flat_map(|row| row.iter())
                    .map(String::len)
                    .sum();
                header_bytes + row_bytes
            }
        }
    }
}

struct CachedSearchEntry {
    text: CachedSearchText,
    bytes: usize,
    last_tick: u64,
}

struct SearchTextCache {
    entries: HashMap<u64, CachedSearchEntry>,
    lru_queue: VecDeque<(u64, u64)>,
    total_bytes: usize,
    max_bytes: usize,
    tick: u64,
}

impl Default for SearchTextCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            lru_queue: VecDeque::new(),
            total_bytes: 0,
            max_bytes: MAX_CACHED_SEARCH_BYTES,
            tick: 0,
        }
    }
}

impl SearchTextCache {
    fn touch(&mut self, block_id: u64) -> bool {
        if let Some(entry) = self.entries.get_mut(&block_id) {
            self.tick = self.tick.wrapping_add(1);
            let tick = self.tick;
            entry.last_tick = tick;
            self.lru_queue.push_back((block_id, tick));
            self.maybe_compact_lru_queue();
            true
        } else {
            false
        }
    }

    fn insert(&mut self, block_id: u64, text: CachedSearchText) {
        let bytes = text.byte_len();
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(prev) = self.entries.insert(
            block_id,
            CachedSearchEntry {
                text,
                bytes,
                last_tick: tick,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.lru_queue.push_back((block_id, tick));
        self.evict_over_budget(Some(block_id));
    }

    fn evict_over_budget(&mut self, protected_id: Option<u64>) {
        let mut deferred_protected = None;
        while self.total_bytes > self.max_bytes {
            let Some((cid, queued_tick)) = self.lru_queue.pop_front() else {
                break;
            };
            let is_live = self
                .entries
                .get(&cid)
                .is_some_and(|entry| entry.last_tick == queued_tick);
            if !is_live {
                continue;
            }
            if Some(cid) == protected_id {
                deferred_protected = Some((cid, queued_tick));
                continue;
            }
            self.remove(cid);
        }
        if let Some(protected) = deferred_protected {
            self.lru_queue.push_front(protected);
        }
        self.maybe_compact_lru_queue();
    }

    fn maybe_compact_lru_queue(&mut self) {
        let limit = self.entries.len().saturating_mul(2).max(64);
        if self.lru_queue.len() <= limit {
            return;
        }
        self.lru_queue.retain(|&(cid, queued_tick)| {
            self.entries
                .get(&cid)
                .is_some_and(|entry| entry.last_tick == queued_tick)
        });
    }

    fn remove(&mut self, block_id: u64) {
        if let Some(removed) = self.entries.remove(&block_id) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            if self.entries.is_empty() {
                self.lru_queue.clear();
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.lru_queue.clear();
        self.total_bytes = 0;
        self.tick = 0;
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn lru_queue_len(&self) -> usize {
        self.lru_queue.len()
    }

    #[cfg(test)]
    fn contains_key(&self, block_id: u64) -> bool {
        self.entries.contains_key(&block_id)
    }

    #[cfg(test)]
    fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        self.evict_over_budget(None);
    }
}

pub(crate) enum SearchableTable<'a> {
    Live(&'a TableEditState),
    Cached {
        headers: &'a [String],
        rows: &'a [Vec<String>],
    },
}

impl SearchableTable<'_> {
    pub(crate) fn for_each_cell(&self, mut f: impl FnMut(usize, usize, &str)) {
        match self {
            Self::Live(table) => {
                for (c_idx, cell) in table.headers.iter().enumerate() {
                    f(0, c_idx, &cell.text);
                }
                for (body_idx, row_cells) in table.rows.iter().enumerate() {
                    let r = body_idx + 1;
                    for (c_idx, cell) in row_cells.iter().enumerate() {
                        f(r, c_idx, &cell.text);
                    }
                }
            }
            Self::Cached { headers, rows } => {
                for (c_idx, cell) in headers.iter().enumerate() {
                    f(0, c_idx, cell);
                }
                for (body_idx, row_cells) in rows.iter().enumerate() {
                    let r = body_idx + 1;
                    for (c_idx, cell) in row_cells.iter().enumerate() {
                        f(r, c_idx, cell);
                    }
                }
            }
        }
    }
}

pub(crate) enum SearchableBlock<'a> {
    Rich { id: u64, text: &'a str },
    Code { id: u64, text: &'a str },
    Table { id: u64, table: SearchableTable<'a> },
    Html { id: u64, text: &'a str },
    Frontmatter { id: u64, text: &'a str },
    MathBlock { id: u64, text: &'a str },
    FootnoteDef { id: u64, text: &'a str },
}

impl<'a> SearchableBlock<'a> {
    fn from_editor_block(block: &'a EditorBlock) -> Option<Self> {
        match block {
            EditorBlock::Rich { id, edit, .. } => Some(Self::Rich {
                id: *id,
                text: &edit.text,
            }),
            EditorBlock::Code { id, edit, .. } => Some(Self::Code {
                id: *id,
                text: &edit.text,
            }),
            EditorBlock::Table { id, table } => Some(Self::Table {
                id: *id,
                table: SearchableTable::Live(table),
            }),
            EditorBlock::Html { id, raw } => Some(Self::Html { id: *id, text: raw }),
            EditorBlock::Frontmatter { id, edit } => Some(Self::Frontmatter {
                id: *id,
                text: &edit.text,
            }),
            EditorBlock::MathBlock { id, edit } => Some(Self::MathBlock {
                id: *id,
                text: &edit.text,
            }),
            EditorBlock::FootnoteDef { id, edit, .. } => Some(Self::FootnoteDef {
                id: *id,
                text: &edit.text,
            }),
            EditorBlock::Rule { .. } | EditorBlock::Image { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MetadataSpliceDelta {
    pub(crate) start: usize,
    pub(crate) old_end: usize,
    pub(crate) new_end: usize,
    pub(crate) removed_ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MetadataSparseDelta {
    pub(crate) indices: Vec<usize>,
    pub(crate) removed_ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingMetadataDelta {
    None,
    Full,
    Sparse(MetadataSparseDelta),
    Splice(MetadataSpliceDelta),
}

#[derive(Default)]
struct FootnoteIndex {
    defined_labels: HashMap<String, usize>,
    referenced_labels: HashMap<String, usize>,
    block_def_label: HashMap<u64, String>,
    block_ref_labels: HashMap<u64, Vec<String>>,
    rev: u64,
}

impl FootnoteIndex {
    fn clear(&mut self) {
        let had_entries = !self.defined_labels.is_empty() || !self.referenced_labels.is_empty();
        self.defined_labels.clear();
        self.referenced_labels.clear();
        self.block_def_label.clear();
        self.block_ref_labels.clear();
        if had_entries {
            self.rev = self.rev.wrapping_add(1);
        }
    }

    fn has_def(&self, label: &str) -> bool {
        self.defined_labels.contains_key(label)
    }

    fn has_ref(&self, label: &str) -> bool {
        self.referenced_labels.contains_key(label)
    }

    fn insert_slot(&mut self, slot: &BlockSlot, raw_source: &str) {
        let id = slot.id();
        let (def_label, ref_labels) = extract_slot_footnote_info(slot, raw_source);
        self.set_block_entry(id, def_label, ref_labels);
    }

    fn remove_block(&mut self, block_id: u64) {
        let mut membership_changed = false;
        if let Some(old_def) = self.block_def_label.remove(&block_id)
            && decrement_label_count(&mut self.defined_labels, &old_def)
        {
            membership_changed = true;
        }
        if let Some(old_refs) = self.block_ref_labels.remove(&block_id) {
            for label in old_refs {
                if decrement_label_count(&mut self.referenced_labels, &label) {
                    membership_changed = true;
                }
            }
        }
        if membership_changed {
            self.rev = self.rev.wrapping_add(1);
        }
    }

    fn set_block_entry(
        &mut self,
        block_id: u64,
        def_label: Option<String>,
        ref_labels: Vec<String>,
    ) {
        let mut membership_changed = false;

        let def_unchanged = self.block_def_label.get(&block_id) == def_label.as_ref();
        if !def_unchanged {
            if let Some(old_def) = self.block_def_label.remove(&block_id)
                && decrement_label_count(&mut self.defined_labels, &old_def)
            {
                membership_changed = true;
            }
            if let Some(new_def) = def_label {
                if increment_label_count(&mut self.defined_labels, &new_def) {
                    membership_changed = true;
                }
                self.block_def_label.insert(block_id, new_def);
            }
        }

        let refs_unchanged = match self.block_ref_labels.get(&block_id) {
            Some(existing) => *existing == ref_labels,
            None => ref_labels.is_empty(),
        };
        if !refs_unchanged {
            if let Some(old_refs) = self.block_ref_labels.remove(&block_id) {
                for label in old_refs {
                    if decrement_label_count(&mut self.referenced_labels, &label) {
                        membership_changed = true;
                    }
                }
            }
            if !ref_labels.is_empty() {
                for label in &ref_labels {
                    if increment_label_count(&mut self.referenced_labels, label) {
                        membership_changed = true;
                    }
                }
                self.block_ref_labels.insert(block_id, ref_labels);
            }
        }

        if membership_changed {
            self.rev = self.rev.wrapping_add(1);
        }
    }

    fn rebuild(&mut self, slots: &[BlockSlot], raw_source: &str) {
        let mut next = Self::default();
        for slot in slots {
            next.insert_slot(slot, raw_source);
        }
        let membership_changed = self.defined_labels.len() != next.defined_labels.len()
            || self.referenced_labels.len() != next.referenced_labels.len()
            || self
                .defined_labels
                .keys()
                .any(|k| !next.defined_labels.contains_key(k))
            || self
                .referenced_labels
                .keys()
                .any(|k| !next.referenced_labels.contains_key(k));
        next.rev = if membership_changed {
            self.rev.wrapping_add(1)
        } else {
            self.rev
        };
        *self = next;
    }
}

fn increment_label_count(map: &mut HashMap<String, usize>, label: &str) -> bool {
    if let Some(count) = map.get_mut(label) {
        *count += 1;
        false
    } else {
        map.insert(label.to_owned(), 1);
        true
    }
}

fn decrement_label_count(map: &mut HashMap<String, usize>, label: &str) -> bool {
    if let Some(count) = map.get_mut(label) {
        if *count <= 1 {
            map.remove(label);
            return true;
        }
        *count -= 1;
    }
    false
}

fn scan_footnote_ref_labels_raw(raw: &str) -> Vec<String> {
    if !raw.contains("[^") {
        return Vec::new();
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'`' {
            let tick_start = i;
            while i < len && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - tick_start;
            let mut search = i;
            let mut closed = None;
            while search < len {
                if bytes[search] == b'`' {
                    let close_start = search;
                    while search < len && bytes[search] == b'`' {
                        search += 1;
                    }
                    if search - close_start == tick_len {
                        closed = Some(search);
                        break;
                    }
                } else {
                    search += 1;
                }
            }
            if let Some(end) = closed {
                i = end;
            }
            continue;
        }
        if bytes[i] == b'[' && i + 2 < len && bytes[i + 1] == b'^' {
            let label_start = i + 2;
            let mut j = label_start;
            let mut valid = true;
            while j < len && bytes[j] != b']' {
                if bytes[j].is_ascii_whitespace() || bytes[j] == b'[' {
                    valid = false;
                    break;
                }
                j += 1;
            }
            if valid && j > label_start && j < len && bytes[j] == b']' {
                let label = &raw[label_start..j];
                if !out.iter().any(|existing| existing == label) {
                    out.push(label.to_owned());
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn scan_footnote_ref_labels_edited(edit: &TextEdit) -> Vec<String> {
    if !edit.text.contains("[^") {
        return Vec::new();
    }
    let Some(tokens) = crate::math::scan_rich_inline_tokens(&edit.text, edit.marks()) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for tok in tokens {
        if let crate::math::RichInlineToken::FootnoteRef { label, .. } = tok
            && !out.iter().any(|existing| existing == &label)
        {
            out.push(label);
        }
    }
    out
}

fn extract_slot_footnote_info(slot: &BlockSlot, raw_source: &str) -> (Option<String>, Vec<String>) {
    match slot {
        BlockSlot::Raw(meta) => match &meta.summary {
            RawBlockSummary::FootnoteDef { label } => {
                let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                let body = extract_footnote_def_body(raw, label);
                (Some(label.clone()), scan_footnote_ref_labels_raw(&body))
            }
            RawBlockSummary::Rich { .. } => {
                let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
                (None, scan_footnote_ref_labels_raw(raw))
            }
            _ => (None, Vec::new()),
        },
        BlockSlot::Edited(block) => match block.as_ref() {
            EditorBlock::FootnoteDef { label, edit, .. } => {
                (Some(label.clone()), scan_footnote_ref_labels_edited(edit))
            }
            EditorBlock::Rich { edit, .. } => (None, scan_footnote_ref_labels_edited(edit)),
            _ => (None, Vec::new()),
        },
    }
}

pub(crate) struct BlockStore {
    raw_source: Arc<str>,
    ref_defs: String,
    ref_map: LinkRefMap,
    slots: Vec<BlockSlot>,
    id_to_index: HashMap<u64, usize>,
    focused_candidates: HashSet<u64>,
    footnote_index: Box<FootnoteIndex>,
    live_cache: RefCell<LazyBlockCache>,
    search_cache: RefCell<SearchTextCache>,
    touched: bool,
    pending_metadata_delta: PendingMetadataDelta,
    #[cfg(test)]
    raw_materializations: Cell<usize>,
    #[cfg(test)]
    searchable_block_visits: Cell<usize>,
    #[cfg(test)]
    raw_height_scans: Cell<usize>,
    #[cfg(test)]
    focus_clear_visits: Cell<usize>,
}

impl BlockStore {
    pub(crate) fn empty() -> Self {
        Self {
            raw_source: Arc::from(""),
            ref_defs: String::new(),
            ref_map: LinkRefMap::default(),
            slots: Vec::new(),
            id_to_index: HashMap::new(),
            focused_candidates: HashSet::new(),
            footnote_index: Box::default(),
            live_cache: RefCell::new(LazyBlockCache::default()),
            search_cache: RefCell::new(SearchTextCache::default()),
            touched: false,
            pending_metadata_delta: PendingMetadataDelta::Full,
            #[cfg(test)]
            raw_materializations: Cell::new(0),
            #[cfg(test)]
            searchable_block_visits: Cell::new(0),
            #[cfg(test)]
            raw_height_scans: Cell::new(0),
            #[cfg(test)]
            focus_clear_visits: Cell::new(0),
        }
    }

    pub(crate) fn from_markdown(source: String, next_id: &mut u64) -> Self {
        #[cfg(test)]
        RECORD_PARSE_ON_THREAD.with(|c| c.set(c.get() + 1));

        let raw_source: Arc<str> = Arc::from(source);
        let src: &str = &raw_source;
        let mut alloc_id = || {
            let id = *next_id;
            *next_id += 1;
            id
        };

        let mut slots: Vec<BlockSlot> = Vec::new();
        let mut covered_ranges: Vec<Range<usize>> = Vec::new();

        let mut depth = 0usize;
        let mut top_start: Option<usize> = None;
        let mut quote_stack: Vec<(Option<AlertKind>, Option<usize>, bool)> = Vec::new();
        let mut list_stack: Vec<(bool, u8)> = Vec::new();

        let mut in_text_container: Option<RichBlockKind> = None;
        let mut container_block_start: Option<usize> = None;
        let mut heading_range: Option<Range<usize>> = None;
        let mut heading_buf = String::new();
        let mut heading_img_stack: Vec<(usize, String)> = Vec::new();
        let mut item_line_start: Option<usize> = None;
        let mut item_emitted_primary: Vec<bool> = Vec::new();
        let mut inline_span: Option<(usize, usize)> = None;
        let mut task_for_item: Option<bool> = None;
        let mut skip_code_depth = 0usize;
        let mut skip_table_depth = 0usize;
        let mut skip_meta_depth = 0usize;
        let mut skip_footnote_depth = 0usize;
        let mut para_display_math_range: Option<Range<usize>> = None;
        let mut para_has_non_display_math = false;
        let mut img_depth = 0usize;
        let mut standalone_img = crate::rich_md::StandaloneImageState::Inactive;

        let record_inline = |span: &mut Option<(usize, usize)>, r: &Range<usize>| match span {
            Some((s, e)) => {
                *s = (*s).min(r.start);
                *e = (*e).max(r.end);
            }
            None => {
                *span = Some((r.start, r.end));
            }
        };

        let flush_rich_slot = |slots: &mut Vec<BlockSlot>,
                               kind: RichBlockKind,
                               block_start: usize,
                               end_hint: usize,
                               heading_range: &mut Option<Range<usize>>,
                               heading_buf: &mut String,
                               inline_span: &mut Option<(usize, usize)>,
                               alloc: &mut dyn FnMut() -> u64| {
            let h_range = heading_range.take();
            let span = inline_span.take();
            let block_end = trim_trailing_line_breaks(src, block_start, end_hint);
            let block_range = block_start..block_end;

            let (source_range, heading_text) = if kind.heading_level().is_some() {
                let hr = h_range.unwrap_or_else(|| block_range.clone());
                let h_end = trim_trailing_line_breaks(src, hr.start, hr.end);
                let h_text = std::mem::take(heading_buf);
                (hr.start..h_end, Some(h_text))
            } else {
                heading_buf.clear();
                let sr = span
                    .map(|(s, e)| {
                        let e = trim_trailing_line_breaks(src, s, e);
                        s..e.max(s)
                    })
                    .unwrap_or(block_end..block_end);
                (sr, None)
            };

            let measure_str = heading_text
                .as_deref()
                .unwrap_or_else(|| src.get(source_range.clone()).unwrap_or(""));
            let content_height = estimate_rich_content_height(kind, measure_str, 760.0, 1.0);

            slots.push(BlockSlot::Raw(RawBlockMeta {
                id: alloc(),
                summary: RawBlockSummary::Rich { kind, heading_text },
                source_range,
                block_range,
                content_height,
            }));
        };

        let flush_pending_rich_slot = |in_text_container: &mut Option<RichBlockKind>,
                                       container_block_start: &mut Option<usize>,
                                       slots: &mut Vec<BlockSlot>,
                                       heading_range: &mut Option<Range<usize>>,
                                       heading_buf: &mut String,
                                       inline_span: &mut Option<(usize, usize)>,
                                       alloc: &mut dyn FnMut() -> u64,
                                       range_start: usize| {
            if let Some(pending_kind) = in_text_container.take()
                && inline_span.is_some()
            {
                let bs = container_block_start
                    .take()
                    .unwrap_or_else(|| line_start_at(src, range_start));
                flush_rich_slot(
                    slots,
                    pending_kind,
                    bs,
                    range_start,
                    heading_range,
                    heading_buf,
                    inline_span,
                    alloc,
                );
            }
        };

        let ensure_list_slot_container =
            |in_text_container: &mut Option<RichBlockKind>,
             container_block_start: &mut Option<usize>,
             item_line_start: &mut Option<usize>,
             list_stack: &[(bool, u8)],
             task_for_item: &mut Option<bool>,
             item_emitted_primary: &mut [bool],
             range_start: usize| {
                if in_text_container.is_none()
                    && let Some(&(ordered, lvl)) = list_stack.last()
                {
                    let kind = if let Some(checked) = task_for_item.take() {
                        RichBlockKind::Task {
                            level: lvl,
                            checked,
                        }
                    } else if ordered {
                        RichBlockKind::Numbered {
                            level: lvl,
                            heading: None,
                        }
                    } else {
                        RichBlockKind::Bullet {
                            level: lvl,
                            heading: None,
                        }
                    };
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
                                    .push(start..trim_trailing_line_breaks(src, start, range.end));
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
                                    .push(start..trim_trailing_line_breaks(src, start, range.end));
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if skip_meta_depth > 0 {
                match event {
                    Event::Start(_) => skip_meta_depth += 1,
                    Event::End(_) => {
                        skip_meta_depth -= 1;
                        if skip_meta_depth == 0 {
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
            if skip_footnote_depth > 0 {
                match event {
                    Event::Start(_) => skip_footnote_depth += 1,
                    Event::End(_) => {
                        skip_footnote_depth -= 1;
                        if skip_footnote_depth == 0 {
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
                            flush_pending_rich_slot(
                                &mut in_text_container,
                                &mut container_block_start,
                                &mut slots,
                                &mut heading_range,
                                &mut heading_buf,
                                &mut inline_span,
                                &mut alloc_id,
                                range.start,
                            );
                            let alert = bq_kind.map(AlertKind::from_cmark);
                            let quote_start = alert.map(|_| line_start_at(src, range.start));
                            quote_stack.push((alert, quote_start, false));
                        }
                        Tag::List(first_num) => {
                            flush_pending_rich_slot(
                                &mut in_text_container,
                                &mut container_block_start,
                                &mut slots,
                                &mut heading_range,
                                &mut heading_buf,
                                &mut inline_span,
                                &mut alloc_id,
                                range.start,
                            );
                            let lvl = (list_stack.len() as u8).min(MAX_LIST_LEVEL);
                            list_stack.push((first_num.is_some(), lvl));
                        }
                        Tag::Item => {
                            task_for_item = None;
                            item_line_start = Some(line_start_at(src, range.start));
                            item_emitted_primary.push(false);
                        }
                        Tag::Heading { level, .. } => {
                            heading_buf.clear();
                            heading_img_stack.clear();
                            inline_span = None;
                            heading_range = Some(range.clone());
                            let h = (level as u8).clamp(1, 6);
                            let (kind, bs) = if let Some(&(ordered, lvl)) = list_stack.last()
                                && item_emitted_primary.last() != Some(&true)
                            {
                                if let Some(emitted) = item_emitted_primary.last_mut() {
                                    *emitted = true;
                                }
                                let kind = if ordered {
                                    RichBlockKind::Numbered {
                                        level: lvl,
                                        heading: Some(h),
                                    }
                                } else {
                                    RichBlockKind::Bullet {
                                        level: lvl,
                                        heading: Some(h),
                                    }
                                };
                                let bs = item_line_start
                                    .take()
                                    .unwrap_or_else(|| line_start_at(src, range.start));
                                (kind, bs)
                            } else if let Some((alert, quote_start, emitted)) =
                                quote_stack.last_mut()
                            {
                                *emitted = true;
                                let bs = quote_start
                                    .take()
                                    .unwrap_or_else(|| line_start_at(src, range.start));
                                (
                                    RichBlockKind::Quote {
                                        heading: Some(h),
                                        alert: *alert,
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
                            heading_buf.clear();
                            inline_span = None;
                            heading_range = None;
                            para_display_math_range = None;
                            para_has_non_display_math = false;
                            let is_primary_list_para = !list_stack.is_empty()
                                && item_emitted_primary.last() != Some(&true);
                            let mut alert_block_start = None;
                            let kind = if is_primary_list_para
                                && let Some(&(ordered, lvl)) = list_stack.last()
                            {
                                if let Some(emitted) = item_emitted_primary.last_mut() {
                                    *emitted = true;
                                }
                                if let Some(checked) = task_for_item.take() {
                                    RichBlockKind::Task {
                                        level: lvl,
                                        checked,
                                    }
                                } else if ordered {
                                    RichBlockKind::Numbered {
                                        level: lvl,
                                        heading: None,
                                    }
                                } else {
                                    RichBlockKind::Bullet {
                                        level: lvl,
                                        heading: None,
                                    }
                                }
                            } else if let Some((alert, quote_start, emitted)) =
                                quote_stack.last_mut()
                            {
                                *emitted = true;
                                alert_block_start = quote_start.take();
                                RichBlockKind::Quote {
                                    heading: None,
                                    alert: *alert,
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
                        }
                        Tag::MetadataBlock(MetadataBlockKind::YamlStyle) => {
                            let ls = line_start_at(src, range.start);
                            let end = trim_trailing_line_breaks(src, ls, range.end);
                            let raw = src.get(ls..end).unwrap_or("");
                            let body = extract_frontmatter_body(raw);
                            let line_count = body.lines().count().max(1);
                            let content_height =
                                estimate_frontmatter_content_height(line_count, 1.0);
                            slots.push(BlockSlot::Raw(RawBlockMeta {
                                id: alloc_id(),
                                summary: RawBlockSummary::Frontmatter { line_count },
                                source_range: ls..end,
                                block_range: ls..end,
                                content_height,
                            }));
                            skip_meta_depth = 1;
                        }
                        Tag::FootnoteDefinition(label) => {
                            let ls = line_start_at(src, range.start);
                            let end = trim_trailing_line_breaks(src, ls, range.end);
                            let raw = src.get(ls..end).unwrap_or("");
                            let label_str = label.into_string();
                            let body = extract_footnote_def_body(raw, &label_str);
                            let content_height = estimate_rich_content_height(
                                RichBlockKind::Paragraph,
                                &body,
                                716.0,
                                1.0,
                            ) + 12.0;
                            slots.push(BlockSlot::Raw(RawBlockMeta {
                                id: alloc_id(),
                                summary: RawBlockSummary::FootnoteDef { label: label_str },
                                source_range: ls..end,
                                block_range: ls..end,
                                content_height,
                            }));
                            skip_footnote_depth = 1;
                        }
                        Tag::CodeBlock(cb_kind) => {
                            flush_pending_rich_slot(
                                &mut in_text_container,
                                &mut container_block_start,
                                &mut slots,
                                &mut heading_range,
                                &mut heading_buf,
                                &mut inline_span,
                                &mut alloc_id,
                                range.start,
                            );
                            if let Some(emitted) = item_emitted_primary.last_mut() {
                                *emitted = true;
                            }
                            let ls = line_start_at(src, range.start);
                            let end = trim_trailing_line_breaks(src, ls, range.end);
                            let raw = src.get(ls..end).unwrap_or("");
                            let is_fenced = matches!(cb_kind, CodeBlockKind::Fenced(_));
                            let (fence, language) = detect_fence_with_kind(src, ls, is_fenced);
                            let is_mermaid = is_mermaid_language(language.as_deref());
                            let (body_lines, wrapped_lines) =
                                code_block_line_metrics(raw, &fence, CODE_VIEW_AVAIL_W, 1.0);
                            let content_height = estimate_code_content_height(
                                is_mermaid,
                                body_lines,
                                wrapped_lines,
                                false,
                                1.0,
                            );
                            slots.push(BlockSlot::Raw(RawBlockMeta {
                                id: alloc_id(),
                                summary: RawBlockSummary::Code {
                                    is_mermaid,
                                    is_fenced,
                                    line_count: body_lines,
                                    wrapped_lines,
                                },
                                source_range: ls..end,
                                block_range: ls..end,
                                content_height,
                            }));
                            skip_code_depth = 1;
                        }
                        Tag::Table(_) => {
                            flush_pending_rich_slot(
                                &mut in_text_container,
                                &mut container_block_start,
                                &mut slots,
                                &mut heading_range,
                                &mut heading_buf,
                                &mut inline_span,
                                &mut alloc_id,
                                range.start,
                            );
                            if let Some(emitted) = item_emitted_primary.last_mut() {
                                *emitted = true;
                            }
                            let ls = line_start_at(src, range.start);
                            let end = trim_trailing_line_breaks(src, ls, range.end);
                            let raw = src.get(ls..end).unwrap_or("");
                            if let Some((_cols, _rows, content_height)) =
                                scan_gfm_table_metrics(raw, 1.0, estimate_wrapped_lines)
                            {
                                slots.push(BlockSlot::Raw(RawBlockMeta {
                                    id: alloc_id(),
                                    summary: RawBlockSummary::Table,
                                    source_range: ls..end,
                                    block_range: ls..end,
                                    content_height,
                                }));
                            } else {
                                let content_height = estimate_rich_content_height(
                                    RichBlockKind::Paragraph,
                                    raw,
                                    760.0,
                                    1.0,
                                );
                                slots.push(BlockSlot::Raw(RawBlockMeta {
                                    id: alloc_id(),
                                    summary: RawBlockSummary::Rich {
                                        kind: RichBlockKind::Paragraph,
                                        heading_text: None,
                                    },
                                    source_range: ls..end,
                                    block_range: ls..end,
                                    content_height,
                                }));
                            }
                            skip_table_depth = 1;
                        }
                        Tag::Strong | Tag::Emphasis | Tag::Strikethrough | Tag::Link { .. } => {
                            ensure_list_slot_container(
                                &mut in_text_container,
                                &mut container_block_start,
                                &mut item_line_start,
                                &list_stack,
                                &mut task_for_item,
                                &mut item_emitted_primary,
                                range.start,
                            );
                            standalone_img.on_other_inline_tag();
                            record_inline(&mut inline_span, &range);
                        }
                        Tag::Image {
                            dest_url, title, ..
                        } => {
                            ensure_list_slot_container(
                                &mut in_text_container,
                                &mut container_block_start,
                                &mut item_line_start,
                                &list_stack,
                                &mut task_for_item,
                                &mut item_emitted_primary,
                                range.start,
                            );
                            standalone_img.on_image_start(dest_url.as_ref(), title.as_ref());
                            img_depth += 1;
                            if heading_range.is_some() {
                                heading_img_stack.push((heading_buf.len(), dest_url.into_string()));
                            }
                            record_inline(&mut inline_span, &range);
                        }
                        _ => {}
                    }
                }
                Event::End(tag_end) => {
                    match tag_end {
                        TagEnd::Strong
                        | TagEnd::Emphasis
                        | TagEnd::Strikethrough
                        | TagEnd::Link => {
                            record_inline(&mut inline_span, &range);
                        }
                        TagEnd::Image => {
                            img_depth = img_depth.saturating_sub(1);
                            standalone_img.on_image_end(img_depth);
                            if heading_range.is_some()
                                && let Some((s, url)) = heading_img_stack.pop()
                            {
                                let alt = heading_buf[s..].to_owned();
                                heading_buf.truncate(s);
                                heading_buf.push_str(&format!("![{alt}]({url})"));
                            }
                            record_inline(&mut inline_span, &range);
                        }
                        TagEnd::Heading(_) | TagEnd::Paragraph => {
                            if let Some(kind) = in_text_container.take() {
                                let bs = container_block_start
                                    .take()
                                    .unwrap_or_else(|| line_start_at(src, range.start));
                                let block_end = trim_trailing_line_breaks(src, bs, range.end);
                                let math_range = if kind == RichBlockKind::Paragraph {
                                    if !para_has_non_display_math
                                        && let Some(r) = para_display_math_range.take()
                                    {
                                        Some(r)
                                    } else {
                                        para_display_math_range = None;
                                        let raw_para = src.get(bs..block_end).unwrap_or("").trim();
                                        (raw_para.starts_with("$$")
                                            && raw_para.ends_with("$$")
                                            && raw_para.len() >= 4
                                            && raw_para.contains('\n'))
                                        .then_some(bs..block_end)
                                    }
                                } else {
                                    para_display_math_range = None;
                                    None
                                };
                                if let Some(math_range) = math_range {
                                    standalone_img.reset();
                                    inline_span = None;
                                    heading_range = None;
                                    heading_buf.clear();
                                    let raw_math = src.get(math_range.clone()).unwrap_or("");
                                    let body = extract_display_math_body(raw_math);
                                    let line_count = body.lines().count().max(1);
                                    let content_height =
                                        estimate_math_block_height(line_count, 1.0);
                                    slots.push(BlockSlot::Raw(RawBlockMeta {
                                        id: alloc_id(),
                                        summary: RawBlockSummary::MathBlock { line_count },
                                        source_range: math_range,
                                        block_range: bs..block_end,
                                        content_height,
                                    }));
                                } else if kind == RichBlockKind::Paragraph
                                    && let Some((alt, url, title)) = standalone_img.take_complete()
                                {
                                    para_display_math_range = None;
                                    heading_range = None;
                                    heading_buf.clear();
                                    inline_span = None;
                                    slots.push(BlockSlot::Raw(RawBlockMeta {
                                        id: alloc_id(),
                                        summary: RawBlockSummary::Image { alt, url, title },
                                        source_range: bs..block_end,
                                        block_range: bs..block_end,
                                        content_height:
                                            crate::image_loader::DEFAULT_IMAGE_BLOCK_HEIGHT,
                                    }));
                                } else {
                                    para_display_math_range = None;
                                    standalone_img.reset();
                                    flush_rich_slot(
                                        &mut slots,
                                        kind,
                                        bs,
                                        range.end,
                                        &mut heading_range,
                                        &mut heading_buf,
                                        &mut inline_span,
                                        &mut alloc_id,
                                    );
                                }
                            } else {
                                para_display_math_range = None;
                                standalone_img.reset();
                            }
                        }
                        TagEnd::Item => {
                            if let Some(kind) = in_text_container.take() {
                                let bs = container_block_start
                                    .take()
                                    .or_else(|| item_line_start.take())
                                    .unwrap_or_else(|| line_start_at(src, range.start));
                                flush_rich_slot(
                                    &mut slots,
                                    kind,
                                    bs,
                                    range.end,
                                    &mut heading_range,
                                    &mut heading_buf,
                                    &mut inline_span,
                                    &mut alloc_id,
                                );
                            } else if inline_span.is_some()
                                && let Some(&(ordered, lvl)) = list_stack.last()
                            {
                                let kind = if let Some(checked) = task_for_item.take() {
                                    RichBlockKind::Task {
                                        level: lvl,
                                        checked,
                                    }
                                } else if ordered {
                                    RichBlockKind::Numbered {
                                        level: lvl,
                                        heading: None,
                                    }
                                } else {
                                    RichBlockKind::Bullet {
                                        level: lvl,
                                        heading: None,
                                    }
                                };
                                let bs = item_line_start
                                    .take()
                                    .unwrap_or_else(|| line_start_at(src, range.start));
                                flush_rich_slot(
                                    &mut slots,
                                    kind,
                                    bs,
                                    range.end,
                                    &mut heading_range,
                                    &mut heading_buf,
                                    &mut inline_span,
                                    &mut alloc_id,
                                );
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
                                let bs =
                                    quote_start.unwrap_or_else(|| line_start_at(src, range.start));
                                let block_end = trim_trailing_line_breaks(src, bs, range.end);
                                let kind = RichBlockKind::Quote {
                                    heading: None,
                                    alert: Some(alert),
                                };
                                let content_height =
                                    estimate_rich_content_height(kind, "", 760.0, 1.0);
                                slots.push(BlockSlot::Raw(RawBlockMeta {
                                    id: alloc_id(),
                                    summary: RawBlockSummary::Rich {
                                        kind,
                                        heading_text: None,
                                    },
                                    source_range: block_end..block_end,
                                    block_range: bs..block_end,
                                    content_height,
                                }));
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
                    ensure_list_slot_container(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut item_line_start,
                        &list_stack,
                        &mut task_for_item,
                        &mut item_emitted_primary,
                        range.start,
                    );
                    if !t.trim().is_empty() {
                        para_has_non_display_math = true;
                    }
                    standalone_img.on_text(&t);
                    if heading_range.is_some() {
                        heading_buf.push_str(&t);
                    }
                    record_inline(&mut inline_span, &range);
                }
                Event::InlineMath(tex) => {
                    ensure_list_slot_container(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut item_line_start,
                        &list_stack,
                        &mut task_for_item,
                        &mut item_emitted_primary,
                        range.start,
                    );
                    para_has_non_display_math = true;
                    standalone_img.on_other_inline_tag();
                    if heading_range.is_some() {
                        heading_buf.push('$');
                        heading_buf.push_str(&tex);
                        heading_buf.push('$');
                    }
                    record_inline(&mut inline_span, &range);
                }
                Event::DisplayMath(tex) => {
                    ensure_list_slot_container(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut item_line_start,
                        &list_stack,
                        &mut task_for_item,
                        &mut item_emitted_primary,
                        range.start,
                    );
                    standalone_img.on_other_inline_tag();
                    if in_text_container == Some(RichBlockKind::Paragraph)
                        && !para_has_non_display_math
                        && para_display_math_range.is_none()
                    {
                        para_display_math_range = Some(range.clone());
                    } else {
                        para_has_non_display_math = true;
                        para_display_math_range = None;
                    }
                    if heading_range.is_some() {
                        heading_buf.push_str("$$");
                        heading_buf.push_str(&tex);
                        heading_buf.push_str("$$");
                    }
                    record_inline(&mut inline_span, &range);
                }
                Event::FootnoteReference(label) => {
                    ensure_list_slot_container(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut item_line_start,
                        &list_stack,
                        &mut task_for_item,
                        &mut item_emitted_primary,
                        range.start,
                    );
                    para_has_non_display_math = true;
                    standalone_img.on_other_inline_tag();
                    if heading_range.is_some() {
                        heading_buf.push_str("[^");
                        heading_buf.push_str(&label);
                        heading_buf.push(']');
                    }
                    record_inline(&mut inline_span, &range);
                }
                Event::Code(code) => {
                    ensure_list_slot_container(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut item_line_start,
                        &list_stack,
                        &mut task_for_item,
                        &mut item_emitted_primary,
                        range.start,
                    );
                    standalone_img.on_code(&code);
                    if heading_range.is_some() {
                        heading_buf.push_str(&code);
                    }
                    record_inline(&mut inline_span, &range);
                }
                Event::InlineHtml(html) => {
                    ensure_list_slot_container(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut item_line_start,
                        &list_stack,
                        &mut task_for_item,
                        &mut item_emitted_primary,
                        range.start,
                    );
                    standalone_img.on_inline_html();
                    if heading_range.is_some() {
                        if crate::rich_md::is_html_br(&html) {
                            if !heading_buf.is_empty() {
                                heading_buf.push('\n');
                            }
                        } else {
                            heading_buf.push_str(&html);
                        }
                    }
                    record_inline(&mut inline_span, &range);
                }
                Event::SoftBreak | Event::HardBreak => {
                    standalone_img.on_break();
                    if heading_range.is_some() && !heading_buf.is_empty() {
                        heading_buf.push('\n');
                    }
                    if inline_span.is_some() {
                        record_inline(&mut inline_span, &range);
                    }
                }
                Event::Rule => {
                    flush_pending_rich_slot(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut slots,
                        &mut heading_range,
                        &mut heading_buf,
                        &mut inline_span,
                        &mut alloc_id,
                        range.start,
                    );
                    let start = line_start_at(src, range.start);
                    let end = trim_trailing_line_breaks(src, start, range.end);
                    if depth == 0 {
                        covered_ranges.push(start..end);
                    }
                    slots.push(BlockSlot::Raw(RawBlockMeta {
                        id: alloc_id(),
                        summary: RawBlockSummary::Rule,
                        source_range: start..end,
                        block_range: start..end,
                        content_height: 21.0,
                    }));
                }
                Event::Html(_) => {
                    flush_pending_rich_slot(
                        &mut in_text_container,
                        &mut container_block_start,
                        &mut slots,
                        &mut heading_range,
                        &mut heading_buf,
                        &mut inline_span,
                        &mut alloc_id,
                        range.start,
                    );
                    let start = line_start_at(src, range.start);
                    let end = trim_trailing_line_breaks(src, start, range.end);
                    if depth == 0
                        && let Some(prev_range) = covered_ranges.last_mut()
                        && let Some(BlockSlot::Raw(RawBlockMeta {
                            summary: RawBlockSummary::Html,
                            source_range,
                            block_range,
                            ..
                        })) = slots.last_mut()
                    {
                        let gap = src.get(prev_range.end..start).unwrap_or("");
                        if gap.lines().filter(|l| l.trim().is_empty()).count() == 0 {
                            prev_range.end = end;
                            *source_range = prev_range.clone();
                            *block_range = prev_range.clone();
                            continue;
                        }
                    }
                    if depth == 0 {
                        covered_ranges.push(start..end);
                    }
                    slots.push(BlockSlot::Raw(RawBlockMeta {
                        id: alloc_id(),
                        summary: RawBlockSummary::Html,
                        source_range: start..end,
                        block_range: start..end,
                        content_height: 0.0,
                    }));
                }
            }
        }

        let ref_defs = extract_link_ref_defs(src, &covered_ranges);
        let ref_map = parse_link_ref_defs(&ref_defs);
        let mut id_to_index = HashMap::with_capacity(slots.len());
        let mut footnote_index = FootnoteIndex::default();
        for (idx, slot) in slots.iter_mut().enumerate() {
            if let BlockSlot::Raw(meta) = slot
                && matches!(meta.summary, RawBlockSummary::Html)
            {
                let raw_chunk = src.get(meta.source_range.clone()).unwrap_or("");
                meta.content_height = raw_chunk.lines().count().max(1) as f32 * 22.0 + 12.0;
            }
            id_to_index.insert(slot.id(), idx);
            footnote_index.insert_slot(slot, src);
        }
        footnote_index.rev = 0;
        Self {
            raw_source,
            ref_defs,
            ref_map,
            slots,
            id_to_index,
            focused_candidates: HashSet::new(),
            footnote_index: Box::new(footnote_index),
            live_cache: RefCell::new(LazyBlockCache::default()),
            search_cache: RefCell::new(SearchTextCache::default()),
            touched: false,
            pending_metadata_delta: PendingMetadataDelta::Full,
            #[cfg(test)]
            raw_materializations: Cell::new(0),
            #[cfg(test)]
            searchable_block_visits: Cell::new(0),
            #[cfg(test)]
            raw_height_scans: Cell::new(0),
            #[cfg(test)]
            focus_clear_visits: Cell::new(0),
        }
    }

    pub(crate) fn raw_source_arc(&self) -> Arc<str> {
        Arc::clone(&self.raw_source)
    }

    fn record_splice(&mut self, start: usize, old_end: usize, new_end: usize, removed_ids: &[u64]) {
        let is_single_in_place = old_end == start + 1 && new_end == start + 1;
        match &mut self.pending_metadata_delta {
            PendingMetadataDelta::Full => {}
            PendingMetadataDelta::None => {
                if is_single_in_place {
                    self.pending_metadata_delta =
                        PendingMetadataDelta::Sparse(MetadataSparseDelta {
                            indices: vec![start],
                            removed_ids: removed_ids.to_vec(),
                        });
                } else {
                    self.pending_metadata_delta =
                        PendingMetadataDelta::Splice(MetadataSpliceDelta {
                            start,
                            old_end,
                            new_end,
                            removed_ids: removed_ids.to_vec(),
                        });
                }
            }
            PendingMetadataDelta::Sparse(sparse) => {
                if is_single_in_place {
                    sparse.indices.push(start);
                    sparse.removed_ids.extend_from_slice(removed_ids);
                } else {
                    let mut combined_removed = std::mem::take(&mut sparse.removed_ids);
                    combined_removed.extend_from_slice(removed_ids);
                    if let (Some(&min_idx), Some(&max_idx)) =
                        (sparse.indices.iter().min(), sparse.indices.iter().max())
                    {
                        let prev_start = min_idx;
                        let prev_end = max_idx + 1;
                        let c_start = prev_start.min(start);
                        let l1_end = prev_end.max(old_end);
                        let c_old_end = l1_end;
                        let c_new_end = new_end + (l1_end - old_end);
                        self.pending_metadata_delta =
                            PendingMetadataDelta::Splice(MetadataSpliceDelta {
                                start: c_start,
                                old_end: c_old_end,
                                new_end: c_new_end,
                                removed_ids: combined_removed,
                            });
                    } else {
                        self.pending_metadata_delta =
                            PendingMetadataDelta::Splice(MetadataSpliceDelta {
                                start,
                                old_end,
                                new_end,
                                removed_ids: combined_removed,
                            });
                    }
                }
            }
            PendingMetadataDelta::Splice(prev) => {
                let c_start = prev.start.min(start);
                let l1_end = prev.new_end.max(old_end);
                let c_old_end = prev.old_end + (l1_end - prev.new_end);
                let c_new_end = new_end + (l1_end - old_end);
                prev.start = c_start;
                prev.old_end = c_old_end;
                prev.new_end = c_new_end;
                prev.removed_ids.extend_from_slice(removed_ids);
            }
        }
    }

    pub(crate) fn take_pending_metadata_delta(&mut self) -> PendingMetadataDelta {
        std::mem::replace(&mut self.pending_metadata_delta, PendingMetadataDelta::None)
    }

    pub(crate) fn clear_pending_metadata_delta(&mut self) {
        self.pending_metadata_delta = PendingMetadataDelta::None;
    }

    pub(crate) fn clear_matching_single_block_delta(&mut self, idx: usize) {
        match &self.pending_metadata_delta {
            PendingMetadataDelta::Splice(delta)
                if delta.start == idx
                    && delta.old_end == idx + 1
                    && delta.new_end == idx + 1
                    && delta.removed_ids.is_empty() =>
            {
                self.pending_metadata_delta = PendingMetadataDelta::None;
            }
            PendingMetadataDelta::Sparse(delta)
                if delta.removed_ids.is_empty()
                    && !delta.indices.is_empty()
                    && delta.indices.iter().all(|&i| i == idx) =>
            {
                self.pending_metadata_delta = PendingMetadataDelta::None;
            }
            _ => {}
        }
    }

    fn reindex_from(&mut self, start: usize) {
        for (idx, slot) in self.slots.iter().enumerate().skip(start) {
            self.id_to_index.insert(slot.id(), idx);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.raw_source = Arc::from("");
        self.ref_defs.clear();
        self.ref_map.clear();
        self.slots.clear();
        self.id_to_index.clear();
        self.focused_candidates.clear();
        self.footnote_index.clear();
        self.live_cache.borrow_mut().clear();
        self.search_cache.borrow_mut().clear();
        self.touched = false;
        self.pending_metadata_delta = PendingMetadataDelta::Full;
    }

    #[cfg(test)]
    pub(crate) fn raw_height_scan_count(&self) -> usize {
        self.raw_height_scans.get()
    }

    #[cfg(test)]
    pub(crate) fn reset_raw_height_scan_count(&self) {
        self.raw_height_scans.set(0);
    }

    pub(crate) fn clear_search_cache(&self) {
        self.search_cache.borrow_mut().clear();
    }

    #[cfg(test)]
    pub(crate) fn raw_materialization_count(&self) -> usize {
        self.raw_materializations.get()
    }

    #[cfg(test)]
    pub(crate) fn reset_raw_materialization_count(&self) {
        self.raw_materializations.set(0);
    }

    #[cfg(test)]
    pub(crate) fn searchable_block_visit_count(&self) -> usize {
        self.searchable_block_visits.get()
    }

    #[cfg(test)]
    pub(crate) fn reset_searchable_block_visit_count(&self) {
        self.searchable_block_visits.set(0);
    }

    #[cfg(test)]
    pub(crate) fn focus_clear_visit_count(&self) -> usize {
        self.focus_clear_visits.get()
    }

    #[cfg(test)]
    pub(crate) fn reset_focus_clear_visit_count(&self) {
        self.focus_clear_visits.set(0);
    }

    #[cfg(test)]
    pub(crate) fn search_cache_len(&self) -> usize {
        self.search_cache.borrow().len()
    }

    #[cfg(test)]
    pub(crate) fn search_cache_contains(&self, block_id: u64) -> bool {
        self.search_cache.borrow().contains_key(block_id)
    }

    #[cfg(test)]
    pub(crate) fn search_cache_bytes(&self) -> usize {
        self.search_cache.borrow().total_bytes
    }

    #[cfg(test)]
    pub(crate) fn set_search_cache_max_bytes(&self, max_bytes: usize) {
        self.search_cache.borrow_mut().set_max_bytes(max_bytes);
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub(crate) fn id_at(&self, idx: usize) -> Option<u64> {
        self.slots.get(idx).map(BlockSlot::id)
    }

    pub(crate) fn all_ids(&self) -> Vec<u64> {
        self.slots.iter().map(BlockSlot::id).collect()
    }

    pub(crate) fn restore_block_ids(&mut self, ids: &[u64]) -> bool {
        if self.slots.len() != ids.len() {
            return false;
        }
        self.id_to_index.clear();
        self.focused_candidates.clear();
        self.live_cache.borrow_mut().clear();
        self.search_cache.borrow_mut().clear();
        for (idx, (slot, &id)) in self.slots.iter_mut().zip(ids.iter()).enumerate() {
            match slot {
                BlockSlot::Raw(meta) => meta.id = id,
                BlockSlot::Edited(block) => match block.as_mut() {
                    EditorBlock::Rich { id: bid, .. }
                    | EditorBlock::Code { id: bid, .. }
                    | EditorBlock::Table { id: bid, .. }
                    | EditorBlock::Rule { id: bid }
                    | EditorBlock::Html { id: bid, .. }
                    | EditorBlock::Frontmatter { id: bid, .. }
                    | EditorBlock::MathBlock { id: bid, .. }
                    | EditorBlock::FootnoteDef { id: bid, .. }
                    | EditorBlock::Image { id: bid, .. } => *bid = id,
                },
            }
            self.id_to_index.insert(id, idx);
        }
        self.footnote_index.rebuild(&self.slots, &self.raw_source);
        self.pending_metadata_delta = PendingMetadataDelta::Full;
        true
    }

    pub(crate) fn map_source_offset_to_block(
        &self,
        offset: usize,
    ) -> Option<(usize, u64, Option<crate::history::FocusAnchor>)> {
        if self.slots.is_empty() {
            return None;
        }
        let raw_idx = self.slots.partition_point(|slot| match slot {
            BlockSlot::Raw(meta) => meta.block_range.end < offset,
            BlockSlot::Edited(_) => false,
        });
        let idx = if raw_idx < self.slots.len() {
            match &self.slots[raw_idx] {
                BlockSlot::Raw(meta) if offset < meta.block_range.start && raw_idx > 0 => {
                    raw_idx - 1
                }
                _ => raw_idx,
            }
        } else {
            self.slots.len() - 1
        };
        let slot = &self.slots[idx];
        let block_id = slot.id();
        let anchor = match slot {
            BlockSlot::Raw(meta) => match &meta.summary {
                RawBlockSummary::Rich { .. } => {
                    let caret = offset.saturating_sub(meta.source_range.start);
                    Some(crate::history::FocusAnchor::Rich { block_id, caret })
                }
                RawBlockSummary::Code { is_fenced, .. } => {
                    let slice = self.raw_source.get(meta.block_range.clone()).unwrap_or("");
                    let body_start = if *is_fenced {
                        slice
                            .find('\n')
                            .map_or(meta.block_range.start, |nl| meta.block_range.start + nl + 1)
                    } else {
                        meta.block_range.start
                    };
                    let caret = offset.saturating_sub(body_start);
                    Some(crate::history::FocusAnchor::Code { block_id, caret })
                }
                RawBlockSummary::Table => {
                    let slice = self.raw_source.get(meta.block_range.clone()).unwrap_or("");
                    let rel = offset
                        .saturating_sub(meta.block_range.start)
                        .min(slice.len());
                    let (cell, caret) = map_table_slice_offset(slice, rel);
                    Some(crate::history::FocusAnchor::Table {
                        block_id,
                        cell,
                        caret,
                    })
                }
                RawBlockSummary::Frontmatter { .. } => {
                    let slice = self.raw_source.get(meta.block_range.clone()).unwrap_or("");
                    let body_start = slice
                        .find('\n')
                        .map_or(meta.block_range.start, |nl| meta.block_range.start + nl + 1);
                    let caret = offset.saturating_sub(body_start);
                    Some(crate::history::FocusAnchor::Frontmatter { block_id, caret })
                }
                RawBlockSummary::MathBlock { .. } => {
                    let slice = self.raw_source.get(meta.block_range.clone()).unwrap_or("");
                    let body_start = slice
                        .find('\n')
                        .map_or(meta.block_range.start.saturating_add(2), |nl| {
                            meta.block_range.start + nl + 1
                        });
                    let caret = offset.saturating_sub(body_start);
                    Some(crate::history::FocusAnchor::MathBlock { block_id, caret })
                }
                RawBlockSummary::FootnoteDef { .. } => {
                    let caret = offset.saturating_sub(meta.source_range.start);
                    Some(crate::history::FocusAnchor::FootnoteDef { block_id, caret })
                }
                RawBlockSummary::Rule | RawBlockSummary::Html | RawBlockSummary::Image { .. } => {
                    None
                }
            },
            BlockSlot::Edited(block) => match block.as_ref() {
                EditorBlock::Rich { .. } => {
                    Some(crate::history::FocusAnchor::Rich { block_id, caret: 0 })
                }
                EditorBlock::Code { .. } => {
                    Some(crate::history::FocusAnchor::Code { block_id, caret: 0 })
                }
                EditorBlock::Frontmatter { .. } => {
                    Some(crate::history::FocusAnchor::Frontmatter { block_id, caret: 0 })
                }
                EditorBlock::MathBlock { .. } => {
                    Some(crate::history::FocusAnchor::MathBlock { block_id, caret: 0 })
                }
                EditorBlock::FootnoteDef { .. } => {
                    Some(crate::history::FocusAnchor::FootnoteDef { block_id, caret: 0 })
                }
                EditorBlock::Table { .. } => Some(crate::history::FocusAnchor::Table {
                    block_id,
                    cell: (0, 0),
                    caret: 0,
                }),
                EditorBlock::Rule { .. } | EditorBlock::Html { .. } | EditorBlock::Image { .. } => {
                    None
                }
            },
        };
        Some((idx, block_id, anchor))
    }

    pub(crate) fn position_by_id(&self, block_id: u64) -> Option<usize> {
        self.id_to_index.get(&block_id).copied()
    }

    pub(crate) fn contains_id(&self, block_id: u64) -> bool {
        self.id_to_index.contains_key(&block_id)
    }

    pub(crate) fn is_footnote_def_id(&self, block_id: u64) -> bool {
        let Some(&idx) = self.id_to_index.get(&block_id) else {
            return false;
        };
        match self.slots.get(idx) {
            Some(BlockSlot::Raw(meta)) => {
                matches!(meta.summary, RawBlockSummary::FootnoteDef { .. })
            }
            Some(BlockSlot::Edited(block)) => {
                matches!(block.as_ref(), EditorBlock::FootnoteDef { .. })
            }
            None => false,
        }
    }

    pub(crate) fn has_footnote_def(&self, label: &str) -> bool {
        self.footnote_index.has_def(label)
    }

    pub(crate) fn has_footnote_ref(&self, label: &str) -> bool {
        self.footnote_index.has_ref(label)
    }

    pub(crate) fn footnote_index_rev(&self) -> u64 {
        self.footnote_index.rev
    }

    pub(crate) fn refresh_footnote_index_for_block(&mut self, block_id: u64) {
        if let Some(&idx) = self.id_to_index.get(&block_id)
            && let Some(slot) = self.slots.get(idx)
        {
            self.footnote_index.insert_slot(slot, &self.raw_source);
        } else {
            self.footnote_index.remove_block(block_id);
        }
    }

    pub(crate) fn refresh_footnote_index(&mut self) {
        self.footnote_index.rebuild(&self.slots, &self.raw_source);
    }

    pub(crate) fn find_footnote_def_id(&self, label: &str) -> Option<u64> {
        if !self.footnote_index.has_def(label) {
            return None;
        }
        for slot in &self.slots {
            match slot {
                BlockSlot::Raw(meta) => {
                    if let RawBlockSummary::FootnoteDef { label: def_label } = &meta.summary
                        && def_label == label
                    {
                        return Some(meta.id);
                    }
                }
                BlockSlot::Edited(block) => {
                    if let EditorBlock::FootnoteDef {
                        id,
                        label: def_label,
                        ..
                    } = block.as_ref()
                        && def_label == label
                    {
                        return Some(*id);
                    }
                }
            }
        }
        None
    }

    pub(crate) fn find_footnote_ref_block_id(&self, label: &str) -> Option<u64> {
        if !self.footnote_index.has_ref(label) {
            return None;
        }
        for slot in &self.slots {
            let id = slot.id();
            if self
                .footnote_index
                .block_ref_labels
                .get(&id)
                .is_some_and(|labels| labels.iter().any(|existing| existing == label))
            {
                return Some(id);
            }
        }
        None
    }

    pub(crate) fn is_code_at(&self, idx: usize) -> bool {
        self.slots.get(idx).is_some_and(BlockSlot::is_code)
    }

    pub(crate) fn is_rule_at(&self, idx: usize) -> bool {
        self.slots.get(idx).is_some_and(BlockSlot::is_rule)
    }

    pub(crate) fn is_rich_at(&self, idx: usize) -> bool {
        self.slots.get(idx).is_some_and(BlockSlot::is_rich)
    }

    pub(crate) fn is_table_at(&self, idx: usize) -> bool {
        self.slots.get(idx).is_some_and(BlockSlot::is_table)
    }

    pub(crate) fn is_list_at(&self, idx: usize) -> bool {
        self.slots.get(idx).is_some_and(BlockSlot::is_list)
    }

    pub(crate) fn list_level_at(&self, idx: usize) -> Option<u8> {
        self.slots.get(idx).and_then(BlockSlot::list_level)
    }

    pub(crate) fn heading_info_at(&self, idx: usize) -> Option<(u64, usize, &str)> {
        self.slots
            .get(idx)
            .and_then(|s| s.heading_info(&self.raw_source))
    }

    pub(crate) fn image_info_at(&self, idx: usize) -> Option<(u64, &str, &str)> {
        match self.slots.get(idx)? {
            BlockSlot::Raw(RawBlockMeta {
                id,
                summary: RawBlockSummary::Image { alt, url, .. },
                ..
            }) => Some((*id, alt.as_str(), url.as_str())),
            BlockSlot::Edited(block) => match block.as_ref() {
                EditorBlock::Image { id, alt, url, .. } => Some((*id, alt.as_str(), url.as_str())),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn rewrite_urls(&mut self, replacements: &[(String, String)]) -> Vec<u64> {
        if replacements.is_empty() {
            return Vec::new();
        }
        let mut changed_ids = Vec::new();
        for idx in 0..self.slots.len() {
            let needs_rewrite = match &self.slots[idx] {
                BlockSlot::Raw(RawBlockMeta {
                    summary: RawBlockSummary::Image { url, .. },
                    ..
                }) => replacements
                    .iter()
                    .any(|(old, _)| url.contains(old.as_str())),
                BlockSlot::Raw(meta) => {
                    let slice = self.raw_source.get(meta.source_range.clone()).unwrap_or("");
                    replacements
                        .iter()
                        .any(|(old, _)| slice.contains(old.as_str()))
                }
                BlockSlot::Edited(block) => match block.as_ref() {
                    EditorBlock::Image { url, .. } => replacements
                        .iter()
                        .any(|(old, _)| url.contains(old.as_str())),
                    EditorBlock::Rich { edit, .. } => replacements
                        .iter()
                        .any(|(old, _)| edit.text.contains(old.as_str())),
                    EditorBlock::Table { table, .. } => table
                        .headers
                        .iter()
                        .chain(table.rows.iter().flatten())
                        .any(|c| {
                            replacements
                                .iter()
                                .any(|(old, _)| c.text.contains(old.as_str()))
                        }),
                    _ => false,
                },
            };
            if !needs_rewrite {
                continue;
            }
            if let Some(block) = self.materialize_mut(idx) {
                let id = block.id();
                let mut touched = false;
                match block {
                    EditorBlock::Image { url, .. } => {
                        for (old, new) in replacements {
                            if url.contains(old.as_str()) {
                                *url = url.replace(old.as_str(), new.as_str());
                                touched = true;
                            }
                        }
                    }
                    EditorBlock::Rich { edit, .. } => {
                        for (old, new) in replacements {
                            if edit.text.contains(old.as_str()) {
                                edit.text = edit.text.replace(old.as_str(), new.as_str());
                                let len = edit.text.len();
                                edit.anchor = edit.anchor.min(len);
                                edit.focus = edit.focus.min(len);
                                touched = true;
                            }
                        }
                    }
                    EditorBlock::Table { table, .. } => {
                        let mut dirty_cells = Vec::new();
                        for (c_idx, cell) in table.headers.iter_mut().enumerate() {
                            let mut cell_touched = false;
                            for (old, new) in replacements {
                                if cell.text.contains(old.as_str()) {
                                    cell.text = cell.text.replace(old.as_str(), new.as_str());
                                    let len = cell.text.len();
                                    cell.anchor = cell.anchor.min(len);
                                    cell.focus = cell.focus.min(len);
                                    cell_touched = true;
                                    touched = true;
                                }
                            }
                            if cell_touched {
                                dirty_cells.push((0, c_idx));
                            }
                        }
                        for (r_idx, row) in table.rows.iter_mut().enumerate() {
                            for (c_idx, cell) in row.iter_mut().enumerate() {
                                let mut cell_touched = false;
                                for (old, new) in replacements {
                                    if cell.text.contains(old.as_str()) {
                                        cell.text = cell.text.replace(old.as_str(), new.as_str());
                                        let len = cell.text.len();
                                        cell.anchor = cell.anchor.min(len);
                                        cell.focus = cell.focus.min(len);
                                        cell_touched = true;
                                        touched = true;
                                    }
                                }
                                if cell_touched {
                                    dirty_cells.push((r_idx + 1, c_idx));
                                }
                            }
                        }
                        for (r_idx, c_idx) in dirty_cells {
                            table.mark_cell_dirty(r_idx, c_idx);
                        }
                    }
                    _ => {}
                }
                if touched {
                    changed_ids.push(id);
                }
            }
        }
        changed_ids
    }

    pub(crate) fn kind_tag_at(&self, index: usize) -> Option<BlockKindTag> {
        self.slots.get(index).map(BlockSlot::kind_tag)
    }

    pub(crate) fn last_empty_paragraph_id(&self) -> Option<u64> {
        match self.slots.last()? {
            BlockSlot::Edited(block) => match block.as_ref() {
                EditorBlock::Rich {
                    id,
                    kind: RichBlockKind::Paragraph,
                    edit,
                } if edit.text.is_empty() => Some(*id),
                _ => None,
            },
            BlockSlot::Raw(RawBlockMeta {
                id,
                summary:
                    RawBlockSummary::Rich {
                        kind: RichBlockKind::Paragraph,
                        ..
                    },
                source_range,
                ..
            }) if source_range.is_empty() => Some(*id),
            _ => None,
        }
    }

    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    pub(crate) fn first_code_id(&self) -> Option<u64> {
        self.slots.iter().find(|s| s.is_code()).map(BlockSlot::id)
    }

    #[cfg(any(debug_assertions, test, feature = "dev-scenes"))]
    pub(crate) fn first_table_id(&self) -> Option<u64> {
        self.slots
            .iter()
            .find(|s| matches!(s.kind_tag(), BlockKindTag::Table))
            .map(BlockSlot::id)
    }

    pub(crate) fn prev_rich_id_before(&self, idx: usize) -> Option<u64> {
        self.slots
            .get(..idx)?
            .iter()
            .rev()
            .find_map(|s| s.is_rich().then_some(s.id()))
    }

    pub(crate) fn next_rich_id_after(&self, idx: usize) -> Option<u64> {
        self.slots
            .get(idx + 1..)?
            .iter()
            .find_map(|s| s.is_rich().then_some(s.id()))
    }

    fn step_ordered_counter(slot: &BlockSlot, counters: &mut [usize; 4]) -> Option<usize> {
        if let Some(lvl) = slot.numbered_level() {
            let s = (lvl as usize).min(3);
            for counter in counters.iter_mut().skip(s + 1) {
                *counter = 0;
            }
            counters[s] += 1;
            Some(counters[s])
        } else if slot.is_list() {
            if let Some(lvl) = slot.list_level() {
                let s = (lvl as usize).min(3);
                for counter in counters.iter_mut().skip(s) {
                    *counter = 0;
                }
            }
            None
        } else {
            *counters = [0; 4];
            None
        }
    }

    pub(crate) fn compute_ordered_numbers(&self) -> Vec<Option<usize>> {
        let mut nums = Vec::with_capacity(self.slots.len());
        let mut counters = [0usize; 4];
        for slot in &self.slots {
            nums.push(Self::step_ordered_counter(slot, &mut counters));
        }
        nums
    }

    pub(crate) fn update_ordered_numbers_range(
        &self,
        nums: &mut [Option<usize>],
        start: usize,
        end: usize,
    ) -> usize {
        let len = self.slots.len().min(nums.len());
        let mut run_start = start.min(len);
        while run_start > 0 && self.is_list_at(run_start - 1) {
            run_start -= 1;
        }
        let mut run_end = end.min(len);
        while run_end < len && self.is_list_at(run_end) {
            run_end += 1;
        }
        let mut counters = [0usize; 4];
        for (slot, num) in self.slots[run_start..run_end]
            .iter()
            .zip(&mut nums[run_start..run_end])
        {
            *num = Self::step_ordered_counter(slot, &mut counters);
        }
        run_end
    }

    pub(crate) fn collapsed_gap_at(&self, idx: usize) -> f32 {
        let Some(cur) = self.slots.get(idx) else {
            return 0.0;
        };
        let prev_tag = idx
            .checked_sub(1)
            .and_then(|p| self.slots.get(p))
            .map(BlockSlot::kind_tag);
        collapsed_gap_for_tags(prev_tag, cur.kind_tag())
    }

    pub(crate) fn estimate_slot_height(&self, idx: usize, expanded_code: bool, scale: f32) -> f32 {
        self.estimate_slot_height_with_layout(
            idx,
            expanded_code,
            scale,
            crate::settings::ProseWidth::Standard,
            crate::settings::LINE_HEIGHT_DEFAULT,
        )
    }

    pub(crate) fn estimate_slot_height_with_layout(
        &self,
        idx: usize,
        expanded_code: bool,
        scale: f32,
        prose_width: crate::settings::ProseWidth,
        line_height: f32,
    ) -> f32 {
        let Some(slot) = self.slots.get(idx) else {
            return 0.0;
        };
        let non_default_layout = (sanitize_height_scale(scale) - 1.0).abs() >= 1e-4
            || prose_width != crate::settings::ProseWidth::Standard
            || (crate::settings::sanitize_line_height(line_height)
                - crate::settings::LINE_HEIGHT_DEFAULT)
                .abs()
                >= 1e-4;
        #[cfg(test)]
        if matches!(slot, BlockSlot::Raw(_)) && non_default_layout {
            self.raw_height_scans.set(self.raw_height_scans.get() + 1);
        }
        #[cfg(not(test))]
        let _ = non_default_layout;
        self.collapsed_gap_at(idx)
            + slot.content_height_with_layout(
                &self.raw_source,
                expanded_code,
                scale,
                prose_width,
                line_height,
            )
    }

    pub(crate) fn all_row_heights(&self, scale: f32) -> Vec<f32> {
        self.all_row_heights_with_layout(
            scale,
            crate::settings::ProseWidth::Standard,
            crate::settings::LINE_HEIGHT_DEFAULT,
        )
    }

    pub(crate) fn all_row_heights_with_layout(
        &self,
        scale: f32,
        prose_width: crate::settings::ProseWidth,
        line_height: f32,
    ) -> Vec<f32> {
        #[cfg(test)]
        RECORD_ALL_ROW_HEIGHTS_ON_THREAD.with(|c| c.set(c.get() + 1));
        (0..self.slots.len())
            .map(|i| {
                self.estimate_slot_height_with_layout(i, false, scale, prose_width, line_height)
            })
            .collect()
    }

    pub(crate) fn slot_text_stats(&self, idx: usize) -> DocumentTextStats {
        let Some(slot) = self.slots.get(idx) else {
            return DocumentTextStats::default();
        };
        slot.text_stats(&self.raw_source)
    }

    pub(crate) fn all_block_text_stats(&self) -> (Vec<DocumentTextStats>, DocumentTextStats) {
        let mut per_block = Vec::with_capacity(self.slots.len());
        let mut total = DocumentTextStats::default();
        for slot in &self.slots {
            let stats = slot.text_stats(&self.raw_source);
            total.add_assign(stats);
            per_block.push(stats);
        }
        (per_block, total)
    }

    #[cfg(test)]
    pub(crate) fn materialized_count(&self) -> usize {
        let edited = self
            .slots
            .iter()
            .filter(|s| matches!(s, BlockSlot::Edited(_)))
            .count();
        edited + self.live_cache.borrow().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn live_cache_len(&self) -> usize {
        self.live_cache.borrow().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn live_cache_contains(&self, id: u64) -> bool {
        self.live_cache.borrow().entries.contains_key(&id)
    }

    pub(crate) fn with_block_uncached<R>(
        &self,
        idx: usize,
        f: impl FnOnce(&EditorBlock) -> R,
    ) -> Option<R> {
        let slot = self.slots.get(idx)?;
        match slot {
            BlockSlot::Edited(block) => Some(f(block)),
            BlockSlot::Raw(meta) => {
                if let Some(entry) = self.live_cache.borrow().entries.get(&meta.id) {
                    return Some(f(&entry.block));
                }
                #[cfg(test)]
                self.raw_materializations
                    .set(self.raw_materializations.get() + 1);
                let block = materialize_raw_block(meta, &self.raw_source, &self.ref_map);
                Some(f(&block))
            }
        }
    }

    pub(crate) fn with_block<R>(
        &self,
        idx: usize,
        protected_id: Option<u64>,
        f: impl FnOnce(&EditorBlock) -> R,
    ) -> Option<R> {
        let slot = self.slots.get(idx)?;
        match slot {
            BlockSlot::Edited(block) => Some(f(block)),
            BlockSlot::Raw(meta) => {
                let id = meta.id;
                {
                    let mut cache = self.live_cache.borrow_mut();
                    cache.tick = cache.tick.wrapping_add(1);
                    let tick = cache.tick;
                    if let Some(entry) = cache.entries.get_mut(&id) {
                        entry.last_tick = tick;
                    } else {
                        #[cfg(test)]
                        self.raw_materializations
                            .set(self.raw_materializations.get() + 1);
                        let block = materialize_raw_block(meta, &self.raw_source, &self.ref_map);
                        cache.entries.insert(
                            id,
                            CachedLiveBlock {
                                block,
                                last_tick: tick,
                            },
                        );
                        if cache.entries.len() > MAX_CACHED_LIVE_BLOCKS {
                            let evict_id = cache
                                .entries
                                .iter()
                                .filter(|&(&cid, _)| cid != id && Some(cid) != protected_id)
                                .min_by_key(|(_, entry)| entry.last_tick)
                                .map(|(&cid, _)| cid);
                            if let Some(eid) = evict_id {
                                cache.entries.remove(&eid);
                            }
                        }
                    }
                }
                let cache = self.live_cache.borrow();
                cache.entries.get(&id).map(|entry| f(&entry.block))
            }
        }
    }

    pub(crate) fn visit_searchable_block(
        &self,
        idx: usize,
        should_inspect_raw: impl Fn(&str, bool) -> bool,
        visit: impl FnOnce(SearchableBlock<'_>),
    ) {
        let Some(slot) = self.slots.get(idx) else {
            return;
        };
        #[cfg(test)]
        self.searchable_block_visits
            .set(self.searchable_block_visits.get() + 1);
        match slot {
            BlockSlot::Edited(block) => {
                if let Some(sb) = SearchableBlock::from_editor_block(block) {
                    visit(sb);
                }
            }
            BlockSlot::Raw(meta) => {
                if matches!(meta.summary, RawBlockSummary::Rule) {
                    return;
                }
                if let Some(cached) = self.live_cache.borrow().entries.get(&meta.id) {
                    if let Some(sb) = SearchableBlock::from_editor_block(&cached.block) {
                        visit(sb);
                    }
                    return;
                }
                if self.search_cache.borrow_mut().touch(meta.id) {
                    let cache = self.search_cache.borrow();
                    if let Some(entry) = cache.entries.get(&meta.id) {
                        visit(entry.text.as_searchable(meta.id));
                    }
                    return;
                }
                let raw = self.raw_source.get(meta.block_range.clone()).unwrap_or("");
                let allow_inline_fallback = matches!(
                    meta.summary,
                    RawBlockSummary::Rich { .. }
                        | RawBlockSummary::Table
                        | RawBlockSummary::FootnoteDef { .. }
                );
                if should_inspect_raw(raw, allow_inline_fallback) {
                    #[cfg(test)]
                    self.raw_materializations
                        .set(self.raw_materializations.get() + 1);
                    let block = materialize_raw_block(meta, &self.raw_source, &self.ref_map);
                    if let Some(cached) = CachedSearchText::from_editor_block(block) {
                        let fits_budget = cached.byte_len() <= self.search_cache.borrow().max_bytes;
                        if fits_budget {
                            self.search_cache.borrow_mut().insert(meta.id, cached);
                            let cache = self.search_cache.borrow();
                            if let Some(entry) = cache.entries.get(&meta.id) {
                                visit(entry.text.as_searchable(meta.id));
                            }
                        } else {
                            visit(cached.as_searchable(meta.id));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn for_each_searchable_block(
        &self,
        should_inspect_raw: impl Fn(&str, bool) -> bool,
        mut visit: impl FnMut(usize, SearchableBlock<'_>),
    ) {
        for idx in 0..self.slots.len() {
            self.visit_searchable_block(idx, &should_inspect_raw, |block| visit(idx, block));
        }
    }

    pub(crate) fn with_block_by_id<R>(
        &self,
        block_id: u64,
        protected_id: Option<u64>,
        f: impl FnOnce(&EditorBlock) -> R,
    ) -> Option<R> {
        let idx = self.position_by_id(block_id)?;
        self.with_block(idx, protected_id, f)
    }

    pub(crate) fn materialize_mut(&mut self, idx: usize) -> Option<&mut EditorBlock> {
        if idx >= self.slots.len() {
            return None;
        }
        self.record_splice(idx, idx + 1, idx + 1, &[]);
        let slot = &mut self.slots[idx];
        if let BlockSlot::Raw(meta) = slot {
            self.search_cache.borrow_mut().remove(meta.id);
            let block = self
                .live_cache
                .borrow_mut()
                .entries
                .remove(&meta.id)
                .map(|entry| entry.block)
                .unwrap_or_else(|| materialize_raw_block(meta, &self.raw_source, &self.ref_map));
            *slot = BlockSlot::Edited(Box::new(block));
        }
        match slot {
            BlockSlot::Edited(block) => {
                if is_focusable_block(block) {
                    self.focused_candidates.insert(block.id());
                }
                Some(block)
            }
            BlockSlot::Raw(_) => unreachable!(),
        }
    }

    pub(crate) fn materialize_by_id_mut(&mut self, block_id: u64) -> Option<&mut EditorBlock> {
        let idx = self.position_by_id(block_id)?;
        self.materialize_mut(idx)
    }

    pub(crate) fn into_blocks(self) -> Vec<EditorBlock> {
        let mut live = self.live_cache.into_inner().entries;
        self.slots
            .into_iter()
            .map(|slot| match slot {
                BlockSlot::Edited(block) => *block,
                BlockSlot::Raw(meta) => live
                    .remove(&meta.id)
                    .map(|entry| entry.block)
                    .unwrap_or_else(|| {
                        materialize_raw_block(&meta, &self.raw_source, &self.ref_map)
                    }),
            })
            .collect()
    }

    pub(crate) fn snapshot_block(&self, idx: usize) -> Option<EditorBlock> {
        self.with_block(idx, None, Clone::clone)
    }

    pub(crate) fn snapshot_slot(&self, idx: usize) -> Option<BlockSlotSnapshot> {
        match self.slots.get(idx)? {
            BlockSlot::Raw(meta) => Some(BlockSlotSnapshot::Raw(meta.clone())),
            BlockSlot::Edited(block) => Some(BlockSlotSnapshot::Edited((**block).clone())),
        }
    }

    pub(crate) fn snapshot_slot_range(&self, range: Range<usize>) -> Vec<BlockSlotSnapshot> {
        let start = range.start.min(self.slots.len());
        let end = range.end.min(self.slots.len());
        (start..end)
            .filter_map(|idx| self.snapshot_slot(idx))
            .collect()
    }

    pub(crate) fn splice_slots(
        &mut self,
        index: usize,
        remove_count: usize,
        replacement: Vec<BlockSlotSnapshot>,
    ) -> Vec<u64> {
        let pos = index.min(self.slots.len());
        let end = pos.saturating_add(remove_count).min(self.slots.len());
        let mut removed_ids = Vec::with_capacity(end - pos);
        {
            let mut cache = self.live_cache.borrow_mut();
            let mut search_cache = self.search_cache.borrow_mut();
            for slot in self.slots.drain(pos..end) {
                let id = slot.id();
                cache.entries.remove(&id);
                search_cache.remove(id);
                self.id_to_index.remove(&id);
                self.focused_candidates.remove(&id);
                removed_ids.push(id);
            }
        }
        let replacement_len = replacement.len();
        let replacement_slots: Vec<BlockSlot> = replacement
            .into_iter()
            .map(|snap| match snap {
                BlockSlotSnapshot::Raw(meta) => {
                    debug_assert!(
                        meta.source_range.start <= meta.source_range.end
                            && meta.source_range.end <= self.raw_source.len()
                            && self.raw_source.is_char_boundary(meta.source_range.start)
                            && self.raw_source.is_char_boundary(meta.source_range.end)
                            && meta.block_range.start <= meta.block_range.end
                            && meta.block_range.end <= self.raw_source.len()
                            && self.raw_source.is_char_boundary(meta.block_range.start)
                            && self.raw_source.is_char_boundary(meta.block_range.end),
                        "raw block snapshot range out of bounds for current raw_source"
                    );
                    BlockSlot::Raw(meta)
                }
                BlockSlotSnapshot::Edited(b) => {
                    if block_has_focus(&b) {
                        self.focused_candidates.insert(b.id());
                    }
                    BlockSlot::Edited(Box::new(b))
                }
            })
            .collect();
        self.slots.splice(pos..pos, replacement_slots);
        self.reindex_from(pos);
        self.touched = true;
        if end != pos || replacement_len > 0 {
            self.record_splice(pos, end, pos + replacement_len, &removed_ids);
        }
        removed_ids
    }

    pub(crate) fn splice_blocks(
        &mut self,
        index: usize,
        remove_count: usize,
        replacement: Vec<EditorBlock>,
    ) -> Vec<u64> {
        self.splice_slots(
            index,
            remove_count,
            replacement
                .into_iter()
                .map(BlockSlotSnapshot::Edited)
                .collect(),
        )
    }

    pub(crate) fn insert_block(&mut self, idx: usize, block: EditorBlock) {
        let pos = idx.min(self.slots.len());
        if block_has_focus(&block) {
            self.focused_candidates.insert(block.id());
        }
        let slot = BlockSlot::Edited(Box::new(block));
        self.footnote_index.insert_slot(&slot, &self.raw_source);
        self.slots.insert(pos, slot);
        self.reindex_from(pos);
        self.touched = true;
        self.record_splice(pos, pos, pos + 1, &[]);
    }

    pub(crate) fn push_block(&mut self, block: EditorBlock) {
        let pos = self.slots.len();
        let id = block.id();
        if block_has_focus(&block) {
            self.focused_candidates.insert(id);
        }
        let slot = BlockSlot::Edited(Box::new(block));
        self.footnote_index.insert_slot(&slot, &self.raw_source);
        self.slots.push(slot);
        self.id_to_index.insert(id, pos);
        self.touched = true;
        self.record_splice(pos, pos, pos + 1, &[]);
    }

    pub(crate) fn replace_block(&mut self, idx: usize, block: EditorBlock) -> Option<u64> {
        let old_id = self.slots.get(idx)?.id();
        let new_id = block.id();
        self.live_cache.borrow_mut().entries.remove(&old_id);
        {
            let mut search_cache = self.search_cache.borrow_mut();
            search_cache.remove(old_id);
            search_cache.remove(new_id);
        }
        self.id_to_index.remove(&old_id);
        self.focused_candidates.remove(&old_id);
        self.footnote_index.remove_block(old_id);
        if block_has_focus(&block) {
            self.focused_candidates.insert(new_id);
        } else {
            self.focused_candidates.remove(&new_id);
        }
        let slot = BlockSlot::Edited(Box::new(block));
        self.footnote_index.insert_slot(&slot, &self.raw_source);
        self.slots[idx] = slot;
        self.id_to_index.insert(new_id, idx);
        self.touched = true;
        if old_id != new_id {
            self.record_splice(idx, idx + 1, idx + 1, &[old_id]);
        } else {
            self.record_splice(idx, idx + 1, idx + 1, &[]);
        }
        Some(old_id)
    }

    pub(crate) fn remove_block(&mut self, idx: usize) -> Option<u64> {
        if idx >= self.slots.len() {
            return None;
        }
        let id = self.slots.remove(idx).id();
        self.live_cache.borrow_mut().entries.remove(&id);
        self.search_cache.borrow_mut().remove(id);
        self.id_to_index.remove(&id);
        self.focused_candidates.remove(&id);
        self.footnote_index.remove_block(id);
        self.reindex_from(idx);
        self.touched = true;
        self.record_splice(idx, idx + 1, idx, &[id]);
        Some(id)
    }

    pub(crate) fn remove_block_taking(&mut self, idx: usize) -> Option<EditorBlock> {
        if idx >= self.slots.len() {
            return None;
        }
        let slot = self.slots.remove(idx);
        let id = slot.id();
        self.search_cache.borrow_mut().remove(id);
        self.id_to_index.remove(&id);
        self.focused_candidates.remove(&id);
        self.footnote_index.remove_block(id);
        self.reindex_from(idx);
        self.touched = true;
        self.record_splice(idx, idx + 1, idx, &[id]);
        match slot {
            BlockSlot::Edited(block) => Some(*block),
            BlockSlot::Raw(meta) => Some(
                self.live_cache
                    .borrow_mut()
                    .entries
                    .remove(&meta.id)
                    .map(|entry| entry.block)
                    .unwrap_or_else(|| {
                        materialize_raw_block(&meta, &self.raw_source, &self.ref_map)
                    }),
            ),
        }
    }

    pub(crate) fn move_block(&mut self, from: usize, dest: usize) {
        let item = self.slots.remove(from);
        self.slots.insert(dest, item);
        self.reindex_from(from.min(dest));
        self.touched = true;
        if from != dest {
            let lo = from.min(dest);
            let hi = from.max(dest) + 1;
            self.record_splice(lo, hi, hi, &[]);
        }
    }

    pub(crate) fn duplicate_block(&mut self, idx: usize, new_id: u64) -> bool {
        let Some(slot) = self.slots.get(idx) else {
            return false;
        };
        let copy = match slot {
            BlockSlot::Edited(block) => {
                BlockSlot::Edited(Box::new(block.clone_with_new_id(new_id)))
            }
            BlockSlot::Raw(meta) => BlockSlot::Raw(RawBlockMeta {
                id: new_id,
                summary: meta.summary.clone(),
                source_range: meta.source_range.clone(),
                block_range: meta.block_range.clone(),
                content_height: meta.content_height,
            }),
        };
        self.footnote_index.insert_slot(&copy, &self.raw_source);
        self.slots.insert(idx + 1, copy);
        self.reindex_from(idx + 1);
        self.touched = true;
        self.record_splice(idx + 1, idx + 1, idx + 2, &[]);
        true
    }

    pub(crate) fn clear_focus(&mut self) {
        self.clear_focus_except(None);
    }

    pub(crate) fn clear_focus_except(&mut self, keep_id: Option<u64>) {
        for id in self.focused_candidates.drain() {
            if Some(id) == keep_id {
                continue;
            }
            if let Some(&idx) = self.id_to_index.get(&id)
                && let Some(BlockSlot::Edited(block)) = self.slots.get_mut(idx)
            {
                #[cfg(test)]
                self.focus_clear_visits
                    .set(self.focus_clear_visits.get() + 1);
                clear_editor_block_focus(block);
            }
        }
        if let Some(id) = keep_id
            && self.id_to_index.contains_key(&id)
        {
            self.focused_candidates.insert(id);
        }
    }

    pub(crate) fn mark_touched(&mut self) {
        self.touched = true;
    }

    pub(crate) fn is_touched(&self) -> bool {
        self.touched
    }

    pub(crate) fn write_markdown<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        self.write_markdown_tracking(out, None, false).map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn to_canonical_markdown(&self) -> String {
        let mut out = String::with_capacity(self.raw_source.len());
        let _ = self.write_markdown_tracking(&mut out, None, true);
        out
    }

    fn write_markdown_tracking<W: fmt::Write>(
        &self,
        out: &mut W,
        track_idx: Option<usize>,
        force_serialize: bool,
    ) -> Result<Option<Range<usize>>, fmt::Error> {
        #[cfg(test)]
        if force_serialize {
            RECORD_CANONICAL_SERIALIZE_ON_THREAD.with(|c| c.set(c.get() + 1));
        }
        if !self.touched && !force_serialize {
            out.write_str(&self.raw_source)?;
            let tracked = track_idx.and_then(|idx| self.untouched_raw_range_for_slot(idx));
            return Ok(tracked);
        }
        write_slots_markdown_tracking(
            out,
            &self.raw_source,
            &self.ref_defs,
            &self.slots,
            track_idx,
        )
    }

    pub(crate) fn write_markdown_with_ending<W: fmt::Write>(
        &self,
        out: &mut W,
        ending: LineEnding,
    ) -> fmt::Result {
        match ending {
            LineEnding::Lf => self.write_markdown(out),
            LineEnding::CrLf => {
                let mut crlf = CrLfFmtWriter::new(out);
                self.write_markdown(&mut crlf)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn write_markdown_io<W: io::Write>(&self, writer: W) -> io::Result<W> {
        self.write_markdown_io_with_ending(writer, LineEnding::Lf)
    }

    #[cfg(test)]
    pub(crate) fn write_markdown_io_with_ending<W: io::Write>(
        &self,
        writer: W,
        ending: LineEnding,
    ) -> io::Result<W> {
        let mut adapter = IoFmtAdapter::new(writer);
        let _ = self.write_markdown_with_ending(&mut adapter, ending);
        adapter.into_result()
    }

    pub(crate) fn to_markdown(&self) -> String {
        if !self.touched {
            return self.raw_source.as_ref().to_owned();
        }
        let mut out = String::with_capacity(self.raw_source.len());
        let _ = self.write_markdown(&mut out);
        out
    }

    fn untouched_raw_range_for_slot(&self, idx: usize) -> Option<Range<usize>> {
        match self.slots.get(idx)? {
            BlockSlot::Raw(meta) => Some(meta.block_range.clone()),
            BlockSlot::Edited(_) => {
                let start_bound = if idx == 0 {
                    0
                } else {
                    match self.slots.get(idx - 1)? {
                        BlockSlot::Raw(prev) => prev.block_range.end,
                        BlockSlot::Edited(_) => return None,
                    }
                };
                let end_bound = if idx + 1 >= self.slots.len() {
                    self.raw_source.len()
                } else {
                    match self.slots.get(idx + 1)? {
                        BlockSlot::Raw(next) => next.block_range.start,
                        BlockSlot::Edited(_) => return None,
                    }
                };
                if start_bound > end_bound || end_bound > self.raw_source.len() {
                    return None;
                }
                let bytes = self.raw_source.as_bytes();
                let mut s = start_bound;
                while s < end_bound && matches!(bytes[s], b'\r' | b'\n') {
                    s += 1;
                }
                let mut e = end_bound;
                while e > s && matches!(bytes[e - 1], b'\r' | b'\n') {
                    e -= 1;
                }
                Some(s..e)
            }
        }
    }

    pub(crate) fn to_markdown_with_target_offset(
        &self,
        target_idx: Option<usize>,
        anchor: Option<crate::history::FocusAnchor>,
    ) -> (String, Option<usize>) {
        let mut out = String::with_capacity(self.raw_source.len());
        let tracked = if !self.touched {
            out.push_str(&self.raw_source);
            let raw_range = target_idx.and_then(|idx| self.untouched_raw_range_for_slot(idx));
            if raw_range.is_some() || target_idx.is_none() {
                raw_range
            } else {
                let mut serialized = String::with_capacity(self.raw_source.len());
                self.write_markdown_tracking(&mut serialized, target_idx, true)
                    .ok()
                    .flatten()
            }
        } else {
            self.write_markdown_tracking(&mut out, target_idx, false)
                .ok()
                .flatten()
        };
        let offset = tracked.map(|range| {
            let source_range = if !self.touched {
                target_idx.and_then(|idx| match self.slots.get(idx)? {
                    BlockSlot::Raw(meta) => Some(meta.source_range.clone()),
                    BlockSlot::Edited(_) => None,
                })
            } else {
                None
            };
            map_block_anchor_to_markdown_offset(&out, range, source_range, anchor)
        });
        (out, offset)
    }

    pub(crate) fn content_fingerprint_with_ending(&self, ending: LineEnding) -> ContentFingerprint {
        if !self.touched {
            return ContentFingerprint::of_str(&self.raw_source);
        }
        let mut hasher = FingerprintHasher::new();
        let _ = self.write_markdown_with_ending(&mut hasher, ending);
        hasher.finish()
    }

    pub(crate) fn fingerprint_snapshot(&self, line_ending: LineEnding) -> FingerprintSnapshot {
        if !self.touched {
            return FingerprintSnapshot::UntouchedRaw {
                raw_source: Arc::clone(&self.raw_source),
            };
        }
        let mut slots = Vec::with_capacity(self.slots.len());
        for slot in &self.slots {
            match slot {
                BlockSlot::Raw(meta) => {
                    let (kind, range) = match &meta.summary {
                        RawBlockSummary::Rich {
                            kind: RichBlockKind::Bullet { level, .. },
                            ..
                        } => (
                            RawFingerprintKind::Bullet { level: *level },
                            meta.block_range.clone(),
                        ),
                        RawBlockSummary::Rich {
                            kind: RichBlockKind::Task { level, .. },
                            ..
                        } => (
                            RawFingerprintKind::Task { level: *level },
                            meta.block_range.clone(),
                        ),
                        RawBlockSummary::Rich {
                            kind: RichBlockKind::Numbered { level, .. },
                            ..
                        } => (
                            RawFingerprintKind::Numbered { level: *level },
                            meta.source_range.clone(),
                        ),
                        RawBlockSummary::Rich {
                            kind: RichBlockKind::Paragraph,
                            ..
                        } => (
                            RawFingerprintKind::Other {
                                is_empty_paragraph: meta.source_range.is_empty(),
                            },
                            meta.block_range.clone(),
                        ),
                        _ => (
                            RawFingerprintKind::Other {
                                is_empty_paragraph: false,
                            },
                            meta.block_range.clone(),
                        ),
                    };
                    slots.push(FingerprintSlot::Raw { kind, range });
                }
                BlockSlot::Edited(block) => {
                    slots.push(FingerprintSlot::Edited(Box::new(
                        EditedBlockSnapshot::from_editor_block(block),
                    )));
                }
            }
        }
        FingerprintSnapshot::Blocks {
            raw_source: Arc::clone(&self.raw_source),
            ref_defs: self.ref_defs.clone(),
            slots,
            line_ending,
        }
    }

    #[cfg(test)]
    pub(crate) fn content_fingerprint(&self) -> ContentFingerprint {
        self.content_fingerprint_with_ending(LineEnding::Lf)
    }

    #[cfg(test)]
    pub(crate) fn is_raw_at(&self, idx: usize) -> bool {
        matches!(self.slots.get(idx), Some(BlockSlot::Raw(_)))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum RawFingerprintKind {
    Bullet { level: u8 },
    Task { level: u8 },
    Numbered { level: u8 },
    Other { is_empty_paragraph: bool },
}

pub(crate) enum FingerprintSlot {
    Raw {
        kind: RawFingerprintKind,
        range: Range<usize>,
    },
    Edited(Box<EditedBlockSnapshot>),
}

pub(crate) enum FingerprintSnapshot {
    Source {
        text: Arc<str>,
        line_ending: LineEnding,
    },
    UntouchedRaw {
        raw_source: Arc<str>,
    },
    Blocks {
        raw_source: Arc<str>,
        ref_defs: String,
        slots: Vec<FingerprintSlot>,
        line_ending: LineEnding,
    },
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FingerprintSnapshot>();
};

impl FingerprintSnapshot {
    pub(crate) fn markdown_text(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Source { text, .. } => std::borrow::Cow::Borrowed(text.as_ref()),
            Self::UntouchedRaw { raw_source } => std::borrow::Cow::Borrowed(raw_source.as_ref()),
            Self::Blocks {
                raw_source,
                ref_defs,
                slots,
                ..
            } => {
                let mut out = String::with_capacity(raw_source.len());
                let _ = write_slots_markdown(&mut out, raw_source, ref_defs, slots);
                std::borrow::Cow::Owned(out)
            }
        }
    }

    pub(crate) fn compute(&self) -> ContentFingerprint {
        match self {
            Self::Source { text, line_ending } => fingerprint_str_with_ending(text, *line_ending),
            Self::UntouchedRaw { raw_source } => ContentFingerprint::of_str(raw_source),
            Self::Blocks {
                raw_source,
                ref_defs,
                slots,
                line_ending,
            } => {
                let mut hasher = FingerprintHasher::new();
                match line_ending {
                    LineEnding::Lf => {
                        let _ = write_slots_markdown(&mut hasher, raw_source, ref_defs, slots);
                    }
                    LineEnding::CrLf => {
                        let mut crlf = CrLfFmtWriter::new(&mut hasher);
                        let _ = write_slots_markdown(&mut crlf, raw_source, ref_defs, slots);
                    }
                }
                hasher.finish()
            }
        }
    }

    pub(crate) fn write_io<W: io::Write>(&self, writer: W) -> io::Result<(W, ContentFingerprint)> {
        let mut hashing = HashingIoWriter::new(writer);
        hashing = match self {
            Self::Source { text, line_ending } => {
                write_io_str_with_ending(hashing, text, *line_ending)?
            }
            Self::UntouchedRaw { raw_source } => {
                io::Write::write_all(&mut hashing, raw_source.as_bytes())?;
                hashing
            }
            Self::Blocks {
                raw_source,
                ref_defs,
                slots,
                line_ending,
            } => {
                let mut adapter = IoFmtAdapter::new(hashing);
                match line_ending {
                    LineEnding::Lf => {
                        let _ = write_slots_markdown(&mut adapter, raw_source, ref_defs, slots);
                    }
                    LineEnding::CrLf => {
                        let mut crlf = CrLfFmtWriter::new(&mut adapter);
                        let _ = write_slots_markdown(&mut crlf, raw_source, ref_defs, slots);
                    }
                }
                adapter.into_result()?
            }
        };
        io::Write::flush(&mut hashing)?;
        Ok(hashing.into_parts())
    }
}

trait MarkdownSlotSource {
    fn is_list(&self) -> bool;
    fn is_empty_paragraph(&self) -> bool;
    fn write_markdown<W: fmt::Write>(
        &self,
        out: &mut W,
        raw_source: &str,
        ordered_counters: &mut [usize; 4],
    ) -> fmt::Result;
}

impl MarkdownSlotSource for BlockSlot {
    fn is_list(&self) -> bool {
        BlockSlot::is_list(self)
    }

    fn is_empty_paragraph(&self) -> bool {
        match self {
            Self::Edited(block) => matches!(
                block.as_ref(),
                EditorBlock::Rich {
                    kind: RichBlockKind::Paragraph,
                    edit,
                    ..
                } if edit.text.is_empty()
            ),
            Self::Raw(RawBlockMeta {
                summary:
                    RawBlockSummary::Rich {
                        kind: RichBlockKind::Paragraph,
                        ..
                    },
                source_range,
                ..
            }) => source_range.is_empty(),
            _ => false,
        }
    }

    fn write_markdown<W: fmt::Write>(
        &self,
        out: &mut W,
        raw_source: &str,
        ordered_counters: &mut [usize; 4],
    ) -> fmt::Result {
        match self {
            Self::Edited(block) => write_editor_block_markdown(out, block, ordered_counters),
            Self::Raw(meta) => match &meta.summary {
                RawBlockSummary::Rich {
                    kind: RichBlockKind::Bullet { level, .. } | RichBlockKind::Task { level, .. },
                    ..
                } => {
                    let s = (*level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(s) {
                        *counter = 0;
                    }
                    let slice = raw_source.get(meta.block_range.clone()).unwrap_or("");
                    out.write_str(slice)
                }
                RawBlockSummary::Rich {
                    kind: RichBlockKind::Numbered { level, .. },
                    ..
                } => {
                    let s = (*level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(s + 1) {
                        *counter = 0;
                    }
                    ordered_counters[s] += 1;
                    let n = ordered_counters[s];
                    for _ in 0..(*level).min(MAX_LIST_LEVEL) {
                        out.write_str("    ")?;
                    }
                    let body = raw_source.get(meta.source_range.clone()).unwrap_or("");
                    write!(out, "{n}. {body}")
                }
                _ => {
                    *ordered_counters = [0; 4];
                    let slice = raw_source.get(meta.block_range.clone()).unwrap_or("");
                    out.write_str(slice)
                }
            },
        }
    }
}

impl MarkdownSlotSource for FingerprintSlot {
    fn is_list(&self) -> bool {
        match self {
            Self::Raw { kind, .. } => matches!(
                kind,
                RawFingerprintKind::Bullet { .. }
                    | RawFingerprintKind::Task { .. }
                    | RawFingerprintKind::Numbered { .. }
            ),
            Self::Edited(block) => block.is_list(),
        }
    }

    fn is_empty_paragraph(&self) -> bool {
        match self {
            Self::Edited(block) => block.is_empty_paragraph(),
            Self::Raw {
                kind:
                    RawFingerprintKind::Other {
                        is_empty_paragraph: true,
                    },
                ..
            } => true,
            _ => false,
        }
    }

    fn write_markdown<W: fmt::Write>(
        &self,
        out: &mut W,
        raw_source: &str,
        ordered_counters: &mut [usize; 4],
    ) -> fmt::Result {
        match self {
            Self::Edited(block) => block.write_markdown(out, ordered_counters),
            Self::Raw { kind, range } => match *kind {
                RawFingerprintKind::Bullet { level } | RawFingerprintKind::Task { level } => {
                    let s = (level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(s) {
                        *counter = 0;
                    }
                    let slice = raw_source.get(range.clone()).unwrap_or("");
                    out.write_str(slice)
                }
                RawFingerprintKind::Numbered { level } => {
                    let s = (level as usize).min(3);
                    for counter in ordered_counters.iter_mut().skip(s + 1) {
                        *counter = 0;
                    }
                    ordered_counters[s] += 1;
                    let n = ordered_counters[s];
                    for _ in 0..level.min(MAX_LIST_LEVEL) {
                        out.write_str("    ")?;
                    }
                    let body = raw_source.get(range.clone()).unwrap_or("");
                    write!(out, "{n}. {body}")
                }
                RawFingerprintKind::Other { .. } => {
                    *ordered_counters = [0; 4];
                    let slice = raw_source.get(range.clone()).unwrap_or("");
                    out.write_str(slice)
                }
            },
        }
    }
}

fn write_slots_markdown<W: fmt::Write, S: MarkdownSlotSource>(
    out: &mut W,
    raw_source: &str,
    ref_defs: &str,
    slots: &[S],
) -> fmt::Result {
    write_slots_markdown_tracking(out, raw_source, ref_defs, slots, None).map(|_| ())
}

fn write_slots_markdown_tracking<W: fmt::Write, S: MarkdownSlotSource>(
    out: &mut W,
    raw_source: &str,
    ref_defs: &str,
    slots: &[S],
    track_idx: Option<usize>,
) -> Result<Option<Range<usize>>, fmt::Error> {
    if slots.is_empty() && ref_defs.trim().is_empty() {
        return Ok(None);
    }
    if slots.len() == 1 && ref_defs.trim().is_empty() && slots[0].is_empty_paragraph() {
        return Ok(track_idx.filter(|&i| i == 0).map(|_| 0..0));
    }

    let mut ordered_counters = [0usize; 4];
    let mut prev_list = false;
    let mut tail_tracker = TailNewlineWriter::new(out);
    let mut tracked_range = None;

    for (idx, slot) in slots.iter().enumerate() {
        let cur_list = slot.is_list();
        if idx > 0 {
            if cur_list && prev_list {
                tail_tracker.write_char('\n')?;
            } else {
                tail_tracker.write_str("\n\n")?;
            }
        }

        let slot_start = tail_tracker.bytes_written;
        slot.write_markdown(&mut tail_tracker, raw_source, &mut ordered_counters)?;
        if track_idx == Some(idx) {
            tracked_range = Some(slot_start..tail_tracker.bytes_written);
        }
        prev_list = cur_list;
    }

    if !ref_defs.trim().is_empty() {
        if tail_tracker.wrote_any {
            tail_tracker.write_str("\n\n")?;
        }
        tail_tracker.write_str(ref_defs.trim())?;
    }
    if tail_tracker.wrote_any && !tail_tracker.ends_with_newline {
        tail_tracker.write_char('\n')?;
    }
    Ok(tracked_range)
}

struct CrLfFmtWriter<'a, W: fmt::Write> {
    inner: &'a mut W,
    prev_cr: bool,
}

impl<'a, W: fmt::Write> CrLfFmtWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self {
            inner,
            prev_cr: false,
        }
    }
}

impl<W: fmt::Write> fmt::Write for CrLfFmtWriter<'_, W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut rest = s;
        while let Some(pos) = rest.find('\n') {
            let before = &rest[..pos];
            if !before.is_empty() {
                self.inner.write_str(before)?;
                self.prev_cr = before.ends_with('\r');
            }
            if self.prev_cr {
                self.inner.write_char('\n')?;
            } else {
                self.inner.write_str("\r\n")?;
            }
            self.prev_cr = false;
            rest = &rest[pos + 1..];
        }
        if !rest.is_empty() {
            self.inner.write_str(rest)?;
            self.prev_cr = rest.ends_with('\r');
        }
        Ok(())
    }
}

struct TailNewlineWriter<'a, W: fmt::Write> {
    inner: &'a mut W,
    wrote_any: bool,
    ends_with_newline: bool,
    bytes_written: usize,
}

impl<'a, W: fmt::Write> TailNewlineWriter<'a, W> {
    fn new(inner: &'a mut W) -> Self {
        Self {
            inner,
            wrote_any: false,
            ends_with_newline: false,
            bytes_written: 0,
        }
    }
}

impl<W: fmt::Write> fmt::Write for TailNewlineWriter<'_, W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if !s.is_empty() {
            self.wrote_any = true;
            self.ends_with_newline = s.ends_with('\n');
            self.bytes_written += s.len();
        }
        self.inner.write_str(s)
    }
}

fn markdown_rich_prefix_len(slice: &str) -> usize {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    // Blockquote prefix(es): `> `
    while i < bytes.len() && bytes[i] == b'>' {
        i += 1;
        if i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
    }
    // Heading prefix: `#+ `
    if i < bytes.len() && bytes[i] == b'#' {
        let start = i;
        while i < bytes.len() && bytes[i] == b'#' {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b' ' {
            return i + 1;
        }
        i = start;
    }
    // Unordered / task list marker: `- `, `* `, `+ `, optionally `[ ] ` / `[x] `
    if i + 1 < bytes.len() && matches!(bytes[i], b'-' | b'*' | b'+') && bytes[i + 1] == b' ' {
        i += 2;
        if i + 4 <= bytes.len()
            && bytes[i] == b'['
            && matches!(bytes[i + 1], b' ' | b'x' | b'X')
            && bytes[i + 2] == b']'
            && bytes[i + 3] == b' '
        {
            i += 4;
        }
        return i;
    }
    // Ordered list marker: `123. `
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > digit_start && i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1] == b' ' {
        return i + 2;
    }
    digit_start
}

fn map_table_slice_offset(slice: &str, rel: usize) -> ((usize, usize), usize) {
    let clamped_rel = slice.floor_char_boundary(rel);
    let mut line_idx = 0usize;
    let mut line_start = 0usize;
    for (idx, b) in slice.bytes().enumerate().take(clamped_rel) {
        if b == b'\n' {
            line_idx += 1;
            line_start = idx + 1;
        }
    }
    let line_end = slice[line_start..]
        .find('\n')
        .map_or(slice.len(), |n| line_start + n);
    let line = &slice[line_start..line_end];
    let in_line = clamped_rel.saturating_sub(line_start).min(line.len());
    let has_leading_pipe = line.trim_start().starts_with('|');
    let mut pipes_before = 0usize;
    let mut last_pipe_end = 0usize;
    for (idx, b) in line.bytes().enumerate().take(in_line) {
        if b == b'|' {
            pipes_before += 1;
            last_pipe_end = idx + 1;
        }
    }
    let col = if has_leading_pipe {
        pipes_before.saturating_sub(1)
    } else {
        pipes_before
    };
    let cell_start = if last_pipe_end < line.len() && line.as_bytes()[last_pipe_end] == b' ' {
        last_pipe_end + 1
    } else {
        last_pipe_end
    };
    let caret = in_line.saturating_sub(cell_start);
    let row = line_idx.saturating_sub(1);
    ((row, col), caret)
}

fn map_block_anchor_to_markdown_offset(
    markdown: &str,
    block_range: Range<usize>,
    source_range: Option<Range<usize>>,
    anchor: Option<crate::history::FocusAnchor>,
) -> usize {
    let start = block_range.start.min(markdown.len());
    let end = block_range.end.min(markdown.len()).max(start);
    let slice = &markdown[start..end];
    let raw_offset = match anchor {
        None => start,
        Some(crate::history::FocusAnchor::Source { caret, .. }) => caret.min(markdown.len()),
        Some(crate::history::FocusAnchor::Rich { caret, .. }) => {
            let content_start = source_range
                .map(|r| r.start.clamp(start, end))
                .unwrap_or_else(|| start + markdown_rich_prefix_len(slice));
            content_start.saturating_add(caret).min(end)
        }
        Some(crate::history::FocusAnchor::Code { caret, .. }) => {
            let body_start = if slice.starts_with("```") || slice.starts_with("~~~") {
                slice.find('\n').map_or(start, |nl| start + nl + 1)
            } else {
                start
            };
            body_start.saturating_add(caret).min(end)
        }
        Some(crate::history::FocusAnchor::Frontmatter { caret, .. }) => {
            let body_start = if slice.starts_with("---") {
                slice.find('\n').map_or(start, |nl| start + nl + 1)
            } else {
                start
            };
            body_start.saturating_add(caret).min(end)
        }
        Some(crate::history::FocusAnchor::MathBlock { caret, .. }) => {
            let body_start = if slice.starts_with("$$") {
                slice
                    .find('\n')
                    .map_or(start.saturating_add(2), |nl| start + nl + 1)
            } else {
                start
            };
            body_start.saturating_add(caret).min(end)
        }
        Some(crate::history::FocusAnchor::FootnoteDef { caret, .. }) => {
            let content_start = source_range
                .map(|r| r.start.clamp(start, end))
                .unwrap_or_else(|| {
                    slice.find("]:").map_or(start, |idx| {
                        let after = idx + 2;
                        let ws = usize::from(slice.as_bytes().get(after) == Some(&b' '));
                        start + after + ws
                    })
                });
            content_start.saturating_add(caret).min(end)
        }
        Some(crate::history::FocusAnchor::Table {
            cell: (r, c),
            caret,
            ..
        }) => {
            let target_line = if r == 0 { 0 } else { r + 1 };
            let mut cur_line = 0usize;
            let mut line_start = 0usize;
            for (idx, b) in slice.bytes().enumerate() {
                if cur_line == target_line {
                    break;
                }
                if b == b'\n' {
                    cur_line += 1;
                    line_start = idx + 1;
                }
            }
            let line_end = slice[line_start..]
                .find('\n')
                .map_or(slice.len(), |n| line_start + n);
            let line = &slice[line_start..line_end];
            let needed_pipes = if line.trim_start().starts_with('|') {
                c + 1
            } else {
                c
            };
            let mut pipes_seen = 0usize;
            let mut cell_rel = 0usize;
            if needed_pipes > 0 {
                for (idx, b) in line.bytes().enumerate() {
                    if b == b'|' {
                        pipes_seen += 1;
                        if pipes_seen == needed_pipes {
                            cell_rel = idx + 1;
                            if cell_rel < line.len() && line.as_bytes()[cell_rel] == b' ' {
                                cell_rel += 1;
                            }
                            break;
                        }
                    }
                }
            }
            (start + line_start + cell_rel)
                .saturating_add(caret)
                .min(start + line_end)
                .min(end)
        }
    };
    markdown.floor_char_boundary(raw_offset)
}

fn is_focusable_block(block: &EditorBlock) -> bool {
    matches!(
        block,
        EditorBlock::Rich { .. }
            | EditorBlock::Code { .. }
            | EditorBlock::Table { .. }
            | EditorBlock::Frontmatter { .. }
            | EditorBlock::MathBlock { .. }
            | EditorBlock::FootnoteDef { .. }
    )
}

fn block_has_focus(block: &EditorBlock) -> bool {
    match block {
        EditorBlock::Rich { edit, .. }
        | EditorBlock::Code { edit, .. }
        | EditorBlock::Frontmatter { edit, .. }
        | EditorBlock::MathBlock { edit, .. }
        | EditorBlock::FootnoteDef { edit, .. } => edit.focused,
        EditorBlock::Table { table, .. } => {
            table.headers.iter().any(|c| c.focused)
                || table.rows.iter().any(|row| row.iter().any(|c| c.focused))
        }
        EditorBlock::Rule { .. } | EditorBlock::Html { .. } | EditorBlock::Image { .. } => false,
    }
}

fn clear_editor_block_focus(block: &mut EditorBlock) {
    match block {
        EditorBlock::Rich { edit, .. }
        | EditorBlock::Code { edit, .. }
        | EditorBlock::Frontmatter { edit, .. }
        | EditorBlock::MathBlock { edit, .. }
        | EditorBlock::FootnoteDef { edit, .. } => {
            edit.focused = false;
        }
        EditorBlock::Table { table, .. } => table.clear_focus(),
        EditorBlock::Rule { .. } | EditorBlock::Html { .. } | EditorBlock::Image { .. } => {}
    }
}

fn code_block_line_metrics(
    raw: &str,
    fence: &crate::blocks::FenceKind,
    avail_w: f32,
    scale: f32,
) -> (usize, usize) {
    let scale = sanitize_height_scale(scale);
    let eff_w = avail_w.max(13.0 * scale);
    match fence {
        crate::blocks::FenceKind::Fenced { marker, len, .. } => {
            let mut total_lines = 0usize;
            let mut wrapped = 0usize;
            let mut has_closing = false;
            let mut last_wrapped = 0usize;
            for raw_line in raw.split('\n').skip(1) {
                let line = raw_line.trim_end_matches('\r');
                let trimmed = line.trim();
                let line_rows = estimate_wrapped_code_line(line, eff_w, scale);
                has_closing = trimmed.len() >= *len && trimmed.chars().all(|c| c == *marker);
                last_wrapped = line_rows;
                total_lines += 1;
                wrapped += line_rows;
            }
            if total_lines > 0 && has_closing {
                total_lines -= 1;
                wrapped = wrapped.saturating_sub(last_wrapped);
            }
            (total_lines, wrapped.max(1))
        }
        crate::blocks::FenceKind::Indented => {
            let mut total_lines = 0usize;
            let mut wrapped = 0usize;
            for raw_line in raw.split('\n') {
                let line = raw_line.trim_end_matches('\r');
                let body_line = if let Some(stripped) = line.strip_prefix("    ") {
                    stripped
                } else if let Some(stripped) = line.strip_prefix('\t') {
                    stripped
                } else {
                    let spaces = line.bytes().take_while(|&b| b == b' ').count().min(4);
                    &line[spaces..]
                };
                total_lines += 1;
                wrapped += estimate_wrapped_code_line(body_line, eff_w, scale);
            }
            (total_lines, wrapped.max(1))
        }
    }
}

fn strip_quote_continuation_markers(raw: &str) -> Cow<'_, str> {
    if !raw.contains('\n') {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    for (idx, line) in raw.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
            let line = line.trim_end_matches('\r');
            let trimmed = line.trim_start_matches(' ');
            if let Some(after_gt) = trimmed.strip_prefix('>') {
                out.push_str(after_gt.strip_prefix(' ').unwrap_or(after_gt));
            } else {
                out.push_str(line);
            }
        } else {
            out.push_str(line.trim_end_matches('\r'));
        }
    }
    Cow::Owned(out)
}

fn strip_alert_header_line(raw: &str) -> &str {
    let first_line = raw.split('\n').next().unwrap_or("");
    let trimmed = first_line.trim_end_matches('\r').trim_start_matches(' ');
    let after_gt = trimmed
        .strip_prefix('>')
        .map(|s| s.trim_start_matches(' '))
        .unwrap_or(trimmed);
    let marker = after_gt.trim_end();
    let is_alert_marker = marker.eq_ignore_ascii_case("[!NOTE]")
        || marker.eq_ignore_ascii_case("[!TIP]")
        || marker.eq_ignore_ascii_case("[!IMPORTANT]")
        || marker.eq_ignore_ascii_case("[!WARNING]")
        || marker.eq_ignore_ascii_case("[!CAUTION]");
    if !is_alert_marker {
        return raw;
    }
    let Some(nl) = raw.find('\n') else {
        return "";
    };
    let rest = &raw[nl + 1..];
    let rest_trimmed = rest.trim_start_matches(' ');
    if let Some(after_gt) = rest_trimmed.strip_prefix('>') {
        after_gt.strip_prefix(' ').unwrap_or(after_gt)
    } else {
        rest
    }
}

fn materialize_raw_block(
    meta: &RawBlockMeta,
    raw_source: &str,
    ref_map: &LinkRefMap,
) -> EditorBlock {
    match &meta.summary {
        RawBlockSummary::Rich { kind, .. } => {
            let raw_slice = raw_source.get(meta.source_range.clone()).unwrap_or("");
            let edit = if raw_slice.is_empty() {
                new_rich_edit("", Vec::new())
            } else if let RichBlockKind::Quote {
                heading: None,
                alert,
            } = *kind
            {
                let without_header = if alert.is_some() {
                    strip_alert_header_line(raw_slice)
                } else {
                    raw_slice
                };
                if without_header.is_empty() {
                    new_rich_edit("", Vec::new())
                } else {
                    let cleaned = strip_quote_continuation_markers(without_header);
                    parse_inline_markdown_with_refs(&cleaned, ref_map)
                }
            } else {
                parse_inline_markdown_with_refs(raw_slice, ref_map)
            };
            EditorBlock::Rich {
                id: meta.id,
                kind: *kind,
                edit,
            }
        }
        RawBlockSummary::Code { is_fenced, .. } => {
            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
            let (fence, language) =
                detect_fence_with_kind(raw_source, meta.source_range.start, *is_fenced);
            let body = code_block_body(raw, &fence);
            let mut edit = TextEdit::new(body);
            let len = edit.text.len();
            edit.anchor = len;
            edit.focus = len;
            EditorBlock::Code {
                id: meta.id,
                language,
                fence,
                edit,
            }
        }
        RawBlockSummary::Table => {
            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
            if let Some(tbl) = parse_gfm_table(raw) {
                EditorBlock::Table {
                    id: meta.id,
                    table: Box::new(tbl),
                }
            } else {
                EditorBlock::Rich {
                    id: meta.id,
                    kind: RichBlockKind::Paragraph,
                    edit: new_rich_edit(raw.to_owned(), Vec::new()),
                }
            }
        }
        RawBlockSummary::Rule => EditorBlock::Rule { id: meta.id },
        RawBlockSummary::Html => EditorBlock::Html {
            id: meta.id,
            raw: raw_source
                .get(meta.source_range.clone())
                .unwrap_or("")
                .to_owned(),
        },
        RawBlockSummary::Frontmatter { .. } => {
            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
            let body = extract_frontmatter_body(raw);
            let mut edit = TextEdit::new(body);
            let len = edit.text.len();
            edit.anchor = len;
            edit.focus = len;
            EditorBlock::Frontmatter { id: meta.id, edit }
        }
        RawBlockSummary::MathBlock { .. } => {
            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
            let body = extract_display_math_body(raw);
            let mut edit = TextEdit::new(body);
            let len = edit.text.len();
            edit.anchor = len;
            edit.focus = len;
            EditorBlock::MathBlock { id: meta.id, edit }
        }
        RawBlockSummary::FootnoteDef { label } => {
            let raw = raw_source.get(meta.source_range.clone()).unwrap_or("");
            let body = extract_footnote_def_body(raw, label);
            let edit = parse_inline_markdown_with_refs(&body, ref_map);
            EditorBlock::FootnoteDef {
                id: meta.id,
                label: label.clone(),
                edit,
            }
        }
        RawBlockSummary::Image { alt, url, title } => EditorBlock::Image {
            id: meta.id,
            alt: alt.clone(),
            url: url.clone(),
            title: title.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_md::{blocks_to_markdown, markdown_to_blocks, serialize_inline_markdown};
    use crate::table::serialize_gfm_table;

    #[test]
    fn content_fingerprint_matches_between_of_str_and_streaming_writes() {
        let sample = "# Heading\n\nSome **bold** text and `code`.\n\n- item 1\n- item 2\n";
        let expected = ContentFingerprint::of_str(sample);

        let mut hasher = FingerprintHasher::new();
        for chunk in sample.as_bytes().chunks(7) {
            hasher.update(chunk);
        }
        assert_eq!(hasher.finish(), expected);

        let mut sink = Vec::new();
        let mut io_writer = HashingIoWriter::new(&mut sink);
        for chunk in sample.as_bytes().chunks(5) {
            io::Write::write_all(&mut io_writer, chunk).unwrap();
        }
        assert_eq!(io_writer.finish(), expected);
        assert_eq!(sink, sample.as_bytes());
    }

    #[test]
    fn fingerprint_snapshot_matches_content_fingerprint_for_lf_and_crlf() {
        let md_lf = concat!(
            "# Title\n\n",
            "Intro paragraph with [link][r1].\n\n",
            "- Bullet A\n",
            "- [x] Done task\n",
            "1. First item\n",
            "2. Second item\n\n",
            "```rust\nfn main() {}\n```\n\n",
            "| H1 | H2 |\n",
            "| :--- | :--- |\n",
            "| a | b |\n\n",
            "---\n\n",
            "<div>raw html</div>\n\n",
            "[r1]: https://example.com\n",
        );
        let md_crlf = md_lf.replace('\n', "\r\n");

        for (raw, ending) in [
            (md_lf.to_owned(), LineEnding::Lf),
            (md_crlf, LineEnding::CrLf),
        ] {
            let mut next_id = 1u64;
            let mut store = BlockStore::from_markdown(raw, &mut next_id);

            // Untouched store matches exactly.
            assert_eq!(
                store.fingerprint_snapshot(ending).compute(),
                store.content_fingerprint_with_ending(ending)
            );

            // Mutate a subset of blocks so snapshot exercises mixed Raw + Edited slots.
            if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_mut(1) {
                edit.text.push_str(" Edited");
            }
            if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_mut(4) {
                edit.text.push_str(" (updated)");
            }
            store.mark_touched();

            assert_eq!(
                store.fingerprint_snapshot(ending).compute(),
                store.content_fingerprint_with_ending(ending)
            );
        }

        // Single empty paragraph edge case.
        let mut next_id = 1u64;
        let mut empty_store = BlockStore::from_markdown("hello\n".to_owned(), &mut next_id);
        if let Some(EditorBlock::Rich { edit, .. }) = empty_store.materialize_mut(0) {
            edit.text.clear();
        }
        empty_store.mark_touched();
        assert_eq!(
            empty_store.fingerprint_snapshot(LineEnding::Lf).compute(),
            empty_store.content_fingerprint_with_ending(LineEnding::Lf)
        );
        assert_eq!(
            empty_store.fingerprint_snapshot(LineEnding::CrLf).compute(),
            empty_store.content_fingerprint_with_ending(LineEnding::CrLf)
        );
    }

    #[test]
    fn lazy_block_materialization_matches_full_markdown_to_blocks() {
        let md = concat!(
            "# Title with **bold** and `code`\n\n",
            "Paragraph with [ref link][docs] and ~~strike~~.\n\n",
            "> Quote line one\n",
            "> Quote line two with *italic*\n\n",
            "- Bullet one\n",
            "- Bullet two\n",
            "  - Nested bullet\n",
            "1. Ordered one\n",
            "2. Ordered two\n",
            "- [ ] Todo open\n",
            "- [x] Todo done\n\n",
            "```mermaid\nflowchart LR\n  A --> B\n```\n\n",
            "| Col A | Col B |\n",
            "|:--|:--|\n",
            "| `x` | **y** |\n\n",
            "---\n\n",
            "<div>raw html</div>\n\n",
            "[docs]: https://example.com/docs\n",
        );

        let mut full_id = 1u64;
        let (expected_blocks, expected_refs) = markdown_to_blocks(md, &mut full_id);

        let mut store_id = 1u64;
        let store = BlockStore::from_markdown(md.to_owned(), &mut store_id);
        assert_eq!(store.materialized_count(), 0);
        assert_eq!(store.len(), expected_blocks.len());
        assert_eq!(store.ref_defs, expected_refs);
        assert_eq!(store.to_markdown(), md);
        assert_eq!(store.content_fingerprint(), ContentFingerprint::of_str(md));
        assert_eq!(
            store
                .with_block(3, None, |b| match b {
                    EditorBlock::Rich {
                        kind: RichBlockKind::Bullet { level: 0, .. },
                        edit,
                        ..
                    } => Some(edit.text.clone()),
                    _ => None,
                })
                .flatten()
                .as_deref(),
            Some("Bullet one")
        );
        assert_eq!(
            store
                .with_block(4, None, |b| match b {
                    EditorBlock::Rich {
                        kind: RichBlockKind::Bullet { level: 0, .. },
                        edit,
                        ..
                    } => Some(edit.text.clone()),
                    _ => None,
                })
                .flatten()
                .as_deref(),
            Some("Bullet two")
        );
        assert_eq!(
            store
                .with_block(5, None, |b| match b {
                    EditorBlock::Rich {
                        kind: RichBlockKind::Bullet { level: 1, .. },
                        edit,
                        ..
                    } => Some(edit.text.clone()),
                    _ => None,
                })
                .flatten()
                .as_deref(),
            Some("Nested bullet")
        );

        for (idx, exp) in expected_blocks.iter().enumerate() {
            store
                .with_block(idx, None, |got| {
                    assert_eq!(got.id(), exp.id());
                    match (got, exp) {
                        (
                            EditorBlock::Rich {
                                kind: gk, edit: ge, ..
                            },
                            EditorBlock::Rich {
                                kind: ek, edit: ee, ..
                            },
                        ) => {
                            assert_eq!(gk, ek);
                            assert_eq!(ge.text, ee.text);
                            assert_eq!(
                                serialize_inline_markdown(ge),
                                serialize_inline_markdown(ee)
                            );
                        }
                        (
                            EditorBlock::Code {
                                language: gl,
                                fence: gf,
                                edit: ge,
                                ..
                            },
                            EditorBlock::Code {
                                language: el,
                                fence: ef,
                                edit: ee,
                                ..
                            },
                        ) => {
                            assert_eq!(gl, el);
                            assert_eq!(gf, ef);
                            assert_eq!(ge.text, ee.text);
                        }
                        (
                            EditorBlock::Table { table: gt, .. },
                            EditorBlock::Table { table: et, .. },
                        ) => {
                            assert_eq!(serialize_gfm_table(gt), serialize_gfm_table(et));
                        }
                        (EditorBlock::Rule { .. }, EditorBlock::Rule { .. }) => {}
                        (EditorBlock::Html { raw: gr, .. }, EditorBlock::Html { raw: er, .. }) => {
                            assert_eq!(gr, er);
                        }
                        (
                            EditorBlock::Image {
                                alt: ga,
                                url: gu,
                                title: gt,
                                ..
                            },
                            EditorBlock::Image {
                                alt: ea,
                                url: eu,
                                title: et,
                                ..
                            },
                        ) => {
                            assert_eq!(ga, ea);
                            assert_eq!(gu, eu);
                            assert_eq!(gt, et);
                        }
                        _ => panic!("mismatched block variant at index {idx}"),
                    }
                })
                .expect("slot exists");
        }

        let mut re_id = 1u64;
        let round_trip = blocks_to_markdown(&expected_blocks, &expected_refs);
        let (re_expected, _) = markdown_to_blocks(&round_trip, &mut re_id);
        assert_eq!(re_expected.len(), store.len());
    }

    #[test]
    fn large_document_evicts_lru_blocks_and_streams_partial_edits_without_full_materialization() {
        let mut md = String::new();
        for i in 0..520 {
            md.push_str(&format!("Paragraph block #{i} with steady content.\n\n"));
        }

        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md.clone(), &mut next_id);
        assert_eq!(store.len(), 520);
        assert_eq!(store.materialized_count(), 0);
        assert_eq!(store.to_markdown(), md);

        for i in 0..store.len() {
            let text = store
                .with_block(i, None, |b| b.rich_edit().unwrap().text.clone())
                .unwrap();
            assert_eq!(text, format!("Paragraph block #{i} with steady content."));
        }
        assert!(
            store.materialized_count() <= MAX_CACHED_LIVE_BLOCKS,
            "LRU cache exceeded cap: {}",
            store.materialized_count()
        );

        let edit_idx = 10usize;
        if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_mut(edit_idx) {
            edit.text = "Edited paragraph #10!".to_owned();
        }
        store.mark_touched();

        assert!(!store.is_raw_at(edit_idx));
        assert!(store.is_raw_at(0));
        assert!(store.is_raw_at(519));

        let mut streamed = Vec::new();
        let mut io_writer = HashingIoWriter::new(&mut streamed);
        io_writer = store.write_markdown_io(io_writer).unwrap();
        let fp = io_writer.finish();
        let streamed_str = String::from_utf8(streamed).unwrap();

        assert_eq!(fp, store.content_fingerprint());
        assert!(streamed_str.contains("Edited paragraph #10!"));
        assert!(streamed_str.contains("Paragraph block #0 with steady content."));
        assert!(streamed_str.contains("Paragraph block #519 with steady content."));
        assert!(store.is_raw_at(519));
    }

    #[test]
    fn heading_list_items_preserve_container_in_raw_and_edited_round_trips() {
        let md = "1. ## First\n2. ## Second\n- ### Bullet\n\n> ## Quoted\n";
        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        assert_eq!(store.len(), 4);
        assert_eq!(
            store.heading_info_at(0).map(|(_, l, t)| (l, t)),
            Some((2, "First"))
        );
        assert_eq!(
            store.heading_info_at(1).map(|(_, l, t)| (l, t)),
            Some((2, "Second"))
        );
        assert_eq!(
            store.heading_info_at(2).map(|(_, l, t)| (l, t)),
            Some((3, "Bullet"))
        );
        assert!(store.heading_info_at(3).is_none());

        // Materialize and mark touched without modifying text: Raw and Edited output must agree.
        assert!(store.materialize_mut(0).is_some());
        assert!(store.materialize_mut(3).is_some());
        store.mark_touched();
        assert_eq!(store.to_markdown(), md);
    }

    #[test]
    fn pending_rich_slot_flushes_before_nested_blocks_rules_and_html() {
        let md = concat!(
            "- Before quote\n",
            "  > Quoted text\n",
            "- Before nested list\n",
            "  - Nested bullet\n",
            "- Before code\n",
            "  ```rust\n",
            "  let x = 1;\n",
            "  ```\n",
            "- Before table\n",
            "  | A | B |\n",
            "  | - | - |\n",
            "  | 1 | 2 |\n",
            "- Before rule\n",
            "  ***\n",
            "- Before html\n",
            "  <div>raw</div>\n",
        );

        let mut full_id = 1u64;
        let (expected_blocks, expected_refs) = markdown_to_blocks(md, &mut full_id);

        let mut store_id = 1u64;
        let store = BlockStore::from_markdown(md.to_owned(), &mut store_id);
        assert_eq!(store.len(), expected_blocks.len());
        assert_eq!(store.len(), 12);
        assert_eq!(store.ref_defs, expected_refs);
        assert_eq!(store.to_markdown(), md);

        for (idx, exp) in expected_blocks.iter().enumerate() {
            store
                .with_block(idx, None, |got| {
                    assert_eq!(got.id(), exp.id());
                    match (got, exp) {
                        (
                            EditorBlock::Rich {
                                kind: gk, edit: ge, ..
                            },
                            EditorBlock::Rich {
                                kind: ek, edit: ee, ..
                            },
                        ) => {
                            assert_eq!(gk, ek, "rich kind mismatch at index {idx}");
                            assert_eq!(ge.text, ee.text, "rich text mismatch at index {idx}");
                        }
                        (
                            EditorBlock::Code {
                                language: gl,
                                fence: gf,
                                edit: ge,
                                ..
                            },
                            EditorBlock::Code {
                                language: el,
                                fence: ef,
                                edit: ee,
                                ..
                            },
                        ) => {
                            assert_eq!(gl, el);
                            assert_eq!(gf, ef);
                            assert_eq!(ge.text, ee.text);
                        }
                        (
                            EditorBlock::Table { table: gt, .. },
                            EditorBlock::Table { table: et, .. },
                        ) => {
                            assert_eq!(serialize_gfm_table(gt), serialize_gfm_table(et));
                        }
                        (EditorBlock::Rule { .. }, EditorBlock::Rule { .. }) => {}
                        (EditorBlock::Html { raw: gr, .. }, EditorBlock::Html { raw: er, .. }) => {
                            assert_eq!(gr, er);
                        }
                        _ => panic!("mismatched block variant at index {idx}"),
                    }
                })
                .expect("slot exists");
        }
    }

    #[test]
    fn p0_nested_tight_loose_lists_containers_and_inline_html_parse_cleanly() {
        let md = concat!(
            "- Bullet one\n",
            "- Bullet two\n",
            "  - Nested bullet\n\n",
            "1. Para1\n\n",
            "   Para2\n\n",
            "2. Para3\n\n",
            "> ```rust\n",
            "> fn f() {}\n",
            "> ```\n\n",
            "> | A | B |\n",
            "> |:--|:--|\n",
            "> | 1 | 2 |\n\n",
            "Press <kbd>Ctrl</kbd>\n",
        );
        let mut id = 1;
        let store = BlockStore::from_markdown(md.to_owned(), &mut id);
        assert_eq!(store.len(), 9);
        assert!(matches!(
            store
                .with_block(1, None, |b| b.rich_edit().map(|e| e.text.clone()))
                .flatten()
                .as_deref(),
            Some("Bullet two")
        ));
        assert!(matches!(
            store
                .with_block(2, None, |b| match b {
                    EditorBlock::Rich {
                        kind: RichBlockKind::Bullet { level: 1, .. },
                        edit,
                        ..
                    } => Some(edit.text.clone()),
                    _ => None,
                })
                .flatten()
                .as_deref(),
            Some("Nested bullet")
        ));
        assert!(matches!(
            store
                .with_block(4, None, |b| match b {
                    EditorBlock::Rich {
                        kind: RichBlockKind::Paragraph,
                        edit,
                        ..
                    } => Some(edit.text.clone()),
                    _ => None,
                })
                .flatten()
                .as_deref(),
            Some("Para2")
        ));
        assert!(matches!(
            store.with_block(6, None, |b| match b {
                EditorBlock::Code { language, edit, .. } => Some((language.clone(), edit.text.clone())),
                _ => None,
            }).flatten(),
            Some((Some(lang), body)) if lang == "rust" && body == "fn f() {}"
        ));
        assert!(matches!(
            store.with_block(7, None, |b| matches!(b, EditorBlock::Table { .. })),
            Some(true)
        ));
        assert_eq!(
            store
                .with_block(8, None, |b| b.rich_edit().map(|e| e.text.clone()))
                .flatten()
                .as_deref(),
            Some("Press <kbd>Ctrl</kbd>")
        );
    }

    #[test]
    fn id_to_index_stays_consistent_across_all_mutations() {
        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(
            "# H1\n\nPara A\n\nPara B\n\nPara C\n".to_owned(),
            &mut next_id,
        );
        let assert_consistent = |s: &BlockStore| {
            assert_eq!(s.id_to_index.len(), s.len());
            for idx in 0..s.len() {
                let id = s.id_at(idx).unwrap();
                assert_eq!(s.position_by_id(id), Some(idx));
            }
        };
        assert_consistent(&store);

        let inserted_id = next_id;
        next_id += 1;
        store.insert_block(
            1,
            EditorBlock::Rich {
                id: inserted_id,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit("Inserted", Vec::new()),
            },
        );
        assert_consistent(&store);

        let pushed_id = next_id;
        next_id += 1;
        store.push_block(EditorBlock::Rule { id: pushed_id });
        assert_consistent(&store);

        let dup_id = next_id;
        next_id += 1;
        assert!(store.duplicate_block(1, dup_id));
        assert_consistent(&store);

        store.move_block(1, 4);
        assert_consistent(&store);

        let rep_id = next_id;
        let old = store
            .replace_block(2, EditorBlock::Rule { id: rep_id })
            .unwrap();
        assert_eq!(store.position_by_id(old), None);
        assert_consistent(&store);

        let removed = store.remove_block(2).unwrap();
        assert_eq!(removed, rep_id);
        assert_eq!(store.position_by_id(removed), None);
        assert_consistent(&store);

        let taken = store.remove_block_taking(0).unwrap();
        assert_eq!(store.position_by_id(taken.id()), None);
        assert_consistent(&store);
    }

    #[test]
    fn search_cache_avoids_rematerializing_raw_blocks_and_invalidates_on_mutation() {
        let mut md = String::new();
        for i in 0..300 {
            md.push_str(&format!(
                "Paragraph {i} with **bold** and [ref link][docs] mentioning markdown.\n\n"
            ));
        }
        md.push_str("[docs]: https://example.com/docs\n");

        let mut next_id = 1;
        let mut store = BlockStore::from_markdown(md, &mut next_id);
        assert_eq!(store.len(), 300);

        let q1 = crate::find_replace::PreparedQuery::new("mark", false, false, false);
        let mut hits1 = 0usize;
        store.for_each_searchable_block(
            |raw, allow| q1.raw_slice_might_match(raw, allow),
            |_, block| {
                if let SearchableBlock::Rich { text, .. } = block {
                    hits1 += q1.find_matches(text).len();
                }
            },
        );
        assert_eq!(hits1, 300);
        assert_eq!(store.raw_materialization_count(), 300);
        assert_eq!(store.search_cache_len(), 300);

        // Second search must reuse the plain-text search cache with zero new materializations.
        store.reset_raw_materialization_count();
        let q2 = crate::find_replace::PreparedQuery::new("markdown", false, false, false);
        let mut hits2 = 0usize;
        store.for_each_searchable_block(
            |raw, allow| q2.raw_slice_might_match(raw, allow),
            |_, block| {
                if let SearchableBlock::Rich { text, .. } = block {
                    hits2 += q2.find_matches(text).len();
                }
            },
        );
        assert_eq!(hits2, 300);
        assert_eq!(store.raw_materialization_count(), 0);

        // Editing a block via materialize_mut invalidates its search cache entry.
        let edited_id = store.id_at(10).unwrap();
        assert!(store.search_cache_contains(edited_id));
        if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_mut(10) {
            edit.text = "updated content without query".to_owned();
        }
        assert!(!store.search_cache_contains(edited_id));

        // Replacing a block invalidates its search cache entry.
        let replaced_id = store.id_at(20).unwrap();
        assert!(store.search_cache_contains(replaced_id));
        let new_id = next_id;
        store.replace_block(
            20,
            EditorBlock::Rich {
                id: new_id,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit("replacement markdown markdown", Vec::new()),
            },
        );
        assert!(!store.search_cache_contains(replaced_id));

        // Searching again reflects both mutations without re-materializing unchanged blocks.
        store.reset_raw_materialization_count();
        let mut hits3 = 0usize;
        store.for_each_searchable_block(
            |raw, allow| q2.raw_slice_might_match(raw, allow),
            |_, block| {
                if let SearchableBlock::Rich { text, .. } = block {
                    hits3 += q2.find_matches(text).len();
                }
            },
        );
        // 300 - 1 (edited) - 1 (replaced) + 2 (new replacement has 2 matches) = 300
        assert_eq!(hits3, 300);
        assert_eq!(store.raw_materialization_count(), 0);

        // Clearing the store clears the search cache.
        store.clear();
        assert_eq!(store.search_cache_len(), 0);
        assert!(store.ref_map.is_empty());
    }

    #[test]
    fn block_store_resolves_reference_links_images_and_preserves_ref_defs() {
        let md = concat!(
            "Paragraph with [full][DOCS], [multi  space][], and [dup].\n\n",
            "> Quoted ![Logo][IMG] and `arr[DOCS]` and \\[docs\\].\n\n",
            "Final paragraph with [dup].\n\n",
            "[docs]: https://example.com/docs \"Docs\"\n",
            "[Multi Space]: https://example.com/multi\n",
            "[dup]: https://first.example.com\n",
            "[DUP]: https://second.example.com\n",
            "[img]: https://example.com/logo.png\n",
        );

        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        assert_eq!(store.ref_map.len(), 4);
        assert_eq!(store.to_markdown(), md);

        // with_block_uncached resolves full, collapsed, and first-wins duplicate links.
        let marks0 = store
            .with_block_uncached(0, |b| match b {
                EditorBlock::Rich { edit, .. } => (edit.text.clone(), edit.marks().to_vec()),
                _ => panic!("expected rich block 0"),
            })
            .unwrap();
        assert_eq!(marks0.0, "Paragraph with full, multi  space, and dup.");
        assert_eq!(
            marks0.1,
            vec![
                rune::MarkRange::new(15..19, rune::Mark::Link("https://example.com/docs".into())),
                rune::MarkRange::new(21..33, rune::Mark::Link("https://example.com/multi".into())),
                rune::MarkRange::new(39..42, rune::Mark::Link("https://first.example.com".into())),
            ]
        );

        // materialize_mut resolves reference image, inline code, and escaped brackets in quote.
        let quote = store.materialize_mut(1).unwrap();
        match quote {
            EditorBlock::Rich { edit, .. } => {
                assert_eq!(
                    edit.text,
                    "Quoted ![Logo](https://example.com/logo.png) and arr[DOCS] and [docs]."
                );
                assert_eq!(
                    edit.marks(),
                    &[rune::MarkRange::new(49..58, rune::Mark::Code)]
                );
            }
            _ => panic!("expected rich quote block"),
        }

        // remove_block_taking resolves reference links for uncached raw blocks.
        let taken = store.remove_block_taking(2).unwrap();
        match taken {
            EditorBlock::Rich { edit, .. } => {
                assert_eq!(edit.text, "Final paragraph with dup.");
                assert_eq!(
                    edit.marks(),
                    &[rune::MarkRange::new(
                        21..24,
                        rune::Mark::Link("https://first.example.com".into())
                    )]
                );
            }
            _ => panic!("expected rich block 2"),
        }

        store.clear();
        assert!(store.ref_defs.is_empty());
        assert!(store.ref_map.is_empty());
    }

    #[test]
    #[ignore = "performance benchmark; run with cargo test --release -- --ignored --nocapture"]
    fn block_store_materialization_scales_independently_of_ref_defs_size() {
        fn build_doc(num_blocks: usize, num_defs: usize) -> String {
            let mut md = String::new();
            for i in 0..num_blocks {
                let target = i % num_defs;
                md.push_str(&format!(
                    "Block {i} references [link {i}][ref-{target}] and `items[0]`.\n\n"
                ));
            }
            for d in 0..num_defs {
                md.push_str(&format!(
                    "[ref-{d}]: https://example.com/path/to/resource/{d} \"Title {d}\"\n"
                ));
            }
            md
        }

        let num_blocks = 400usize;
        let small_md = build_doc(num_blocks, 10);
        let large_md = build_doc(num_blocks, 2_000);

        let mut id_small = 1u64;
        let small_store = BlockStore::from_markdown(small_md, &mut id_small);
        assert_eq!(small_store.len(), num_blocks);
        assert_eq!(small_store.ref_map.len(), 10);

        let mut id_large = 1u64;
        let large_store = BlockStore::from_markdown(large_md, &mut id_large);
        assert_eq!(large_store.len(), num_blocks);
        assert_eq!(large_store.ref_map.len(), 2_000);

        let t_small = std::time::Instant::now();
        for idx in 0..num_blocks {
            let ok = small_store
                .with_block_uncached(
                    idx,
                    |b| matches!(b, EditorBlock::Rich { edit, .. } if !edit.marks().is_empty()),
                )
                .unwrap_or(false);
            assert!(ok);
        }
        let small_elapsed = t_small.elapsed();

        let t_large = std::time::Instant::now();
        for idx in 0..num_blocks {
            let ok = large_store
                .with_block_uncached(
                    idx,
                    |b| matches!(b, EditorBlock::Rich { edit, .. } if !edit.marks().is_empty()),
                )
                .unwrap_or(false);
            assert!(ok);
        }
        let large_elapsed = t_large.elapsed();

        // With 200x more reference definitions, O(N * B) per-block materialization must stay
        // close to O(1) w.r.t. ref_defs size (well below linear 200x growth).
        assert!(
            large_elapsed
                < small_elapsed
                    .saturating_mul(15)
                    .max(std::time::Duration::from_millis(250)),
            "materialization scaled poorly with ref_defs size: small={small_elapsed:?}, large={large_elapsed:?}"
        );
    }

    #[test]
    fn clear_focus_except_clears_rich_code_table_inserted_and_duplicated_blocks() {
        let md = concat!(
            "First paragraph\n\n",
            "```rust\nlet x = 1;\n```\n\n",
            "| A | B |\n| --- | --- |\n| 1 | 2 |\n\n",
            "---\n\n",
            "<div>raw html</div>\n",
        );
        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md.to_owned(), &mut next_id);

        let rich_id = store.id_at(0).unwrap();
        let code_id = store.id_at(1).unwrap();
        let table_id = store.id_at(2).unwrap();

        // Focus rich, code, and table blocks via materialize_by_id_mut.
        if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_by_id_mut(rich_id) {
            edit.focused = true;
        }
        if let Some(EditorBlock::Code { edit, .. }) = store.materialize_by_id_mut(code_id) {
            edit.focused = true;
        }
        if let Some(EditorBlock::Table { table, .. }) = store.materialize_by_id_mut(table_id) {
            table.focus_cell_at(table_id, 1, 0, 0);
        }

        // Keep table focused, clear rich and code.
        store.clear_focus_except(Some(table_id));
        assert!(
            !store
                .with_block_by_id(rich_id, None, block_has_focus)
                .unwrap()
        );
        assert!(
            !store
                .with_block_by_id(code_id, None, block_has_focus)
                .unwrap()
        );
        assert!(
            store
                .with_block_by_id(table_id, None, block_has_focus)
                .unwrap()
        );

        // Duplicating a focused table must produce an unfocused clone.
        let dup_table_id = next_id;
        next_id += 1;
        let table_idx = store.position_by_id(table_id).unwrap();
        assert!(store.duplicate_block(table_idx, dup_table_id));
        assert!(
            !store
                .with_block_by_id(dup_table_id, None, block_has_focus)
                .unwrap(),
            "duplicated table must not retain cell focus"
        );

        // Clearing all focus clears the original focused table.
        store.clear_focus();
        assert!(
            !store
                .with_block_by_id(table_id, None, block_has_focus)
                .unwrap()
        );

        // Pre-focused block via insert_block (e.g. TableEditState::default_new).
        let inserted_table_id = next_id;
        next_id += 1;
        let prefocused_table = EditorBlock::Table {
            id: inserted_table_id,
            table: Box::new(TableEditState::default_new(crate::i18n::Language::En)),
        };
        assert!(block_has_focus(&prefocused_table));
        store.insert_block(0, prefocused_table);

        // Pre-focused block via push_block.
        let pushed_rich_id = next_id;
        next_id += 1;
        let mut pushed_edit = new_rich_edit("pushed", Vec::new());
        pushed_edit.focused = true;
        store.push_block(EditorBlock::Rich {
            id: pushed_rich_id,
            kind: RichBlockKind::Paragraph,
            edit: pushed_edit,
        });

        // Pre-focused block via replace_block.
        let replaced_code_id = next_id;
        next_id += 1;
        let mut replaced_code_edit = TextEdit::new("fn main() {}".to_owned());
        replaced_code_edit.focused = true;
        let code_idx = store.position_by_id(code_id).unwrap();
        store.replace_block(
            code_idx,
            EditorBlock::Code {
                id: replaced_code_id,
                language: Some("rust".to_owned()),
                fence: crate::blocks::FenceKind::Fenced {
                    marker: '`',
                    len: 3,
                    indent: String::new(),
                    info: "rust".to_owned(),
                },
                edit: replaced_code_edit,
            },
        );

        // Pre-focused block via splice_blocks.
        let spliced_rich_id = next_id;
        let mut spliced_edit = new_rich_edit("spliced", Vec::new());
        spliced_edit.focused = true;
        store.splice_blocks(
            1,
            0,
            vec![EditorBlock::Rich {
                id: spliced_rich_id,
                kind: RichBlockKind::Paragraph,
                edit: spliced_edit,
            }],
        );

        // Keep spliced_rich_id, clear all other pre-focused blocks.
        store.clear_focus_except(Some(spliced_rich_id));
        assert!(
            !store
                .with_block_by_id(inserted_table_id, None, block_has_focus)
                .unwrap()
        );
        assert!(
            !store
                .with_block_by_id(pushed_rich_id, None, block_has_focus)
                .unwrap()
        );
        assert!(
            !store
                .with_block_by_id(replaced_code_id, None, block_has_focus)
                .unwrap()
        );
        assert!(
            store
                .with_block_by_id(spliced_rich_id, None, block_has_focus)
                .unwrap()
        );

        // Removing the tracked focused block cleans up focused_candidates.
        let spliced_idx = store.position_by_id(spliced_rich_id).unwrap();
        assert!(store.remove_block(spliced_idx).is_some());
        store.reset_focus_clear_visit_count();
        store.clear_focus();
        assert_eq!(store.focus_clear_visit_count(), 0);
    }

    #[test]
    fn clear_focus_except_scales_o1_on_large_document_with_cache_and_tables() {
        let mut md = String::new();
        for i in 0..320 {
            match i % 10 {
                0 => md.push_str(&format!(
                    "| Col A {i} | Col B {i} |\n| --- | --- |\n| r1a | r1b |\n| r2a | r2b |\n\n"
                )),
                5 => md.push_str(&format!("```rust\nlet v_{i} = {i};\n```\n\n")),
                _ => md.push_str(&format!("Paragraph number {i} with sample text.\n\n")),
            }
        }

        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md, &mut next_id);
        assert_eq!(store.len(), 320);

        // Populate live_cache with >100 blocks (including tables, code, and rich blocks).
        for idx in 0..160 {
            assert!(store.with_block(idx, None, |_| true).unwrap_or(false));
        }
        assert!(store.live_cache_len() >= 150);

        // Materialize and edit several unrelated tables and paragraphs so they live in Edited slots.
        for idx in [0usize, 10, 20, 30, 40, 1, 2, 3, 4] {
            assert!(store.materialize_mut(idx).is_some());
        }
        store.clear_focus();

        // Now perform normal focus transitions across rich, code, and table blocks.
        let rich_a = store.id_at(11).unwrap();
        let code_b = store.id_at(15).unwrap();
        let table_c = store.id_at(50).unwrap();
        let rich_d = store.id_at(299).unwrap();

        store.reset_focus_clear_visit_count();

        // Transition 1: nothing focused -> focus rich_a.
        store.clear_focus_except(Some(rich_a));
        if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_by_id_mut(rich_a) {
            edit.focused = true;
        }
        assert_eq!(store.focus_clear_visit_count(), 0);

        // Transition 2: rich_a -> code_b (should visit only rich_a).
        store.clear_focus_except(Some(code_b));
        if let Some(EditorBlock::Code { edit, .. }) = store.materialize_by_id_mut(code_b) {
            edit.focused = true;
        }
        assert_eq!(store.focus_clear_visit_count(), 1);
        assert!(
            !store
                .with_block_by_id(rich_a, None, block_has_focus)
                .unwrap()
        );
        assert!(
            store
                .with_block_by_id(code_b, None, block_has_focus)
                .unwrap()
        );

        // Transition 3: code_b -> table_c (should visit only code_b).
        store.clear_focus_except(Some(table_c));
        if let Some(EditorBlock::Table { table, .. }) = store.materialize_by_id_mut(table_c) {
            table.focus_cell_at(table_c, 0, 1, 0);
        }
        assert_eq!(store.focus_clear_visit_count(), 2);
        assert!(
            !store
                .with_block_by_id(code_b, None, block_has_focus)
                .unwrap()
        );
        assert!(
            store
                .with_block_by_id(table_c, None, block_has_focus)
                .unwrap()
        );

        // Transition 4: simulate restore_focus_anchor (clear_focus + clear_focus_except(Some(rich_d))).
        store.clear_focus();
        assert_eq!(store.focus_clear_visit_count(), 3);
        assert!(
            !store
                .with_block_by_id(table_c, None, block_has_focus)
                .unwrap()
        );
        store.clear_focus_except(Some(rich_d));
        if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_by_id_mut(rich_d) {
            edit.focused = true;
        }
        // Second call visited 0 blocks.
        assert_eq!(store.focus_clear_visit_count(), 3);
        assert!(
            store
                .with_block_by_id(rich_d, None, block_has_focus)
                .unwrap()
        );
    }

    #[test]
    fn non_matching_query_on_300_formatted_blocks_triggers_zero_materializations() {
        let mut md = String::new();
        for i in 0..250 {
            md.push_str(&format!(
                "Paragraph {i} with **bold**, *italic*, `code`, ~~strike~~, and [ref link][docs].\n\n"
            ));
        }
        for i in 0..50 {
            md.push_str(&format!(
                "| **Header {i}** | `Value` |\n| --- | --- |\n| *cell* | [link](https://example.com) |\n\n"
            ));
        }
        md.push_str("[docs]: https://example.com/docs\n");

        let mut next_id = 1u64;
        let store = BlockStore::from_markdown(md, &mut next_id);
        assert_eq!(store.len(), 300);

        for query in ["zzz_nonexistent_query", "q"] {
            store.reset_raw_materialization_count();
            let q = crate::find_replace::PreparedQuery::new(query, false, false, false);
            let mut hits = 0usize;
            store.for_each_searchable_block(
                |raw, allow| q.raw_slice_might_match(raw, allow),
                |_, block| match block {
                    SearchableBlock::Rich { text, .. }
                    | SearchableBlock::Code { text, .. }
                    | SearchableBlock::Frontmatter { text, .. }
                    | SearchableBlock::MathBlock { text, .. }
                    | SearchableBlock::FootnoteDef { text, .. }
                    | SearchableBlock::Html { text, .. } => {
                        hits += q.find_matches(text).len();
                    }
                    SearchableBlock::Table { table, .. } => {
                        table.for_each_cell(|_, _, cell| {
                            hits += q.find_matches(cell).len();
                        });
                    }
                },
            );
            assert_eq!(hits, 0, "expected 0 hits for query {query:?}");
            assert_eq!(
                store.raw_materialization_count(),
                0,
                "expected 0 raw materializations for non-matching query {query:?}"
            );
            assert_eq!(store.search_cache_len(), 0);
            assert_eq!(store.search_cache_bytes(), 0);
        }
    }

    #[test]
    fn search_cache_evicts_lru_when_exceeding_byte_budget_and_tracks_bytes_on_mutation() {
        let mut md = String::new();
        for i in 0..20 {
            // Each rendered paragraph is ~60 bytes
            md.push_str(&format!(
                "Block {i:02} with **formatted** searchable payload for cache eviction.\n\n"
            ));
        }

        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md, &mut next_id);
        assert_eq!(store.len(), 20);

        // Allow ~3 blocks (~200 bytes) in search_cache.
        let cap = 200usize;
        store.set_search_cache_max_bytes(cap);

        let q = crate::find_replace::PreparedQuery::new("payload", false, false, false);
        // Visit blocks 0, 1, 2 (fits in cap).
        for idx in 0..3 {
            store.visit_searchable_block(
                idx,
                |raw, allow| q.raw_slice_might_match(raw, allow),
                |_| {},
            );
        }
        let id0 = store.id_at(0).unwrap();
        let id1 = store.id_at(1).unwrap();
        let id2 = store.id_at(2).unwrap();
        assert!(store.search_cache_contains(id0));
        assert!(store.search_cache_contains(id1));
        assert!(store.search_cache_contains(id2));
        assert!(store.search_cache_bytes() <= cap);

        // Touch block 0 so block 1 becomes the least-recently-used entry.
        store.visit_searchable_block(0, |raw, allow| q.raw_slice_might_match(raw, allow), |_| {});

        // Visiting block 3 exceeds cap and must evict block 1 (LRU), keeping block 0.
        store.visit_searchable_block(3, |raw, allow| q.raw_slice_might_match(raw, allow), |_| {});
        let id3 = store.id_at(3).unwrap();
        assert!(store.search_cache_bytes() <= cap);
        assert!(store.search_cache_contains(id0));
        assert!(!store.search_cache_contains(id1));
        assert!(store.search_cache_contains(id3));

        // Scanning all 20 blocks must keep total cached bytes <= cap.
        store
            .for_each_searchable_block(|raw, allow| q.raw_slice_might_match(raw, allow), |_, _| {});
        assert!(store.search_cache_bytes() <= cap);
        assert!(store.search_cache_len() < 20);

        // Mutations invalidate cached entries and accurately decrement total_bytes.
        let cached_before = store.search_cache_bytes();
        let last_idx = store.len() - 1;
        let last_id = store.id_at(last_idx).unwrap();
        assert!(store.search_cache_contains(last_id));
        let _ = store.materialize_mut(last_idx);
        assert!(!store.search_cache_contains(last_id));
        assert!(store.search_cache_bytes() < cached_before);

        // Oversized block (> cap) is still searchable without exceeding cap.
        let tiny_cap = 10usize;
        store.set_search_cache_max_bytes(tiny_cap);
        assert_eq!(store.search_cache_len(), 0);
        assert_eq!(store.search_cache_bytes(), 0);
        let mut oversized_hits = 0usize;
        store.visit_searchable_block(
            0,
            |raw, allow| q.raw_slice_might_match(raw, allow),
            |block| {
                if let SearchableBlock::Rich { text, .. } = block {
                    oversized_hits += q.find_matches(text).len();
                }
            },
        );
        assert_eq!(oversized_hits, 1);
        assert_eq!(store.search_cache_len(), 0);
        assert_eq!(store.search_cache_bytes(), 0);
    }

    #[test]
    fn search_cache_compacts_stale_entries_on_repeated_touches() {
        let mut cache = SearchTextCache::default();
        cache.set_max_bytes(1024);

        cache.insert(1, CachedSearchText::Rich("a".repeat(100)));
        cache.insert(2, CachedSearchText::Rich("b".repeat(100)));
        cache.insert(3, CachedSearchText::Rich("c".repeat(100)));

        // Repeatedly touch entry 1 while staying well below max_bytes.
        for _ in 0..300 {
            assert!(cache.touch(1));
            assert!(
                cache.lru_queue_len() <= cache.len().saturating_mul(2).max(64),
                "stale queue entries must stay bounded on repeated touches"
            );
        }
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes, 300);

        // Force eviction of the oldest entry: entry 2 (not repeatedly-touched 1) must be evicted.
        cache.set_max_bytes(250);
        assert!(cache.contains_key(1));
        assert!(!cache.contains_key(2));
        assert!(cache.contains_key(3));
        assert_eq!(cache.total_bytes, 200);

        // Clear resets both entries and lru_queue.
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.lru_queue_len(), 0);
        assert_eq!(cache.total_bytes, 0);
    }

    #[test]
    fn search_cache_evict_preserves_protected_entry_and_lru_order() {
        let mut cache = SearchTextCache::default();
        cache.set_max_bytes(400);

        // Insert 1 (oldest), 2, 3, 4 (newest), 100 bytes each.
        for id in 1..=4 {
            cache.insert(id, CachedSearchText::Rich("x".repeat(100)));
        }
        assert_eq!(cache.total_bytes, 400);

        // Lower max_bytes to 200 while protecting the oldest entry (1).
        // Eviction must skip 1, evict 2 and 3, keep 1 and 4, and keep 1 tracked ahead of 4.
        cache.max_bytes = 200;
        cache.evict_over_budget(Some(1));
        assert!(cache.contains_key(1));
        assert!(!cache.contains_key(2));
        assert!(!cache.contains_key(3));
        assert!(cache.contains_key(4));
        assert_eq!(cache.total_bytes, 200);

        // Subsequent eviction without protection must evict 1 (older) before 4 (newer).
        cache.set_max_bytes(100);
        assert!(!cache.contains_key(1));
        assert!(cache.contains_key(4));
        assert_eq!(cache.total_bytes, 100);

        // Protecting the only entry when it alone exceeds max_bytes must terminate and keep it tracked.
        cache.insert(5, CachedSearchText::Rich("y".repeat(250)));
        assert!(!cache.contains_key(4));
        assert!(cache.contains_key(5));
        assert_eq!(cache.total_bytes, 250);
        assert_eq!(cache.lru_queue_len(), 1);

        // Unprotected eviction can now evict entry 5 because it stayed in lru_queue.
        cache.evict_over_budget(None);
        assert!(!cache.contains_key(5));
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.lru_queue_len(), 0);
        assert_eq!(cache.total_bytes, 0);
    }

    #[test]
    fn document_close_find_replace_clears_search_cache() {
        let mut md = String::new();
        for i in 0..100 {
            md.push_str(&format!(
                "Paragraph {i} with **bold** and `code` mentioning markdown.\n\n"
            ));
        }

        let mut doc = crate::document::OpenDocument::file(
            md,
            std::path::PathBuf::from("close-find-cache.md"),
        );
        assert_eq!(doc.blocks.len(), 100);
        assert_eq!(doc.blocks.search_cache_len(), 0);

        doc.find_replace.open = true;
        doc.find_replace.query = TextEdit::new("markdown");
        doc.refresh_find_matches();
        assert_eq!(doc.find_replace.matches.len(), 100);
        assert_eq!(doc.blocks.search_cache_len(), 100);
        assert!(doc.blocks.search_cache_bytes() > 0);

        let mut tx = rune::Tx::default();
        doc.close_find_replace(&mut tx);
        assert_eq!(doc.blocks.search_cache_len(), 0);
        assert_eq!(doc.blocks.search_cache_bytes(), 0);
        assert!(doc.find_replace.matches.is_empty());
    }

    #[test]
    fn preview_find_prefilter_preserves_exact_match_parity() {
        let md = concat!(
            "Split **foo**bar and *FOO*BAR and `foo`bar.\n\n",
            "Entity &copy; 2026 and escape foo\\*bar.\n\n",
            "Reference image ![logo][img] here.\n\n",
            "Break line1<br>line2 and line3<BR />line4.\n\n",
            "Unicode **K**elvin, **k**elvin, **i**\u{0307}, and **搜索**测试.\n\n",
            "| **Col**A | `ColB` |\n| --- | --- |\n| *foo*bar | &copy; |\n\n",
            "[img]: https://example.com/logo.png\n",
        );

        let queries = [
            "foobar",
            "foo*bar",
            "©",
            "https://example.com/logo.png",
            "line1\nline2",
            "line3\nline4",
            "kelvin",
            "Kelvin",
            "İ",
            "搜索测试",
            "ColA",
            "z",
            "nonexistent",
        ];

        for query in queries {
            for case_sensitive in [false, true] {
                for whole_word in [false, true] {
                    let mut id_pref = 1u64;
                    let store_pref = BlockStore::from_markdown(md.to_owned(), &mut id_pref);
                    let mut id_full = 1u64;
                    let store_full = BlockStore::from_markdown(md.to_owned(), &mut id_full);

                    let q = crate::find_replace::PreparedQuery::new(
                        query,
                        case_sensitive,
                        whole_word,
                        false,
                    );
                    let collect = |store: &BlockStore, use_prefilter: bool| {
                        let mut out = Vec::new();
                        store.for_each_searchable_block(
                            |raw, allow| !use_prefilter || q.raw_slice_might_match(raw, allow),
                            |idx, block| match block {
                                SearchableBlock::Rich { text, .. }
                                | SearchableBlock::Code { text, .. }
                                | SearchableBlock::Frontmatter { text, .. }
                                | SearchableBlock::MathBlock { text, .. }
                                | SearchableBlock::FootnoteDef { text, .. }
                                | SearchableBlock::Html { text, .. } => {
                                    for r in q.find_matches(text) {
                                        out.push((idx, 0usize, 0usize, r));
                                    }
                                }
                                SearchableBlock::Table { table, .. } => {
                                    table.for_each_cell(|r_idx, c_idx, cell| {
                                        for r in q.find_matches(cell) {
                                            out.push((idx, r_idx + 1, c_idx + 1, r));
                                        }
                                    });
                                }
                            },
                        );
                        out
                    };

                    assert_eq!(
                        collect(&store_pref, true),
                        collect(&store_full, false),
                        "parity mismatch for query={query:?} cs={case_sensitive} ww={whole_word}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "benchmark for query-aware prefilter and bounded search cache"]
    fn bench_preview_find_prefilter_and_search_cache() {
        use std::hint::black_box;
        use std::time::Instant;

        let mut md = String::new();
        for i in 0..1_000 {
            if i == 250 || i == 600 || i == 900 {
                md.push_str(&format!(
                    "Paragraph {i} with **needle**target and `code_span` and [docs][ref-docs].\n\n"
                ));
            } else {
                md.push_str(&format!(
                    "Paragraph {i} with **bold text**, *italic emphasis*, `inline_code`, and [reference link][ref-docs].\n\n"
                ));
            }
        }
        for i in 0..200 {
            md.push_str(&format!(
                "| **Column A {i}** | `Column B` | *Column C* |\n| --- | --- | --- |\n| value 1 | value 2 | [link](https://example.com/{i}) |\n\n"
            ));
        }
        md.push_str("[ref-docs]: https://example.com/docs\n");

        let measure_query = |query: &str| -> (u128, usize, usize, usize, usize, usize) {
            let mut samples = [0u128; 7];
            let mut last_matches = 0usize;
            let mut last_mats = 0usize;
            let mut last_cache_len = 0usize;
            let mut last_cache_bytes = 0usize;
            let mut post_close_len = 0usize;
            for slot in &mut samples {
                let mut doc = crate::document::OpenDocument::file(
                    md.clone(),
                    std::path::PathBuf::from("bench.md"),
                );
                doc.find_replace.open = true;
                doc.find_replace.query = TextEdit::new(query);
                let t0 = Instant::now();
                doc.refresh_find_matches();
                *slot = t0.elapsed().as_nanos();
                black_box(&doc.find_replace.matches);
                last_matches = doc.find_replace.matches.len();
                last_mats = doc.blocks.raw_materialization_count();
                last_cache_len = doc.blocks.search_cache_len();
                last_cache_bytes = doc.blocks.search_cache_bytes();
                let mut tx = rune::Tx::default();
                doc.close_find_replace(&mut tx);
                post_close_len = doc.blocks.search_cache_len();
            }
            samples.sort_unstable();
            (
                samples[samples.len() / 2],
                last_matches,
                last_mats,
                last_cache_len,
                last_cache_bytes,
                post_close_len,
            )
        };

        let (miss_ns, miss_hits, miss_mats, miss_len, miss_bytes, miss_post) =
            measure_query("zzz_no_match_here");
        let (sel_ns, sel_hits, sel_mats, sel_len, sel_bytes, sel_post) =
            measure_query("needletarget");

        eprintln!(
            "1200-block formatted doc (non-matching): median={:.3}ms matches={} materializations={} cache_len={} cache_bytes={} post_close_len={}",
            miss_ns as f64 / 1e6,
            miss_hits,
            miss_mats,
            miss_len,
            miss_bytes,
            miss_post,
        );
        eprintln!(
            "1200-block formatted doc (selective 3 hits): median={:.3}ms matches={} materializations={} cache_len={} cache_bytes={} post_close_len={}",
            sel_ns as f64 / 1e6,
            sel_hits,
            sel_mats,
            sel_len,
            sel_bytes,
            sel_post,
        );
    }

    #[test]
    fn count_text_stats_handles_cjk_english_mixed_and_empty() {
        let empty = count_text_stats("");
        assert_eq!(empty, DocumentTextStats { words: 0, chars: 0 });
        assert_eq!(empty.estimated_reading_minutes(), 0);

        let whitespace = count_text_stats("   \n\t  ");
        assert_eq!(whitespace, DocumentTextStats { words: 0, chars: 0 });
        assert_eq!(whitespace.estimated_reading_minutes(), 0);

        let cjk = count_text_stats("你好，世界！");
        assert_eq!(cjk, DocumentTextStats { words: 4, chars: 6 });
        assert_eq!(cjk.estimated_reading_minutes(), 1);

        let english = count_text_stats("Hello, world! Don't panic.");
        assert_eq!(
            english,
            DocumentTextStats {
                words: 4,
                chars: 23
            }
        );
        assert_eq!(english.estimated_reading_minutes(), 1);

        let mixed = count_text_stats("使用 Rust 编写 mdx 编辑器");
        assert_eq!(
            mixed,
            DocumentTextStats {
                words: 9,
                chars: 14
            }
        );

        let long_doc = DocumentTextStats {
            words: 401,
            chars: 1200,
        };
        assert_eq!(long_doc.estimated_reading_minutes(), 3);
    }

    #[test]
    fn block_store_text_stats_counts_raw_slots_without_materializing() {
        let md = "\
# 你好 World

纯中文段落测试。

```rust
let count = 42;
```

| 名称 | Value |
| --- | --- |
| 甲 | one two |

---
";
        let mut next_id = 1u64;
        let store = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        assert_eq!(store.raw_materialization_count(), 0);

        let (per_block, total) = store.all_block_text_stats();
        assert_eq!(
            store.raw_materialization_count(),
            0,
            "all_block_text_stats must not materialize raw blocks"
        );
        assert_eq!(per_block.len(), store.len());

        // Heading: "你好 World" -> 3 words (你, 好, World)
        assert_eq!(per_block[0].words, 3);
        // Paragraph: "纯中文段落测试。" -> 7 words
        assert_eq!(per_block[1].words, 7);
        // Code block: "let count = 42;" -> 3 words (let, count, 42; excludes ```rust fence)
        assert_eq!(per_block[2].words, 3);
        // Table: "名称" (2) + "Value" (1) + "甲" (1) + "one two" (2) = 6 words
        assert_eq!(per_block[3].words, 6);
        // Rule: "---" -> 0 words, 0 chars
        assert_eq!(per_block[4], DocumentTextStats { words: 0, chars: 0 });
        assert_eq!(total.words, 19);

        // Single-slot query also avoids materialization.
        for (idx, &expected) in per_block.iter().enumerate() {
            assert_eq!(store.slot_text_stats(idx), expected);
        }
        assert_eq!(store.raw_materialization_count(), 0);
    }

    #[test]
    #[ignore = "benchmark for SearchTextCache eviction over 2 MiB budget"]
    fn bench_search_cache_eviction_over_budget() {
        use std::hint::black_box;
        use std::time::Instant;

        // 16,000 blocks of ~180 bytes rendered text ≈ 2.88 MiB (> 2 MiB MAX_CACHED_SEARCH_BYTES).
        let mut md = String::with_capacity(16_000 * 192);
        for i in 0..16_000 {
            md.push_str(&format!(
                "Paragraph {i:05} with **searchable** payload repeated enough times so that scanning every matching block exceeds the two megabyte search cache budget and forces LRU eviction.\n\n"
            ));
        }

        let mut pass1_samples = [0u128; 5];
        let mut pass2_samples = [0u128; 5];
        let mut last_matches = 0usize;
        let mut last_cache_len = 0usize;
        let mut last_cache_bytes = 0usize;

        for idx in 0..pass1_samples.len() {
            let mut doc = crate::document::OpenDocument::file(
                md.clone(),
                std::path::PathBuf::from("bench-eviction.md"),
            );
            doc.find_replace.open = true;
            doc.find_replace.query = TextEdit::new("searchable");

            let t0 = Instant::now();
            doc.refresh_find_matches();
            pass1_samples[idx] = t0.elapsed().as_nanos();
            black_box(&doc.find_replace.matches);

            let t1 = Instant::now();
            doc.refresh_find_matches();
            pass2_samples[idx] = t1.elapsed().as_nanos();
            black_box(&doc.find_replace.matches);

            last_matches = doc.find_replace.matches.len();
            last_cache_len = doc.blocks.search_cache_len();
            last_cache_bytes = doc.blocks.search_cache_bytes();
        }

        pass1_samples.sort_unstable();
        pass2_samples.sort_unstable();
        eprintln!(
            "16000-block (>2 MiB) eviction bench: pass1_median={:.3}ms pass2_median={:.3}ms matches={} cache_len={} cache_bytes={}",
            pass1_samples[pass1_samples.len() / 2] as f64 / 1e6,
            pass2_samples[pass2_samples.len() / 2] as f64 / 1e6,
            last_matches,
            last_cache_len,
            last_cache_bytes,
        );
    }

    #[test]
    fn table_height_refresh_300x8_benchmark() {
        use std::hint::black_box;
        use std::time::Instant;

        let cols = 8usize;
        let data_rows = 300usize;
        let mut md = String::new();
        md.push('|');
        for c in 0..cols {
            md.push_str(&format!(" Header {c} |"));
        }
        md.push('\n');
        md.push('|');
        for _ in 0..cols {
            md.push_str(" --- |");
        }
        md.push('\n');
        for r in 0..data_rows {
            md.push('|');
            for c in 0..cols {
                md.push_str(&format!(
                    " row {r} col {c} sample text for wrapping check |"
                ));
            }
            md.push('\n');
        }

        let mut doc =
            crate::document::OpenDocument::file(md, std::path::PathBuf::from("table_300x8.md"));
        let block_id = doc.blocks.id_at(0).expect("table block");
        if let Some(table) = crate::table::find_table_mut(&mut doc.blocks, block_id) {
            table.focus_cell(block_id, 150, 3);
        }
        // Warm initial metadata and height cache.
        doc.refresh_single_block_metadata(block_id);

        reset_estimate_wrapped_lines_calls();
        let t0 = Instant::now();
        for i in 0..100usize {
            if let Some(table) = crate::table::find_table_mut(&mut doc.blocks, block_id) {
                if let Some(cell) = table.cell_mut(150, 3) {
                    cell.text.push(char::from(b'a' + (i % 26) as u8));
                }
                table.mark_cell_dirty(150, 3);
            }
            doc.refresh_single_block_metadata(block_id);
        }
        let elapsed = t0.elapsed();
        let calls = estimate_wrapped_lines_calls();
        assert_eq!(
            calls,
            100 * cols,
            "each keystroke must only re-estimate the {cols} cells in the dirty row"
        );
        black_box(doc.cached_row_heights[0]);
        eprintln!(
            "300x8 table 100 keystrokes refresh_single_block_metadata: total={:.3}ms ({:.3}us/keystroke) estimate_wrapped_lines_calls={calls}",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 1_000_000.0 / 100.0,
        );
    }

    #[test]
    fn table_height_cache_matches_uncached_across_edits_rows_cols_and_scale() {
        let cols = 8usize;
        let data_rows = 300usize;
        let mut md = String::new();
        md.push('|');
        for c in 0..cols {
            md.push_str(&format!(" Header {c} |"));
        }
        md.push('\n');
        md.push('|');
        for _ in 0..cols {
            md.push_str(" --- |");
        }
        md.push('\n');
        for r in 0..data_rows {
            md.push('|');
            for c in 0..cols {
                md.push_str(&format!(" r{r}c{c} text |"));
            }
            md.push('\n');
        }

        let table = crate::table::parse_gfm_table(&md).expect("parse 300x8 table");
        let uncached_height = |t: &TableEditState, scale: f32| -> f32 {
            let fresh = EditorBlock::Table {
                id: 1,
                table: Box::new(t.clone()),
            };
            estimate_block_content_height(&fresh, false, scale)
        };
        let cached_height = |t: TableEditState, scale: f32| -> (TableEditState, f32) {
            let block = EditorBlock::Table {
                id: 1,
                table: Box::new(t),
            };
            let h = estimate_block_content_height(&block, false, scale);
            match block {
                EditorBlock::Table { table, .. } => (*table, h),
                _ => unreachable!(),
            }
        };

        // Initial cold estimate populates cache and matches uncached exactly.
        let expected0 = uncached_height(&table, 1.0);
        let (table, h0) = cached_height(table, 1.0);
        assert!((h0 - expected0).abs() < 0.01, "{h0} vs {expected0}");
        assert!(table.cached_heights.borrow().is_some());

        // Clean re-read performs 0 estimate_wrapped_lines calls.
        reset_estimate_wrapped_lines_calls();
        let (mut table, h_clean) = cached_height(table, 1.0);
        assert_eq!(estimate_wrapped_lines_calls(), 0);
        assert!((h_clean - expected0).abs() < 0.01);

        // Editing a body cell wraps it onto multiple lines and only scans O(C) cells.
        table.cell_mut(150, 3).unwrap().text =
            "a very long edited cell value that definitely wraps onto multiple lines inside a narrow table column".to_owned();
        table.mark_cell_dirty(150, 3);
        reset_estimate_wrapped_lines_calls();
        let (mut table, h_body_edit) = cached_height(table, 1.0);
        assert_eq!(estimate_wrapped_lines_calls(), cols);
        let expected_body_edit = uncached_height(&table, 1.0);
        assert!(
            (h_body_edit - expected_body_edit).abs() < 0.01,
            "{h_body_edit} vs {expected_body_edit}"
        );

        // Editing a header cell also scans only O(C) cells.
        table.cell_mut(0, 0).unwrap().text =
            "wrapped header cell text that spans multiple lines".to_owned();
        table.mark_cell_dirty(0, 0);
        reset_estimate_wrapped_lines_calls();
        let (mut table, h_head_edit) = cached_height(table, 1.0);
        assert_eq!(estimate_wrapped_lines_calls(), cols);
        let expected_head_edit = uncached_height(&table, 1.0);
        assert!(
            (h_head_edit - expected_head_edit).abs() < 0.01,
            "{h_head_edit} vs {expected_head_edit}"
        );

        // insert_row_below splices cached heights in O(1) without rescanning cells.
        table.active_cell = (150, 3);
        let _ = table.insert_row_below(1);
        reset_estimate_wrapped_lines_calls();
        let (mut table, h_ins_row) = cached_height(table, 1.0);
        assert_eq!(estimate_wrapped_lines_calls(), 0);
        let expected_ins_row = uncached_height(&table, 1.0);
        assert!(
            (h_ins_row - expected_ins_row).abs() < 0.01,
            "{h_ins_row} vs {expected_ins_row}"
        );

        // delete_active_row splices out the wrapped row in O(1) without rescanning cells.
        table.active_cell = (150, 3);
        assert!(table.delete_active_row(1).is_some());
        reset_estimate_wrapped_lines_calls();
        let (mut table, h_del_row) = cached_height(table, 1.0);
        assert_eq!(estimate_wrapped_lines_calls(), 0);
        let expected_del_row = uncached_height(&table, 1.0);
        assert!(
            (h_del_row - expected_del_row).abs() < 0.01,
            "{h_del_row} vs {expected_del_row}"
        );

        // Column insert invalidates cache and recomputes accurately; subsequent cell edit is O(C).
        let _ = table.insert_col_right(1, crate::i18n::Language::En);
        assert!(table.cached_heights.borrow().is_none());
        let (mut table, h_ins_col) = cached_height(table, 1.0);
        let expected_ins_col = uncached_height(&table, 1.0);
        assert!(
            (h_ins_col - expected_ins_col).abs() < 0.01,
            "{h_ins_col} vs {expected_ins_col}"
        );

        // Column delete invalidates cache and recomputes accurately.
        assert!(table.delete_active_col(1).is_some());
        assert!(table.cached_heights.borrow().is_none());
        let (mut table, h_del_col) = cached_height(table, 1.0);
        let expected_del_col = uncached_height(&table, 1.0);
        assert!(
            (h_del_col - expected_del_col).abs() < 0.01,
            "{h_del_col} vs {expected_del_col}"
        );

        // Scale change invalidates and rebuilds cache, then single-cell edit at new scale is O(C).
        for scale in [1.25f32, 0.85f32] {
            let (mut t, h_scaled) = cached_height(table, scale);
            let expected_scaled = uncached_height(&t, scale);
            assert!(
                (h_scaled - expected_scaled).abs() < 0.01,
                "scale {scale}: {h_scaled} vs {expected_scaled}"
            );
            t.cell_mut(20, 2).unwrap().text =
                "updated text at new scale that should wrap across lines cleanly".to_owned();
            t.mark_cell_dirty(20, 2);
            reset_estimate_wrapped_lines_calls();
            let (t, h_scaled_edit) = cached_height(t, scale);
            assert_eq!(estimate_wrapped_lines_calls(), t.col_count());
            let expected_scaled_edit = uncached_height(&t, scale);
            assert!(
                (h_scaled_edit - expected_scaled_edit).abs() < 0.01,
                "scale {scale} edit: {h_scaled_edit} vs {expected_scaled_edit}"
            );
            table = t;
        }
    }

    #[test]
    fn block_store_text_stats_handles_raw_and_edited_image_blocks() {
        let md = "![架构图 overview](arch.png)\n\n![](empty.png)\n";
        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        assert_eq!(store.len(), 2);
        assert_eq!(store.raw_materialization_count(), 0);

        let (per_block, total) = store.all_block_text_stats();
        assert_eq!(
            store.raw_materialization_count(),
            0,
            "image text_stats must not materialize raw blocks"
        );
        // "架构图" (3 CJK) + "overview" (1 word) = 4 words
        assert_eq!(per_block[0], count_text_stats("架构图 overview"));
        assert_eq!(per_block[0].words, 4);
        assert_eq!(per_block[1], DocumentTextStats { words: 0, chars: 0 });
        assert_eq!(total, per_block[0]);

        let first_id = store.id_at(0).expect("first image block id");
        if let Some(EditorBlock::Image { alt, .. }) = store.materialize_by_id_mut(first_id) {
            *alt = "Updated caption".to_owned();
        }
        assert_eq!(
            store.slot_text_stats(0),
            count_text_stats("Updated caption")
        );
        assert_eq!(store.slot_text_stats(0).words, 2);
    }

    #[test]
    fn lazy_store_parses_materializes_and_roundtrips_gfm_alerts() {
        let md = concat!(
            "> [!NOTE]\n> Note body.\n\n",
            "> [!TIP]\n> Tip body.\n\n",
            "> [!IMPORTANT]\n> Important body.\n\n",
            "> [!WARNING]\n> Warning line 1.\n> Warning line 2.\n\n",
            "> [!CAUTION]\n> Caution body.\n\n",
            "> Plain quote body.\n",
        );

        let mut next_id = 1u64;
        let mut store = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        assert_eq!(store.len(), 6);

        // Unmodified lazy serialization must preserve exact alert markers.
        let unmodified = store.to_markdown();
        assert!(unmodified.contains("> [!NOTE]\n> Note body."));
        assert!(unmodified.contains("> [!CAUTION]\n> Caution body."));
        assert!(unmodified.contains("> Plain quote body."));

        let expected = [
            (Some(AlertKind::Note), "Note body."),
            (Some(AlertKind::Tip), "Tip body."),
            (Some(AlertKind::Important), "Important body."),
            (Some(AlertKind::Warning), "Warning line 1.\nWarning line 2."),
            (Some(AlertKind::Caution), "Caution body."),
            (None, "Plain quote body."),
        ];

        // Alert height must exceed plain quote height for identical text.
        let plain_h = estimate_rich_content_height(
            RichBlockKind::Quote {
                heading: None,
                alert: None,
            },
            "Same body text",
            760.0,
            1.0,
        );
        let alert_h = estimate_rich_content_height(
            RichBlockKind::Quote {
                heading: None,
                alert: Some(AlertKind::Note),
            },
            "Same body text",
            760.0,
            1.0,
        );
        assert!(
            alert_h > plain_h + 30.0,
            "alert height ({alert_h}) must include header and padding over plain quote ({plain_h})"
        );

        // Edit only block 0 and mark touched while blocks 1..5 are still raw to verify
        // both edited serialization and raw block_range preservation.
        if let Some(EditorBlock::Rich { edit, .. }) = store.materialize_mut(0) {
            assert_eq!(edit.text, "Note body.");
            edit.text = "Edited note body.".to_owned();
        }
        store.mark_touched();
        let saved = store.to_markdown();
        assert!(saved.contains("> [!NOTE]\n> Edited note body."));
        assert!(saved.contains("> [!TIP]\n> Tip body."));
        assert!(saved.contains("> [!IMPORTANT]\n> Important body."));
        assert!(saved.contains("> [!WARNING]\n> Warning line 1.\n> Warning line 2."));
        assert!(saved.contains("> [!CAUTION]\n> Caution body."));
        assert!(saved.contains("> Plain quote body."));

        // Materialize every remaining block and verify alert kind and stripped body text.
        for (idx, (expected_alert, expected_text)) in expected.into_iter().enumerate().skip(1) {
            let block = store.materialize_mut(idx).expect("block should exist");
            match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    assert_eq!(
                        *kind,
                        RichBlockKind::Quote {
                            heading: None,
                            alert: expected_alert,
                        }
                    );
                    assert_eq!(edit.text, expected_text);
                    assert!(!edit.text.contains("[!"));
                }
                other => panic!("expected rich block at {idx}, got {other:?}"),
            }
        }

        // Direct unit check for strip_alert_header_line defensive handling.
        assert_eq!(strip_alert_header_line("> [!NOTE]\n> Hello"), "Hello");
        assert_eq!(strip_alert_header_line("[!tip]\r\n> World"), "World");
        assert_eq!(strip_alert_header_line("> [!CAUTION]"), "");
        assert_eq!(strip_alert_header_line("Plain line"), "Plain line");
    }

    #[test]
    fn html_block_ranges_and_heights_match_single_multi_blank_crlf_and_nested() {
        let assert_html_case = |label: &str, md: &str| {
            let mut store_id = 1u64;
            let store = BlockStore::from_markdown(md.to_owned(), &mut store_id);
            let mut ref_id = 1u64;
            let (expected_blocks, _) = crate::rich_md::markdown_to_blocks(md, &mut ref_id);

            assert_eq!(
                store.len(),
                expected_blocks.len(),
                "{label}: slot count mismatch with markdown_to_blocks"
            );

            let mut html_count = 0usize;
            for (idx, (slot, expected)) in
                store.slots.iter().zip(expected_blocks.iter()).enumerate()
            {
                if let BlockSlot::Raw(meta) = slot
                    && matches!(meta.summary, RawBlockSummary::Html)
                {
                    html_count += 1;
                    assert_eq!(
                        meta.source_range, meta.block_range,
                        "{label}[{idx}]: source_range != block_range"
                    );
                    let slice = md.get(meta.source_range.clone()).unwrap_or("");
                    let expected_height = slice.lines().count().max(1) as f32 * 22.0 + 12.0;
                    assert_eq!(
                        meta.content_height, expected_height,
                        "{label}[{idx}]: unexpected content_height"
                    );
                    match expected {
                        EditorBlock::Html { raw, .. } => {
                            assert_eq!(slice, raw.as_str(), "{label}[{idx}]: raw html mismatch");
                        }
                        other => panic!("{label}[{idx}]: expected Html block, got {other:?}"),
                    }
                }
            }
            assert!(html_count > 0, "{label}: expected at least one HTML slot");
        };

        // 1. Single-line HTML block (clamped to >= 1 line -> 34.0)
        assert_html_case("single-line", "<div>hello</div>\n");

        // 2. Multi-line HTML block
        assert_html_case(
            "multi-line",
            "<div>\n  <p>line 1</p>\n  <p>line 2</p>\n</div>\n",
        );

        // 3. Blank-line-separated HTML blocks
        assert_html_case("blank-separated", "<div>first</div>\n\n<div>second</div>\n");

        // 4. CRLF multi-line HTML block
        assert_html_case(
            "crlf",
            "<div>\r\n  <span>a</span>\r\n  <span>b</span>\r\n</div>\r\n",
        );

        // 5. Nested HTML block (depth > 0 inside a blockquote)
        assert_html_case("nested", "> <div>\n>   <p>nested</p>\n> </div>\n");

        // Explicit range and height spot checks for single-line and blank-line-separated blocks
        let mut next_id = 1u64;
        let single_store = BlockStore::from_markdown("<div>hello</div>\n".to_owned(), &mut next_id);
        match &single_store.slots[0] {
            BlockSlot::Raw(meta) => {
                assert!(matches!(meta.summary, RawBlockSummary::Html));
                assert_eq!(meta.source_range, 0..16);
                assert_eq!(meta.block_range, 0..16);
                assert_eq!(meta.content_height, 34.0);
            }
            _ => panic!("expected Raw Html slot"),
        }

        let separated_store = BlockStore::from_markdown(
            "<div>first</div>\n\n<div>second</div>\n".to_owned(),
            &mut next_id,
        );
        assert_eq!(separated_store.slots.len(), 2);
        match (&separated_store.slots[0], &separated_store.slots[1]) {
            (BlockSlot::Raw(a), BlockSlot::Raw(b)) => {
                assert_eq!(a.source_range, 0..16);
                assert_eq!(a.block_range, 0..16);
                assert_eq!(a.content_height, 34.0);
                assert_eq!(b.source_range, 18..35);
                assert_eq!(b.block_range, 18..35);
                assert_eq!(b.content_height, 34.0);
            }
            _ => panic!("expected two Raw Html slots"),
        }
    }

    #[test]
    fn from_markdown_multiline_html_block_scales_linearly() {
        fn build_html_block(lines: usize) -> String {
            let mut s = String::with_capacity(lines * 24 + 16);
            s.push_str("<div>\n");
            for i in 0..lines.saturating_sub(2) {
                s.push_str(&format!("  <p>line {i}</p>\n"));
            }
            s.push_str("</div>\n");
            s
        }

        let small_lines = 200usize;
        let large_lines = 4_000usize;
        let small_md = build_html_block(small_lines);
        let large_md = build_html_block(large_lines);

        // Warm up allocator / parser
        let mut id = 1u64;
        let warm = BlockStore::from_markdown(small_md.clone(), &mut id);
        assert!(!warm.is_empty());

        let t_small = std::time::Instant::now();
        let small_store = BlockStore::from_markdown(small_md, &mut id);
        let small_elapsed = t_small.elapsed();

        let t_large = std::time::Instant::now();
        let large_store = BlockStore::from_markdown(large_md, &mut id);
        let large_elapsed = t_large.elapsed();

        eprintln!(
            "HTML parse timing: {small_lines} lines = {small_elapsed:?}, {large_lines} lines = {large_elapsed:?}"
        );

        assert!(!small_store.is_empty());
        assert!(!large_store.is_empty());
        for slot in &large_store.slots {
            match slot {
                BlockSlot::Raw(meta) => {
                    assert!(matches!(meta.summary, RawBlockSummary::Html));
                    assert!(meta.content_height >= 34.0);
                }
                _ => panic!("expected Raw Html slot"),
            }
        }

        // 20x more lines should stay well below quadratic (400x) growth.
        assert!(
            large_elapsed
                < small_elapsed
                    .saturating_mul(80)
                    .max(std::time::Duration::from_millis(100)),
            "multi-line HTML parsing scaled super-linearly: small={small_elapsed:?}, large={large_elapsed:?}"
        );
    }
}
