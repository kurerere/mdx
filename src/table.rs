use std::collections::HashMap;

use rune::{
    Align, Cursor, Drag, El, Key, Phase, RichStyle, Side, TextEdit, TextStyle, col, el, rich, row,
    text, text_input,
};
use rune_kit::{Kit, ScrollBar, ScrollBarStyle};

use crate::doc_store::BlockStore;
use crate::find_replace::highlights_for_ranges;
use crate::format::{
    SmartPasteOutcome, apply_rich_format, format_shortcut_for_key, handle_smart_paste,
    selection_range,
};
use crate::i18n::{Language, strings, table_cell_label, table_column_header};
use crate::rich_md::{EditorBlock, parse_inline_markdown, serialize_inline_markdown};
use crate::{DocumentMode, State};

pub(crate) const CELL_PAD_X: f32 = 12.0;
pub(crate) const CELL_PAD_Y: f32 = 8.0;
const CELL_TEXT_SLACK: f32 = 6.0;
const DIVIDER_W: f32 = 1.0;
const TABLE_BORDER: f32 = 1.0;
const MIN_COL_WIDTH: f32 = 72.0;
const COMFORT_PROSE_MIN_WIDTH: f32 = 220.0;
const MAX_COL_MIN_WIDTH: f32 = 520.0;
const SCROLLBAR_TRAY_H: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

impl TableAlign {
    fn separator(self) -> &'static str {
        match self {
            Self::None => "---",
            Self::Left => ":--",
            Self::Center => ":-:",
            Self::Right => "--:",
        }
    }

    pub(crate) fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::None => t.align_default,
            Self::Left => t.align_left,
            Self::Center => t.align_center,
            Self::Right => t.align_right,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::None => Self::Left,
            Self::Left => Self::Center,
            Self::Center => Self::Right,
            Self::Right => Self::None,
        }
    }

    pub(crate) fn to_rune_align(self) -> Align {
        match self {
            Self::None | Self::Left => Align::Start,
            Self::Center => Align::Center,
            Self::Right => Align::End,
        }
    }
}

pub(crate) fn subtle_scrollbar_style(k: &Kit) -> ScrollBarStyle {
    let thumb = k.alpha(k.c.text_base, if k.dark { 0.30 } else { 0.28 });
    let thumb_hover = k.alpha(k.c.text_base, if k.dark { 0.48 } else { 0.46 });
    ScrollBarStyle::from_kit(k)
        .thumb(thumb)
        .thumb_hover(thumb_hover)
        .width(6.0)
        .hover_width(7.0)
        .track_inset(4.0)
        .always_visible()
}

pub(crate) fn cell_text_style(is_header: bool, k: &Kit) -> TextStyle {
    TextStyle {
        size: 13.5,
        weight: if is_header { 600.0 } else { 400.0 },
        line_height: 21.0,
        ..k.ty.body
    }
}

fn measure_cell_widths(cell: &TextEdit, style: TextStyle, rich_style: RichStyle) -> (f32, f32) {
    if cell.text.is_empty() {
        return (0.0, 0.0);
    }
    if cell.is_plain() {
        rune::text::content_widths(&cell.text, &[], style)
    } else {
        let (spans, _, _, _) = cell.rich_display_specs(style, rich_style);
        rune::text::content_widths(&cell.text, &spans, style)
    }
}

pub(crate) fn compute_column_widths(natural: &[f32], fit: &[f32], avail_cells_w: f32) -> Vec<f32> {
    let n = natural.len();
    if n == 0 {
        return Vec::new();
    }
    let total_natural: f32 = natural.iter().sum();
    let total_fit: f32 = fit.iter().sum();
    if total_natural <= avail_cells_w {
        let scale = avail_cells_w / total_natural.max(1.0);
        let mut widths: Vec<f32> = natural.iter().map(|w| w * scale).collect();
        let prefix_sum: f32 = widths[..n - 1].iter().sum();
        widths[n - 1] = (avail_cells_w - prefix_sum).max(0.0);
        return widths;
    }
    if total_fit <= avail_cells_w && total_natural > total_fit {
        let k = (avail_cells_w - total_fit) / (total_natural - total_fit);
        let mut widths: Vec<f32> = natural
            .iter()
            .zip(fit)
            .map(|(w, f)| f + (w - f).max(0.0) * k)
            .collect();
        let prefix_sum: f32 = widths[..n - 1].iter().sum();
        widths[n - 1] = (avail_cells_w - prefix_sum).max(fit[n - 1]);
        return widths;
    }
    fit.to_vec()
}

fn measure_table_columns(
    table: &TableEditState,
    block_rev: u64,
    rich_style: RichStyle,
    avail_cells_w: f32,
    lock_columns: bool,
    k: &Kit,
) -> Vec<f32> {
    let cols = table.col_count();
    let prev_cached = table.cached_metrics.borrow().clone();
    if let Some(cached) = &prev_cached
        && cached.natural.len() == cols
        && (lock_columns || cached.block_rev == block_rev)
    {
        return compute_column_widths(&cached.natural, &cached.fit, avail_cells_w);
    }

    let pad = 2.0 * CELL_PAD_X + CELL_TEXT_SLACK;
    let head_style = cell_text_style(true, k);
    let body_style = cell_text_style(false, k);
    let mut natural = vec![MIN_COL_WIDTH; cols];
    let mut min_word = vec![MIN_COL_WIDTH; cols];

    for c in 0..cols {
        if let Some(cell) = table.headers.get(c) {
            let (min_w, nat_w) = measure_cell_widths(cell, head_style, rich_style);
            natural[c] = natural[c].max(nat_w + pad);
            min_word[c] = min_word[c].max((min_w + pad).min(MAX_COL_MIN_WIDTH));
        }
        for row_cells in &table.rows {
            if let Some(cell) = row_cells.get(c) {
                let (min_w, nat_w) = measure_cell_widths(cell, body_style, rich_style);
                natural[c] = natural[c].max(nat_w + pad);
                min_word[c] = min_word[c].max((min_w + pad).min(MAX_COL_MIN_WIDTH));
            }
        }
    }

    let fit: Vec<f32> = (0..cols)
        .map(|c| {
            min_word[c]
                .max(natural[c].min(COMFORT_PROSE_MIN_WIDTH))
                .max(MIN_COL_WIDTH)
                .min(natural[c])
        })
        .collect();

    if let Some(mut cached) = prev_cached
        && cached.natural.len() == cols
    {
        let prev_widths = compute_column_widths(&cached.natural, &cached.fit, avail_cells_w);
        let prev_sum: f32 = prev_widths.iter().sum();
        if prev_sum <= avail_cells_w + 0.5
            && natural
                .iter()
                .zip(&prev_widths)
                .all(|(&nat, &prev_w)| nat <= prev_w + 0.5)
        {
            cached.block_rev = block_rev;
            *table.cached_metrics.borrow_mut() = Some(cached);
            return prev_widths;
        }
    }

    *table.cached_metrics.borrow_mut() = Some(CachedTableMetrics {
        block_rev,
        natural: natural.clone(),
        fit: fit.clone(),
    });
    compute_column_widths(&natural, &fit, avail_cells_w)
}

#[derive(Clone, Debug)]
struct CachedTableMetrics {
    block_rev: u64,
    natural: Vec<f32>,
    fit: Vec<f32>,
}

#[derive(Clone, Debug)]
pub(crate) struct TableEditState {
    pub(crate) alignments: Vec<TableAlign>,
    pub(crate) headers: Vec<TextEdit>,
    pub(crate) rows: Vec<Vec<TextEdit>>,
    pub(crate) active_cell: (usize, usize),
    cached_metrics: std::cell::RefCell<Option<CachedTableMetrics>>,
}

pub(crate) fn cell_key(block_id: u64, r: usize, c: usize) -> String {
    format!("table-{block_id}-cell-{r}-{c}")
}

pub(crate) fn new_cell_edit(raw: &str, focused: bool) -> TextEdit {
    let mut edit = parse_inline_markdown(raw);
    edit.focused = focused;
    edit
}

fn strip_outer_pipes(line: &str) -> &str {
    let trimmed = line.trim();
    let mut inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    if inner.ends_with('|') {
        let trailing_bs = inner[..inner.len() - 1]
            .bytes()
            .rev()
            .take_while(|&b| b == b'\\')
            .count();
        if trailing_bs % 2 == 0 {
            inner = &inner[..inner.len() - 1];
        }
    }
    inner
}

fn strip_blockquote_prefix(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some(after_gt) = trimmed.strip_prefix('>') {
            line = after_gt.strip_prefix(' ').unwrap_or(after_gt);
        } else {
            return line;
        }
    }
}

fn for_each_table_cell(line: &str, mut on_cell: impl FnMut(&str) -> bool) -> usize {
    let inner = strip_outer_pipes(line);
    let mut count = 0usize;
    let mut cur = String::new();
    let bytes = inner.as_bytes();
    let mut idx = 0usize;
    let mut code_ticks = 0usize;

    while idx < bytes.len() {
        if bytes[idx] == b'\\' && idx + 1 < bytes.len() && bytes[idx + 1] == b'|' {
            cur.push('|');
            idx += 2;
            continue;
        }
        if bytes[idx] == b'`' {
            let start = idx;
            while idx < bytes.len() && bytes[idx] == b'`' {
                idx += 1;
            }
            let run = idx - start;
            if code_ticks == 0 {
                code_ticks = run;
            } else if code_ticks == run {
                code_ticks = 0;
            }
            cur.push_str(&inner[start..idx]);
            continue;
        }
        if bytes[idx] == b'|' && code_ticks == 0 {
            count += 1;
            if !on_cell(cur.trim()) {
                return count;
            }
            cur.clear();
            idx += 1;
            continue;
        }
        let ch = inner[idx..].chars().next().expect("valid utf8 boundary");
        cur.push(ch);
        idx += ch.len_utf8();
    }
    count += 1;
    on_cell(cur.trim());
    count
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    for_each_table_cell(line, |cell| {
        cells.push(cell.to_owned());
        true
    });
    cells
}

pub(crate) fn scan_gfm_table_metrics(
    raw: &str,
    est_lines: impl Fn(&str, f32, f32) -> usize,
) -> Option<(usize, usize, f32)> {
    let mut lines = raw
        .lines()
        .map(str::trim_end)
        .map(strip_blockquote_prefix)
        .filter(|l| !l.trim().is_empty());
    let header_line = lines.next()?;
    let delim_line = lines.next()?;

    let header_cols = for_each_table_cell(header_line, |_| true);
    let mut delim_valid = true;
    let delim_cols = for_each_table_cell(delim_line, |cell| {
        if parse_alignment_cell(cell).is_none() {
            delim_valid = false;
            false
        } else {
            true
        }
    });
    if !delim_valid || header_cols == 0 || delim_cols == 0 {
        return None;
    }

    let cols = header_cols.max(delim_cols).max(1);
    let col_w = ((760.0 - 2.0 - cols.saturating_sub(1) as f32) / cols as f32 - 24.0).max(48.0);
    let row_height_for_line = |line: &str| -> f32 {
        let mut max_lines = 1usize;
        for_each_table_cell(line, |cell| {
            max_lines = max_lines.max(est_lines(cell, 13.5, col_w));
            true
        });
        (max_lines as f32 * 21.0 + 16.0).max(37.0)
    };

    let mut total_rows_h = row_height_for_line(header_line);
    let mut data_rows = 0usize;
    for line in lines {
        data_rows += 1;
        total_rows_h += 1.0 + row_height_for_line(line);
    }
    Some((cols, data_rows, total_rows_h + 2.0))
}

fn parse_alignment_cell(cell: &str) -> Option<TableAlign> {
    let t = cell.trim();
    if t.is_empty() {
        return None;
    }
    let left = t.starts_with(':');
    let right = t.ends_with(':');
    let core = t
        .strip_prefix(':')
        .unwrap_or(t)
        .strip_suffix(':')
        .unwrap_or_else(|| t.strip_prefix(':').unwrap_or(t));
    if core.is_empty() || !core.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => TableAlign::Center,
        (true, false) => TableAlign::Left,
        (false, true) => TableAlign::Right,
        (false, false) => TableAlign::None,
    })
}

pub(crate) fn parse_gfm_table(raw: &str) -> Option<TableEditState> {
    let lines: Vec<&str> = raw
        .lines()
        .map(str::trim_end)
        .map(strip_blockquote_prefix)
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.len() < 2 {
        return None;
    }

    let header_raw = split_table_row(lines[0]);
    let delim_raw = split_table_row(lines[1]);
    if header_raw.is_empty() || delim_raw.is_empty() {
        return None;
    }
    let mut alignments: Vec<TableAlign> = delim_raw
        .iter()
        .map(|cell| parse_alignment_cell(cell))
        .collect::<Option<Vec<_>>>()?;

    let cols = header_raw.len().max(alignments.len()).max(1);
    alignments.resize(cols, TableAlign::None);

    let mut headers = Vec::with_capacity(cols);
    for col_idx in 0..cols {
        let text = header_raw.get(col_idx).map_or("", String::as_str);
        headers.push(new_cell_edit(text, false));
    }

    let mut rows = Vec::with_capacity(lines.len().saturating_sub(2));
    for line in &lines[2..] {
        let row_raw = split_table_row(line);
        let mut cells = Vec::with_capacity(cols);
        for col_idx in 0..cols {
            let text = row_raw.get(col_idx).map_or("", String::as_str);
            cells.push(new_cell_edit(text, false));
        }
        rows.push(cells);
    }

    Some(TableEditState {
        alignments,
        headers,
        rows,
        active_cell: (0, 0),
        cached_metrics: std::cell::RefCell::new(None),
    })
}

fn escape_table_cell(raw: &str) -> String {
    let single_line = raw.replace("\r\n", "<br>").replace('\n', "<br>");
    let trimmed = single_line.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_bs = false;
    for ch in trimmed.chars() {
        if ch == '|' && !prev_bs {
            out.push_str("\\|");
            prev_bs = false;
        } else {
            prev_bs = ch == '\\' && !prev_bs;
            out.push(ch);
        }
    }
    out
}

fn format_table_row(cells: &[TextEdit]) -> String {
    let mut line = String::from("|");
    for cell in cells {
        let md = serialize_inline_markdown(cell);
        let escaped = escape_table_cell(&md);
        if escaped.is_empty() {
            line.push_str("  |");
        } else {
            line.push(' ');
            line.push_str(&escaped);
            line.push_str(" |");
        }
    }
    line
}

pub(crate) fn serialize_table_slice(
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

    let mut lines = Vec::with_capacity((r1 - r0 + 1) + 1);
    let row_cells = |r: usize| -> Vec<TextEdit> {
        (c0..=c1)
            .filter_map(|c| table.cell(r, c).cloned())
            .collect()
    };
    lines.push(format_table_row(&row_cells(r0)));
    let mut sep = String::from("|");
    for c in c0..=c1 {
        let align = table.alignments.get(c).copied().unwrap_or(TableAlign::None);
        sep.push_str(align.separator());
        sep.push('|');
    }
    lines.push(sep);
    for r in (r0 + 1)..=r1 {
        lines.push(format_table_row(&row_cells(r)));
    }
    lines.join("\n")
}

pub(crate) fn serialize_gfm_table(table: &TableEditState) -> String {
    let mut lines = Vec::with_capacity(2 + table.rows.len());
    lines.push(format_table_row(&table.headers));
    let mut sep = String::from("|");
    for align in &table.alignments {
        sep.push_str(align.separator());
        sep.push('|');
    }
    lines.push(sep);
    for row_cells in &table.rows {
        lines.push(format_table_row(row_cells));
    }
    lines.join("\n")
}

impl TableEditState {
    pub(crate) fn default_new(lang: Language) -> Self {
        Self {
            alignments: vec![TableAlign::Left, TableAlign::Left],
            headers: vec![
                new_cell_edit(&table_column_header(lang, 1), true),
                new_cell_edit(&table_column_header(lang, 2), false),
            ],
            rows: vec![vec![new_cell_edit("", false), new_cell_edit("", false)]],
            active_cell: (0, 0),
            cached_metrics: std::cell::RefCell::new(None),
        }
    }

    pub(crate) fn col_count(&self) -> usize {
        self.headers.len().max(1)
    }

    pub(crate) fn total_rows(&self) -> usize {
        1 + self.rows.len()
    }

    pub(crate) fn cell(&self, r: usize, c: usize) -> Option<&TextEdit> {
        if r == 0 {
            self.headers.get(c)
        } else {
            self.rows.get(r - 1).and_then(|row| row.get(c))
        }
    }

    pub(crate) fn cell_mut(&mut self, r: usize, c: usize) -> Option<&mut TextEdit> {
        if r == 0 {
            self.headers.get_mut(c)
        } else {
            self.rows.get_mut(r - 1).and_then(|row| row.get_mut(c))
        }
    }

    pub(crate) fn clear_focus(&mut self) {
        for cell in &mut self.headers {
            cell.focused = false;
        }
        for row_cells in &mut self.rows {
            for cell in row_cells {
                cell.focused = false;
            }
        }
    }

    pub(crate) fn focus_cell_at(
        &mut self,
        block_id: u64,
        r: usize,
        c: usize,
        caret: usize,
    ) -> String {
        let row_idx = r.min(self.total_rows() - 1);
        let col_idx = c.min(self.col_count() - 1);
        self.clear_focus();
        if let Some(target) = self.cell_mut(row_idx, col_idx) {
            let clamped = target
                .text
                .floor_char_boundary(caret.min(target.text.len()));
            target.set_caret(clamped);
            target.focused = true;
        }
        self.active_cell = (row_idx, col_idx);
        cell_key(block_id, row_idx, col_idx)
    }

    pub(crate) fn focus_cell(&mut self, block_id: u64, r: usize, c: usize) -> String {
        self.focus_cell_at(block_id, r, c, usize::MAX)
    }

    pub(crate) fn insert_row_below(&mut self, block_id: u64) -> String {
        let cols = self.col_count();
        let insert_idx = if self.active_cell.0 == 0 {
            0
        } else {
            self.active_cell.0.min(self.rows.len())
        };
        let blank: Vec<TextEdit> = (0..cols).map(|_| new_cell_edit("", false)).collect();
        self.rows.insert(insert_idx, blank);
        self.focus_cell(block_id, insert_idx + 1, self.active_cell.1)
    }

    pub(crate) fn delete_active_row(&mut self, block_id: u64) -> Option<String> {
        let (r, c) = self.active_cell;
        if r == 0 || r > self.rows.len() {
            return None;
        }
        self.rows.remove(r - 1);
        let next_r = r.min(self.rows.len());
        Some(self.focus_cell(block_id, next_r, c))
    }

    pub(crate) fn insert_col_right(&mut self, block_id: u64, lang: Language) -> String {
        let insert_c = (self.active_cell.1 + 1).min(self.col_count());
        self.alignments.insert(insert_c, TableAlign::Left);
        self.headers.insert(
            insert_c,
            new_cell_edit(&table_column_header(lang, self.col_count() + 1), false),
        );
        for row_cells in &mut self.rows {
            row_cells.insert(insert_c, new_cell_edit("", false));
        }
        self.focus_cell(block_id, self.active_cell.0, insert_c)
    }

    pub(crate) fn delete_active_col(&mut self, block_id: u64) -> Option<String> {
        if self.col_count() <= 1 {
            return None;
        }
        let (r, c) = self.active_cell;
        let remove_c = c.min(self.col_count() - 1);
        self.alignments.remove(remove_c);
        self.headers.remove(remove_c);
        for row_cells in &mut self.rows {
            if remove_c < row_cells.len() {
                row_cells.remove(remove_c);
            }
        }
        let next_c = remove_c.min(self.col_count() - 1);
        Some(self.focus_cell(block_id, r, next_c))
    }

    pub(crate) fn cycle_active_col_align(&mut self) {
        let col_idx = self.active_cell.1;
        if let Some(align) = self.alignments.get_mut(col_idx) {
            *align = align.next();
        }
    }

    pub(crate) fn move_next_cell(&mut self, block_id: u64) -> String {
        let cols = self.col_count();
        let (r, c) = self.active_cell;
        if c + 1 < cols {
            self.focus_cell(block_id, r, c + 1)
        } else if r + 1 < self.total_rows() {
            self.focus_cell(block_id, r + 1, 0)
        } else {
            let blank: Vec<TextEdit> = (0..cols).map(|_| new_cell_edit("", false)).collect();
            self.rows.push(blank);
            self.focus_cell(block_id, r + 1, 0)
        }
    }

    pub(crate) fn move_prev_cell(&mut self, block_id: u64) -> String {
        let cols = self.col_count();
        let (r, c) = self.active_cell;
        if c > 0 {
            self.focus_cell(block_id, r, c - 1)
        } else if r > 0 {
            self.focus_cell(block_id, r - 1, cols - 1)
        } else {
            self.focus_cell(block_id, 0, 0)
        }
    }

    pub(crate) fn move_down_cell(&mut self, block_id: u64) -> String {
        let cols = self.col_count();
        let (r, c) = self.active_cell;
        if r + 1 < self.total_rows() {
            self.focus_cell(block_id, r + 1, c)
        } else {
            let blank: Vec<TextEdit> = (0..cols).map(|_| new_cell_edit("", false)).collect();
            self.rows.push(blank);
            self.focus_cell(block_id, r + 1, c)
        }
    }
}

fn find_table_mut(blocks: &mut BlockStore, block_id: u64) -> Option<&mut TableEditState> {
    match blocks.materialize_by_id_mut(block_id)? {
        EditorBlock::Table { table, .. } => Some(table.as_mut()),
        _ => None,
    }
}

fn table_toolbar_button(
    key: &'static str,
    label: &'static str,
    enabled: bool,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let c = &k.c;
    let fill = k.alpha(c.text_base, if k.dark { 0.07 } else { 0.045 });
    let ink = if enabled { c.text_base } else { c.text_faint };
    let mut btn = row()
        .key(key)
        .role("button")
        .label(label)
        .h(24.0)
        .px(8.0)
        .center()
        .radius(5.0)
        .fill(fill)
        .child(
            text(label)
                .font(TextStyle::new(11.5, 500.0).lh(14.0))
                .color(ink)
                .a11y_hidden(),
        );
    if enabled {
        btn = btn
            .hover(c.hover)
            .press(c.pressed)
            .cursor(Cursor::Pointer)
            .on_press(on_press);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
fn table_cell_widget(
    block_id: u64,
    r: usize,
    c_idx: usize,
    cell: &TextEdit,
    is_header: bool,
    is_active: bool,
    col_align: Align,
    rich_style: RichStyle,
    find_ranges: &[(usize, usize, bool)],
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let style = cell_text_style(is_header, k);
    let hls = highlights_for_ranges(find_ranges, &cell.text, k);
    if !is_active {
        let mut display = if cell.is_plain() {
            text(cell.text.clone())
                .font(style)
                .color(c.text_base)
                .w_full()
                .wrap()
                .wrap_anywhere()
                .align(col_align)
                .pixel_snap(false)
        } else {
            let (spans, strikes, _, _) = cell.rich_display_specs(style, rich_style);
            let mut el = rich(cell.text.clone(), spans)
                .font(style)
                .color(c.text_base)
                .rich_style(rich_style)
                .w_full()
                .wrap_anywhere()
                .align(col_align)
                .pixel_snap(false);
            if !strikes.is_empty() {
                el = el.strikes(
                    strikes
                        .into_iter()
                        .map(|(s, e, clr)| (s as usize, e as usize, clr)),
                );
            }
            el
        };
        if !hls.is_empty() {
            display = display.text_highlights(hls);
        }
        return col()
            .key(cell_key(block_id, r, c_idx))
            .label(table_cell_label(lang, r + 1, c_idx + 1))
            .w_full()
            .min_h(21.0)
            .justify_center()
            .cursor(Cursor::Text)
            .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                if d.phase != Phase::Down || d.touch() {
                    return;
                }
                let (sans, mono) = s.appearance.font_families();
                let shift = tx.mods().shift;
                let Some(doc) = s.active_document_mut() else {
                    return;
                };
                let caret = doc
                    .blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table.cell(r, c_idx).map(|cell| {
                            crate::hit_test_rich_edit(
                                cell, style, rich_style, col_align, true, &sans, &mono, d.w, d.h,
                                d.start_x, d.start_y,
                            )
                        }),
                        _ => None,
                    })
                    .flatten()
                    .unwrap_or(0);

                if shift {
                    if let Some(crate::selection::PreviewSelection::TableCells(cell_sel)) =
                        doc.selection
                        && cell_sel.block_id == block_id
                    {
                        doc.selection = Some(crate::selection::PreviewSelection::TableCells(
                            crate::selection::TableCellSelection {
                                block_id,
                                anchor: cell_sel.anchor,
                                focus: (r, c_idx),
                            },
                        ));
                        doc.selection_drag = None;
                        doc.clear_editor_focus();
                        tx.blur();
                        return;
                    }
                    if doc.focused_block == Some(block_id)
                        && let Some(anchor_cell) = doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| match b {
                                EditorBlock::Table { table, .. } => Some(table.active_cell),
                                _ => None,
                            })
                            .flatten()
                        && anchor_cell != (r, c_idx)
                    {
                        doc.selection = Some(crate::selection::PreviewSelection::TableCells(
                            crate::selection::TableCellSelection {
                                block_id,
                                anchor: anchor_cell,
                                focus: (r, c_idx),
                            },
                        ));
                        doc.selection_drag = None;
                        doc.clear_editor_focus();
                        tx.blur();
                        return;
                    }
                    if let Some(anchor) = doc.shift_anchor()
                        && anchor.block_id != block_id
                    {
                        doc.selection = Some(crate::selection::PreviewSelection::Blocks(
                            crate::selection::MultiBlockSelection {
                                anchor,
                                focus: crate::selection::DocPoint {
                                    block_id,
                                    offset: 1,
                                },
                            },
                        ));
                        doc.selection_drag = None;
                        doc.clear_editor_focus();
                        tx.blur();
                        return;
                    }
                }

                let start_window = doc.table_cell_window_rect(block_id, r, c_idx).map_or(
                    [d.start_x, d.start_y],
                    |rect| {
                        [
                            rect[0] + CELL_PAD_X + d.start_x,
                            rect[1] + CELL_PAD_Y + d.start_y,
                        ]
                    },
                );
                doc.selection = None;
                doc.clear_editor_focus();
                doc.focused_block = Some(block_id);
                if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                    table.focus_cell_at(block_id, r, c_idx, caret);
                }
                doc.selection_drag = Some(crate::selection::SelectionDrag::TableCell {
                    block_id,
                    anchor_cell: (r, c_idx),
                    anchor_offset: caret,
                    start_window,
                    crossed_cell: false,
                });
                doc.bump_block_rev(block_id);
                tx.focus(cell_key(block_id, r, c_idx), false);
            })
            .child(display);
    }
    let mut field = text_input(cell, style)
        .key(cell_key(block_id, r, c_idx))
        .label(table_cell_label(lang, r + 1, c_idx + 1))
        .w_full()
        .wrap_anywhere()
        .align(col_align)
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .rich_style(rich_style)
        .pixel_snap(false);
    if !hls.is_empty() {
        field = field.text_highlights(hls);
    }
    field
        .on_edit(move |s: &mut State| {
            let doc = s
                .active_document_mut()
                .expect("table edit requires an open document");
            doc.ensure_edit_snapshot(block_id, Some((r, c_idx)));
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id)
                && ((r == 0 && c_idx < table.headers.len())
                    || (r > 0 && r - 1 < table.rows.len() && c_idx < table.rows[r - 1].len()))
            {
                return if r == 0 {
                    &mut table.headers[c_idx]
                } else {
                    &mut table.rows[r - 1][c_idx]
                };
            }
            &mut doc.fallback_edit
        })
        .on_focus_change(move |s: &mut State, focused, _| {
            if let Some(doc) = s.active_document_mut() {
                if focused {
                    doc.focused_block = Some(block_id);
                    doc.active_code_block = None;
                    doc.block_menu = None;
                    if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                        table.active_cell = (r, c_idx);
                    }
                    doc.bump_block_rev(block_id);
                } else if doc.link_popover.is_none() {
                    doc.format_block_picker = false;
                }
            }
        })
        .on_input_selection(|_: &mut State, _| {})
        .on_input_copy(move |s: &mut State, _, _| {
            let doc = s.active_document()?;
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => {
                        let cell = table.cell(r, c_idx)?;
                        crate::selection::rich_selection_clipboard(cell, cell.anchor, cell.focus)
                    }
                    _ => None,
                })
                .flatten()
        })
        .on_input_change(move |s: &mut State, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.bump_block_rev(block_id);
                doc.refresh_single_block_metadata(block_id);
                doc.mark_blocks_modified();
                doc.commit_edit_snapshot(block_id, Some((r, c_idx)), true);
            }
        })
        .on_input_paste(move |s: &mut State, content, _| {
            let lang = s.appearance.language;
            let doc_path = s
                .active_document()
                .and_then(|d| d.path().map(ToOwned::to_owned));
            let Some(doc) = s.active_document_mut() else {
                return false;
            };
            doc.ensure_edit_snapshot(block_id, Some((r, c_idx)));
            let outcome = {
                let Some(table) = find_table_mut(&mut doc.blocks, block_id) else {
                    return false;
                };
                let Some(edit) = table.cell_mut(r, c_idx) else {
                    return false;
                };
                handle_smart_paste(edit, content, doc_path.as_deref(), lang)
            };
            match outcome {
                SmartPasteOutcome::NotHandled => false,
                SmartPasteOutcome::Applied => {
                    doc.bump_block_rev(block_id);
                    doc.refresh_single_block_metadata(block_id);
                    doc.mark_blocks_modified();
                    doc.commit_edit_snapshot(block_id, Some((r, c_idx)), false);
                    s.error = None;
                    true
                }
                SmartPasteOutcome::Error(msg) => {
                    s.error = Some(msg);
                    true
                }
            }
        })
        .on_input_key(move |s: &mut State, ev, tx| {
            let Some(doc) = s.active_document_mut() else {
                return false;
            };
            let Some(idx) = doc.blocks.position_by_id(block_id) else {
                return false;
            };

            if ev.mods.cmd
                && !ev.mods.alt
                && !ev.mods.shift
                && crate::format::command_char(&ev.key) == Some('a')
            {
                let info = doc
                    .blocks
                    .with_block(idx, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table.cell(r, c_idx).map(|cell| {
                            (
                                cell.range() == (0, cell.text.len()),
                                table.total_rows().saturating_sub(1),
                                table.col_count().saturating_sub(1),
                            )
                        }),
                        _ => None,
                    })
                    .flatten();
                if let Some((all_in_cell, last_r, last_c)) = info
                    && all_in_cell
                {
                    doc.clear_editor_focus();
                    doc.selection_drag = None;
                    doc.selection = Some(crate::selection::PreviewSelection::TableCells(
                        crate::selection::TableCellSelection {
                            block_id,
                            anchor: (0, 0),
                            focus: (last_r, last_c),
                        },
                    ));
                    tx.blur();
                    return true;
                }
            }

            if ev.mods.shift
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && matches!(ev.key, Key::Down | Key::Up)
            {
                let info = doc
                    .blocks
                    .with_block(idx, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table
                            .cell(r, c_idx)
                            .map(|cell| (cell.focus, cell.text.len(), table.total_rows())),
                        _ => None,
                    })
                    .flatten();
                if let Some((focus_off, len, total_rows)) = info {
                    if ev.key == Key::Up
                        && r == 0
                        && focus_off == 0
                        && idx > 0
                        && let Some(prev_id) = doc.blocks.id_at(idx - 1)
                    {
                        doc.clear_editor_focus();
                        doc.selection_drag = None;
                        doc.selection = Some(crate::selection::PreviewSelection::Blocks(
                            crate::selection::MultiBlockSelection {
                                anchor: crate::selection::DocPoint {
                                    block_id,
                                    offset: 1,
                                },
                                focus: crate::selection::DocPoint {
                                    block_id: prev_id,
                                    offset: 0,
                                },
                            },
                        ));
                        tx.blur();
                        return true;
                    }
                    if ev.key == Key::Down
                        && r + 1 == total_rows
                        && focus_off == len
                        && idx + 1 < doc.blocks.len()
                        && let Some(next_id) = doc.blocks.id_at(idx + 1)
                    {
                        let next_len = doc
                            .blocks
                            .with_block(idx + 1, doc.focused_block, |b| {
                                b.rich_edit().map_or(1, |e| e.text.len())
                            })
                            .unwrap_or(1);
                        doc.clear_editor_focus();
                        doc.selection_drag = None;
                        doc.selection = Some(crate::selection::PreviewSelection::Blocks(
                            crate::selection::MultiBlockSelection {
                                anchor: crate::selection::DocPoint {
                                    block_id,
                                    offset: 1,
                                },
                                focus: crate::selection::DocPoint {
                                    block_id: next_id,
                                    offset: next_len,
                                },
                            },
                        ));
                        tx.blur();
                        return true;
                    }
                }
            }

            if ev.key == Key::Tab && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt {
                let snap = doc.snapshot_block_for_history(block_id);
                let res = find_table_mut(&mut doc.blocks, block_id).map(|table| {
                    let before_rows = table.rows.len();
                    let key = if ev.mods.shift {
                        table.move_prev_cell(block_id)
                    } else {
                        table.move_next_cell(block_id)
                    };
                    (key, table.rows.len() != before_rows)
                });
                if let Some((key, added_row)) = res {
                    doc.bump_block_rev(block_id);
                    if added_row {
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                    }
                    tx.focus(key, false);
                    return true;
                }
            }
            if ev.key == Key::Escape {
                if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                    table.clear_focus();
                }
                doc.focused_block = None;
                doc.link_popover = None;
                doc.bump_block_rev(block_id);
                tx.blur();
                return true;
            }
            if let Some(fmt) = format_shortcut_for_key(ev) {
                if matches!(fmt, crate::format::InlineFormat::Link) {
                    doc.open_link_popover(block_id, Some((r, c_idx)), tx);
                    return true;
                }
                let snap = doc.snapshot_block_for_history(block_id);
                let applied = find_table_mut(&mut doc.blocks, block_id)
                    .and_then(|t| t.cell_mut(r, c_idx))
                    .is_some_and(|cell| apply_rich_format(cell, fmt));
                if applied {
                    doc.bump_block_rev(block_id);
                    doc.refresh_single_block_metadata(block_id);
                    doc.mark_blocks_modified();
                    doc.record_block_history(snap, false);
                    return true;
                }
            }
            false
        })
        .on_submit(move |s: &mut State, tx| {
            let Some(doc) = s.active_document_mut() else {
                return;
            };
            let snap = doc.snapshot_block_for_history(block_id);
            let res = find_table_mut(&mut doc.blocks, block_id).map(|table| {
                let before_rows = table.rows.len();
                let key = table.move_down_cell(block_id);
                (key, table.rows.len() != before_rows)
            });
            if let Some((key, added_row)) = res {
                doc.bump_block_rev(block_id);
                if added_row {
                    doc.refresh_block_metadata();
                    doc.mark_blocks_modified();
                    doc.record_block_history(snap, false);
                }
                tx.focus(key, false);
            }
        })
}

pub(crate) type CellFindRange = (usize, usize, bool);
pub(crate) type TableCellFindRanges = HashMap<(usize, usize), Vec<CellFindRange>>;

pub(crate) fn group_table_find_ranges(
    find_ranges: &[(usize, usize, usize, usize, bool)],
) -> TableCellFindRanges {
    if find_ranges.is_empty() {
        return HashMap::new();
    }
    let mut grouped: TableCellFindRanges = HashMap::with_capacity(find_ranges.len());
    for &(row, col, start, end, active) in find_ranges {
        grouped
            .entry((row, col))
            .or_default()
            .push((start, end, active));
    }
    grouped
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_table_block(
    doc_tab_id: u64,
    block_id: u64,
    block_rev: u64,
    table: &TableEditState,
    rich_style: RichStyle,
    focused_in_table: bool,
    table_sel: crate::selection::TableVisualSelection,
    find_ranges: &[(usize, usize, usize, usize, bool)],
    prose_w: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.085 });
    let header_bg = k.alpha(c.text_base, if k.dark { 0.06 } else { 0.035 });
    let active_bg = k.alpha(c.border_focus, if k.dark { 0.12 } else { 0.065 });
    let sel_bg = k.alpha(c.border_focus, if k.dark { 0.26 } else { 0.17 });
    let whole_selected = table_sel == crate::selection::TableVisualSelection::WholeBlock;
    let outer_border = if whole_selected {
        k.alpha(c.border_focus, if k.dark { 0.65 } else { 0.55 })
    } else {
        hairline
    };
    let outer_fill = if whole_selected {
        k.alpha(c.border_focus, if k.dark { 0.10 } else { 0.05 })
    } else {
        c.bg_base
    };

    let cols = table.col_count();
    let avail_w = (prose_w.min(760.0) - 2.0 * TABLE_BORDER).max(160.0);
    let dividers_w = cols.saturating_sub(1) as f32 * DIVIDER_W;
    let avail_cells_w = (avail_w - dividers_w).max(MIN_COL_WIDTH);
    let col_widths = measure_table_columns(
        table,
        block_rev,
        rich_style,
        avail_cells_w,
        focused_in_table,
        k,
    );
    let grid_w = (col_widths.iter().sum::<f32>() + dividers_w).max(avail_w);
    let overflows_x = grid_w > avail_w + 0.5;

    let cell_is_selected = |r: usize, c_idx: usize| -> bool {
        match table_sel {
            crate::selection::TableVisualSelection::None => false,
            crate::selection::TableVisualSelection::WholeBlock => true,
            crate::selection::TableVisualSelection::CellRange {
                min_r,
                max_r,
                min_c,
                max_c,
            } => r >= min_r && r <= max_r && c_idx >= min_c && c_idx <= max_c,
        }
    };

    let cell_ranges = group_table_find_ranges(find_ranges);

    let render_cell_wrap = |r: usize, c_idx: usize, cell: &TextEdit, is_header: bool| -> El {
        let is_active = focused_in_table && table.active_cell == (r, c_idx);
        let col_align = table
            .alignments
            .get(c_idx)
            .copied()
            .unwrap_or(TableAlign::None)
            .to_rune_align();
        let fill = if cell_is_selected(r, c_idx) {
            sel_bg
        } else if is_active {
            active_bg
        } else {
            rune::Color::TRANSPARENT
        };
        let cell_find_ranges = cell_ranges.get(&(r, c_idx)).map_or(&[][..], Vec::as_slice);
        col()
            .key(format!("table-{block_id}-wrap-{r}-{c_idx}"))
            .w(col_widths[c_idx])
            .px(CELL_PAD_X)
            .py(CELL_PAD_Y)
            .justify_center()
            .clip_soft(0.0)
            .fill(fill)
            .on_layout_tx(move |s: &mut State, rect, tx| {
                if s.active_tab().id != doc_tab_id {
                    tx.live_only();
                    return;
                }
                if let Some(doc) = s.active_document_mut() {
                    doc.table_cell_doc_rects.insert(
                        (block_id, r, c_idx),
                        [rect[0], rect[1] - doc.canvas_y, rect[2], rect[3]],
                    );
                }
                tx.live_only();
            })
            .child(table_cell_widget(
                block_id,
                r,
                c_idx,
                cell,
                is_header,
                is_active,
                col_align,
                rich_style,
                cell_find_ranges,
                lang,
                k,
            ))
    };

    let mut grid = col().key(format!("table-grid-{block_id}")).w(grid_w);

    let mut header_row = row().w(grid_w).items_stretch().fill(header_bg);
    for (c_idx, cell) in table.headers.iter().enumerate() {
        header_row = header_row.child(render_cell_wrap(0, c_idx, cell, true));
        if c_idx + 1 < cols {
            header_row = header_row.child(el().w(DIVIDER_W).fill(hairline));
        }
    }
    grid = grid.child(header_row);

    for (body_idx, row_cells) in table.rows.iter().enumerate() {
        let r = body_idx + 1;
        grid = grid.child(el().w(grid_w).h(1.0).fill(hairline));
        let mut data_row = row().w(grid_w).items_stretch();
        for (c_idx, cell) in row_cells.iter().enumerate() {
            data_row = data_row.child(render_cell_wrap(r, c_idx, cell, false));
            if c_idx + 1 < cols {
                data_row = data_row.child(el().w(DIVIDER_W).fill(hairline));
            }
        }
        grid = grid.child(data_row);
    }

    if overflows_x {
        grid = grid
            .child(el().w(grid_w).h(1.0).fill(hairline))
            .child(el().w(grid_w).h(SCROLLBAR_TRAY_H).fill(header_bg));
    }

    let scroll_area = if overflows_x {
        let scroll_grid = col()
            .key(format!("table-scroll-{block_id}"))
            .w_full()
            .scroll_x()
            .child(grid);
        ScrollBar::scroll_bar_styled(scroll_grid, subtle_scrollbar_style(k).horizontal())
    } else {
        col()
            .key(format!("table-scroll-{block_id}"))
            .w_full()
            .child(grid)
    };

    col()
        .key(format!("rich-table-{block_id}"))
        .w_full()
        .max_w(760.0)
        .self_center()
        .radius(8.0)
        .fill(outer_fill)
        .border(TABLE_BORDER, outer_border)
        .clip_rounded(8.0)
        .child(scroll_area)
}

pub(crate) fn table_toolbar_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    if doc.mode != DocumentMode::Preview || doc.link_popover.is_some() {
        return;
    }
    let Some(focused_id) = doc.focused_block else {
        return;
    };
    let lang = s.appearance.language;
    let Some(Some((block_id, can_del_row, can_del_col, align_label, copied))) = doc
        .blocks
        .with_block_by_id(focused_id, doc.focused_block, |b| {
            let EditorBlock::Table { id, table } = b else {
                return None;
            };
            let (ar, ac) = table.active_cell;
            if table.cell(ar, ac).and_then(selection_range).is_some() {
                return None;
            }
            let can_del_row = table.active_cell.0 > 0;
            let can_del_col = table.col_count() > 1;
            let align_label = table
                .alignments
                .get(table.active_cell.1)
                .copied()
                .unwrap_or(TableAlign::None)
                .label(lang);
            let copied = doc.copied_block == Some(*id);
            Some((*id, can_del_row, can_del_col, align_label, copied))
        })
    else {
        return;
    };

    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });

    let bar = row()
        .key("table-toolbar")
        .padding(4.0)
        .gap(4.0)
        .center_y()
        .child(table_toolbar_button(
            "table-add-row",
            t.add_row,
            true,
            k,
            move |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    let snap = doc.snapshot_block_for_history(block_id);
                    let next = find_table_mut(&mut doc.blocks, block_id)
                        .map(|t| t.insert_row_below(block_id));
                    if let Some(key) = next {
                        doc.bump_block_rev(block_id);
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        tx.focus(key, false);
                    }
                }
            },
        ))
        .child(table_toolbar_button(
            "table-add-col",
            t.add_col,
            true,
            k,
            move |s, tx| {
                let lang = s.appearance.language;
                if let Some(doc) = s.active_document_mut() {
                    let snap = doc.snapshot_block_for_history(block_id);
                    let next = find_table_mut(&mut doc.blocks, block_id)
                        .map(|t| t.insert_col_right(block_id, lang));
                    if let Some(key) = next {
                        doc.bump_block_rev(block_id);
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        tx.focus(key, false);
                    }
                }
            },
        ))
        .child(table_toolbar_button(
            "table-del-row",
            t.del_row,
            can_del_row,
            k,
            move |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    let snap = doc.snapshot_block_for_history(block_id);
                    let next = find_table_mut(&mut doc.blocks, block_id)
                        .and_then(|t| t.delete_active_row(block_id));
                    if let Some(key) = next {
                        doc.bump_block_rev(block_id);
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        tx.focus(key, false);
                    }
                }
            },
        ))
        .child(table_toolbar_button(
            "table-del-col",
            t.del_col,
            can_del_col,
            k,
            move |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    let snap = doc.snapshot_block_for_history(block_id);
                    let next = find_table_mut(&mut doc.blocks, block_id)
                        .and_then(|t| t.delete_active_col(block_id));
                    if let Some(key) = next {
                        doc.bump_block_rev(block_id);
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        tx.focus(key, false);
                    }
                }
            },
        ))
        .child(table_toolbar_button(
            "table-align-col",
            align_label,
            true,
            k,
            move |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    let snap = doc.snapshot_block_for_history(block_id);
                    let refocus = find_table_mut(&mut doc.blocks, block_id).map(|t| {
                        t.cycle_active_col_align();
                        t.focus_cell(block_id, t.active_cell.0, t.active_cell.1)
                    });
                    if let Some(key) = refocus {
                        doc.bump_block_rev(block_id);
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        tx.focus(key, false);
                    }
                }
            },
        ))
        .child(table_toolbar_button(
            "table-copy",
            if copied { t.copied } else { t.copy },
            true,
            k,
            move |s, tx| {
                if let Some(doc) = s.active_document_mut() {
                    let clip = doc
                        .blocks
                        .with_block_by_id(block_id, doc.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => {
                                Some(crate::selection::table_slice_clipboard(
                                    table,
                                    0,
                                    table.total_rows() - 1,
                                    0,
                                    table.col_count() - 1,
                                ))
                            }
                            _ => None,
                        })
                        .flatten();
                    if let Some(clip) = clip {
                        tx.copy_rich(clip);
                        doc.copied_block = Some(block_id);
                    }
                }
            },
        ));

    let card = row()
        .radius(8.0)
        .fill(c.bg_base)
        .border(1.0, hairline)
        .child(bar);
    let anchored = k.elevate(card, &k.elevation.overlay).anchored_fit(
        format!("rich-table-{block_id}"),
        Side::Top,
        Align::End,
        6.0,
    );
    overlays.push(anchored);
}

#[cfg(test)]
mod tests {
    use rune::Mark;

    use super::*;

    #[test]
    fn parse_and_serialize_gfm_table_round_trips_rich_cells_losslessly() {
        let sample_table = concat!(
            "| 环境变量 | 默认值 | 适用范围 | 说明 |\n",
            "|:--|:--|:--|:--|\n",
            "| `APP_DATA_DIR` | `/var/lib/app` | Core | 数据根目录 |\n",
            "| `APP_RPC_PORT` | `1112` | RPC | RPC 监听端口 |",
        );
        let parsed = parse_gfm_table(sample_table).expect("valid GFM table");
        assert_eq!(parsed.col_count(), 4);
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.headers[0].text, "环境变量");
        assert_eq!(parsed.rows[0][0].text, "APP_DATA_DIR");
        assert!(parsed.rows[0][0].has_mark(&Mark::Code));
        assert_eq!(serialize_gfm_table(&parsed), sample_table);
    }

    #[test]
    fn split_and_serialize_protect_escaped_and_code_pipes() {
        let raw = "| 名称 | 表达式 | 对齐 |\n|:---|:---:|---:|\n| a\\|b | `x \\| y` | 100 |";
        let parsed = parse_gfm_table(raw).expect("valid pipe table");
        assert_eq!(
            parsed.alignments,
            vec![TableAlign::Left, TableAlign::Center, TableAlign::Right]
        );
        assert_eq!(parsed.rows[0][0].text, "a|b");
        assert_eq!(parsed.rows[0][1].text, "x | y");
        assert!(parsed.rows[0][1].has_mark(&Mark::Code));

        let out = serialize_gfm_table(&parsed);
        assert!(out.contains("a\\|b"));
        assert!(out.contains("`x \\| y`"));
        assert!(out.contains("|:--|:-:|--:|"));
    }

    #[test]
    fn row_col_edits_and_navigation_update_table_cleanly() {
        let mut table = TableEditState::default_new(Language::Zh);
        assert_eq!(table.col_count(), 2);
        assert_eq!(table.total_rows(), 2);

        assert!(table.delete_active_row(7).is_none());
        let next_key = table.move_down_cell(7);
        assert_eq!(next_key, "table-7-cell-1-0");

        let added = table.insert_row_below(7);
        assert_eq!(added, "table-7-cell-2-0");
        assert_eq!(table.total_rows(), 3);

        assert_eq!(table.move_down_cell(7), "table-7-cell-3-0");
        assert_eq!(table.total_rows(), 4);

        let col_added = table.insert_col_right(7, Language::Zh);
        assert_eq!(col_added, "table-7-cell-3-1");
        assert_eq!(table.col_count(), 3);
        assert!(table.delete_active_col(7).is_some());
        assert_eq!(table.col_count(), 2);
        assert!(table.delete_active_col(7).is_some());
        assert_eq!(table.col_count(), 1);
        assert!(table.delete_active_col(7).is_none());
    }

    #[test]
    fn compute_column_widths_handles_narrow_medium_and_wide_tables() {
        let narrow = compute_column_widths(&[120.0, 180.0], &[90.0, 120.0], 756.0);
        let narrow_sum: f32 = narrow.iter().sum();
        assert!((narrow_sum - 756.0).abs() < 0.01);
        assert!(narrow[1] > narrow[0]);

        let medium = compute_column_widths(&[280.0, 320.0, 400.0], &[200.0, 180.0, 220.0], 756.0);
        let medium_sum: f32 = medium.iter().sum();
        assert!((medium_sum - 756.0).abs() < 0.01);
        assert!(medium[0] >= 200.0 && medium[1] >= 180.0 && medium[2] >= 220.0);

        let wide = compute_column_widths(&[440.0, 260.0, 420.0], &[420.0, 220.0, 220.0], 756.0);
        assert_eq!(wide, vec![420.0, 220.0, 220.0]);
        assert!(wide.iter().sum::<f32>() > 756.0);
    }

    #[test]
    fn measure_table_columns_caches_and_invalidates_by_block_rev() {
        let mut table =
            parse_gfm_table("| Short | Header |\n|:--|:--|\n| a | b |\n").expect("valid GFM table");
        let k = crate::kit(false);
        let rich = RichStyle::default();

        let w1 = measure_table_columns(&table, 1, rich, 600.0, false, &k);
        assert_eq!(
            table.cached_metrics.borrow().as_ref().map(|m| m.block_rev),
            Some(1)
        );
        let first_nat = table
            .cached_metrics
            .borrow()
            .as_ref()
            .unwrap()
            .natural
            .clone();

        // Mutate cell text without bumping block_rev: cache hit keeps previous metrics.
        table.rows[0][0] = new_cell_edit("much longer cell content that widens col zero", false);
        let w2 = measure_table_columns(&table, 1, rich, 600.0, false, &k);
        assert_eq!(w1, w2);
        assert_eq!(
            table.cached_metrics.borrow().as_ref().unwrap().natural,
            first_nat
        );

        // While editing (lock_columns = true), advancing block_rev still keeps column widths locked.
        let w_locked = measure_table_columns(&table, 2, rich, 600.0, true, &k);
        assert_eq!(w_locked, w1);

        // Short edit on col 1 that still fits within w1[1] does not squeeze col 0 after blur.
        let mut small_table = parse_gfm_table("| 项 | 值 |\n|:--|:--|\n| CPU | Cortex-A55 |\n")
            .expect("valid GFM table");
        let small_w1 = measure_table_columns(&small_table, 1, rich, 757.0, false, &k);
        small_table.rows[0][1] = new_cell_edit("Cortex-A55, ARMv8-A, 4 core", false);
        let small_w2 = measure_table_columns(&small_table, 2, rich, 757.0, false, &k);
        assert_eq!(small_w2, small_w1);

        // Advance block_rev when unlocked and content genuinely exceeds prior width: recomputes wider metrics.
        let w3 = measure_table_columns(&table, 3, rich, 600.0, false, &k);
        assert_eq!(
            table.cached_metrics.borrow().as_ref().map(|m| m.block_rev),
            Some(3)
        );
        let updated_nat = table
            .cached_metrics
            .borrow()
            .as_ref()
            .unwrap()
            .natural
            .clone();
        assert!(updated_nat[0] > first_nat[0]);
        assert!(w3[0] > w1[0]);
    }

    #[test]
    fn p0_table_pipes_double_backticks_br_and_quoted_table_parse_and_round_trip() {
        let double_ticks = "| 代码 | 说明 |\n|:--|:--|\n| ``a | b`` | ok |\n";
        let parsed_dt = parse_gfm_table(double_ticks).expect("double backtick table");
        assert_eq!(parsed_dt.col_count(), 2);
        assert_eq!(parsed_dt.rows[0][0].text, "a | b");
        assert!(parsed_dt.rows[0][0].has_mark(&Mark::Code));
        let serialized_dt = serialize_gfm_table(&parsed_dt);
        assert!(serialized_dt.contains("\\|"));
        let events: Vec<_> =
            pulldown_cmark::Parser::new_ext(&serialized_dt, crate::rich_md::markdown_options())
                .collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, pulldown_cmark::Event::Start(pulldown_cmark::Tag::Table(cols)) if cols.len() == 2)),
            "serialized table must remain 2 columns in pulldown_cmark: {serialized_dt:?}"
        );

        let std_escaped = "| Expr |\n|:--|\n| `a \\| b` |\n";
        let parsed_std = parse_gfm_table(std_escaped).expect("escaped code pipe");
        assert_eq!(parsed_std.rows[0][0].text, "a | b");

        let mut multiline = parse_gfm_table("| H |\n|:--|\n| foo |\n").unwrap();
        multiline.rows[0][0] = new_cell_edit("foo\nbar", false);
        let multiline_md = serialize_gfm_table(&multiline);
        assert!(multiline_md.contains("foo<br>bar"));
        let reparsed_ml = parse_gfm_table(&multiline_md).unwrap();
        assert_eq!(reparsed_ml.rows[0][0].text, "foo\nbar");

        let quoted = "> | A | B |\n> |:--|:--|\n> | 1 | 2 |\n";
        let parsed_q = parse_gfm_table(quoted).expect("quoted GFM table");
        assert_eq!(parsed_q.col_count(), 2);
        assert_eq!(parsed_q.rows[0][0].text, "1");
    }

    #[test]
    fn group_table_find_ranges_returns_exact_cell_slices_and_empty_for_non_matching() {
        assert!(group_table_find_ranges(&[]).is_empty());

        let find_ranges = vec![
            (0, 1, 0, 3, false),
            (0, 1, 7, 10, true),
            (2, 0, 2, 5, false),
        ];
        let grouped = group_table_find_ranges(&find_ranges);

        let header_c1 = grouped.get(&(0, 1)).map_or(&[][..], Vec::as_slice);
        assert_eq!(header_c1, &[(0, 3, false), (7, 10, true)]);

        let body_r2_c0 = grouped.get(&(2, 0)).map_or(&[][..], Vec::as_slice);
        assert_eq!(body_r2_c0, &[(2, 5, false)]);

        // Non-matching cells resolve to empty slices.
        assert_eq!(grouped.get(&(0, 0)).map_or(&[][..], Vec::as_slice), &[][..]);
        assert_eq!(grouped.get(&(1, 1)).map_or(&[][..], Vec::as_slice), &[][..]);
    }
}
