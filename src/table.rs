use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rune::{
    Align, Color, Cursor, Drag, El, Key, Orientation, RichStyle, Side, TextEdit, TextStyle, col,
    el, memo, rich, row, text, text_input,
};
use rune_kit::{Kit, ScrollBar, ScrollBarStyle};

use crate::doc_store::BlockStore;
use crate::find_replace::highlights_for_ranges;
use crate::format::{
    apply_auto_pair_backspace, apply_auto_pair_text, copy_rich_target,
    handle_rich_format_shortcut_with_state, handle_rich_target_paste, is_auto_pair_char,
    is_markdown_delimiter, selection_range, single_char_text,
};
use crate::i18n::{Language, strings, table_cell_label, table_column_header, table_label};
use crate::rich_md::{
    EditorBlock, apply_inline_input_rule, parse_inline_markdown, serialize_inline_markdown,
};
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
pub(crate) const TABLE_VIRTUALIZE_MIN_BODY_ROWS: usize = 40;
const TABLE_UNWINDOWED_SAMPLE_BODY_ROWS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    let (thumb, thumb_hover) = crate::ui::scrollbar_thumb_colors(k);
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
        size: k.text_size(13.5),
        weight: if is_header { 600.0 } else { 400.0 },
        line_height: k.text_size(21.0),
        ..k.ty.body
    }
}

#[cfg(test)]
std::thread_local! {
    static MEASURE_CELL_WIDTHS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RENDER_CELL_WRAP_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CACHED_METRICS_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TABLE_STATE_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ROW_LAYOUT_CALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COL_LAYOUT_CALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_table_clone_counters() {
    CACHED_METRICS_CLONES.with(|c| c.set(0));
    TABLE_STATE_CLONES.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn reset_table_layout_callback_counters() {
    ROW_LAYOUT_CALLBACKS.with(|c| c.set(0));
    COL_LAYOUT_CALLBACKS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn table_row_layout_callbacks() -> usize {
    ROW_LAYOUT_CALLBACKS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn table_col_layout_callbacks() -> usize {
    COL_LAYOUT_CALLBACKS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn table_cached_metrics_clones() -> usize {
    CACHED_METRICS_CLONES.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn table_state_clones() -> usize {
    TABLE_STATE_CLONES.with(std::cell::Cell::get)
}

fn measure_cell_widths(cell: &TextEdit, style: TextStyle, rich_style: RichStyle) -> (f32, f32) {
    #[cfg(test)]
    MEASURE_CELL_WIDTHS_CALLS.with(|c| c.set(c.get() + 1));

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

fn hash_color<H: Hasher>(color: Color, state: &mut H) {
    color.r.to_bits().hash(state);
    color.g.to_bits().hash(state);
    color.b.to_bits().hash(state);
    color.a.to_bits().hash(state);
}

fn hash_rich_style<H: Hasher>(rs: RichStyle, state: &mut H) {
    rs.code_fg.is_some().hash(state);
    if let Some(c) = rs.code_fg {
        hash_color(c, state);
    }
    hash_color(rs.code_bg, state);
    hash_color(rs.code_block_bg, state);
    hash_color(rs.link, state);
    hash_color(rs.quote_bar, state);
    rs.marker.is_some().hash(state);
    if let Some(c) = rs.marker {
        hash_color(c, state);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TableStyleFingerprint {
    head_style: TextStyle,
    body_style: TextStyle,
    rich_style: RichStyle,
    font_epoch: u64,
}

impl TableStyleFingerprint {
    fn hash_into<H: Hasher>(&self, state: &mut H) {
        self.head_style.hash(state);
        self.body_style.hash(state);
        hash_rich_style(self.rich_style, state);
        self.font_epoch.hash(state);
    }
}

fn recompute_column_metric(cell_widths: &[Vec<(f32, f32)>], col: usize, pad: f32) -> (f32, f32) {
    let mut nat_c = MIN_COL_WIDTH;
    let mut min_word_c = MIN_COL_WIDTH;
    for row_widths in cell_widths {
        if let Some(&(min_w, nat_w)) = row_widths.get(col) {
            nat_c = nat_c.max(nat_w + pad);
            min_word_c = min_word_c.max((min_w + pad).min(MAX_COL_MIN_WIDTH));
        }
    }
    let fit_c = min_word_c
        .max(nat_c.min(COMFORT_PROSE_MIN_WIDTH))
        .max(MIN_COL_WIDTH)
        .min(nat_c);
    (nat_c, fit_c)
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

fn required_measure_rows(
    table: &TableEditState,
    row_window: Option<(usize, usize)>,
    active_row: Option<usize>,
) -> (usize, usize, Option<usize>) {
    let total_rows = table.total_rows();
    if table.rows.len() <= TABLE_VIRTUALIZE_MIN_BODY_ROWS {
        return (1, total_rows, None);
    }
    let (start_r, end_r) = match row_window {
        Some((s, e)) => {
            let s = s.clamp(1, total_rows);
            let e = e.clamp(s, total_rows);
            (s, e)
        }
        None => (1, (1 + TABLE_UNWINDOWED_SAMPLE_BODY_ROWS).min(total_rows)),
    };
    let extra = active_row.filter(|&ar| ar > 0 && ar < total_rows && (ar < start_r || ar >= end_r));
    (start_r, end_r, extra)
}

fn has_unmeasured_rows(
    row_measured: &[bool],
    req_start: usize,
    req_end: usize,
    req_extra: Option<usize>,
) -> bool {
    if !row_measured.first().copied().unwrap_or(false) {
        return true;
    }
    if row_measured[req_start..req_end].iter().any(|&m| !m) {
        return true;
    }
    if let Some(ar) = req_extra
        && !row_measured.get(ar).copied().unwrap_or(false)
    {
        return true;
    }
    false
}

fn measure_row_into(
    table: &TableEditState,
    r: usize,
    cols: usize,
    head_style: TextStyle,
    body_style: TextStyle,
    rich_style: RichStyle,
    row_widths: &mut Vec<(f32, f32)>,
) {
    let cell_style = if r == 0 { head_style } else { body_style };
    row_widths.clear();
    row_widths.reserve(cols);
    for c in 0..cols {
        let measured = table.cell(r, c).map_or((0.0, 0.0), |cell| {
            measure_cell_widths(cell, cell_style, rich_style)
        });
        row_widths.push(measured);
    }
}

#[cfg(test)]
pub(crate) fn measure_table_columns(
    table: &TableEditState,
    block_rev: u64,
    rich_style: RichStyle,
    avail_cells_w: f32,
    lock_columns: bool,
    k: &Kit,
) -> Vec<f32> {
    measure_table_columns_for_window(
        table,
        block_rev,
        rich_style,
        avail_cells_w,
        lock_columns,
        None,
        None,
        k,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_table_columns_for_window(
    table: &TableEditState,
    block_rev: u64,
    rich_style: RichStyle,
    avail_cells_w: f32,
    lock_columns: bool,
    row_window: Option<(usize, usize)>,
    active_row: Option<usize>,
    k: &Kit,
) -> Vec<f32> {
    let cols = table.col_count();
    let total_rows = table.total_rows();
    let pad = 2.0 * CELL_PAD_X + CELL_TEXT_SLACK;
    let head_style = cell_text_style(true, k);
    let body_style = cell_text_style(false, k);
    let style = TableStyleFingerprint {
        head_style,
        body_style,
        rich_style,
        font_epoch: rune::text::font_epoch(),
    };
    let (req_start, req_end, req_extra) = required_measure_rows(table, row_window, active_row);

    let mut cached_columns_spliced = false;
    {
        let cached_guard = table.cached_metrics.borrow();
        if let Some(cached) = cached_guard.as_ref() {
            cached_columns_spliced = cached.columns_spliced;
            let snapshot_valid = table.snapshot_metrics_valid.get();
            if !cached.columns_spliced
                && !cached.rows_spliced
                && cached.natural.len() == cols
                && cached.fit.len() == cols
                && cached.measured_natural.len() == cols
                && cached.measured_fit.len() == cols
                && cached.cell_widths.len() == total_rows
                && cached.row_measured.len() == total_rows
                && cached.style == style
                && (lock_columns || table.dirty_cells.borrow().is_empty())
                && (lock_columns || cached.block_rev == block_rev || snapshot_valid)
                && !has_unmeasured_rows(&cached.row_measured, req_start, req_end, req_extra)
            {
                return compute_column_widths(&cached.natural, &cached.fit, avail_cells_w);
            }
        }
    }

    let should_drain_dirty = !lock_columns || cached_columns_spliced;
    let dirty: Vec<(usize, usize)> = if should_drain_dirty {
        table.dirty_cells.borrow_mut().drain(..).collect()
    } else {
        Vec::new()
    };

    {
        let mut cached_guard = table.cached_metrics.borrow_mut();
        if let Some(cached_arc) = cached_guard.as_mut()
            && cached_arc.style == style
            && cached_arc.natural.len() == cols
            && cached_arc.fit.len() == cols
            && cached_arc.measured_natural.len() == cols
            && cached_arc.measured_fit.len() == cols
            && cached_arc.cell_widths.len() == total_rows
            && cached_arc.row_measured.len() == total_rows
            && cached_arc.cell_widths.iter().all(|r| r.len() == cols)
        {
            let has_unmeasured =
                has_unmeasured_rows(&cached_arc.row_measured, req_start, req_end, req_extra);
            let snapshot_valid = table.snapshot_metrics_valid.get();
            if !dirty.is_empty()
                || cached_arc.columns_spliced
                || cached_arc.rows_spliced
                || has_unmeasured
                || snapshot_valid
            {
                let cached = Arc::make_mut(cached_arc);
                let columns_spliced = cached.columns_spliced;
                cached.columns_spliced = false;
                cached.rows_spliced = false;
                let mut affected_cols = vec![false; cols];
                let mut newly_measured_rows = Vec::new();

                if has_unmeasured {
                    if total_rows > 0 && !cached.row_measured[0] {
                        measure_row_into(
                            table,
                            0,
                            cols,
                            head_style,
                            body_style,
                            rich_style,
                            &mut cached.cell_widths[0],
                        );
                        cached.row_measured[0] = true;
                        newly_measured_rows.push(0);
                        affected_cols.fill(true);
                    }
                    for r in req_start..req_end {
                        if !cached.row_measured[r] {
                            measure_row_into(
                                table,
                                r,
                                cols,
                                head_style,
                                body_style,
                                rich_style,
                                &mut cached.cell_widths[r],
                            );
                            cached.row_measured[r] = true;
                            newly_measured_rows.push(r);
                            affected_cols.fill(true);
                        }
                    }
                    if let Some(ar) = req_extra
                        && !cached.row_measured[ar]
                    {
                        measure_row_into(
                            table,
                            ar,
                            cols,
                            head_style,
                            body_style,
                            rich_style,
                            &mut cached.cell_widths[ar],
                        );
                        cached.row_measured[ar] = true;
                        newly_measured_rows.push(ar);
                        affected_cols.fill(true);
                    }
                }

                for (r, c) in dirty {
                    if r < total_rows && c < cols && !newly_measured_rows.contains(&r) {
                        let cell_style = if r == 0 { head_style } else { body_style };
                        let measured = table.cell(r, c).map_or((0.0, 0.0), |cell| {
                            measure_cell_widths(cell, cell_style, rich_style)
                        });
                        cached.cell_widths[r][c] = measured;
                        affected_cols[c] = true;
                    }
                }

                for (c, affected) in affected_cols.iter().enumerate() {
                    if *affected {
                        let (nat_c, fit_c) = recompute_column_metric(&cached.cell_widths, c, pad);
                        cached.measured_natural[c] = nat_c;
                        cached.measured_fit[c] = fit_c;
                    }
                }

                if !lock_columns {
                    cached.block_rev = block_rev;
                    table.snapshot_metrics_valid.set(false);
                }

                if !columns_spliced {
                    let prev_widths =
                        compute_column_widths(&cached.natural, &cached.fit, avail_cells_w);
                    let prev_sum: f32 = prev_widths.iter().sum();
                    if prev_sum <= avail_cells_w + 0.5
                        && cached
                            .measured_natural
                            .iter()
                            .zip(&prev_widths)
                            .all(|(&nat, &prev_w)| nat <= prev_w + 0.5)
                    {
                        return prev_widths;
                    }
                }

                cached.natural.clone_from(&cached.measured_natural);
                cached.fit.clone_from(&cached.measured_fit);
                return compute_column_widths(&cached.natural, &cached.fit, avail_cells_w);
            }
        }
    }

    let mut cell_widths = vec![vec![(0.0, 0.0); cols]; total_rows];
    let mut row_measured = vec![false; total_rows];
    if total_rows > 0 {
        measure_row_into(
            table,
            0,
            cols,
            head_style,
            body_style,
            rich_style,
            &mut cell_widths[0],
        );
        row_measured[0] = true;
    }
    for r in req_start..req_end {
        measure_row_into(
            table,
            r,
            cols,
            head_style,
            body_style,
            rich_style,
            &mut cell_widths[r],
        );
        row_measured[r] = true;
    }
    if let Some(ar) = req_extra {
        measure_row_into(
            table,
            ar,
            cols,
            head_style,
            body_style,
            rich_style,
            &mut cell_widths[ar],
        );
        row_measured[ar] = true;
    }

    let mut measured_natural = Vec::with_capacity(cols);
    let mut measured_fit = Vec::with_capacity(cols);
    for c in 0..cols {
        let (nat_c, fit_c) = recompute_column_metric(&cell_widths, c, pad);
        measured_natural.push(nat_c);
        measured_fit.push(fit_c);
    }

    let mut cached_guard = table.cached_metrics.borrow_mut();
    let full_remeasure_rev = cached_guard
        .as_ref()
        .map_or(0, |m| m.full_remeasure_rev.wrapping_add(1));
    table.snapshot_metrics_valid.set(false);

    if let Some(cached_arc) = cached_guard.as_mut()
        && cached_arc.natural.len() == cols
        && cached_arc.style == style
    {
        let prev_widths =
            compute_column_widths(&cached_arc.natural, &cached_arc.fit, avail_cells_w);
        let prev_sum: f32 = prev_widths.iter().sum();
        if prev_sum <= avail_cells_w + 0.5
            && measured_natural
                .iter()
                .zip(&prev_widths)
                .all(|(&nat, &prev_w)| nat <= prev_w + 0.5)
        {
            let cached = Arc::make_mut(cached_arc);
            cached.block_rev = block_rev;
            cached.full_remeasure_rev = full_remeasure_rev;
            cached.columns_spliced = false;
            cached.rows_spliced = false;
            cached.cell_widths = cell_widths;
            cached.row_measured = row_measured;
            cached.measured_natural = measured_natural;
            cached.measured_fit = measured_fit;
            return prev_widths;
        }
    }

    let widths = compute_column_widths(&measured_natural, &measured_fit, avail_cells_w);
    let natural = measured_natural.clone();
    let fit = measured_fit.clone();
    *cached_guard = Some(Arc::new(CachedTableMetrics {
        block_rev,
        full_remeasure_rev,
        columns_spliced: false,
        rows_spliced: false,
        style,
        cell_widths,
        row_measured,
        measured_natural,
        measured_fit,
        natural,
        fit,
    }));
    widths
}

#[cfg_attr(not(test), derive(Clone))]
#[derive(Debug)]
struct CachedTableMetrics {
    block_rev: u64,
    full_remeasure_rev: u64,
    columns_spliced: bool,
    rows_spliced: bool,
    style: TableStyleFingerprint,
    cell_widths: Vec<Vec<(f32, f32)>>,
    row_measured: Vec<bool>,
    measured_natural: Vec<f32>,
    measured_fit: Vec<f32>,
    natural: Vec<f32>,
    fit: Vec<f32>,
}

#[cfg(test)]
impl Clone for CachedTableMetrics {
    fn clone(&self) -> Self {
        CACHED_METRICS_CLONES.with(|c| c.set(c.get() + 1));
        Self {
            block_rev: self.block_rev,
            full_remeasure_rev: self.full_remeasure_rev,
            columns_spliced: self.columns_spliced,
            rows_spliced: self.rows_spliced,
            style: self.style,
            cell_widths: self.cell_widths.clone(),
            row_measured: self.row_measured.clone(),
            measured_natural: self.measured_natural.clone(),
            measured_fit: self.measured_fit.clone(),
            natural: self.natural.clone(),
            fit: self.fit.clone(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct CachedTableHeights {
    pub(crate) scale_bits: u32,
    pub(crate) col_count: usize,
    pub(crate) row_heights: Vec<f32>,
    pub(crate) dirty_rows: Vec<usize>,
    pub(crate) total_row_height: f64,
}

#[derive(Debug)]
pub(crate) struct TableEditState {
    pub(crate) alignments: Vec<TableAlign>,
    pub(crate) headers: Vec<TextEdit>,
    pub(crate) rows: Vec<Vec<TextEdit>>,
    pub(crate) active_cell: (usize, usize),
    pub(crate) row_revs: Vec<u64>,
    pub(crate) row_ids: Vec<u64>,
    next_row_id: u64,
    committed_header_label_rev: std::cell::Cell<u64>,
    snapshot_metrics_valid: std::cell::Cell<bool>,
    dirty_cells: std::cell::RefCell<Vec<(usize, usize)>>,
    cached_metrics: std::cell::RefCell<Option<Arc<CachedTableMetrics>>>,
    pub(crate) cached_heights: std::cell::RefCell<Option<CachedTableHeights>>,
}

impl Clone for TableEditState {
    fn clone(&self) -> Self {
        #[cfg(test)]
        TABLE_STATE_CLONES.with(|c| c.set(c.get() + 1));
        let cached_metrics = self.cached_metrics.borrow().as_ref().map(Arc::clone);
        let has_metrics = cached_metrics.is_some();
        let dirty_cells = if has_metrics {
            self.dirty_cells.borrow().clone()
        } else {
            Vec::new()
        };
        Self {
            alignments: self.alignments.clone(),
            headers: self.headers.clone(),
            rows: self.rows.clone(),
            active_cell: self.active_cell,
            row_revs: self.row_revs.clone(),
            row_ids: self.row_ids.clone(),
            next_row_id: self.next_row_id,
            committed_header_label_rev: std::cell::Cell::new(self.row_rev(0)),
            snapshot_metrics_valid: std::cell::Cell::new(has_metrics),
            dirty_cells: std::cell::RefCell::new(dirty_cells),
            cached_metrics: std::cell::RefCell::new(cached_metrics),
            cached_heights: std::cell::RefCell::new(None),
        }
    }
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
    scale: f32,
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

    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let font_size = 13.5 * scale;
    let line_h = 21.0 * scale;
    let min_row_h = line_h + 16.0;
    let cols = header_cols.max(delim_cols).max(1);
    let col_w = ((760.0 - 2.0 - cols.saturating_sub(1) as f32) / cols as f32 - 24.0).max(48.0);
    let row_height_for_line = |line: &str| -> f32 {
        let mut max_lines = 1usize;
        for_each_table_cell(line, |cell| {
            max_lines = max_lines.max(est_lines(cell, font_size, col_w));
            true
        });
        (max_lines as f32 * line_h + 16.0).max(min_row_h)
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

    let total = 1 + rows.len();
    let row_revs = vec![0; total];
    let row_ids: Vec<u64> = (0..total as u64).collect();
    let committed_header_label_rev = row_revs.first().copied().unwrap_or(0);
    Some(TableEditState {
        alignments,
        headers,
        rows,
        active_cell: (0, 0),
        row_revs,
        row_ids,
        next_row_id: total as u64,
        committed_header_label_rev: std::cell::Cell::new(committed_header_label_rev),
        snapshot_metrics_valid: std::cell::Cell::new(false),
        dirty_cells: std::cell::RefCell::new(Vec::new()),
        cached_metrics: std::cell::RefCell::new(None),
        cached_heights: std::cell::RefCell::new(None),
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
            row_revs: vec![0; 2],
            row_ids: vec![0, 1],
            next_row_id: 2,
            committed_header_label_rev: std::cell::Cell::new(0),
            snapshot_metrics_valid: std::cell::Cell::new(false),
            dirty_cells: std::cell::RefCell::new(Vec::new()),
            cached_metrics: std::cell::RefCell::new(None),
            cached_heights: std::cell::RefCell::new(None),
        }
    }

    fn alloc_row_id(&mut self) -> u64 {
        let id = self.next_row_id;
        self.next_row_id = self.next_row_id.wrapping_add(1).max(1);
        id
    }

    pub(crate) fn from_grid(mut grid: Vec<Vec<TextEdit>>) -> Option<Self> {
        if grid.is_empty() {
            return None;
        }
        let cols = grid.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return None;
        }
        for row in &mut grid {
            for cell in row.iter_mut() {
                cell.focused = false;
            }
            while row.len() < cols {
                row.push(new_cell_edit("", false));
            }
        }
        let headers = grid.remove(0);
        let total_rows = 1 + grid.len();
        let row_revs = vec![0; total_rows];
        let row_ids: Vec<u64> = (0..total_rows as u64).collect();
        let next_row_id = total_rows as u64;
        Some(Self {
            alignments: vec![TableAlign::None; cols],
            headers,
            rows: grid,
            active_cell: (0, 0),
            row_revs,
            row_ids,
            next_row_id,
            committed_header_label_rev: std::cell::Cell::new(0),
            snapshot_metrics_valid: std::cell::Cell::new(false),
            dirty_cells: std::cell::RefCell::new(Vec::new()),
            cached_metrics: std::cell::RefCell::new(None),
            cached_heights: std::cell::RefCell::new(None),
        })
    }

    fn sync_row_revs_len(&mut self) {
        let total = self.total_rows();
        if self.row_revs.len() != total {
            self.row_revs.resize(total, 0);
        }
        if self.row_ids.len() < total {
            while self.row_ids.len() < total {
                let id = self.alloc_row_id();
                self.row_ids.push(id);
            }
        } else if self.row_ids.len() > total {
            self.row_ids.truncate(total);
        }
    }

    fn bump_row_revs_from(&mut self, start_r: usize) {
        self.sync_row_revs_len();
        for rev in self.row_revs.iter_mut().skip(start_r) {
            *rev = rev.wrapping_add(1);
        }
    }

    pub(crate) fn row_rev(&self, r: usize) -> u64 {
        self.row_revs.get(r).copied().unwrap_or(0)
    }

    pub(crate) fn row_id(&self, r: usize) -> u64 {
        self.row_ids.get(r).copied().unwrap_or(r as u64)
    }

    pub(crate) fn row_index_by_id(&self, row_id: u64, hint: usize) -> Option<usize> {
        if row_id == 0 {
            return Some(0);
        }
        if self.row_ids.get(hint) == Some(&row_id) && hint < self.total_rows() {
            return Some(hint);
        }
        self.row_ids
            .iter()
            .position(|&id| id == row_id)
            .filter(|&idx| idx < self.total_rows())
    }

    pub(crate) fn ensure_row_heights(&self, scale: f32, prose_w: f32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let cols = self.col_count().max(1);
        let total_rows = self.total_rows();
        let scale_bits = scale.to_bits();
        let col_w =
            ((prose_w - 2.0 - cols.saturating_sub(1) as f32) / cols as f32 - 24.0).max(48.0);
        let cell_font = 13.5 * scale;
        let cell_lh = 21.0 * scale;
        let min_row_h = cell_lh + 16.0;
        let row_height = |cells: &[TextEdit]| -> f32 {
            let max_lines = cells
                .iter()
                .map(|c| crate::doc_store::estimate_wrapped_lines(&c.text, cell_font, col_w))
                .max()
                .unwrap_or(1);
            (max_lines as f32 * cell_lh + 16.0).max(min_row_h)
        };

        let mut cache_guard = self.cached_heights.borrow_mut();
        if let Some(cached) = cache_guard.as_mut()
            && cached.scale_bits == scale_bits
            && cached.col_count == cols
            && cached.row_heights.len() == total_rows
        {
            for r in cached.dirty_rows.drain(..) {
                if r < total_rows {
                    let cells = if r == 0 {
                        &self.headers
                    } else {
                        &self.rows[r - 1]
                    };
                    let new_h = row_height(cells);
                    let old_h = cached.row_heights[r];
                    cached.row_heights[r] = new_h;
                    cached.total_row_height += f64::from(new_h) - f64::from(old_h);
                }
            }
            return;
        }

        let mut row_heights = Vec::with_capacity(total_rows);
        let header_h = row_height(&self.headers);
        let mut total_row_height = f64::from(header_h);
        row_heights.push(header_h);
        for row_cells in &self.rows {
            let h = row_height(row_cells);
            total_row_height += f64::from(h);
            row_heights.push(h);
        }
        *cache_guard = Some(CachedTableHeights {
            scale_bits,
            col_count: cols,
            row_heights,
            dirty_rows: Vec::new(),
            total_row_height,
        });
    }

    pub(crate) fn reconcile_measured_row_height(&self, r: usize, measured_h: f32) {
        if !measured_h.is_finite() || measured_h <= 0.0 {
            return;
        }
        if let Some(cached) = self.cached_heights.borrow_mut().as_mut()
            && let Some(slot) = cached.row_heights.get_mut(r)
        {
            cached.dirty_rows.retain(|&dr| dr != r);
            if (*slot - measured_h).abs() > 0.5 {
                let old_h = *slot;
                *slot = measured_h;
                cached.total_row_height += f64::from(measured_h) - f64::from(old_h);
            }
        }
    }

    pub(crate) fn mark_cell_dirty(&mut self, r: usize, c: usize) {
        self.sync_row_revs_len();
        self.snapshot_metrics_valid.set(false);
        if let Some(rev) = self.row_revs.get_mut(r) {
            *rev = rev.wrapping_add(1);
        }
        let mut dirty = self.dirty_cells.borrow_mut();
        if !dirty.contains(&(r, c)) {
            dirty.push((r, c));
        }
        if let Some(cached) = self.cached_heights.borrow_mut().as_mut()
            && !cached.dirty_rows.contains(&r)
        {
            cached.dirty_rows.push(r);
        }
    }

    fn splice_cached_height_row_inserted(&self, new_r: usize, cols: usize) {
        let mut invalidate = false;
        if let Some(cached) = self.cached_heights.borrow_mut().as_mut() {
            if cached.row_heights.len() + 1 == self.total_rows()
                && cached.col_count == cols
                && new_r <= cached.row_heights.len()
            {
                let scale = f32::from_bits(cached.scale_bits);
                let min_row_h = 21.0 * scale + 16.0;
                cached.row_heights.insert(new_r, min_row_h);
                cached.total_row_height += f64::from(min_row_h);
                for dr in &mut cached.dirty_rows {
                    if *dr >= new_r {
                        *dr += 1;
                    }
                }
            } else {
                invalidate = true;
            }
        }
        if invalidate {
            *self.cached_heights.borrow_mut() = None;
        }
    }

    fn splice_cached_height_row_deleted(&self, r: usize) {
        let mut invalidate = false;
        if let Some(cached) = self.cached_heights.borrow_mut().as_mut() {
            if r < cached.row_heights.len() && cached.row_heights.len() == self.total_rows() + 1 {
                let removed_h = cached.row_heights.remove(r);
                cached.total_row_height -= f64::from(removed_h);
                cached.dirty_rows.retain(|&dr| dr != r);
                for dr in &mut cached.dirty_rows {
                    if *dr > r {
                        *dr -= 1;
                    }
                }
            } else {
                invalidate = true;
            }
        }
        if invalidate {
            *self.cached_heights.borrow_mut() = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn has_cached_metrics(&self) -> bool {
        self.cached_metrics.borrow().is_some()
    }

    pub(crate) fn col_count(&self) -> usize {
        self.headers.len().max(1)
    }

    pub(crate) fn total_rows(&self) -> usize {
        1 + self.rows.len()
    }

    pub(crate) fn ensure_size(&mut self, min_rows: usize, min_cols: usize) {
        let old_cols = self.col_count();
        let old_rows = self.total_rows();
        let target_cols = min_cols.max(old_cols);
        let target_rows = min_rows.max(old_rows);
        let mut resized = false;

        if self.headers.len() < target_cols {
            let add = target_cols - self.headers.len();
            self.alignments.resize(target_cols, TableAlign::Left);
            for _ in 0..add {
                self.headers.push(new_cell_edit("", false));
            }
            for row in &mut self.rows {
                while row.len() < target_cols {
                    row.push(new_cell_edit("", false));
                }
            }
            resized = true;
        }

        while self.total_rows() < target_rows {
            let cols = self.col_count();
            self.rows
                .push((0..cols).map(|_| new_cell_edit("", false)).collect());
            resized = true;
        }

        if resized {
            self.sync_row_revs_len();
            self.bump_row_revs_from(0);
            self.snapshot_metrics_valid.set(false);
            let new_cols = self.col_count();
            let new_rows = self.total_rows();
            let mut invalidate_cache = false;
            if let Some(cached_arc) = self.cached_metrics.borrow_mut().as_mut() {
                if cached_arc.cell_widths.len() == old_rows
                    && cached_arc.row_measured.len() == old_rows
                    && cached_arc.natural.len() == old_cols
                    && cached_arc.fit.len() == old_cols
                    && cached_arc.measured_natural.len() == old_cols
                    && cached_arc.measured_fit.len() == old_cols
                    && cached_arc
                        .cell_widths
                        .iter()
                        .all(|row| row.len() == old_cols)
                {
                    let cached = Arc::make_mut(cached_arc);
                    if new_cols > old_cols {
                        for row in &mut cached.cell_widths {
                            row.resize(new_cols, (0.0, 0.0));
                        }
                        cached.measured_natural.resize(new_cols, MIN_COL_WIDTH);
                        cached.measured_fit.resize(new_cols, MIN_COL_WIDTH);
                        cached.natural.resize(new_cols, MIN_COL_WIDTH);
                        cached.fit.resize(new_cols, MIN_COL_WIDTH);
                        cached.columns_spliced = true;
                    }
                    if new_rows > old_rows {
                        let added_rows = new_rows - old_rows;
                        cached
                            .cell_widths
                            .extend((0..added_rows).map(|_| vec![(0.0, 0.0); new_cols]));
                        cached.row_measured.resize(new_rows, true);
                        cached.rows_spliced = true;
                    }
                } else {
                    invalidate_cache = true;
                }
            }
            if invalidate_cache {
                *self.cached_metrics.borrow_mut() = None;
                self.dirty_cells.borrow_mut().clear();
            }
            *self.cached_heights.borrow_mut() = None;
        }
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
        let (prev_r, prev_c) = self.active_cell;
        if let Some(prev) = self.cell_mut(prev_r, prev_c) {
            prev.focused = false;
        }
        if let Some(target) = self.cell_mut(row_idx, col_idx) {
            let clamped = target.text.floor_char_boundary(caret);
            target.set_caret(clamped);
            target.focused = true;
        }
        self.active_cell = (row_idx, col_idx);
        cell_key(block_id, row_idx, col_idx)
    }

    pub(crate) fn focus_cell(&mut self, block_id: u64, r: usize, c: usize) -> String {
        self.focus_cell_at(block_id, r, c, usize::MAX)
    }

    pub(crate) fn insert_row_at(
        &mut self,
        row_idx: usize,
        cells: Vec<TextEdit>,
        row_id: u64,
        mark_cells_dirty: bool,
    ) -> bool {
        let cols = self.col_count();
        if row_idx > self.rows.len() || cells.len() != cols {
            return false;
        }
        self.sync_row_revs_len();
        self.rows.insert(row_idx, cells);
        let new_r = row_idx + 1;
        self.next_row_id = self.next_row_id.max(row_id.saturating_add(1));
        self.row_revs.insert(new_r, 0);
        self.row_ids.insert(new_r, row_id);
        self.bump_row_revs_from(new_r + 1);
        let mut spliced = false;
        self.snapshot_metrics_valid.set(false);
        let mut invalidate_cache = false;
        if let Some(cached_arc) = self.cached_metrics.borrow_mut().as_mut() {
            if cached_arc.cell_widths.len() + 1 == self.total_rows()
                && cached_arc.row_measured.len() + 1 == self.total_rows()
                && cached_arc.natural.len() == cols
                && new_r <= cached_arc.cell_widths.len()
            {
                let cached = Arc::make_mut(cached_arc);
                cached.cell_widths.insert(new_r, vec![(0.0, 0.0); cols]);
                cached.row_measured.insert(new_r, true);
                cached.rows_spliced = true;
                spliced = true;
            } else {
                invalidate_cache = true;
            }
        }
        if invalidate_cache {
            *self.cached_metrics.borrow_mut() = None;
        }
        {
            let mut dirty = self.dirty_cells.borrow_mut();
            for (dr, _) in dirty.iter_mut() {
                if *dr >= new_r {
                    *dr += 1;
                }
            }
            if mark_cells_dirty && spliced {
                for c in 0..cols {
                    dirty.push((new_r, c));
                }
            }
        }
        self.splice_cached_height_row_inserted(new_r, cols);
        if mark_cells_dirty
            && let Some(cached) = self.cached_heights.borrow_mut().as_mut()
            && !cached.dirty_rows.contains(&new_r)
        {
            cached.dirty_rows.push(new_r);
        }
        self.active_cell.0 = self.active_cell.0.min(self.total_rows() - 1);
        true
    }

    pub(crate) fn insert_blank_row_at(&mut self, row_idx: usize, row_id: u64) -> bool {
        let cols = self.col_count();
        let blank: Vec<TextEdit> = (0..cols).map(|_| new_cell_edit("", false)).collect();
        self.insert_row_at(row_idx, blank, row_id, false)
    }

    pub(crate) fn delete_row_at(&mut self, row_idx: usize) -> Option<(u64, Vec<TextEdit>)> {
        if row_idx >= self.rows.len() {
            return None;
        }
        let r = row_idx + 1;
        self.sync_row_revs_len();
        let mut removed_cells = self.rows.remove(row_idx);
        for cell in &mut removed_cells {
            cell.focused = false;
        }
        if r < self.row_revs.len() {
            self.row_revs.remove(r);
        }
        let removed_row_id = if r < self.row_ids.len() {
            self.row_ids.remove(r)
        } else {
            r as u64
        };
        self.bump_row_revs_from(r);
        self.snapshot_metrics_valid.set(false);
        let pad = 2.0 * CELL_PAD_X + CELL_TEXT_SLACK;
        let mut invalidate_cache = false;
        if let Some(cached_arc) = self.cached_metrics.borrow_mut().as_mut() {
            if r < cached_arc.cell_widths.len()
                && cached_arc.cell_widths.len() == self.total_rows() + 1
                && cached_arc.row_measured.len() == self.total_rows() + 1
            {
                let cached = Arc::make_mut(cached_arc);
                cached.cell_widths.remove(r);
                cached.row_measured.remove(r);
                let cols = cached.natural.len();
                for col in 0..cols {
                    let (nat_c, fit_c) = recompute_column_metric(&cached.cell_widths, col, pad);
                    if let Some(mn) = cached.measured_natural.get_mut(col) {
                        *mn = nat_c;
                    }
                    if let Some(mf) = cached.measured_fit.get_mut(col) {
                        *mf = fit_c;
                    }
                }
                cached.rows_spliced = true;
            } else {
                invalidate_cache = true;
            }
        }
        if invalidate_cache {
            *self.cached_metrics.borrow_mut() = None;
        }
        let mut dirty = self.dirty_cells.borrow_mut();
        dirty.retain(|&(dr, _)| dr != r);
        for (dr, _) in dirty.iter_mut() {
            if *dr > r {
                *dr -= 1;
            }
        }
        drop(dirty);
        self.splice_cached_height_row_deleted(r);
        self.active_cell.0 = self.active_cell.0.min(self.total_rows() - 1);
        Some((removed_row_id, removed_cells))
    }

    pub(crate) fn insert_col_at(
        &mut self,
        col_idx: usize,
        align: TableAlign,
        header: TextEdit,
        cells: Vec<TextEdit>,
        mark_body_cells_dirty: bool,
    ) -> bool {
        if col_idx > self.col_count() || cells.len() != self.rows.len() {
            return false;
        }
        self.alignments.insert(col_idx, align);
        self.headers.insert(col_idx, header);
        for (row_cells, cell) in self.rows.iter_mut().zip(cells) {
            row_cells.insert(col_idx, cell);
        }
        self.bump_row_revs_from(0);
        self.snapshot_metrics_valid.set(false);
        *self.cached_heights.borrow_mut() = None;
        let new_cols = self.col_count();
        let total_rows = self.total_rows();
        let mut spliced = false;
        let mut invalidate_cache = false;
        if let Some(cached_arc) = self.cached_metrics.borrow_mut().as_mut() {
            if cached_arc.cell_widths.len() == total_rows
                && cached_arc.row_measured.len() == total_rows
                && cached_arc.natural.len() + 1 == new_cols
                && cached_arc.fit.len() + 1 == new_cols
                && cached_arc.measured_natural.len() + 1 == new_cols
                && cached_arc.measured_fit.len() + 1 == new_cols
                && col_idx < new_cols
                && cached_arc
                    .cell_widths
                    .iter()
                    .all(|row| row.len() + 1 == new_cols)
            {
                let cached = Arc::make_mut(cached_arc);
                for row in &mut cached.cell_widths {
                    row.insert(col_idx, (0.0, 0.0));
                }
                cached.measured_natural.insert(col_idx, MIN_COL_WIDTH);
                cached.measured_fit.insert(col_idx, MIN_COL_WIDTH);
                cached.natural.insert(col_idx, MIN_COL_WIDTH);
                cached.fit.insert(col_idx, MIN_COL_WIDTH);
                cached.columns_spliced = true;
                spliced = true;
            } else {
                invalidate_cache = true;
            }
        }
        if invalidate_cache {
            *self.cached_metrics.borrow_mut() = None;
        }
        let mut dirty = self.dirty_cells.borrow_mut();
        if spliced {
            for (_, dc) in dirty.iter_mut() {
                if *dc >= col_idx {
                    *dc += 1;
                }
            }
            dirty.push((0, col_idx));
            if mark_body_cells_dirty {
                for r in 1..total_rows {
                    dirty.push((r, col_idx));
                }
            }
        } else {
            dirty.clear();
        }
        drop(dirty);
        self.active_cell.1 = self.active_cell.1.min(self.col_count() - 1);
        true
    }

    pub(crate) fn insert_blank_col_at(
        &mut self,
        col_idx: usize,
        align: TableAlign,
        header: TextEdit,
    ) -> bool {
        let blank_cells: Vec<TextEdit> = (0..self.rows.len())
            .map(|_| new_cell_edit("", false))
            .collect();
        self.insert_col_at(col_idx, align, header, blank_cells, false)
    }

    pub(crate) fn delete_col_at(
        &mut self,
        col_idx: usize,
    ) -> Option<(TableAlign, TextEdit, Vec<TextEdit>)> {
        if self.col_count() <= 1 || col_idx >= self.col_count() {
            return None;
        }
        let removed_align = self.alignments.remove(col_idx);
        let mut removed_header = self.headers.remove(col_idx);
        removed_header.focused = false;
        let mut removed_cells = Vec::with_capacity(self.rows.len());
        for row_cells in &mut self.rows {
            let mut cell = if col_idx < row_cells.len() {
                row_cells.remove(col_idx)
            } else {
                new_cell_edit("", false)
            };
            cell.focused = false;
            removed_cells.push(cell);
        }
        self.bump_row_revs_from(0);
        self.snapshot_metrics_valid.set(false);
        *self.cached_heights.borrow_mut() = None;
        let old_cols = self.col_count() + 1;
        let total_rows = self.total_rows();
        let mut spliced = false;
        let mut invalidate_cache = false;
        if let Some(cached_arc) = self.cached_metrics.borrow_mut().as_mut() {
            if cached_arc.cell_widths.len() == total_rows
                && cached_arc.row_measured.len() == total_rows
                && cached_arc.natural.len() == old_cols
                && cached_arc.fit.len() == old_cols
                && cached_arc.measured_natural.len() == old_cols
                && cached_arc.measured_fit.len() == old_cols
                && col_idx < old_cols
                && cached_arc
                    .cell_widths
                    .iter()
                    .all(|row| row.len() == old_cols)
            {
                let cached = Arc::make_mut(cached_arc);
                for row in &mut cached.cell_widths {
                    row.remove(col_idx);
                }
                cached.measured_natural.remove(col_idx);
                cached.measured_fit.remove(col_idx);
                cached.natural.remove(col_idx);
                cached.fit.remove(col_idx);
                cached.columns_spliced = true;
                spliced = true;
            } else {
                invalidate_cache = true;
            }
        }
        if invalidate_cache {
            *self.cached_metrics.borrow_mut() = None;
        }
        let mut dirty = self.dirty_cells.borrow_mut();
        if spliced {
            dirty.retain(|&(_, dc)| dc != col_idx);
            for (_, dc) in dirty.iter_mut() {
                if *dc > col_idx {
                    *dc -= 1;
                }
            }
        } else {
            dirty.clear();
        }
        drop(dirty);
        self.active_cell.1 = self.active_cell.1.min(self.col_count() - 1);
        Some((removed_align, removed_header, removed_cells))
    }

    pub(crate) fn set_col_align(
        &mut self,
        col_idx: usize,
        align: TableAlign,
    ) -> Option<TableAlign> {
        let slot = self.alignments.get_mut(col_idx)?;
        let prev = *slot;
        *slot = align;
        self.bump_row_revs_from(0);
        Some(prev)
    }

    pub(crate) fn insert_row_below_with_delta(&mut self, block_id: u64) -> (String, usize, u64) {
        let insert_idx = if self.active_cell.0 == 0 {
            0
        } else {
            self.active_cell.0.min(self.rows.len())
        };
        let new_id = self.alloc_row_id();
        self.insert_blank_row_at(insert_idx, new_id);
        let new_r = insert_idx + 1;
        let key = self.focus_cell(block_id, new_r, self.active_cell.1);
        (key, insert_idx, new_id)
    }

    #[cfg(test)]
    pub(crate) fn insert_row_below(&mut self, block_id: u64) -> String {
        self.insert_row_below_with_delta(block_id).0
    }

    pub(crate) fn delete_active_row_with_delta(
        &mut self,
        block_id: u64,
    ) -> Option<(String, usize, u64, Vec<TextEdit>)> {
        let (r, c) = self.active_cell;
        if r == 0 || r > self.rows.len() {
            return None;
        }
        let row_idx = r - 1;
        let (row_id, cells) = self.delete_row_at(row_idx)?;
        let next_r = r.min(self.rows.len());
        let key = self.focus_cell(block_id, next_r, c);
        Some((key, row_idx, row_id, cells))
    }

    #[cfg(test)]
    pub(crate) fn delete_active_row(&mut self, block_id: u64) -> Option<String> {
        self.delete_active_row_with_delta(block_id)
            .map(|(key, _, _, _)| key)
    }

    pub(crate) fn insert_col_right_with_delta(
        &mut self,
        block_id: u64,
        lang: Language,
    ) -> (String, usize, TableAlign, TextEdit) {
        let insert_c = (self.active_cell.1 + 1).min(self.col_count());
        let align = TableAlign::Left;
        let header = new_cell_edit(&table_column_header(lang, self.col_count() + 1), false);
        let header_for_history = header.clone();
        self.insert_blank_col_at(insert_c, align, header);
        let key = self.focus_cell(block_id, self.active_cell.0, insert_c);
        (key, insert_c, align, header_for_history)
    }

    #[cfg(test)]
    pub(crate) fn insert_col_right(&mut self, block_id: u64, lang: Language) -> String {
        self.insert_col_right_with_delta(block_id, lang).0
    }

    pub(crate) fn delete_active_col_with_delta(
        &mut self,
        block_id: u64,
    ) -> Option<(String, usize, TableAlign, TextEdit, Vec<TextEdit>)> {
        if self.col_count() <= 1 {
            return None;
        }
        let (r, c) = self.active_cell;
        let remove_c = c.min(self.col_count() - 1);
        let (align, header, cells) = self.delete_col_at(remove_c)?;
        let next_c = remove_c.min(self.col_count() - 1);
        let key = self.focus_cell(block_id, r, next_c);
        Some((key, remove_c, align, header, cells))
    }

    #[cfg(test)]
    pub(crate) fn delete_active_col(&mut self, block_id: u64) -> Option<String> {
        self.delete_active_col_with_delta(block_id)
            .map(|(key, _, _, _, _)| key)
    }

    pub(crate) fn cycle_active_col_align_with_delta(
        &mut self,
    ) -> Option<(usize, TableAlign, TableAlign)> {
        let col_idx = self.active_cell.1;
        let before = *self.alignments.get(col_idx)?;
        let after = before.next();
        self.set_col_align(col_idx, after)?;
        Some((col_idx, before, after))
    }

    #[cfg(test)]
    pub(crate) fn cycle_active_col_align(&mut self) {
        let _ = self.cycle_active_col_align_with_delta();
    }

    pub(crate) fn will_move_next_append_row(&self) -> bool {
        let (r, c) = self.active_cell;
        c + 1 >= self.col_count() && r + 1 >= self.total_rows()
    }

    pub(crate) fn move_next_cell_with_delta(
        &mut self,
        block_id: u64,
    ) -> (String, Option<(usize, u64)>) {
        let cols = self.col_count();
        let (r, c) = self.active_cell;
        if c + 1 < cols {
            (self.focus_cell(block_id, r, c + 1), None)
        } else if r + 1 < self.total_rows() {
            (self.focus_cell(block_id, r + 1, 0), None)
        } else {
            let row_idx = self.rows.len();
            let new_id = self.alloc_row_id();
            self.insert_blank_row_at(row_idx, new_id);
            (self.focus_cell(block_id, r + 1, 0), Some((row_idx, new_id)))
        }
    }

    #[cfg(test)]
    pub(crate) fn move_next_cell(&mut self, block_id: u64) -> String {
        self.move_next_cell_with_delta(block_id).0
    }

    pub(crate) fn move_prev_cell(&mut self, block_id: u64) -> Option<String> {
        let cols = self.col_count();
        let (r, c) = self.active_cell;
        if c > 0 {
            Some(self.focus_cell(block_id, r, c - 1))
        } else if r > 0 {
            Some(self.focus_cell(block_id, r - 1, cols - 1))
        } else {
            self.clear_focus();
            None
        }
    }

    pub(crate) fn move_arrow_cell(&mut self, block_id: u64, key: Key) -> Option<String> {
        let cols = self.col_count();
        let total_rows = self.total_rows();
        let (r, c) = self.active_cell;
        match key {
            Key::Left if c > 0 => Some(self.focus_cell_at(block_id, r, c - 1, usize::MAX)),
            Key::Right if c + 1 < cols => Some(self.focus_cell_at(block_id, r, c + 1, 0)),
            Key::Up if r > 0 => Some(self.focus_cell_at(block_id, r - 1, c, 0)),
            Key::Down if r + 1 < total_rows => {
                Some(self.focus_cell_at(block_id, r + 1, c, usize::MAX))
            }
            _ => None,
        }
    }

    pub(crate) fn will_move_down_append_row(&self) -> bool {
        let (r, _) = self.active_cell;
        r + 1 >= self.total_rows()
    }

    pub(crate) fn move_down_cell_with_delta(
        &mut self,
        block_id: u64,
    ) -> (String, Option<(usize, u64)>) {
        let (r, c) = self.active_cell;
        if r + 1 < self.total_rows() {
            (self.focus_cell(block_id, r + 1, c), None)
        } else {
            let row_idx = self.rows.len();
            let new_id = self.alloc_row_id();
            self.insert_blank_row_at(row_idx, new_id);
            (self.focus_cell(block_id, r + 1, c), Some((row_idx, new_id)))
        }
    }

    #[cfg(test)]
    pub(crate) fn move_down_cell(&mut self, block_id: u64) -> String {
        self.move_down_cell_with_delta(block_id).0
    }
}

pub(crate) fn find_table_mut(
    blocks: &mut BlockStore,
    block_id: u64,
) -> Option<&mut TableEditState> {
    match blocks.materialize_by_id_mut(block_id)? {
        EditorBlock::Table { table, .. } => Some(table.as_mut()),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct ToolbarButtonNav {
    block_id: u64,
    prev_wrap: &'static str,
    next_wrap: &'static str,
    prev_tab: Option<&'static str>,
    next_tab: Option<&'static str>,
}

fn focus_active_table_cell(
    doc: &mut crate::document::OpenDocument,
    block_id: u64,
    tx: &mut rune::Tx,
) {
    doc.focused_table_toolbar = None;
    doc.focused_block = Some(block_id);
    if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
        let (ar, ac) = table.active_cell;
        let key = table.focus_cell(block_id, ar, ac);
        doc.bump_block_rev(block_id);
        tx.focus(key, false);
    }
}

enum TableStructuralDelta {
    InsertRow {
        row_idx: usize,
        row_id: u64,
    },
    DeleteRow {
        row_idx: usize,
        row_id: u64,
        cells: Vec<TextEdit>,
    },
    InsertCol {
        col_idx: usize,
        align: TableAlign,
        header: Box<TextEdit>,
    },
    DeleteCol {
        col_idx: usize,
        align: TableAlign,
        header: Box<TextEdit>,
        cells: Vec<TextEdit>,
    },
    SetColAlign {
        col_idx: usize,
        before: TableAlign,
        after: TableAlign,
    },
}

impl TableStructuralDelta {
    fn into_history_op(self, index: usize, block_id: u64) -> crate::history::HistoryOp {
        match self {
            Self::InsertRow { row_idx, row_id } => crate::history::HistoryOp::TableInsertRow {
                index,
                block_id,
                row_idx,
                row_id,
            },
            Self::DeleteRow {
                row_idx,
                row_id,
                cells,
            } => crate::history::HistoryOp::TableDeleteRow {
                index,
                block_id,
                row_idx,
                row_id,
                cells,
            },
            Self::InsertCol {
                col_idx,
                align,
                header,
            } => crate::history::HistoryOp::TableInsertCol {
                index,
                block_id,
                col_idx,
                align,
                header,
            },
            Self::DeleteCol {
                col_idx,
                align,
                header,
                cells,
            } => crate::history::HistoryOp::TableDeleteCol {
                index,
                block_id,
                col_idx,
                align,
                header,
                cells,
            },
            Self::SetColAlign {
                col_idx,
                before,
                after,
            } => crate::history::HistoryOp::TableSetColAlign {
                index,
                block_id,
                col_idx,
                before,
                after,
            },
        }
    }
}

fn apply_table_toolbar_edit(
    s: &mut State,
    tx: &mut rune::Tx,
    block_id: u64,
    refresh_layout: bool,
    mutate: impl FnOnce(&mut TableEditState, Language) -> Option<(String, TableStructuralDelta)>,
) {
    let lang = s.appearance.language;
    if let Some(doc) = s.active_document_mut() {
        let token = doc.begin_table_structural_history(block_id);
        let next = find_table_mut(&mut doc.blocks, block_id).and_then(|t| mutate(t, lang));
        if let Some((key, delta)) = next {
            doc.focused_block = Some(block_id);
            doc.focused_table_toolbar = None;
            if refresh_layout {
                doc.table_cell_doc_rects.remove(&block_id);
            }
            doc.bump_block_rev(block_id);
            doc.refresh_single_block_metadata(block_id);
            doc.mark_block_modified(block_id);
            doc.record_table_structural_history(token, |index, block_id| {
                delta.into_history_op(index, block_id)
            });
            tx.focus(key, false);
        }
    }
}

fn table_toolbar_button(
    key: &'static str,
    label: &'static str,
    enabled: bool,
    nav: Option<ToolbarButtonNav>,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let c = &k.c;
    let fill = k.alpha(c.text_base, if k.dark { 0.07 } else { 0.045 });
    let ink = if enabled { c.text_base } else { c.text_faint };
    let mut btn = crate::ui::scaled_row_height(row().key(key), k, 24.0, 2.0)
        .px(8.0)
        .center()
        .radius(5.0)
        .fill(fill)
        .child(
            text(label)
                .font(crate::ui::scaled_text_style(k, 11.5, 500.0, 14.0))
                .color(ink)
                .a11y_hidden(),
        );
    if enabled {
        btn = btn.hover(c.hover).press(c.pressed);
        if let Some(nav) = nav {
            btn = btn
                .on_focus_change(move |s: &mut State, focused, _| {
                    if let Some(doc) = s.active_document_mut() {
                        if focused {
                            doc.focused_table_toolbar = Some(nav.block_id);
                        } else if doc.focused_table_toolbar == Some(nav.block_id) {
                            doc.focused_table_toolbar = None;
                        }
                    }
                })
                .on_key(move |s: &mut State, ev, tx| {
                    if ev.mods.ctrl || ev.mods.cmd || ev.mods.alt {
                        return false;
                    }
                    match ev.key {
                        Key::Left if !ev.mods.shift => {
                            tx.focus(nav.prev_wrap, false);
                            true
                        }
                        Key::Right if !ev.mods.shift => {
                            tx.focus(nav.next_wrap, false);
                            true
                        }
                        Key::Tab => {
                            if ev.mods.shift {
                                if let Some(prev) = nav.prev_tab {
                                    tx.focus(prev, false);
                                } else if let Some(doc) = s.active_document_mut() {
                                    focus_active_table_cell(doc, nav.block_id, tx);
                                }
                            } else if let Some(next) = nav.next_tab {
                                tx.focus(next, false);
                            } else if let Some(doc) = s.active_document_mut() {
                                doc.exit_table_focus(nav.block_id, true, tx);
                            }
                            true
                        }
                        Key::Escape => {
                            if let Some(doc) = s.active_document_mut() {
                                focus_active_table_cell(doc, nav.block_id, tx);
                            }
                            true
                        }
                        _ => false,
                    }
                });
        }
    }
    crate::ui::accessible_button(btn, label, enabled, k, on_press)
}

#[allow(clippy::too_many_arguments)]
fn table_cell_widget(
    block_id: u64,
    r: usize,
    row_id: u64,
    c_idx: usize,
    cell: &TextEdit,
    column_header: Option<&str>,
    is_header: bool,
    is_active: bool,
    is_windowed: bool,
    col_align: Align,
    rich_style: RichStyle,
    find_ranges: &[(usize, usize, bool)],
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let style = cell_text_style(is_header, k);
    let hls = highlights_for_ranges(find_ranges, &cell.text, k);
    let cell_label = table_cell_label(lang, r + 1, c_idx + 1, is_header, column_header);
    let cell_role = if is_header { "columnheader" } else { "cell" };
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
        let inactive_key = if is_windowed && !is_header {
            format!("table-{block_id}-row-{row_id}-cell-{c_idx}")
        } else {
            cell_key(block_id, r, c_idx)
        };
        let r_hint = r;
        let cell_el = crate::ui::ensure_min_target(
            col()
                .key(inactive_key)
                .role(cell_role)
                .row_index(r + 1)
                .column_index(c_idx + 1)
                .label(cell_label)
                .w_full(),
        )
        .justify_center()
        .cursor(Cursor::Text)
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if tx.mods().shift || tx.mods().cmd {
                return;
            }
            if let Some(doc) = s.active_document_mut() {
                if doc.selection.is_some() {
                    return;
                }
                let Some(r) = doc
                    .blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table.row_index_by_id(row_id, r_hint),
                        _ => None,
                    })
                    .flatten()
                else {
                    return;
                };
                if doc.focused_block == Some(block_id)
                    && doc
                        .blocks
                        .with_block_by_id(block_id, doc.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => table.active_cell == (r, c_idx),
                            _ => false,
                        })
                        .unwrap_or(false)
                {
                    return;
                }
                doc.selection = None;
                doc.selection_drag = None;
                doc.clear_editor_focus();
                doc.focused_block = Some(block_id);
                if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                    let key = table.focus_cell(block_id, r, c_idx);
                    doc.bump_block_rev(block_id);
                    tx.focus(key, false);
                }
            }
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if !crate::document::OpenDocument::is_primary_drag_down(d, true, tx) {
                return;
            }
            let (sans, mono) = s.appearance.font_families();
            let shift = tx.mods().shift;
            let Some(doc) = s.active_document_mut() else {
                tx.live_only();
                return;
            };
            let Some(r) = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => table.row_index_by_id(row_id, r_hint),
                    _ => None,
                })
                .flatten()
            else {
                tx.live_only();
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

            if d.press_mods().cmd {
                let url = doc
                    .blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table
                            .cell(r, c_idx)
                            .and_then(|cell| crate::document::link_at_offset(cell, caret))
                            .map(str::to_owned),
                        _ => None,
                    })
                    .flatten();
                if let Some(url) = url {
                    let _ = crate::document::open_link(s, &url, tx);
                } else {
                    tx.live_only();
                }
                return;
            }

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
        return k.focus_ring(cell_el, 2.0, 2.0);
    }
    let mut field = text_input(cell, style)
        .key(cell_key(block_id, r, c_idx))
        .label(cell_label)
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
        .on_focus_change(move |s: &mut State, focused, tx| {
            let moving_to_related_control = !focused
                && tx.focused().is_some_and(|k| {
                    k.starts_with("format-")
                        || k.starts_with("link-")
                        || matches!(
                            k,
                            "table-add-row"
                                | "table-add-col"
                                | "table-del-row"
                                | "table-del-col"
                                | "table-align-col"
                                | "table-copy"
                        )
                });
            if let Some(doc) = s.active_document_mut() {
                if focused {
                    doc.focused_block = Some(block_id);
                    doc.focused_table_toolbar = None;
                    doc.active_code_block = None;
                    doc.active_frontmatter_block = None;
                    doc.flush_math_preview_debounce(None);
                    doc.active_math_block = None;
                    doc.block_menu = None;
                    if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                        table.active_cell = (r, c_idx);
                    }
                    doc.bump_block_rev(block_id);
                } else if doc.link_popover.is_none() && !moving_to_related_control {
                    doc.format_block_picker = false;
                    let still_on_this_cell = doc.focused_block == Some(block_id)
                        && doc.focused_table_toolbar != Some(block_id)
                        && doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| match b {
                                EditorBlock::Table { table, .. } => {
                                    table.active_cell == (r, c_idx) && table.row_id(r) == row_id
                                }
                                _ => false,
                            })
                            .unwrap_or(false);
                    if still_on_this_cell {
                        if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                            table.clear_focus();
                        }
                        doc.focused_block = None;
                        doc.bump_block_rev(block_id);
                    }
                }
            }
        })
        .on_input_selection(|_: &mut State, _| {})
        .on_input_copy(move |s: &mut State, _, _| copy_rich_target(s, block_id, Some((r, c_idx))))
        .on_input_change(move |s: &mut State, _| {
            if let Some(doc) = s.active_document_mut() {
                if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                    if let Some(cell) = table.cell_mut(r, c_idx) {
                        apply_inline_input_rule(cell);
                    }
                    table.mark_cell_dirty(r, c_idx);
                }
                doc.bump_block_rev(block_id);
                doc.refresh_single_block_metadata(block_id);
                doc.mark_block_modified(block_id);
                doc.commit_edit_snapshot(block_id, Some((r, c_idx)), true);
            }
        })
        .on_input_paste(move |s: &mut State, content, tx| {
            handle_rich_target_paste(s, block_id, Some((r, c_idx)), content, tx)
        })
        .on_input_key(move |s: &mut State, ev, tx| {
            let auto_pair_enabled = s.auto_pair_enabled;
            if handle_rich_format_shortcut_with_state(s, block_id, Some((r, c_idx)), ev, tx) {
                return true;
            }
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
                        && let Some(prev_idx) = doc.prev_visible_block_before(idx)
                        && let Some(prev_id) = doc.blocks.id_at(prev_idx)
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
                        && let Some(next_idx) = doc.next_visible_block_after(idx)
                        && let Some(next_id) = doc.blocks.id_at(next_idx)
                    {
                        let next_len = doc
                            .blocks
                            .with_block(next_idx, doc.focused_block, |b| {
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

            if ev.key == Key::Function(10) && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.shift {
                doc.focused_table_toolbar = Some(block_id);
                tx.focus("table-add-row", false);
                return true;
            }

            if !ev.mods.shift
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && matches!(ev.key, Key::Left | Key::Right | Key::Up | Key::Down)
            {
                let edge_info = doc
                    .blocks
                    .with_block(idx, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table.cell(r, c_idx).map(|cell| {
                            let caret = cell
                                .text
                                .floor_char_boundary(cell.anchor.min(cell.text.len()));
                            let at_edge = cell.anchor == cell.focus
                                && match ev.key {
                                    Key::Left => caret == 0,
                                    Key::Right => caret == cell.text.len(),
                                    Key::Up => !cell.text[..caret].contains('\n'),
                                    Key::Down => !cell.text[caret..].contains('\n'),
                                    _ => false,
                                };
                            (at_edge, table.total_rows(), table.col_count())
                        }),
                        _ => None,
                    })
                    .flatten();
                if let Some((true, total_rows, cols)) = edge_info {
                    if let Some(key) = find_table_mut(&mut doc.blocks, block_id)
                        .and_then(|table| table.move_arrow_cell(block_id, ev.key.clone()))
                    {
                        doc.bump_block_rev(block_id);
                        tx.focus(key, false);
                        return true;
                    }
                    let exit_prev =
                        ev.key == Key::Up || (ev.key == Key::Left && r == 0 && c_idx == 0);
                    let exit_next = ev.key == Key::Down
                        || (ev.key == Key::Right && r + 1 == total_rows && c_idx + 1 == cols);
                    if exit_prev
                        && let Some(prev_idx) = doc.prev_visible_editable_before(idx)
                        && doc.focus_editable_block(prev_idx, true, tx)
                    {
                        return true;
                    }
                    if exit_next
                        && let Some(next_idx) = doc.next_visible_editable_after(idx)
                        && doc.focus_editable_block(next_idx, false, tx)
                    {
                        return true;
                    }
                }
            }

            if ev.key == Key::Tab && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt {
                let will_append = !ev.mods.shift
                    && doc
                        .blocks
                        .with_block(idx, doc.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => table.will_move_next_append_row(),
                            _ => false,
                        })
                        .unwrap_or(false);
                let token = will_append
                    .then(|| doc.begin_table_structural_history(block_id))
                    .flatten();
                let res = find_table_mut(&mut doc.blocks, block_id).map(|table| {
                    if ev.mods.shift {
                        (table.move_prev_cell(block_id), None)
                    } else {
                        let (key, inserted) = table.move_next_cell_with_delta(block_id);
                        (Some(key), inserted)
                    }
                });
                if let Some((key, inserted)) = res {
                    if let Some(key) = key {
                        doc.bump_block_rev(block_id);
                        if let Some((row_idx, row_id)) = inserted {
                            doc.refresh_single_block_metadata(block_id);
                            doc.mark_block_modified(block_id);
                            doc.record_table_structural_history(token, |index, block_id| {
                                crate::history::HistoryOp::TableInsertRow {
                                    index,
                                    block_id,
                                    row_idx,
                                    row_id,
                                }
                            });
                        }
                        tx.focus(key, false);
                    } else {
                        doc.exit_table_focus(block_id, false, tx);
                    }
                    return true;
                }
            }
            if ev.key == Key::Escape {
                doc.exit_table_focus(block_id, true, tx);
                return true;
            }
            if auto_pair_enabled && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.logo {
                if ev.key == Key::Backspace {
                    doc.ensure_edit_snapshot(block_id, Some((r, c_idx)));
                    let deleted = find_table_mut(&mut doc.blocks, block_id).is_some_and(|table| {
                        let ok = table
                            .cell_mut(r, c_idx)
                            .is_some_and(apply_auto_pair_backspace);
                        if ok {
                            table.mark_cell_dirty(r, c_idx);
                        }
                        ok
                    });
                    if deleted {
                        doc.bump_block_rev(block_id);
                        doc.refresh_single_block_metadata(block_id);
                        doc.mark_block_modified(block_id);
                        doc.commit_edit_snapshot(block_id, Some((r, c_idx)), false);
                        return true;
                    }
                } else if let Key::Text(txt) = &ev.key
                    && let Some(ch) = single_char_text(txt)
                    && is_auto_pair_char(ch)
                {
                    doc.ensure_edit_snapshot(block_id, Some((r, c_idx)));
                    let outcome = find_table_mut(&mut doc.blocks, block_id).and_then(|table| {
                        let cell = table.cell_mut(r, c_idx)?;
                        let res = apply_auto_pair_text(cell, ch);
                        let mut changed = matches!(
                            res,
                            crate::format::AutoPairOutcome::InsertedPair
                                | crate::format::AutoPairOutcome::WrappedSelection
                        );
                        if let crate::format::AutoPairOutcome::SkippedClosing(skipped) = res
                            && is_markdown_delimiter(skipped)
                            && apply_inline_input_rule(cell)
                        {
                            changed = true;
                        }
                        if changed {
                            table.mark_cell_dirty(r, c_idx);
                        }
                        Some((res, changed))
                    });
                    if let Some((res, changed)) = outcome
                        && !matches!(res, crate::format::AutoPairOutcome::NotHandled)
                    {
                        if changed {
                            doc.bump_block_rev(block_id);
                            doc.refresh_single_block_metadata(block_id);
                            doc.mark_block_modified(block_id);
                            doc.commit_edit_snapshot(block_id, Some((r, c_idx)), false);
                        }
                        return true;
                    }
                }
            }
            false
        })
        .on_submit(move |s: &mut State, tx| {
            let Some(doc) = s.active_document_mut() else {
                return;
            };
            let will_append = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => table.will_move_down_append_row(),
                    _ => false,
                })
                .unwrap_or(false);
            let token = will_append
                .then(|| doc.begin_table_structural_history(block_id))
                .flatten();
            let res = find_table_mut(&mut doc.blocks, block_id)
                .map(|table| table.move_down_cell_with_delta(block_id));
            if let Some((key, inserted)) = res {
                doc.bump_block_rev(block_id);
                if let Some((row_idx, row_id)) = inserted {
                    doc.refresh_single_block_metadata(block_id);
                    doc.mark_block_modified(block_id);
                    doc.record_table_structural_history(token, |index, block_id| {
                        crate::history::HistoryOp::TableInsertRow {
                            index,
                            block_id,
                            row_idx,
                            row_id,
                        }
                    });
                }
                tx.focus(key, false);
            }
        })
}

#[cfg(test)]
pub(crate) type CellFindRange = (usize, usize, bool);
#[cfg(test)]
pub(crate) type TableCellFindRanges = HashMap<(usize, usize), Vec<CellFindRange>>;

#[cfg(test)]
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct TableViewport {
    pub(crate) canvas_y: f32,
    pub(crate) viewport_h: f32,
    pub(crate) table_top_doc_y: f32,
    pub(crate) scale: f32,
    pub(crate) mounted_window: Option<(usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TableBodyWindow {
    pub(crate) start_r: usize,
    pub(crate) end_r: usize,
}

fn body_row_range_for_y(row_heights: &[f32], y_min: f32, y_max: f32) -> (usize, usize) {
    let total_rows = row_heights.len();
    if total_rows <= 1 {
        return (1, 1);
    }
    let mut y = row_heights[0];
    let mut start_r = None;
    let mut end_r = 1usize;
    for (r, &h) in row_heights.iter().enumerate().skip(1) {
        let row_top = y;
        let row_bot = y + 1.0 + h;
        if start_r.is_none() && row_bot >= y_min {
            start_r = Some(r);
        }
        if row_top <= y_max {
            end_r = r + 1;
        } else if start_r.is_some() {
            break;
        }
        y = row_bot;
    }
    match start_r {
        Some(s) if s < end_r => (s, end_r.min(total_rows)),
        Some(s) => (s.min(total_rows - 1), (s + 1).min(total_rows)),
        None => {
            if y_max < row_heights[0] {
                (1, 2.min(total_rows))
            } else {
                (total_rows - 1, total_rows)
            }
        }
    }
}

pub(crate) fn compute_table_body_window(
    table: &TableEditState,
    table_top_window_y: f32,
    viewport_h: f32,
    scale: f32,
    prose_w: f32,
    current_window: Option<(usize, usize)>,
) -> TableBodyWindow {
    let total_rows = table.total_rows();
    if table.rows.len() <= TABLE_VIRTUALIZE_MIN_BODY_ROWS {
        return TableBodyWindow {
            start_r: 1,
            end_r: total_rows,
        };
    }
    let viewport_h = if viewport_h.is_finite() && viewport_h > 0.0 {
        viewport_h
    } else {
        crate::app::DEFAULT_WINDOW_HEIGHT
    };
    table.ensure_row_heights(scale, prose_w);
    let guard = table.cached_heights.borrow();
    let Some(cached) = guard.as_ref() else {
        return TableBodyWindow {
            start_r: 1,
            end_r: total_rows,
        };
    };
    let rel_vis_top = -table_top_window_y;
    let rel_vis_bot = viewport_h - table_top_window_y;
    let inner_margin = (viewport_h * 0.15).max(80.0);
    let overscan = (viewport_h * 0.6).max(320.0);

    if let Some((cur_start, cur_end)) = current_window
        && cur_start >= 1
        && cur_start < cur_end
        && cur_end <= total_rows
    {
        let (need_start, need_end) = body_row_range_for_y(
            &cached.row_heights,
            rel_vis_top - inner_margin,
            rel_vis_bot + inner_margin,
        );
        if need_start >= cur_start && need_end <= cur_end {
            return TableBodyWindow {
                start_r: cur_start,
                end_r: cur_end,
            };
        }
    }

    let (start_r, end_r) = body_row_range_for_y(
        &cached.row_heights,
        rel_vis_top - overscan,
        rel_vis_bot + overscan,
    );
    TableBodyWindow { start_r, end_r }
}

fn spacer_height_for_range(row_heights: &[f32], from_r: usize, to_r: usize) -> f32 {
    if from_r >= to_r || from_r >= row_heights.len() {
        return 0.0;
    }
    let clamped_end = to_r.min(row_heights.len());
    row_heights[from_r..clamped_end]
        .iter()
        .map(|&h| 1.0 + h)
        .sum()
}

fn slice_find_ranges_for_mounted_rows(
    find_ranges: &[(usize, usize, usize, usize, bool)],
    start_r: usize,
    end_r: usize,
    extra_active_r: Option<usize>,
) -> HashMap<usize, Vec<(usize, usize, usize, bool)>> {
    let mut by_row: HashMap<usize, Vec<(usize, usize, usize, bool)>> = HashMap::new();
    if find_ranges.is_empty() {
        return by_row;
    }
    let is_mounted = |mr: usize| -> bool {
        mr == 0 || (mr >= start_r && mr < end_r) || extra_active_r == Some(mr)
    };
    let sorted = find_ranges.windows(2).all(|w| w[0].0 <= w[1].0);
    if sorted {
        let mut push_range = |from_r: usize, to_r: usize| {
            if from_r >= to_r {
                return;
            }
            let pos = find_ranges.partition_point(|&(mr, ..)| mr < from_r);
            for &(mr, mc, a, b, active) in &find_ranges[pos..] {
                if mr >= to_r {
                    break;
                }
                by_row.entry(mr).or_default().push((mc, a, b, active));
            }
        };
        push_range(0, 1);
        if let Some(ar) = extra_active_r
            && ar > 0
            && ar < start_r
        {
            push_range(ar, ar + 1);
        }
        push_range(start_r.max(1), end_r);
        if let Some(ar) = extra_active_r
            && ar >= end_r
        {
            push_range(ar, ar + 1);
        }
    } else {
        for &(mr, mc, a, b, active) in find_ranges {
            if is_mounted(mr) {
                by_row.entry(mr).or_default().push((mc, a, b, active));
            }
        }
    }
    by_row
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
    prose_width: crate::settings::ProseWidth,
    viewport: Option<TableViewport>,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let hairline = crate::ui::control_border(k);
    let header_bg = k.alpha(c.text_base, if k.dark { 0.06 } else { 0.035 });
    let active_bg = k.alpha(c.border_focus, if k.dark { 0.12 } else { 0.065 });
    let sel_bg = k.alpha(c.border_focus, if k.dark { 0.26 } else { 0.17 });
    let whole_selected = table_sel == crate::selection::TableVisualSelection::WholeBlock;
    let outer_border = if whole_selected {
        crate::ui::active_focus_border(k)
    } else {
        hairline
    };
    let outer_fill = if whole_selected {
        k.alpha(c.border_focus, if k.dark { 0.10 } else { 0.05 })
    } else {
        c.bg_base
    };

    let cols = table.col_count();
    let quantized_prose_w = crate::ui::quantize_preview_width_for(prose_w, prose_width);
    let avail_w = (quantized_prose_w - 2.0 * TABLE_BORDER).max(160.0);
    let dividers_w = cols.saturating_sub(1) as f32 * DIVIDER_W;
    let avail_cells_w = (avail_w - dividers_w).max(MIN_COL_WIDTH);

    let total_rows = table.total_rows();
    let is_windowed = viewport.is_some() && table.rows.len() > TABLE_VIRTUALIZE_MIN_BODY_ROWS;
    let (start_r, end_r) = if let Some(vp) = viewport
        && is_windowed
    {
        let win = compute_table_body_window(
            table,
            vp.canvas_y + vp.table_top_doc_y,
            vp.viewport_h,
            vp.scale,
            quantized_prose_w,
            vp.mounted_window,
        );
        (win.start_r, win.end_r)
    } else {
        (1, total_rows)
    };
    let extra_active_r = (is_windowed
        && focused_in_table
        && table.active_cell.0 > 0
        && table.active_cell.0 < total_rows
        && (table.active_cell.0 < start_r || table.active_cell.0 >= end_r))
        .then_some(table.active_cell.0);
    let active_measure_row = extra_active_r.or_else(|| {
        (focused_in_table && table.active_cell.0 > 0 && table.active_cell.0 < total_rows)
            .then_some(table.active_cell.0)
    });

    let col_widths = measure_table_columns_for_window(
        table,
        block_rev,
        rich_style,
        avail_cells_w,
        focused_in_table,
        is_windowed.then_some((start_r, end_r)),
        active_measure_row,
        k,
    );
    let grid_w = (col_widths.iter().sum::<f32>() + dividers_w).max(avail_w);
    let overflows_x = grid_w > avail_w + 0.5;

    let find_by_row =
        slice_find_ranges_for_mounted_rows(find_ranges, start_r, end_r, extra_active_r);

    let full_remeasure_rev = table
        .cached_metrics
        .borrow()
        .as_ref()
        .map_or(0, |m| m.full_remeasure_rev);
    let style_fp = TableStyleFingerprint {
        head_style: cell_text_style(true, k),
        body_style: cell_text_style(false, k),
        rich_style,
        font_epoch: rune::text::font_epoch(),
    };
    let header_label_rev = if focused_in_table && table.active_cell.0 == 0 {
        table.committed_header_label_rev.get()
    } else {
        let rev = table.row_rev(0);
        table.committed_header_label_rev.set(rev);
        rev
    };
    let table_layout_sig = {
        let mut h = DefaultHasher::new();
        doc_tab_id.hash(&mut h);
        cols.hash(&mut h);
        grid_w.to_bits().hash(&mut h);
        for &w in &col_widths {
            w.to_bits().hash(&mut h);
        }
        table.alignments.hash(&mut h);
        crate::settings::ThemePreset::from_kit(k).hash(&mut h);
        lang.hash(&mut h);
        header_label_rev.hash(&mut h);
        style_fp.hash_into(&mut h);
        full_remeasure_rev.hash(&mut h);
        is_windowed.hash(&mut h);
        h.finish()
    };

    let row_sel_bounds = |r: usize| -> Option<(usize, usize)> {
        match table_sel {
            crate::selection::TableVisualSelection::None => None,
            crate::selection::TableVisualSelection::WholeBlock => Some((0, cols.saturating_sub(1))),
            crate::selection::TableVisualSelection::CellRange {
                min_r,
                max_r,
                min_c,
                max_c,
            } => (r >= min_r && r <= max_r).then_some((min_c, max_c)),
        }
    };

    let row_find_sig = |row_matches: &[(usize, usize, usize, bool)]| -> u64 {
        if row_matches.is_empty() {
            return 0;
        }
        let mut h = DefaultHasher::new();
        row_matches.hash(&mut h);
        h.finish()
    };

    #[derive(Hash)]
    struct TableRowVersion {
        table_layout_sig: u64,
        row_rev: u64,
        positional_r: usize,
        active_col: Option<usize>,
        active_edit_sig: Option<crate::ui::preview::EditVisualSig>,
        row_sel_bounds: Option<(usize, usize)>,
        row_find_sig: u64,
    }

    let render_cell_wrap = |r: usize,
                            row_id: u64,
                            c_idx: usize,
                            cell: &TextEdit,
                            is_header: bool,
                            sel_bounds: Option<(usize, usize)>,
                            row_matches: &[(usize, usize, usize, bool)]|
     -> El {
        #[cfg(test)]
        RENDER_CELL_WRAP_CALLS.with(|c| c.set(c.get() + 1));
        let is_active = focused_in_table && table.active_cell == (r, c_idx);
        let col_align = table
            .alignments
            .get(c_idx)
            .copied()
            .unwrap_or(TableAlign::None)
            .to_rune_align();
        let is_selected = sel_bounds.is_some_and(|(min_c, max_c)| c_idx >= min_c && c_idx <= max_c);
        let fill = if is_selected {
            sel_bg
        } else if is_active {
            active_bg
        } else {
            rune::Color::TRANSPARENT
        };
        let mut cell_find_buf: Vec<(usize, usize, bool)> = Vec::new();
        if !row_matches.is_empty() {
            for &(mc, a, b, active) in row_matches {
                if mc == c_idx {
                    cell_find_buf.push((a, b, active));
                }
            }
        }
        let column_header = table.headers.get(c_idx).map(|h| h.text.as_str());
        let cell_role = if is_header { "columnheader" } else { "cell" };
        let wrap_key = if is_windowed && !is_header && !is_active {
            format!("table-{block_id}-row-{row_id}-wrap-{c_idx}")
        } else {
            format!("table-{block_id}-wrap-{r}-{c_idx}")
        };
        let mut wrap = col()
            .key(wrap_key)
            .w(col_widths[c_idx])
            .px(CELL_PAD_X)
            .py(CELL_PAD_Y)
            .justify_center()
            .clip_soft(0.0)
            .fill(fill);
        if is_active {
            wrap = wrap
                .role(cell_role)
                .row_index(r + 1)
                .column_index(c_idx + 1)
                .label(table_cell_label(
                    lang,
                    r + 1,
                    c_idx + 1,
                    is_header,
                    column_header,
                ))
                .border(1.5, c.border_focus);
        } else {
            wrap = wrap.role("none");
        }
        if is_header {
            wrap = wrap.on_layout_tx(move |s: &mut State, rect, tx| {
                #[cfg(test)]
                COL_LAYOUT_CALLBACKS.with(|cnt| cnt.set(cnt.get() + 1));
                if s.active_tab().id != doc_tab_id {
                    tx.live_only();
                    return;
                }
                if let Some(doc) = s.active_document_mut() {
                    doc.record_table_col_bounds(block_id, c_idx, [rect[0], rect[2]]);
                    doc.sync_table_layout_cols(block_id, cols);
                }
                tx.live_only();
            });
        }
        wrap.child(table_cell_widget(
            block_id,
            r,
            row_id,
            c_idx,
            cell,
            column_header,
            is_header,
            is_active,
            is_windowed,
            col_align,
            rich_style,
            &cell_find_buf,
            lang,
            k,
        ))
    };

    let vp_canvas_y = viewport.map(|vp| vp.canvas_y);
    let tbl_label = table_label(lang, total_rows, cols);
    let mut grid = col()
        .key(format!("table-grid-{block_id}"))
        .w(grid_w)
        .on_layout_tx(move |s: &mut State, _rect, tx| {
            if s.active_tab().id != doc_tab_id {
                tx.live_only();
                return;
            }
            if let Some(doc) = s.active_document_mut() {
                doc.sync_table_layout_dims(block_id, total_rows, cols);
                if is_windowed {
                    if vp_canvas_y.is_none_or(|y| (doc.canvas_y - y).abs() <= 0.5) {
                        doc.table_body_windows.insert(block_id, (start_r, end_r));
                    }
                } else {
                    doc.table_body_windows.remove(&block_id);
                }
            }
            tx.live_only();
        });

    let header_sel = row_sel_bounds(0);
    let header_matches: &[(usize, usize, usize, bool)] =
        find_by_row.get(&0).map_or(&[], Vec::as_slice);
    let header_active_col =
        (focused_in_table && table.active_cell.0 == 0).then_some(table.active_cell.1);
    let header_version = TableRowVersion {
        table_layout_sig,
        row_rev: table.row_rev(0),
        positional_r: 0,
        active_col: header_active_col,
        active_edit_sig: header_active_col
            .and_then(|c_idx| table.headers.get(c_idx))
            .map(crate::ui::preview::edit_visual_sig),
        row_sel_bounds: header_sel,
        row_find_sig: row_find_sig(header_matches),
    };
    let header_row = memo(format!("table-{block_id}-row-0"), header_version, || {
        let mut header_row = row()
            .role("row")
            .row_index(1)
            .w(grid_w)
            .items_stretch()
            .fill(header_bg)
            .on_layout_tx(move |s: &mut State, rect, tx| {
                #[cfg(test)]
                ROW_LAYOUT_CALLBACKS.with(|cnt| cnt.set(cnt.get() + 1));
                if s.active_tab().id != doc_tab_id {
                    tx.live_only();
                    return;
                }
                if let Some(doc) = s.active_document_mut() {
                    doc.blocks
                        .with_block_by_id(block_id, doc.focused_block, |b| {
                            if let EditorBlock::Table { table, .. } = b {
                                table.reconcile_measured_row_height(0, rect[3]);
                            }
                        });
                    doc.record_table_row_doc_bounds(block_id, 0, [rect[1] - doc.canvas_y, rect[3]]);
                }
                tx.live_only();
            });
        for (c_idx, cell) in table.headers.iter().enumerate() {
            header_row = header_row.child(render_cell_wrap(
                0,
                0,
                c_idx,
                cell,
                true,
                header_sel,
                header_matches,
            ));
            if c_idx + 1 < cols {
                header_row = header_row.child(el().w(DIVIDER_W).fill(hairline).a11y_hidden());
            }
        }
        header_row
    });
    grid = grid.child(header_row);

    let build_body_row = |r: usize| -> El {
        let row_cells = &table.rows[r - 1];
        let row_id = table.row_id(r);
        let sel_bounds = row_sel_bounds(r);
        let row_matches: &[(usize, usize, usize, bool)] =
            find_by_row.get(&r).map_or(&[], Vec::as_slice);
        let active_col =
            (focused_in_table && table.active_cell.0 == r).then_some(table.active_cell.1);
        let row_version = TableRowVersion {
            table_layout_sig,
            row_rev: table.row_rev(r),
            positional_r: r,
            active_col,
            active_edit_sig: active_col
                .and_then(|c_idx| row_cells.get(c_idx))
                .map(crate::ui::preview::edit_visual_sig),
            row_sel_bounds: sel_bounds,
            row_find_sig: row_find_sig(row_matches),
        };
        let r_hint = r;
        memo(
            format!("table-{block_id}-row-{row_id}"),
            row_version,
            || {
                let mut row_cells_el = row()
                    .role("row")
                    .row_index(r + 1)
                    .w(grid_w)
                    .items_stretch()
                    .on_layout_tx(move |s: &mut State, rect, tx| {
                        #[cfg(test)]
                        ROW_LAYOUT_CALLBACKS.with(|cnt| cnt.set(cnt.get() + 1));
                        if s.active_tab().id != doc_tab_id {
                            tx.live_only();
                            return;
                        }
                        if let Some(doc) = s.active_document_mut() {
                            let resolved_r = doc
                                .blocks
                                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                                    EditorBlock::Table { table, .. } => {
                                        let idx_r = table.row_index_by_id(row_id, r_hint)?;
                                        table.reconcile_measured_row_height(idx_r, rect[3]);
                                        Some(idx_r)
                                    }
                                    _ => None,
                                })
                                .flatten();
                            if let Some(idx_r) = resolved_r {
                                doc.record_table_row_doc_bounds(
                                    block_id,
                                    idx_r,
                                    [rect[1] - doc.canvas_y, rect[3]],
                                );
                            }
                        }
                        tx.live_only();
                    });
                for (c_idx, cell) in row_cells.iter().enumerate() {
                    row_cells_el = row_cells_el.child(render_cell_wrap(
                        r,
                        row_id,
                        c_idx,
                        cell,
                        false,
                        sel_bounds,
                        row_matches,
                    ));
                    if c_idx + 1 < cols {
                        row_cells_el =
                            row_cells_el.child(el().w(DIVIDER_W).fill(hairline).a11y_hidden());
                    }
                }
                col()
                    .w(grid_w)
                    .child(el().w(grid_w).h(1.0).fill(hairline).a11y_hidden())
                    .child(row_cells_el)
            },
        )
    };

    let push_spacer = |grid: El, suffix: &str, h: f32| -> El {
        if h > 0.0 {
            grid.child(
                el().key(format!("table-{block_id}-spacer-{suffix}"))
                    .w(grid_w)
                    .h(h)
                    .a11y_hidden(),
            )
        } else {
            grid
        }
    };

    if is_windowed {
        let (top_h, mid_h, bot_h) = {
            let guard = table.cached_heights.borrow();
            let heights = guard
                .as_ref()
                .map_or(&[][..], |cached| cached.row_heights.as_slice());
            if let Some(ar) = extra_active_r {
                if ar < start_r {
                    (
                        spacer_height_for_range(heights, 1, ar),
                        spacer_height_for_range(heights, ar + 1, start_r),
                        spacer_height_for_range(heights, end_r, total_rows),
                    )
                } else {
                    (
                        spacer_height_for_range(heights, 1, start_r),
                        spacer_height_for_range(heights, end_r, ar),
                        spacer_height_for_range(heights, ar + 1, total_rows),
                    )
                }
            } else {
                (
                    spacer_height_for_range(heights, 1, start_r),
                    0.0,
                    spacer_height_for_range(heights, end_r, total_rows),
                )
            }
        };

        if let Some(ar) = extra_active_r {
            if ar < start_r {
                grid = push_spacer(grid, "top", top_h);
                grid = grid.child(build_body_row(ar));
                grid = push_spacer(grid, "mid", mid_h);
                for r in start_r..end_r {
                    grid = grid.child(build_body_row(r));
                }
                grid = push_spacer(grid, "bottom", bot_h);
            } else {
                grid = push_spacer(grid, "top", top_h);
                for r in start_r..end_r {
                    grid = grid.child(build_body_row(r));
                }
                grid = push_spacer(grid, "mid", mid_h);
                grid = grid.child(build_body_row(ar));
                grid = push_spacer(grid, "bottom", bot_h);
            }
        } else {
            grid = push_spacer(grid, "top", top_h);
            for r in start_r..end_r {
                grid = grid.child(build_body_row(r));
            }
            grid = push_spacer(grid, "bottom", bot_h);
        }
    } else {
        for r in 1..total_rows {
            grid = grid.child(build_body_row(r));
        }
    }

    if overflows_x {
        grid = grid
            .child(el().w(grid_w).h(1.0).fill(hairline).a11y_hidden())
            .child(
                el().w(grid_w)
                    .h(SCROLLBAR_TRAY_H)
                    .fill(header_bg)
                    .a11y_hidden(),
            );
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

    let t = strings(lang);
    let table_container = col()
        .key(format!("rich-table-{block_id}"))
        .role("table")
        .label(tbl_label)
        .description_static(t.table_a11y_description)
        .row_count(total_rows)
        .column_count(cols)
        .focusable(true)
        .on_key(move |s: &mut State, ev, tx| {
            let enter = ev.key == Key::Enter || matches!(&ev.key, Key::Text(txt) if txt == " ");
            if !enter || ev.mods.ctrl || ev.mods.cmd || ev.mods.alt || ev.mods.shift {
                return false;
            }
            let Some(doc) = s.active_document_mut() else {
                return false;
            };
            if doc.focused_block == Some(block_id) {
                return false;
            }
            doc.selection = None;
            doc.selection_drag = None;
            doc.clear_editor_focus();
            doc.focused_block = Some(block_id);
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                let key = table.focus_cell(block_id, 0, 0);
                doc.bump_block_rev(block_id);
                tx.focus(key, false);
                return true;
            }
            false
        })
        .w_full()
        .self_center()
        .radius(8.0)
        .fill(outer_fill)
        .border(TABLE_BORDER, outer_border)
        .clip_rounded(8.0)
        .child(scroll_area);
    let table_container = if let Some(max_w) = prose_width.max_width() {
        table_container.max_w(max_w)
    } else {
        table_container
    };
    k.focus_ring(table_container, 2.0, 2.0)
}

pub(crate) fn table_toolbar_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    if doc.mode != DocumentMode::Preview || doc.link_popover.is_some() {
        return;
    }
    let toolbar_focused = doc.focused_table_toolbar;
    let Some(focused_id) = toolbar_focused.or(doc.focused_block) else {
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
            if toolbar_focused != Some(*id)
                && table.cell(ar, ac).and_then(selection_range).is_some()
            {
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
    let surface = crate::ui::surface::surface_tokens(k);

    let mut enabled_keys: Vec<&'static str> = Vec::with_capacity(6);
    enabled_keys.push("table-add-row");
    enabled_keys.push("table-add-col");
    if can_del_row {
        enabled_keys.push("table-del-row");
    }
    if can_del_col {
        enabled_keys.push("table-del-col");
    }
    enabled_keys.push("table-align-col");
    enabled_keys.push("table-copy");
    let nav_for = |key: &'static str| -> Option<ToolbarButtonNav> {
        let pos = enabled_keys.iter().position(|&k_name| k_name == key)?;
        let len = enabled_keys.len();
        Some(ToolbarButtonNav {
            block_id,
            prev_wrap: enabled_keys[(pos + len - 1) % len],
            next_wrap: enabled_keys[(pos + 1) % len],
            prev_tab: (pos > 0).then(|| enabled_keys[pos - 1]),
            next_tab: (pos + 1 < len).then(|| enabled_keys[pos + 1]),
        })
    };

    let win_w = s
        .window_size
        .map_or(crate::DEFAULT_WINDOW_WIDTH, |(w, _)| w);
    let sidebar_w = if s.sidebar_open && s.active_document().is_some() {
        s.outline_width
    } else {
        0.0
    };
    let max_toolbar_w = (win_w - sidebar_w - 72.0).max(180.0);

    let bar = row()
        .key("table-toolbar")
        .role("toolbar")
        .label(t.table_toolbar)
        .orientation(Orientation::Horizontal)
        .flex_wrap()
        .max_w(max_toolbar_w)
        .padding(4.0)
        .gap(4.0)
        .center_y()
        .child(table_toolbar_button(
            "table-add-row",
            t.add_row,
            true,
            nav_for("table-add-row"),
            k,
            move |s, tx| {
                apply_table_toolbar_edit(s, tx, block_id, true, |t, _| {
                    let (key, row_idx, row_id) = t.insert_row_below_with_delta(block_id);
                    Some((key, TableStructuralDelta::InsertRow { row_idx, row_id }))
                });
            },
        ))
        .child(table_toolbar_button(
            "table-add-col",
            t.add_col,
            true,
            nav_for("table-add-col"),
            k,
            move |s, tx| {
                apply_table_toolbar_edit(s, tx, block_id, true, |t, lang| {
                    let (key, col_idx, align, header) =
                        t.insert_col_right_with_delta(block_id, lang);
                    Some((
                        key,
                        TableStructuralDelta::InsertCol {
                            col_idx,
                            align,
                            header: Box::new(header),
                        },
                    ))
                });
            },
        ))
        .child(table_toolbar_button(
            "table-del-row",
            t.del_row,
            can_del_row,
            nav_for("table-del-row"),
            k,
            move |s, tx| {
                apply_table_toolbar_edit(s, tx, block_id, true, |t, _| {
                    let (key, row_idx, row_id, cells) = t.delete_active_row_with_delta(block_id)?;
                    Some((
                        key,
                        TableStructuralDelta::DeleteRow {
                            row_idx,
                            row_id,
                            cells,
                        },
                    ))
                });
            },
        ))
        .child(table_toolbar_button(
            "table-del-col",
            t.del_col,
            can_del_col,
            nav_for("table-del-col"),
            k,
            move |s, tx| {
                apply_table_toolbar_edit(s, tx, block_id, true, |t, _| {
                    let (key, col_idx, align, header, cells) =
                        t.delete_active_col_with_delta(block_id)?;
                    Some((
                        key,
                        TableStructuralDelta::DeleteCol {
                            col_idx,
                            align,
                            header: Box::new(header),
                            cells,
                        },
                    ))
                });
            },
        ))
        .child(table_toolbar_button(
            "table-align-col",
            align_label,
            true,
            nav_for("table-align-col"),
            k,
            move |s, tx| {
                apply_table_toolbar_edit(s, tx, block_id, false, |t, _| {
                    let (col_idx, before, after) = t.cycle_active_col_align_with_delta()?;
                    let key = t.focus_cell(block_id, t.active_cell.0, t.active_cell.1);
                    Some((
                        key,
                        TableStructuralDelta::SetColAlign {
                            col_idx,
                            before,
                            after,
                        },
                    ))
                });
            },
        ))
        .child(crate::ui::block_copy_with_status(
            table_toolbar_button(
                "table-copy",
                if copied { t.copied } else { t.copy },
                true,
                nav_for("table-copy"),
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
                            doc.focused_block = Some(block_id);
                            doc.focused_table_toolbar = Some(block_id);
                        }
                    }
                },
            ),
            format!("table-copy-status-{block_id}"),
            copied,
            t.copied,
        ))
        .child(
            el().w(1.0)
                .h(14.0)
                .fill(surface.subtle_divider)
                .a11y_hidden(),
        )
        .child(
            text(t.table_exit_hint)
                .key("table-exit-hint")
                .font(crate::ui::scaled_text_style(k, 11.0, 400.0, 14.0))
                .color(c.text_muted)
                .px(4.0),
        );

    let card = row().radius(8.0).fill(surface.card).child(bar);
    let anchored = crate::ui::surface::apply_floating_shadows(card, surface).anchored_fit(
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
        let _fonts = isolate_test_fonts();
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

    fn isolate_test_fonts() -> rune::text::FamiliesGuard {
        crate::settings::register_bundled_fonts();
        rune::text::with_families(
            crate::settings::DEFAULT_BASE_FONT,
            crate::settings::DEFAULT_CODE_FONT,
        )
    }

    fn reset_test_counters() {
        MEASURE_CELL_WIDTHS_CALLS.with(|c| c.set(0));
        RENDER_CELL_WRAP_CALLS.with(|c| c.set(0));
        CACHED_METRICS_CLONES.with(|c| c.set(0));
        TABLE_STATE_CLONES.with(|c| c.set(0));
    }

    fn measure_cell_widths_calls() -> usize {
        MEASURE_CELL_WIDTHS_CALLS.with(std::cell::Cell::get)
    }

    fn render_cell_wrap_calls() -> usize {
        RENDER_CELL_WRAP_CALLS.with(std::cell::Cell::get)
    }

    fn cached_metrics_clones() -> usize {
        CACHED_METRICS_CLONES.with(std::cell::Cell::get)
    }

    fn build_mixed_table(data_rows: usize, cols: usize) -> TableEditState {
        let mut md = String::new();
        md.push('|');
        for c in 0..cols {
            md.push_str(&format!(" Header {c} |"));
        }
        md.push('\n');
        md.push('|');
        for _ in 0..cols {
            md.push_str(":--|");
        }
        md.push('\n');
        for r in 0..data_rows {
            md.push('|');
            for c in 0..cols {
                if (r + c) % 3 == 0 {
                    md.push_str(&format!(" **bold** `code_{r}_{c}` |"));
                } else if (r + c) % 3 == 1 {
                    md.push_str(&format!(" *ital_{r}* plain {c} |"));
                } else {
                    md.push_str(&format!(" row {r} col {c} text |"));
                }
            }
            md.push('\n');
        }
        parse_gfm_table(&md).expect("valid generated GFM table")
    }

    fn fresh_full_widths(
        table: &TableEditState,
        rich: RichStyle,
        avail_cells_w: f32,
        k: &Kit,
    ) -> Vec<f32> {
        let fresh = table.clone();
        *fresh.cached_metrics.borrow_mut() = None;
        fresh.dirty_cells.borrow_mut().clear();
        measure_table_columns(&fresh, 1, rich, avail_cells_w, false, k)
    }

    #[test]
    fn incremental_measure_single_cell_edit_on_50x6_table() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(50, 6);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;

        reset_test_counters();
        let _w_init = measure_table_columns(&table, 1, rich, avail, false, &k);
        assert_eq!(measure_cell_widths_calls(), 51 * 6);

        // Simulate typing into one cell while focused (columns locked).
        table.rows[10][2] = new_cell_edit(
            "a much wider edited cell value that forces column two to expand cleanly",
            true,
        );
        table.mark_cell_dirty(11, 2);

        reset_test_counters();
        let _w_locked = measure_table_columns(&table, 2, rich, avail, true, &k);
        assert_eq!(measure_cell_widths_calls(), 0);

        // Blur: unlocked measurement should only re-shape the single dirty cell.
        reset_test_counters();
        let w_blur = measure_table_columns(&table, 2, rich, avail, false, &k);
        assert_eq!(
            measure_cell_widths_calls(),
            1,
            "blur after editing one cell must call measure_cell_widths exactly once"
        );

        let expected = fresh_full_widths(&table, rich, avail, &k);
        for (a, b) in w_blur.iter().zip(&expected) {
            assert!(
                (a - b).abs() < 0.01,
                "width mismatch: {w_blur:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn shrinking_widest_cell_recomputes_column_max_from_cached_siblings() {
        let _fonts = isolate_test_fonts();
        let md = concat!(
            "| Col A | Col B | Col C |\n",
            "|:--|:--|:--|\n",
            "| medium sibling | wide_unbreakable_column_b_token_to_exceed_available_width | wide_unbreakable_column_c_token_to_exceed_available_width |\n",
            "| overwhelmingly_wide_unbreakable_cell_in_column_zero_that_dominates | b2 | c2 |\n",
            "| tiny | short | ok |\n",
        );
        let mut table = parse_gfm_table(md).expect("valid GFM table");
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 420.0;

        let w_before = measure_table_columns(&table, 1, rich, avail, false, &k);
        let nat_before = table
            .cached_metrics
            .borrow()
            .as_ref()
            .unwrap()
            .measured_natural[0];

        // Shrink the widest cell in col 0 (row index 2 = rows[1]).
        table.rows[1][0] = new_cell_edit("x", false);
        table.mark_cell_dirty(2, 0);

        reset_test_counters();
        let w_after = measure_table_columns(&table, 2, rich, avail, false, &k);
        assert_eq!(measure_cell_widths_calls(), 1);

        let nat_after = table
            .cached_metrics
            .borrow()
            .as_ref()
            .unwrap()
            .measured_natural[0];
        assert!(nat_after < nat_before);
        assert!(w_after[0] < w_before[0]);

        let expected = fresh_full_widths(&table, rich, avail, &k);
        for (a, b) in w_after.iter().zip(&expected) {
            assert!(
                (a - b).abs() < 0.01,
                "width mismatch: {w_after:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn structural_edits_and_style_changes_match_fresh_full_measurement() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(8, 4);
        let k_light = crate::kit(false);
        let k_dark = crate::kit(true);
        let rich = RichStyle::default();
        let avail = 420.0;
        let mut rev = 1u64;

        let _ = measure_table_columns(&table, rev, rich, avail, false, &k_light);

        // insert_row_below
        table.active_cell = (3, 1);
        let _ = table.insert_row_below(1);
        rev += 1;
        let w = measure_table_columns(&table, rev, rich, avail, false, &k_light);
        let expected = fresh_full_widths(&table, rich, avail, &k_light);
        assert_eq!(w, expected);

        // Make row 4 very wide, measure, then delete_active_row.
        table.rows[3][0] = new_cell_edit(
            "extremely wide temporary row cell that widens column zero before deletion",
            false,
        );
        table.mark_cell_dirty(4, 0);
        rev += 1;
        let _ = measure_table_columns(&table, rev, rich, avail, false, &k_light);
        table.active_cell = (4, 0);
        assert!(table.delete_active_row(1).is_some());
        rev += 1;
        let w = measure_table_columns(&table, rev, rich, avail, false, &k_light);
        let expected = fresh_full_widths(&table, rich, avail, &k_light);
        for (a, b) in w.iter().zip(&expected) {
            assert!(
                (a - b).abs() < 0.01,
                "after delete_active_row: {w:?} vs {expected:?}"
            );
        }

        // insert_col_right
        let _ = table.insert_col_right(1, Language::En);
        rev += 1;
        let w = measure_table_columns(&table, rev, rich, avail, false, &k_light);
        let expected = fresh_full_widths(&table, rich, avail, &k_light);
        assert_eq!(w, expected);

        // delete_active_col
        assert!(table.delete_active_col(1).is_some());
        rev += 1;
        let w = measure_table_columns(&table, rev, rich, avail, false, &k_light);
        let expected = fresh_full_widths(&table, rich, avail, &k_light);
        assert_eq!(w, expected);

        // Style change (different font/kit or rich_style) invalidates cached cell widths.
        let mut custom_kit = k_dark;
        custom_kit.ty.body.tracking = 2.0;
        let w_style = measure_table_columns(&table, rev, rich, avail, false, &custom_kit);
        let expected_style = fresh_full_widths(&table, rich, avail, &custom_kit);
        for (a, b) in w_style.iter().zip(&expected_style) {
            assert!(
                (a - b).abs() < 0.01,
                "after style change: {w_style:?} vs {expected_style:?}"
            );
        }

        // Font epoch change (e.g. switching font families in Settings) invalidates cached widths.
        let _alt_fonts = rune::text::with_families("monospace", "sans-serif");
        reset_test_counters();
        let w_fonts = measure_table_columns(&table, rev, rich, avail, false, &custom_kit);
        assert_eq!(
            measure_cell_widths_calls(),
            table.total_rows() * table.col_count(),
            "font_epoch change must invalidate cached cell widths and re-measure all cells"
        );
        let expected_fonts = fresh_full_widths(&table, rich, avail, &custom_kit);
        for (a, b) in w_fonts.iter().zip(&expected_fonts) {
            assert!(
                (a - b).abs() < 0.01,
                "after font_epoch change: {w_fonts:?} vs {expected_fonts:?}"
            );
        }
    }

    #[test]
    fn row_memoization_and_incremental_blur_benchmark_100x10() {
        let _fonts = isolate_test_fonts();
        use std::time::Instant;

        fn build_mixed_table_md(data_rows: usize, cols: usize) -> String {
            let mut md = String::new();
            md.push('|');
            for c in 0..cols {
                md.push_str(&format!(" Header {c} |"));
            }
            md.push('\n');
            md.push('|');
            for _ in 0..cols {
                md.push_str(":--|");
            }
            md.push('\n');
            for r in 0..data_rows {
                md.push('|');
                for c in 0..cols {
                    if (r + c) % 3 == 0 {
                        md.push_str(&format!(" **bold** `code_{r}_{c}` |"));
                    } else if (r + c) % 3 == 1 {
                        md.push_str(&format!(" *ital_{r}* plain {c} |"));
                    } else {
                        md.push_str(&format!(" row {r} col {c} text |"));
                    }
                }
                md.push('\n');
            }
            md
        }

        let md = build_mixed_table_md(100, 10);
        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            md,
            std::path::PathBuf::from("bench.md"),
        ));
        let block_id = {
            let doc = state.active_document_mut().expect("active document");
            let id = doc.blocks.id_at(0).expect("table block");
            doc.focused_block = Some(id);
            if let Some(table) = find_table_mut(&mut doc.blocks, id) {
                table.focus_cell(id, 50, 3);
            }
            doc.bump_block_rev(id);
            id
        };

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _cx| {
                let k = crate::kit(false);
                let rich = RichStyle::default();
                let Some(doc) = s.active_document() else {
                    return el();
                };
                let block_id = doc.blocks.id_at(0).unwrap_or(1);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let focused = doc.focused_block == Some(block_id);
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => render_table_block(
                            s.active_tab().id,
                            block_id,
                            block_rev,
                            table,
                            rich,
                            focused,
                            crate::selection::TableVisualSelection::None,
                            &[],
                            760.0,
                            crate::settings::ProseWidth::Standard,
                            None,
                            Language::En,
                            &k,
                        ),
                        _ => el(),
                    })
                    .unwrap_or_else(el)
            },
            (900.0, 700.0),
            rune::Env::default(),
        );

        let cols = 10usize;
        let total_cells = 101 * cols;

        // Prime initial frame and memo cache.
        reset_test_counters();
        rt.frame(0.0);
        assert_eq!(render_cell_wrap_calls(), total_cells);

        // 50 consecutive single-cell edits while focused.
        reset_test_counters();
        let t_edits = Instant::now();
        for _ in 0..50usize {
            rt.update(|s, _| {
                let doc = s.active_document_mut().expect("active document");
                if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                    if let Some(cell) = table.cell_mut(50, 3) {
                        cell.insert("x");
                    }
                    table.mark_cell_dirty(50, 3);
                }
                doc.bump_block_rev(block_id);
            });
            rt.frame(1.0 / 60.0);
        }
        let memo_edits_elapsed = t_edits.elapsed();
        let memo_cell_builds = render_cell_wrap_calls();
        assert_eq!(
            memo_cell_builds,
            50 * cols,
            "50 single-cell edits should build only 50 * {cols} cells, got {memo_cell_builds}"
        );
        assert!(
            50 * total_cells / memo_cell_builds >= 5,
            "expected >= 5x reduction in render_table_block cell builds"
        );

        // Unlocked blur measurement after editing 1 cell.
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let (w_inc, inc_blur_elapsed, inc_blur_calls, w_full, full_blur_elapsed, full_blur_calls) = {
            let doc = rt.state.active_document().expect("active document");
            let blur_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => {
                        reset_test_counters();
                        let t_inc_blur = Instant::now();
                        let w_inc = measure_table_columns(table, blur_rev, rich, 750.0, false, &k);
                        let inc_blur_elapsed = t_inc_blur.elapsed();
                        let inc_blur_calls = measure_cell_widths_calls();

                        // Compare against a full uncached measurement pass (baseline).
                        *table.cached_metrics.borrow_mut() = None;
                        table.dirty_cells.borrow_mut().clear();
                        reset_test_counters();
                        let t_full_blur = Instant::now();
                        let w_full =
                            measure_table_columns(table, blur_rev + 1, rich, 750.0, false, &k);
                        let full_blur_elapsed = t_full_blur.elapsed();
                        let full_blur_calls = measure_cell_widths_calls();
                        (
                            w_inc,
                            inc_blur_elapsed,
                            inc_blur_calls,
                            w_full,
                            full_blur_elapsed,
                            full_blur_calls,
                        )
                    }
                    _ => panic!("expected table block"),
                })
                .expect("table block")
        };
        assert_eq!(inc_blur_calls, 1);
        assert_eq!(full_blur_calls, total_cells);
        assert!(full_blur_calls / inc_blur_calls >= 10);

        for (a, b) in w_inc.iter().zip(&w_full) {
            assert!(
                (a - b).abs() < 0.01,
                "blur width mismatch: {w_inc:?} vs {w_full:?}"
            );
        }

        eprintln!(
            "100x10 table benchmark: 50 edits cell_builds={memo_cell_builds} (baseline={}) in {:?}; blur measure_cell_widths={inc_blur_calls} (baseline={full_blur_calls}), inc_blur={inc_blur_elapsed:?} vs full_blur={full_blur_elapsed:?}",
            50 * total_cells,
            memo_edits_elapsed
        );
    }

    #[test]
    fn measure_table_columns_500x10_benchmark() {
        let _fonts = isolate_test_fonts();
        use std::time::Instant;

        let mut table = build_mixed_table(500, 10);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;

        // Prime cache.
        let _ = measure_table_columns(&table, 1, rich, avail, false, &k);

        // 1,000 locked cache-hit calls.
        reset_test_counters();
        let t_locked = Instant::now();
        let mut locked_checksum = 0.0f32;
        for rev in 2..1002u64 {
            let widths = measure_table_columns(&table, rev, rich, avail, true, &k);
            locked_checksum += widths[0];
        }
        let locked_elapsed = t_locked.elapsed();
        let locked_clones = cached_metrics_clones();
        assert_eq!(measure_cell_widths_calls(), 0);
        assert_eq!(
            locked_clones, 0,
            "locked cache-hit calls must not clone CachedTableMetrics"
        );
        assert!(locked_checksum > 0.0);

        // 1,000 single-dirty-cell calls.
        reset_test_counters();
        let t_dirty = Instant::now();
        let mut dirty_checksum = 0.0f32;
        for i in 0..1000u64 {
            let text = if i % 2 == 0 {
                "updated cell a"
            } else {
                "updated cell bb"
            };
            table.rows[250][4] = new_cell_edit(text, false);
            table.mark_cell_dirty(251, 4);
            let widths = measure_table_columns(&table, 2000 + i, rich, avail, false, &k);
            dirty_checksum += widths[4];
        }
        let dirty_elapsed = t_dirty.elapsed();
        let dirty_clones = cached_metrics_clones();
        assert_eq!(measure_cell_widths_calls(), 1000);
        assert_eq!(
            dirty_clones, 0,
            "single-dirty-cell calls must mutate CachedTableMetrics in place without cloning"
        );
        assert!(dirty_checksum > 0.0);

        eprintln!(
            "500x10 measure_table_columns benchmark: 1000 locked hits={locked_elapsed:?} (clones={locked_clones}); 1000 single-dirty-cell={dirty_elapsed:?} (clones={dirty_clones})"
        );
    }

    #[test]
    fn measure_table_columns_zero_clones_on_cache_hits_and_dirty_updates() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(20, 5);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;

        // Initial full measurement populates cache without cloning CachedTableMetrics.
        reset_test_counters();
        let w_init = measure_table_columns(&table, 1, rich, avail, false, &k);
        assert_eq!(cached_metrics_clones(), 0);
        assert_eq!(measure_cell_widths_calls(), 21 * 5);

        // Fast-path cache hit via matching block_rev (lock_columns = false).
        reset_test_counters();
        let w_rev_hit = measure_table_columns(&table, 1, rich, avail, false, &k);
        assert_eq!(cached_metrics_clones(), 0);
        assert_eq!(measure_cell_widths_calls(), 0);
        assert_eq!(w_rev_hit, w_init);

        // Fast-path cache hit via lock_columns = true with a newer block_rev.
        reset_test_counters();
        let w_locked_hit = measure_table_columns(&table, 2, rich, avail, true, &k);
        assert_eq!(cached_metrics_clones(), 0);
        assert_eq!(measure_cell_widths_calls(), 0);
        assert_eq!(w_locked_hit, w_init);

        // Incremental dirty-cell update (stable widths, no expansion).
        table.rows[5][1] = new_cell_edit("x", false);
        table.mark_cell_dirty(6, 1);
        reset_test_counters();
        let w_stable = measure_table_columns(&table, 3, rich, avail, false, &k);
        assert_eq!(cached_metrics_clones(), 0);
        assert_eq!(measure_cell_widths_calls(), 1);
        assert_eq!(w_stable, w_init);

        // Incremental dirty-cell update (expanding column width, reusing vector capacity via clone_from).
        table.rows[5][1] = new_cell_edit(
            "a_significantly_longer_unbreakable_cell_token_that_forces_column_expansion_on_update",
            false,
        );
        table.mark_cell_dirty(6, 1);
        reset_test_counters();
        let w_expanded = measure_table_columns(&table, 4, rich, avail, false, &k);
        assert_eq!(cached_metrics_clones(), 0);
        assert_eq!(measure_cell_widths_calls(), 1);
        assert!(w_expanded[1] > w_init[1]);

        let expected = fresh_full_widths(&table, rich, avail, &k);
        for (a, b) in w_expanded.iter().zip(&expected) {
            assert!(
                (a - b).abs() < 0.01,
                "expanded width mismatch: {w_expanded:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn move_prev_cell_exits_at_origin_move_next_appends_row_and_arrows_navigate() {
        let mut table = TableEditState::default_new(Language::En);
        assert_eq!(table.col_count(), 2);
        assert_eq!(table.total_rows(), 2);

        table.focus_cell(9, 0, 0);
        assert_eq!(table.move_prev_cell(9), None);

        table.focus_cell(9, 1, 0);
        assert_eq!(table.move_prev_cell(9).as_deref(), Some("table-9-cell-0-1"));
        assert_eq!(table.move_prev_cell(9).as_deref(), Some("table-9-cell-0-0"));
        assert_eq!(table.move_prev_cell(9), None);

        // Arrow keys move between neighboring cells and stop at grid edges.
        table.focus_cell(9, 0, 0);
        assert_eq!(table.move_arrow_cell(9, Key::Left), None);
        assert_eq!(table.move_arrow_cell(9, Key::Up), None);
        assert_eq!(
            table.move_arrow_cell(9, Key::Right).as_deref(),
            Some("table-9-cell-0-1")
        );
        assert_eq!(table.move_arrow_cell(9, Key::Right), None);
        assert_eq!(
            table.move_arrow_cell(9, Key::Down).as_deref(),
            Some("table-9-cell-1-1")
        );
        assert_eq!(table.move_arrow_cell(9, Key::Down), None);
        assert_eq!(
            table.move_arrow_cell(9, Key::Left).as_deref(),
            Some("table-9-cell-1-0")
        );
        assert_eq!(
            table.move_arrow_cell(9, Key::Up).as_deref(),
            Some("table-9-cell-0-0")
        );

        table.focus_cell(9, 1, 1);
        let next = table.move_next_cell(9);
        assert_eq!(next, "table-9-cell-2-0");
        assert_eq!(table.total_rows(), 3);
    }

    #[test]
    fn table_cell_label_distinguishes_headers_and_includes_column_header_context() {
        assert_eq!(
            table_cell_label(Language::En, 1, 1, true, Some("Name")),
            "Column header, column 1: Name"
        );
        assert_eq!(
            table_cell_label(Language::En, 1, 2, true, Some("  ")),
            "Column header, column 2"
        );
        assert_eq!(
            table_cell_label(Language::En, 2, 1, false, Some("Name")),
            "Row 2, Name, column 1"
        );
        assert_eq!(
            table_cell_label(Language::En, 2, 2, false, None),
            "Table row 2, column 2"
        );

        assert_eq!(
            table_cell_label(Language::Zh, 1, 1, true, Some("名称")),
            "列标题，第1列：名称"
        );
        assert_eq!(
            table_cell_label(Language::Zh, 1, 2, true, None),
            "列标题，第2列"
        );
        assert_eq!(
            table_cell_label(Language::Zh, 2, 1, false, Some("名称")),
            "第2行，名称（第1列）"
        );
        assert_eq!(
            table_cell_label(Language::Zh, 2, 2, false, Some("")),
            "表格第2行第2列"
        );
    }

    #[test]
    fn table_clone_shares_cached_metrics_and_dirty_cells_without_cloning_metrics() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(20, 5);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let _ = measure_table_columns(&table, 1, rich, 750.0, false, &k);
        assert!(table.cached_metrics.borrow().is_some());
        let _ = crate::doc_store::estimate_block_content_height(
            &EditorBlock::Table {
                id: 1,
                table: Box::new(table.clone()),
            },
            false,
            1.0,
        );
        *table.cached_heights.borrow_mut() = Some(CachedTableHeights {
            scale_bits: 1.0f32.to_bits(),
            col_count: table.col_count(),
            row_heights: vec![37.0; table.total_rows()],
            dirty_rows: vec![2],
            total_row_height: 37.0 * table.total_rows() as f64,
        });
        table.mark_cell_dirty(2, 1);
        assert!(!table.dirty_cells.borrow().is_empty());

        reset_test_counters();
        let cloned = table.clone();
        assert_eq!(table_state_clones(), 1);
        assert_eq!(
            cached_metrics_clones(),
            0,
            "TableEditState::clone must not deep-clone CachedTableMetrics"
        );
        assert!(cloned.cached_metrics.borrow().is_some());
        assert!(Arc::ptr_eq(
            table.cached_metrics.borrow().as_ref().unwrap(),
            cloned.cached_metrics.borrow().as_ref().unwrap(),
        ));
        assert!(cloned.cached_heights.borrow().is_none());
        assert_eq!(
            *cloned.dirty_cells.borrow(),
            *table.dirty_cells.borrow(),
            "TableEditState::clone must keep dirty_cells consistent with shared cached_metrics"
        );
        assert_eq!(cloned.headers.len(), table.headers.len());
        assert_eq!(cloned.rows.len(), table.rows.len());
        assert_eq!(cloned.row_revs, table.row_revs);
    }

    #[test]
    fn column_insert_and_delete_splice_metrics_without_reshaping_untouched_columns() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(40, 6);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;
        let mut rev = 1u64;

        // Warm cached_metrics with a full initial measurement.
        let _ = measure_table_columns(&table, rev, rich, avail, false, &k);
        assert!(table.cached_metrics.borrow().is_some());

        // insert_col_right shapes at most 1 cell (the new header) and matches fresh_full_widths.
        table.active_cell = (5, 2);
        let _ = table.insert_col_right(1, Language::En);
        rev += 1;
        reset_test_counters();
        let w_ins = measure_table_columns(&table, rev, rich, avail, false, &k);
        assert!(
            measure_cell_widths_calls() <= 1,
            "insert_col_right must shape at most 1 cell, got {}",
            measure_cell_widths_calls()
        );
        let expected_ins = fresh_full_widths(&table, rich, avail, &k);
        assert_eq!(w_ins, expected_ins);

        // insert_col_right while focused (lock_columns=true) also adopts spliced widths in <= 1 call.
        table.active_cell = (0, 0);
        let _ = table.insert_col_right(1, Language::En);
        rev += 1;
        reset_test_counters();
        let w_ins_locked = measure_table_columns(&table, rev, rich, avail, true, &k);
        assert!(
            measure_cell_widths_calls() <= 1,
            "locked insert_col_right must shape at most 1 cell, got {}",
            measure_cell_widths_calls()
        );
        let expected_ins_locked = fresh_full_widths(&table, rich, avail, &k);
        assert_eq!(w_ins_locked, expected_ins_locked);

        // delete_active_col performs 0 shaping calls and matches fresh_full_widths.
        table.active_cell = (3, 1);
        assert!(table.delete_active_col(1).is_some());
        rev += 1;
        reset_test_counters();
        let w_del = measure_table_columns(&table, rev, rich, avail, false, &k);
        assert_eq!(
            measure_cell_widths_calls(),
            0,
            "delete_active_col must perform 0 shaping calls"
        );
        let expected_del = fresh_full_widths(&table, rich, avail, &k);
        assert_eq!(w_del, expected_del);

        // Pending dirty cell to the right of a deleted column shifts cleanly and shapes only that 1 cell.
        table.rows[4][4] = new_cell_edit("newly edited wide cell in rightmost column", false);
        table.mark_cell_dirty(5, 4);
        table.active_cell = (5, 2);
        assert!(table.delete_active_col(1).is_some());
        rev += 1;
        reset_test_counters();
        let w_del_dirty = measure_table_columns(&table, rev, rich, avail, false, &k);
        assert_eq!(
            measure_cell_widths_calls(),
            1,
            "delete_active_col with 1 dirty cell in another column must shape only that cell"
        );
        let expected_del_dirty = fresh_full_widths(&table, rich, avail, &k);
        assert_eq!(w_del_dirty, expected_del_dirty);
    }

    #[test]
    fn row_append_predicates_match_navigation_boundaries_and_edge_cases() {
        // Multi-row table: 1 header row + 2 body rows, 3 columns.
        let mut table = build_mixed_table(2, 3);
        assert_eq!(table.total_rows(), 3);
        assert_eq!(table.col_count(), 3);

        for r in 0..table.total_rows() {
            for c in 0..table.col_count() {
                table.active_cell = (r, c);
                assert_eq!(
                    table.will_move_next_append_row(),
                    r == 2 && c == 2,
                    "will_move_next_append_row mismatch at ({r}, {c})"
                );
                assert_eq!(
                    table.will_move_down_append_row(),
                    r == 2,
                    "will_move_down_append_row mismatch at ({r}, {c})"
                );
            }
        }

        // Out-of-bounds active_cell matches the append branch of move_next_cell and move_down_cell.
        table.active_cell = (5, 4);
        assert!(table.will_move_next_append_row());
        assert!(table.will_move_down_append_row());

        // Header-only table (rows.is_empty(), total_rows() == 1).
        let mut header_only = TableEditState::default_new(Language::En);
        header_only.rows.clear();
        assert_eq!(header_only.total_rows(), 1);
        assert_eq!(header_only.col_count(), 2);

        header_only.active_cell = (0, 0);
        assert!(!header_only.will_move_next_append_row());
        assert!(header_only.will_move_down_append_row());

        header_only.active_cell = (0, 1);
        assert!(header_only.will_move_next_append_row());
        assert!(header_only.will_move_down_append_row());
    }

    #[test]
    fn header_edit_defers_body_row_label_refresh_and_updates_on_exit_100x10() {
        let _fonts = isolate_test_fonts();
        use std::time::Instant;

        let cols = 10usize;
        let data_rows = 100usize;
        let total_cells = (1 + data_rows) * cols;

        let mut md = String::new();
        md.push('|');
        for c in 0..cols {
            md.push_str(&format!(" Header {c} |"));
        }
        md.push('\n');
        md.push('|');
        for _ in 0..cols {
            md.push_str(":--|");
        }
        md.push('\n');
        for r in 0..data_rows {
            md.push('|');
            for c in 0..cols {
                md.push_str(&format!(" row {r} col {c} |"));
            }
            md.push('\n');
        }

        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            md,
            std::path::PathBuf::from("header_bench.md"),
        ));
        let block_id = {
            let doc = state.active_document_mut().expect("active document");
            let id = doc.blocks.id_at(0).expect("table block");
            doc.focused_block = Some(id);
            if let Some(table) = find_table_mut(&mut doc.blocks, id) {
                table.focus_cell(id, 0, 3);
            }
            doc.bump_block_rev(id);
            id
        };

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _cx| {
                let k = crate::kit(false);
                let rich = RichStyle::default();
                let Some(doc) = s.active_document() else {
                    return el();
                };
                let block_id = doc.blocks.id_at(0).unwrap_or(1);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let focused = doc.focused_block == Some(block_id);
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => render_table_block(
                            s.active_tab().id,
                            block_id,
                            block_rev,
                            table,
                            rich,
                            focused,
                            crate::selection::TableVisualSelection::None,
                            &[],
                            760.0,
                            crate::settings::ProseWidth::Standard,
                            None,
                            Language::En,
                            &k,
                        ),
                        _ => el(),
                    })
                    .unwrap_or_else(el)
            },
            (900.0, 700.0),
            rune::Env::default(),
        );

        let find_label = |rt: &rune::Runtime<State>, key: &str| -> Option<String> {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .and_then(|e| e.label)
        };

        // Prime initial frame and memo cache.
        reset_test_counters();
        rt.frame(0.0);
        assert_eq!(render_cell_wrap_calls(), total_cells);
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 3)).as_deref(),
            Some("Row 2, Header 3, column 4")
        );

        // 50 consecutive edits to header cell (0, 3) while focus remains in row 0.
        reset_test_counters();
        let t_edits = Instant::now();
        for _ in 0..50usize {
            rt.update(|s, _| {
                let doc = s.active_document_mut().expect("active document");
                if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                    if let Some(cell) = table.cell_mut(0, 3) {
                        cell.insert("x");
                    }
                    table.mark_cell_dirty(0, 3);
                }
                doc.bump_block_rev(block_id);
            });
            rt.frame(1.0 / 60.0);
        }
        let header_edits_elapsed = t_edits.elapsed();
        let header_edit_cell_builds = render_cell_wrap_calls();
        assert_eq!(
            header_edit_cell_builds,
            50 * cols,
            "50 header edits should build only 50 * {cols} cells, got {header_edit_cell_builds}"
        );

        let edited_header = format!("Header 3{}", "x".repeat(50));
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 0, 3)).as_deref(),
            Some(format!("Column header, column 4: {edited_header}").as_str())
        );

        // Moving focus from (0, 3) to body cell (1, 3) refreshes body accessibility labels once.
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.focus_cell(block_id, 1, 3);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 3)).as_deref(),
            Some(format!("Row 2, {edited_header}, column 4").as_str())
        );
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 2, 3)).as_deref(),
            Some(format!("Row 3, {edited_header}, column 4").as_str())
        );

        // Edit header again, then blur the table; body labels must refresh on blur.
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.focus_cell(block_id, 0, 3);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);

        reset_test_counters();
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                if let Some(cell) = table.cell_mut(0, 3) {
                    cell.insert("_blur");
                }
                table.mark_cell_dirty(0, 3);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            render_cell_wrap_calls(),
            cols,
            "single header edit while focused in row 0 should rebuild only row 0"
        );

        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.clear_focus();
            }
            doc.focused_block = None;
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        let blurred_header = format!("{edited_header}_blur");
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 3)).as_deref(),
            Some(format!("Row 2, {blurred_header}, column 4").as_str())
        );
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 2, 3)).as_deref(),
            Some(format!("Row 3, {blurred_header}, column 4").as_str())
        );

        eprintln!(
            "101x10 header-edit benchmark: 50 edits cell_builds={header_edit_cell_builds} (baseline={}) in {:?}",
            50 * total_cells,
            header_edits_elapsed
        );
    }

    #[test]
    fn header_edit_structural_mutations_and_undo_keep_body_labels_in_sync() {
        let _fonts = isolate_test_fonts();

        let md = "| Alpha | Beta |\n|:--|:--|\n| a1 | b1 |\n| a2 | b2 |\n";
        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            md.to_string(),
            std::path::PathBuf::from("header_sync.md"),
        ));
        let block_id = {
            let doc = state.active_document_mut().expect("active document");
            let id = doc.blocks.id_at(0).expect("table block");
            doc.focused_block = Some(id);
            if let Some(table) = find_table_mut(&mut doc.blocks, id) {
                table.focus_cell(id, 0, 1);
            }
            doc.bump_block_rev(id);
            id
        };

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _cx| {
                let k = crate::kit(false);
                let rich = RichStyle::default();
                let Some(doc) = s.active_document() else {
                    return el();
                };
                let block_id = doc.blocks.id_at(0).unwrap_or(1);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let focused = doc.focused_block == Some(block_id);
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => render_table_block(
                            s.active_tab().id,
                            block_id,
                            block_rev,
                            table,
                            rich,
                            focused,
                            crate::selection::TableVisualSelection::None,
                            &[],
                            760.0,
                            crate::settings::ProseWidth::Standard,
                            None,
                            Language::En,
                            &k,
                        ),
                        _ => el(),
                    })
                    .unwrap_or_else(el)
            },
            (900.0, 700.0),
            rune::Env::default(),
        );

        let find_label = |rt: &rune::Runtime<State>, key: &str| -> Option<String> {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .and_then(|e| e.label)
        };

        rt.frame(0.0);
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 1)).as_deref(),
            Some("Row 2, Beta, column 2")
        );

        // Edit header (0, 1) with undo snapshot, then verify clone initializes committed_header_label_rev.
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            doc.ensure_edit_snapshot(block_id, Some((0, 1)));
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                if let Some(cell) = table.cell_mut(0, 1) {
                    cell.insert("2");
                }
                table.mark_cell_dirty(0, 1);
            }
            doc.bump_block_rev(block_id);
            doc.commit_edit_snapshot(block_id, Some((0, 1)), true);
        });
        rt.frame(1.0 / 60.0);
        {
            let doc = rt.state.active_document().expect("active document");
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| {
                    if let EditorBlock::Table { table, .. } = b {
                        assert_ne!(table.committed_header_label_rev.get(), table.row_rev(0));
                        let cloned = table.clone();
                        assert_eq!(cloned.committed_header_label_rev.get(), table.row_rev(0));
                    }
                });
        }

        // Undo the header edit and blur the table: header and body labels must revert to "Beta".
        rt.update(|s, tx| {
            let doc = s.active_document_mut().expect("active document");
            assert!(doc.apply_undo(tx));
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.clear_focus();
            }
            doc.focused_block = None;
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 0, 1)).as_deref(),
            Some("Column header, column 2: Beta")
        );
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 1)).as_deref(),
            Some("Row 2, Beta, column 2")
        );

        // Insert a column, cycle alignment, and delete a column while focused in row 0.
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            doc.focused_block = Some(block_id);
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.focus_cell(block_id, 0, 0);
                table.insert_col_right(block_id, Language::En);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 1)).as_deref(),
            Some("Row 2, Column 3, column 2")
        );
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 2)).as_deref(),
            Some("Row 2, Beta, column 3")
        );

        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.cycle_active_col_align();
                table.delete_active_col(block_id);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            find_label(&rt, &cell_key(block_id, 1, 1)).as_deref(),
            Some("Row 2, Beta, column 2")
        );
    }

    #[test]
    fn windowed_500x8_table_mounts_visible_window_axis_callbacks_and_o1_edits() {
        let _fonts = isolate_test_fonts();
        let data_rows = 500usize;
        let cols = 8usize;
        let mut md = String::new();
        md.push('|');
        for c in 0..cols {
            md.push_str(&format!(" Col {c} |"));
        }
        md.push('\n');
        md.push('|');
        for _ in 0..cols {
            md.push_str(":--|");
        }
        md.push('\n');
        for r in 0..data_rows {
            md.push('|');
            for c in 0..cols {
                md.push_str(&format!(" r{r}c{c} match |"));
            }
            md.push('\n');
        }

        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            md,
            std::path::PathBuf::from("large_500x8.md"),
        ));
        let block_id = {
            let doc = state.active_document_mut().expect("active document");
            let id = doc.blocks.id_at(0).expect("table block");
            doc.focused_block = Some(id);
            doc.canvas_y = 48.0;
            doc.block_doc_y.insert(id, 0.0);
            if let Some(table) = find_table_mut(&mut doc.blocks, id) {
                table.focus_cell(id, 1, 0);
            }
            doc.bump_block_rev(id);
            id
        };

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _cx| {
                let k = crate::kit(false);
                let rich = RichStyle::default();
                let Some(doc) = s.active_document() else {
                    return el();
                };
                let block_id = doc.blocks.id_at(0).unwrap_or(1);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let focused = doc.focused_block == Some(block_id);
                let mounted_window = doc.table_body_windows.get(&block_id).copied();
                let table_top_doc_y = doc.block_doc_y.get(&block_id).copied().unwrap_or(0.0);
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => {
                            let vp = TableViewport {
                                canvas_y: doc.canvas_y,
                                viewport_h: 700.0,
                                table_top_doc_y,
                                scale: 1.0,
                                mounted_window,
                            };
                            let win = compute_table_body_window(
                                table,
                                vp.canvas_y + vp.table_top_doc_y,
                                vp.viewport_h,
                                vp.scale,
                                760.0,
                                mounted_window,
                            );
                            let extra_r =
                                (focused && table.active_cell.0 > 0).then_some(table.active_cell.0);
                            let find_table = doc.find_replace.table_ranges_for_rows(
                                block_id,
                                win.start_r,
                                win.end_r,
                                extra_r,
                            );
                            render_table_block(
                                s.active_tab().id,
                                block_id,
                                block_rev,
                                table,
                                rich,
                                focused,
                                crate::selection::TableVisualSelection::None,
                                &find_table,
                                760.0,
                                crate::settings::ProseWidth::Standard,
                                Some(vp),
                                Language::En,
                                &k,
                            )
                        }
                        _ => el(),
                    })
                    .unwrap_or_else(el)
            },
            (900.0, 700.0),
            rune::Env::default(),
        );

        // 1. Initial frame mounts only visible window + overscan + header (far fewer than 501 rows),
        //    and invokes C col callbacks + (1 + V) row callbacks instead of R * C = 4,008.
        reset_test_counters();
        reset_table_layout_callback_counters();
        rt.frame(0.0);
        let initial_cells = render_cell_wrap_calls();
        // Second frame delivers queued initial on_layout_tx callbacks without rebuilding rows.
        rt.frame(0.0);
        let initial_mounted_rows = initial_cells / cols;
        assert!(
            initial_mounted_rows < 60,
            "500-row table should mount only visible+overscan rows, mounted {initial_mounted_rows}"
        );
        assert!(
            rt.find(&format!("table-{block_id}-spacer-bottom"))
                .is_some(),
            "bottom spacer must exist when scrolled to top of 500-row table"
        );
        assert!(
            rt.find(&format!("table-{block_id}-spacer-top")).is_none(),
            "top spacer should not exist when start_r == 1"
        );

        let col_cbs = table_col_layout_callbacks();
        let row_cbs = table_row_layout_callbacks();
        assert_eq!(col_cbs, cols, "expected exactly C={cols} col callbacks");
        assert_eq!(
            row_cbs, initial_mounted_rows,
            "expected 1 + V={initial_mounted_rows} row callbacks"
        );
        assert!(
            col_cbs + row_cbs < (data_rows * cols) / 10,
            "axis callbacks ({col_cbs} + {row_cbs}) must be << R*C ({})",
            data_rows * cols
        );

        // Hit-testing & table_cell_window_rect work accurately for visible cells.
        {
            let doc = rt.state.active_document().expect("active document");
            let r1c2 = doc
                .table_cell_window_rect(block_id, 1, 2)
                .expect("visible cell (1, 2) must have window rect");
            assert!(r1c2[2] > 0.0 && r1c2[3] > 0.0);
            let (hr, hc, hrect) = doc
                .hit_test_table_cell(block_id, r1c2[0] + r1c2[2] * 0.5, r1c2[1] + r1c2[3] * 0.5)
                .expect("hit_test_table_cell must hit visible cell (1, 2)");
            assert_eq!((hr, hc), (1, 2));
            assert!((hrect[0] - r1c2[0]).abs() < 0.5 && (hrect[1] - r1c2[1]).abs() < 0.5);
        }

        // 2. Typing in active row rebuilds ONLY the edited row (C cells).
        reset_test_counters();
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                if let Some(cell) = table.cell_mut(1, 0) {
                    cell.insert("!");
                }
                table.mark_cell_dirty(1, 0);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            render_cell_wrap_calls(),
            cols,
            "typing in 500x8 table must rebuild only the active row ({cols} cells)"
        );

        // 3. Inserting a row at row 1 keeps trailing row_ids stable, bumps trailing row_revs,
        //    and rebuilds only the shifted mounted window (O(window_rows * cols), not all rows).
        let (trailing_ids_before, trailing_revs_before): (Vec<u64>, Vec<u64>) = {
            let doc = rt.state.active_document().expect("active document");
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => {
                        (table.row_ids[2..].to_vec(), table.row_revs[2..].to_vec())
                    }
                    _ => panic!("expected table"),
                })
                .unwrap()
        };
        let expected_revs_after_insert: Vec<u64> = trailing_revs_before
            .iter()
            .map(|rev| rev.wrapping_add(1))
            .collect();
        let expected_revs_after_delete: Vec<u64> = trailing_revs_before
            .iter()
            .map(|rev| rev.wrapping_add(2))
            .collect();
        reset_test_counters();
        rt.update(|s, tx| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                let key = table.insert_row_below(block_id);
                doc.focused_block = Some(block_id);
                tx.focus(key, false);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        let insert_builds = render_cell_wrap_calls();
        assert!(
            insert_builds > 3 * cols && insert_builds <= (initial_mounted_rows + 2) * cols,
            "insert_row_below at row 1 must rebuild shifted mounted window rows (O(window_rows * cols)); got {insert_builds} cell builds (mounted={initial_mounted_rows}, total_rows={data_rows})"
        );
        {
            let doc = rt.state.active_document().expect("active document");
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| {
                    if let EditorBlock::Table { table, .. } = b {
                        assert_eq!(
                            &table.row_ids[3..],
                            trailing_ids_before.as_slice(),
                            "trailing row_ids must remain stable after insert_row_below"
                        );
                        assert_eq!(
                            &table.row_revs[3..],
                            expected_revs_after_insert.as_slice(),
                            "trailing row_revs must be bumped by insert_row_below"
                        );
                    }
                });
        }

        // 4. Deleting active row at row 2 keeps trailing row_ids stable, bumps trailing row_revs,
        //    and rebuilds only the shifted mounted window (O(window_rows * cols), not all rows).
        reset_test_counters();
        rt.update(|s, tx| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                let key = table
                    .delete_active_row(block_id)
                    .expect("delete active row");
                doc.focused_block = Some(block_id);
                tx.focus(key, false);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        let delete_builds = render_cell_wrap_calls();
        assert!(
            delete_builds > 2 * cols && delete_builds <= (initial_mounted_rows + 2) * cols,
            "delete_active_row near top must rebuild shifted mounted window rows (O(window_rows * cols)); got {delete_builds} cell builds (mounted={initial_mounted_rows}, total_rows={data_rows})"
        );
        {
            let doc = rt.state.active_document().expect("active document");
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| {
                    if let EditorBlock::Table { table, .. } = b {
                        assert_eq!(
                            &table.row_ids[2..],
                            trailing_ids_before.as_slice(),
                            "trailing row_ids must remain stable after delete_active_row"
                        );
                        assert_eq!(
                            &table.row_revs[2..],
                            expected_revs_after_delete.as_slice(),
                            "trailing row_revs must be bumped by delete_active_row"
                        );
                    }
                });
        }

        // 5. Scrolling vertically to middle of the table updates window, keeps active row mounted,
        //    and emits top + mid + bottom spacers.
        let total_height_at_top = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-grid-{block_id}")))
            .expect("table grid")
            .rect[3];
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            doc.canvas_y = -6000.0;
            assert!(
                doc.sync_table_windows_from_scroll(700.0, 1.0),
                "scrolling 6000px down must cross window boundary and trigger update"
            );
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);
        let win_scrolled = rt
            .state
            .active_document()
            .unwrap()
            .table_body_windows
            .get(&block_id)
            .copied()
            .expect("scrolled window recorded");
        assert!(
            win_scrolled.0 >= 80 && win_scrolled.1 < 450,
            "expected mid-table window around y=-6000, got {win_scrolled:?}"
        );
        let spacer_keys: Vec<_> = rt
            .elements()
            .into_iter()
            .filter_map(|e| e.key.filter(|k| k.contains("spacer")))
            .collect();
        let active_state = rt.state.active_document().map(|d| {
            let ac = d
                .blocks
                .with_block_by_id(block_id, d.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => Some(table.active_cell),
                    _ => None,
                });
            (d.focused_block, ac)
        });
        assert!(
            rt.find(&format!("table-{block_id}-spacer-top")).is_some(),
            "active row above viewport must keep top spacer; spacers={spacer_keys:?}, active={active_state:?}"
        );
        assert!(
            rt.find(&format!("table-{block_id}-spacer-mid")).is_some(),
            "active row above viewport must keep mid spacer; spacers={spacer_keys:?}, active={active_state:?}"
        );
        assert!(
            rt.find(&format!("table-{block_id}-spacer-bottom"))
                .is_some(),
            "active row above viewport must keep bottom spacer"
        );
        assert!(
            rt.find(&cell_key(block_id, 2, 0)).is_some(),
            "active cell (2, 0) must stay mounted even when scrolled out of viewport"
        );
        let total_height_scrolled = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-grid-{block_id}")))
            .expect("table grid")
            .rect[3];
        assert!(
            (total_height_at_top - total_height_scrolled).abs() < 60.0,
            "total table height should remain stable across scroll ({total_height_at_top} vs {total_height_scrolled})"
        );

        // 6. Active Find highlights slice only mounted rows.
        rt.update(|s, _| {
            let doc = s.active_document_mut().expect("active document");
            doc.find_replace.open = true;
            doc.find_replace.query.text = "match".into();
            doc.sync_find_matches();
            doc.bump_block_rev(block_id);
        });
        let (all_matches, window_matches) = {
            let doc = rt.state.active_document().unwrap();
            let all = doc.find_replace.table_ranges_for(block_id);
            let win = doc.find_replace.table_ranges_for_rows(
                block_id,
                win_scrolled.0,
                win_scrolled.1,
                Some(2),
            );
            (all, win)
        };
        assert_eq!(all_matches.len(), data_rows * cols);
        assert!(
            !window_matches.is_empty() && window_matches.len() < all_matches.len() / 5,
            "windowed find matches ({}) must be a small slice of all matches ({})",
            window_matches.len(),
            all_matches.len()
        );
        let sliced = slice_find_ranges_for_mounted_rows(
            &all_matches,
            win_scrolled.0,
            win_scrolled.1,
            Some(2),
        );
        assert!(
            sliced.len() <= (win_scrolled.1 - win_scrolled.0) + 2,
            "mounted find buckets ({}) must not allocate R buckets",
            sliced.len()
        );

        eprintln!(
            "500x8 windowed table benchmark: mounted_rows={initial_mounted_rows}/501, col_cbs={col_cbs}, row_cbs={row_cbs}, insert_builds={insert_builds}, delete_builds={delete_builds}"
        );
    }

    #[test]
    fn focus_cell_at_clears_only_previous_active_cell_in_o1() {
        let mut table = build_mixed_table(500, 8);
        let _ = table.focus_cell_at(1, 0, 0, 0);
        assert!(table.cell(0, 0).unwrap().focused);

        // Plant a sentinel focused flag on an unrelated cell to verify focus_cell_at
        // does not perform an O(R * C) full-grid scan.
        table.cell_mut(250, 4).unwrap().focused = true;

        let t0 = std::time::Instant::now();
        for step in 1..=1000usize {
            let r = step % 500;
            let c = step % 8;
            if (r, c) == (250, 4) {
                continue;
            }
            let prev = table.active_cell;
            let _ = table.focus_cell_at(1, r, c, 0);
            assert!(
                !table.cell(prev.0, prev.1).unwrap().focused,
                "previous active_cell {prev:?} must be cleared"
            );
            assert!(
                table.cell(r, c).unwrap().focused,
                "new active_cell ({r}, {c}) must be focused"
            );
        }
        let elapsed = t0.elapsed();
        assert!(
            table.cell(250, 4).unwrap().focused,
            "focus_cell_at must clear only previous active_cell, not scan the full grid"
        );
        eprintln!("1000 focus_cell_at moves on 500x8 table took {elapsed:?}");
    }

    #[test]
    fn small_table_at_threshold_remains_unwindowed_without_spacers() {
        let _fonts = isolate_test_fonts();
        let data_rows = TABLE_VIRTUALIZE_MIN_BODY_ROWS;
        let cols = 3usize;
        let mut md = String::from("| A | B | C |\n|:--|:--|:--|\n");
        for r in 0..data_rows {
            md.push_str(&format!("| a{r} | b{r} | c{r} |\n"));
        }
        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            md,
            std::path::PathBuf::from("small_40.md"),
        ));
        let block_id = state
            .active_document()
            .unwrap()
            .blocks
            .id_at(0)
            .expect("table block");

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _cx| {
                let k = crate::kit(false);
                let rich = RichStyle::default();
                let Some(doc) = s.active_document() else {
                    return el();
                };
                let block_id = doc.blocks.id_at(0).unwrap_or(1);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => render_table_block(
                            s.active_tab().id,
                            block_id,
                            block_rev,
                            table,
                            rich,
                            false,
                            crate::selection::TableVisualSelection::None,
                            &[],
                            760.0,
                            crate::settings::ProseWidth::Standard,
                            Some(TableViewport {
                                canvas_y: 48.0,
                                viewport_h: 400.0,
                                table_top_doc_y: 0.0,
                                scale: 1.0,
                                mounted_window: None,
                            }),
                            Language::En,
                            &k,
                        ),
                        _ => el(),
                    })
                    .unwrap_or_else(el)
            },
            (900.0, 400.0),
            rune::Env::default(),
        );

        reset_test_counters();
        rt.frame(0.0);
        assert_eq!(render_cell_wrap_calls(), (data_rows + 1) * cols);
        assert!(rt.find(&format!("table-{block_id}-spacer-top")).is_none());
        assert!(
            rt.find(&format!("table-{block_id}-spacer-bottom"))
                .is_none()
        );
    }

    #[test]
    fn render_table_block_honors_prose_width_presets() {
        let md = "| Column A | Column B | Column C | Column D | Column E | Column F |\n\
                  | --- | --- | --- | --- | --- | --- |\n\
                  | Alpha value | Beta value | Gamma value | Delta value | Epsilon value | Zeta value |\n";

        let measure_width = |prose_width: crate::settings::ProseWidth| -> f32 {
            let mut state = State::default();
            state.appearance.prose_width = prose_width;
            state.open_document_in_tab(crate::document::OpenDocument::file(
                md.to_owned(),
                std::path::PathBuf::from("wide_table.md"),
            ));
            let block_id = state
                .active_document()
                .and_then(|d| d.blocks.id_at(0))
                .expect("table block");
            let mut rt = rune::Runtime::new(
                state,
                |s: &State, _cx| {
                    let k = crate::kit(false);
                    let rich = RichStyle::default();
                    let Some(doc) = s.active_document() else {
                        return el();
                    };
                    let prose_width = s.appearance.prose_width;
                    let prose_w = prose_width.max_width().unwrap_or(1200.0);
                    let block_id = doc.blocks.id_at(0).unwrap_or(1);
                    let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                    doc.blocks
                        .with_block_by_id(block_id, doc.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => render_table_block(
                                s.active_tab().id,
                                block_id,
                                block_rev,
                                table,
                                rich,
                                false,
                                crate::selection::TableVisualSelection::None,
                                &[],
                                prose_w,
                                prose_width,
                                None,
                                Language::En,
                                &k,
                            ),
                            _ => el(),
                        })
                        .unwrap_or_else(el)
                },
                (1400.0, 400.0),
                rune::Env::default(),
            );
            rt.frame(0.0);
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(format!("rich-table-{block_id}").as_str()))
                .map(|e| e.rect[2])
                .expect("rendered table container")
        };

        let narrow_w = measure_width(crate::settings::ProseWidth::Narrow);
        let standard_w = measure_width(crate::settings::ProseWidth::Standard);
        let wide_w = measure_width(crate::settings::ProseWidth::Wide);
        let full_w = measure_width(crate::settings::ProseWidth::Full);

        assert!(
            (narrow_w - 640.0).abs() <= 2.0,
            "Narrow table expected ~640, got {narrow_w}"
        );
        assert!(
            (standard_w - 760.0).abs() <= 2.0,
            "Standard table expected ~760, got {standard_w}"
        );
        assert!(
            (wide_w - 960.0).abs() <= 2.0,
            "Wide table expected ~960, got {wide_w}"
        );
        assert!(
            full_w > 1100.0,
            "Full table expected > 1100 (uncapped), got {full_w}"
        );
    }

    #[test]
    fn windowed_table_row_insert_and_delete_update_shifted_row_indices_and_labels() {
        fn find_a11y_node<'a>(
            node: &'a serde_json::Value,
            key: &str,
        ) -> Option<&'a serde_json::Value> {
            if node.get("key").and_then(|v| v.as_str()) == Some(key) {
                return Some(node);
            }
            if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
                for child in children {
                    if let Some(found) = find_a11y_node(child, key) {
                        return Some(found);
                    }
                }
            }
            None
        }

        fn find_a11y_row_containing<'a>(
            node: &'a serde_json::Value,
            cell_key: &str,
        ) -> Option<&'a serde_json::Value> {
            if node.get("role").and_then(|v| v.as_str()) == Some("row")
                && find_a11y_node(node, cell_key).is_some()
            {
                return Some(node);
            }
            if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
                for child in children {
                    if let Some(found) = find_a11y_row_containing(child, cell_key) {
                        return Some(found);
                    }
                }
            }
            None
        }

        let _fonts = isolate_test_fonts();
        let data_rows = TABLE_VIRTUALIZE_MIN_BODY_ROWS + 20;
        let mut md = String::from("| Name | Role | Team |\n|:--|:--|:--|\n");
        for r in 0..data_rows {
            md.push_str(&format!("| name-{r} | role-{r} | team-{r} |\n"));
        }
        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            md,
            std::path::PathBuf::from("windowed_a11y.md"),
        ));
        let block_id = state
            .active_document()
            .unwrap()
            .blocks
            .id_at(0)
            .expect("table block");
        {
            let doc = state.active_document_mut().unwrap();
            doc.focused_block = Some(block_id);
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                table.focus_cell(block_id, 2, 0);
            }
        }

        let mut rt = rune::Runtime::new(
            state,
            |s: &State, _cx| {
                let k = crate::kit(false);
                let rich = RichStyle::default();
                let Some(doc) = s.active_document() else {
                    return el();
                };
                let block_id = doc.blocks.id_at(0).unwrap_or(1);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let focused = doc.focused_block == Some(block_id);
                let mounted_window = doc.table_body_windows.get(&block_id).copied();
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => render_table_block(
                            s.active_tab().id,
                            block_id,
                            block_rev,
                            table,
                            rich,
                            focused,
                            crate::selection::TableVisualSelection::None,
                            &[],
                            760.0,
                            crate::settings::ProseWidth::Standard,
                            Some(TableViewport {
                                canvas_y: 48.0,
                                viewport_h: 700.0,
                                table_top_doc_y: 0.0,
                                scale: 1.0,
                                mounted_window,
                            }),
                            Language::En,
                            &k,
                        ),
                        _ => el(),
                    })
                    .unwrap_or_else(el)
            },
            (900.0, 700.0),
            rune::Env::default(),
        );

        rt.frame(0.0);
        rt.frame(0.0);

        let (row1_id, row3_id, row4_id, row1_rev_before) = {
            let doc = rt.state.active_document().expect("active document");
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| match b {
                    EditorBlock::Table { table, .. } => (
                        table.row_id(1),
                        table.row_id(3),
                        table.row_id(4),
                        table.row_rev(1),
                    ),
                    _ => panic!("expected table"),
                })
                .unwrap()
        };

        let row1_c0_key = format!("table-{block_id}-row-{row1_id}-cell-0");
        let row3_c0_key = format!("table-{block_id}-row-{row3_id}-cell-0");
        let row3_c1_key = format!("table-{block_id}-row-{row3_id}-cell-1");
        let row4_c0_key = format!("table-{block_id}-row-{row4_id}-cell-0");

        let find_el_label = |rt: &rune::Runtime<State>, key: &str| -> Option<String> {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .and_then(|e| e.label)
        };

        // Baseline before row mutations.
        let a11y_before = rt.accessibility_json();
        assert_eq!(
            find_a11y_node(&a11y_before, &row1_c0_key).unwrap()["rowIndex"],
            2
        );
        assert_eq!(
            find_a11y_row_containing(&a11y_before, &row1_c0_key).unwrap()["rowIndex"],
            2
        );
        assert_eq!(
            find_el_label(&rt, &row1_c0_key).as_deref(),
            Some("Row 2, Name, column 1")
        );
        assert_eq!(
            find_a11y_node(&a11y_before, &row3_c0_key).unwrap()["rowIndex"],
            4
        );
        assert_eq!(
            find_a11y_row_containing(&a11y_before, &row3_c0_key).unwrap()["rowIndex"],
            4
        );
        assert_eq!(
            find_el_label(&rt, &row3_c0_key).as_deref(),
            Some("Row 4, Name, column 1")
        );
        assert_eq!(
            find_a11y_node(&a11y_before, &row4_c0_key).unwrap()["rowIndex"],
            5
        );
        assert_eq!(
            find_el_label(&rt, &row4_c0_key).as_deref(),
            Some("Row 5, Name, column 1")
        );

        // Insert a row below row 2: row 3 shifts to r=4 (1-based 5), row 4 shifts to r=5 (1-based 6).
        rt.update(|s, tx| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                let key = table.insert_row_below(block_id);
                doc.focused_block = Some(block_id);
                tx.focus(key, false);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);

        let a11y_after_insert = rt.accessibility_json();
        // Row above insertion stays unshifted and unbumped.
        assert_eq!(
            find_a11y_node(&a11y_after_insert, &row1_c0_key).unwrap()["rowIndex"],
            2
        );
        assert_eq!(
            find_el_label(&rt, &row1_c0_key).as_deref(),
            Some("Row 2, Name, column 1")
        );
        {
            let doc = rt.state.active_document().expect("active document");
            doc.blocks
                .with_block_by_id(block_id, doc.focused_block, |b| {
                    if let EditorBlock::Table { table, .. } = b {
                        assert_eq!(table.row_rev(1), row1_rev_before);
                    }
                });
        }
        // Shifted mounted rows expose updated rowIndex and cell labels.
        let r3_after_insert = find_a11y_node(&a11y_after_insert, &row3_c0_key).unwrap();
        assert_eq!(r3_after_insert["rowIndex"], 5);
        assert_eq!(r3_after_insert["name"], "Row 5, Name, column 1");
        assert_eq!(
            find_a11y_row_containing(&a11y_after_insert, &row3_c0_key).unwrap()["rowIndex"],
            5
        );
        assert_eq!(
            find_el_label(&rt, &row3_c0_key).as_deref(),
            Some("Row 5, Name, column 1")
        );

        let r4_after_insert = find_a11y_node(&a11y_after_insert, &row4_c0_key).unwrap();
        assert_eq!(r4_after_insert["rowIndex"], 6);
        assert_eq!(r4_after_insert["name"], "Row 6, Name, column 1");
        assert_eq!(
            find_a11y_row_containing(&a11y_after_insert, &row4_c0_key).unwrap()["rowIndex"],
            6
        );
        assert_eq!(
            find_el_label(&rt, &row4_c0_key).as_deref(),
            Some("Row 6, Name, column 1")
        );

        // Delete active row (the newly inserted row at r=3): row 3 returns to r=3 (1-based 4),
        // row 4 returns to r=4 (1-based 5).
        rt.update(|s, tx| {
            let doc = s.active_document_mut().expect("active document");
            if let Some(table) = find_table_mut(&mut doc.blocks, block_id) {
                let key = table
                    .delete_active_row(block_id)
                    .expect("delete active row");
                doc.focused_block = Some(block_id);
                tx.focus(key, false);
            }
            doc.bump_block_rev(block_id);
        });
        rt.frame(1.0 / 60.0);

        let a11y_after_delete = rt.accessibility_json();
        // Row above deletion remains untouched.
        assert_eq!(
            find_a11y_node(&a11y_after_delete, &row1_c0_key).unwrap()["rowIndex"],
            2
        );
        assert_eq!(
            find_el_label(&rt, &row1_c0_key).as_deref(),
            Some("Row 2, Name, column 1")
        );
        // Shifted mounted rows expose decremented rowIndex and cell labels.
        let r3_c1_after_delete = find_a11y_node(&a11y_after_delete, &row3_c1_key).unwrap();
        assert_eq!(r3_c1_after_delete["rowIndex"], 4);
        assert_eq!(r3_c1_after_delete["name"], "Row 4, Role, column 2");
        assert_eq!(
            find_a11y_row_containing(&a11y_after_delete, &row3_c1_key).unwrap()["rowIndex"],
            4
        );
        assert_eq!(
            find_el_label(&rt, &row3_c1_key).as_deref(),
            Some("Row 4, Role, column 2")
        );

        let r4_after_delete = find_a11y_node(&a11y_after_delete, &row4_c0_key).unwrap();
        assert_eq!(r4_after_delete["rowIndex"], 5);
        assert_eq!(r4_after_delete["name"], "Row 5, Name, column 1");
        assert_eq!(
            find_a11y_row_containing(&a11y_after_delete, &row4_c0_key).unwrap()["rowIndex"],
            5
        );
        assert_eq!(
            find_el_label(&rt, &row4_c0_key).as_deref(),
            Some("Row 5, Name, column 1")
        );
    }

    #[test]
    fn row_mutations_at_last_row_and_header_preserve_row_revs_edge_cases() {
        let mut table = build_mixed_table(50, 3);
        let last_r = table.rows.len();
        let _ = table.focus_cell(1, last_r, 0);
        let revs_before = table.row_revs.clone();

        // Inserting below the last body row bumps zero trailing rows.
        let _ = table.insert_row_below(1);
        assert_eq!(table.total_rows(), revs_before.len() + 1);
        assert_eq!(&table.row_revs[..revs_before.len()], revs_before.as_slice());
        assert_eq!(table.row_revs[revs_before.len()], 0);

        // Deleting the last body row bumps zero trailing rows.
        assert!(table.delete_active_row(1).is_some());
        assert_eq!(table.row_revs, revs_before);

        // Deleting from the header row returns None without mutating row_revs.
        let _ = table.focus_cell(1, 0, 0);
        assert!(table.delete_active_row(1).is_none());
        assert_eq!(table.row_revs, revs_before);
    }

    #[test]
    fn table_edit_state_and_editor_block_remain_send() {
        fn assert_send<T: Send>() {}
        assert_send::<TableEditState>();
        assert_send::<EditorBlock>();
    }

    #[test]
    fn windowed_render_measures_only_visible_rows_and_expands_monotonically_on_scroll() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(500, 6);
        // Place an overwhelmingly wide cell off-screen at body row 250 (r = 251, col 2).
        table.rows[250][2] = new_cell_edit(
            "overwhelmingly_wide_offscreen_unbreakable_token_that_must_expand_column_two_when_scrolled",
            false,
        );
        table.active_cell = (420, 1);

        let k = crate::kit(false);
        let rich = RichStyle::default();
        let prose_w = 760.0;
        let vp_top = TableViewport {
            canvas_y: 48.0,
            viewport_h: 700.0,
            table_top_doc_y: 0.0,
            scale: 1.0,
            mounted_window: None,
        };
        let win_top = compute_table_body_window(
            &table,
            vp_top.canvas_y + vp_top.table_top_doc_y,
            vp_top.viewport_h,
            vp_top.scale,
            prose_w,
            None,
        );
        assert!(
            win_top.end_r < 120,
            "expected small initial window, got {}..{}",
            win_top.start_r,
            win_top.end_r
        );

        // 1. Initial windowed render measures only header + mounted window + off-screen active row.
        reset_test_counters();
        let _ = render_table_block(
            1,
            1,
            1,
            &table,
            rich,
            true,
            crate::selection::TableVisualSelection::None,
            &[],
            prose_w,
            crate::settings::ProseWidth::Standard,
            Some(vp_top),
            Language::En,
            &k,
        );
        let expected_initial_rows = 1 + (win_top.end_r - win_top.start_r) + 1;
        assert_eq!(
            measure_cell_widths_calls(),
            expected_initial_rows * 6,
            "initial windowed render must shape only header + visible window + active row"
        );
        assert!(measure_cell_widths_calls() < 501 * 6 / 4);
        let initial_col2 = table.cached_metrics.borrow().as_ref().unwrap().natural[2];

        // 2. Scroll down to row 251: only newly mounted unmeasured rows are shaped, and col 2 widens.
        let scroll_y = {
            let guard = table.cached_heights.borrow();
            let heights = &guard.as_ref().unwrap().row_heights;
            let y_to_251: f32 = heights[..251].iter().map(|&h| h + 1.0).sum();
            -(y_to_251 - 200.0)
        };
        let vp_mid = TableViewport {
            canvas_y: scroll_y,
            viewport_h: 700.0,
            table_top_doc_y: 0.0,
            scale: 1.0,
            mounted_window: None,
        };
        let win_mid = compute_table_body_window(
            &table,
            vp_mid.canvas_y + vp_mid.table_top_doc_y,
            vp_mid.viewport_h,
            vp_mid.scale,
            prose_w,
            None,
        );
        assert!(
            win_mid.start_r <= 251 && 251 < win_mid.end_r,
            "mid window {}..{} should contain row 251",
            win_mid.start_r,
            win_mid.end_r
        );
        let expected_new_rows = {
            let guard = table.cached_metrics.borrow();
            let rm = &guard.as_ref().unwrap().row_measured;
            (win_mid.start_r..win_mid.end_r).filter(|&r| !rm[r]).count()
        };
        reset_test_counters();
        let _ = render_table_block(
            1,
            1,
            1,
            &table,
            rich,
            false,
            crate::selection::TableVisualSelection::None,
            &[],
            prose_w,
            crate::settings::ProseWidth::Standard,
            Some(vp_mid),
            Language::En,
            &k,
        );
        assert_eq!(
            measure_cell_widths_calls(),
            expected_new_rows * 6,
            "scrolling must shape only newly visible unmeasured rows"
        );
        let widened_col2 = table.cached_metrics.borrow().as_ref().unwrap().natural[2];
        assert!(
            widened_col2 > initial_col2 + 50.0,
            "col 2 must expand monotonically when wide row enters viewport ({initial_col2} -> {widened_col2})"
        );

        // 3. Scrolling back to the top performs 0 shaping calls and keeps col 2 widened.
        reset_test_counters();
        let _ = render_table_block(
            1,
            1,
            1,
            &table,
            rich,
            false,
            crate::selection::TableVisualSelection::None,
            &[],
            prose_w,
            crate::settings::ProseWidth::Standard,
            Some(vp_top),
            Language::En,
            &k,
        );
        assert_eq!(measure_cell_widths_calls(), 0);
        assert_eq!(
            table.cached_metrics.borrow().as_ref().unwrap().natural[2],
            widened_col2
        );

        // 4. Small tables (<= TABLE_VIRTUALIZE_MIN_BODY_ROWS) still measure every row up front.
        let small = build_mixed_table(TABLE_VIRTUALIZE_MIN_BODY_ROWS, 5);
        reset_test_counters();
        let _ = render_table_block(
            1,
            2,
            1,
            &small,
            rich,
            false,
            crate::selection::TableVisualSelection::None,
            &[],
            prose_w,
            crate::settings::ProseWidth::Standard,
            Some(vp_top),
            Language::En,
            &k,
        );
        assert_eq!(
            measure_cell_widths_calls(),
            (TABLE_VIRTUALIZE_MIN_BODY_ROWS + 1) * 5
        );
    }

    #[test]
    fn ensure_size_preserves_cached_metrics_and_shapes_only_dirty_pasted_cells() {
        let _fonts = isolate_test_fonts();
        let mut table = build_mixed_table(500, 6);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;

        // Prime windowed cache on rows 1..30.
        let w_before = measure_table_columns_for_window(
            &table,
            1,
            rich,
            avail,
            false,
            Some((1, 30)),
            None,
            &k,
        );
        assert_eq!(w_before.len(), 6);
        assert!(table.cached_metrics.borrow().is_some());

        // Simulate grid paste expanding both rows (501 -> 504) and columns (6 -> 8).
        reset_test_counters();
        table.ensure_size(504, 8);
        assert_eq!(
            cached_metrics_clones(),
            0,
            "ensure_size on uniquely owned table must mutate cached_metrics in place"
        );
        assert!(
            table.cached_metrics.borrow().is_some(),
            "ensure_size must preserve cached_metrics in place"
        );
        for dr in 0..3 {
            for dc in 0..2 {
                let r = 501 + dr;
                let c = 6 + dc;
                if let Some(cell) = table.cell_mut(r, c) {
                    *cell = new_cell_edit(&format!("pasted_{dr}_{dc}"), false);
                    table.mark_cell_dirty(r, c);
                }
            }
        }

        reset_test_counters();
        let w_after = measure_table_columns_for_window(
            &table,
            2,
            rich,
            avail,
            false,
            Some((1, 30)),
            None,
            &k,
        );
        assert_eq!(w_after.len(), 8);
        assert_eq!(
            measure_cell_widths_calls(),
            6,
            "ensure_size + 3x2 paste must shape only the 6 newly dirty cells, got {}",
            measure_cell_widths_calls()
        );
        assert_eq!(cached_metrics_clones(), 0);
    }

    #[test]
    fn undo_snapshot_clone_preserves_metrics_and_cow_isolates_live_mutations() {
        let _fonts = isolate_test_fonts();
        let mut live = build_mixed_table(500, 6);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;

        let w_before =
            measure_table_columns_for_window(&live, 1, rich, avail, false, Some((1, 35)), None, &k);

        // Clone for undo snapshot: 0 deep clones of CachedTableMetrics.
        reset_test_counters();
        let snapshot = live.clone();
        assert_eq!(cached_metrics_clones(), 0);
        assert!(Arc::ptr_eq(
            live.cached_metrics.borrow().as_ref().unwrap(),
            snapshot.cached_metrics.borrow().as_ref().unwrap(),
        ));

        // Mutate live table structurally (insert row + expand via ensure_size):
        // CoW clones once to isolate snapshot without corrupting snapshot's cached dimensions.
        live.active_cell = (5, 0);
        let _ = live.insert_row_below(1);
        live.ensure_size(live.total_rows() + 2, 8);
        assert_eq!(live.total_rows(), 504);
        assert_eq!(live.col_count(), 8);
        assert_eq!(snapshot.total_rows(), 501);
        assert_eq!(snapshot.col_count(), 6);
        assert_eq!(
            snapshot
                .cached_metrics
                .borrow()
                .as_ref()
                .unwrap()
                .cell_widths
                .len(),
            501
        );
        assert_eq!(
            snapshot
                .cached_metrics
                .borrow()
                .as_ref()
                .unwrap()
                .natural
                .len(),
            6
        );

        // Restoring snapshot with a bumped block_rev hits cache with 0 shaping calls and 0 clones.
        reset_test_counters();
        let w_restored = measure_table_columns_for_window(
            &snapshot,
            99,
            rich,
            avail,
            false,
            Some((1, 35)),
            None,
            &k,
        );
        assert_eq!(
            measure_cell_widths_calls(),
            0,
            "restoring cloned undo snapshot must trigger 0 shaping calls"
        );
        assert_eq!(cached_metrics_clones(), 0);
        assert_eq!(w_restored, w_before);
    }

    #[test]
    fn windowed_initial_measurement_500x10_benchmark() {
        let _fonts = isolate_test_fonts();
        use std::time::Instant;

        let table = build_mixed_table(500, 10);
        let k = crate::kit(false);
        let rich = RichStyle::default();
        let avail = 750.0;

        // Baseline: full 501-row synchronous measurement.
        let full_table = table.clone();
        reset_test_counters();
        let t_full = Instant::now();
        let _ = measure_table_columns_for_window(
            &full_table,
            1,
            rich,
            avail,
            false,
            Some((1, full_table.total_rows())),
            None,
            &k,
        );
        let full_elapsed = t_full.elapsed();
        let full_calls = measure_cell_widths_calls();

        // Incremental: cold windowed measurement (30 visible rows + header).
        let windowed_table = table.clone();
        reset_test_counters();
        let t_win = Instant::now();
        let _ = measure_table_columns_for_window(
            &windowed_table,
            1,
            rich,
            avail,
            false,
            Some((1, 31)),
            None,
            &k,
        );
        let win_elapsed = t_win.elapsed();
        let win_calls = measure_cell_widths_calls();

        assert_eq!(full_calls, 501 * 10);
        assert_eq!(win_calls, 31 * 10);
        assert!(full_calls / win_calls >= 15);
        eprintln!(
            "500x10 cold initial measurement benchmark: windowed={win_elapsed:?} ({win_calls} cells) vs full={full_elapsed:?} ({full_calls} cells)"
        );
    }

    #[test]
    fn apply_table_toolbar_edit_handles_layout_refresh_and_noop_cases() {
        let mut state = State::default();
        state.open_document_in_tab(crate::document::OpenDocument::file(
            "| H1 |\n|:--|\n| R1 |\n".into(),
            std::path::PathBuf::from("toolbar-helper.md"),
        ));
        let block_id = state
            .active_document()
            .unwrap()
            .blocks
            .id_at(0)
            .expect("table block");
        let mut tx = rune::Tx::default();

        // Seed cached cell rects and toolbar focus.
        {
            let doc = state.active_document_mut().unwrap();
            let mut rects = crate::document::TableLayoutRects::default();
            rects.record_cell(0, 0, [0.0, 0.0, 120.0, 28.0]);
            doc.table_cell_doc_rects.insert(block_id, rects);
            doc.focused_table_toolbar = Some(block_id);
        }

        // 1. No-op mutation (returning None) skips all side effects.
        let rev_before = state
            .active_document()
            .unwrap()
            .block_revs
            .get(&block_id)
            .copied()
            .unwrap_or(0);
        apply_table_toolbar_edit(&mut state, &mut tx, block_id, true, |t, _| {
            let (key, row_idx, row_id, cells) = t.delete_active_row_with_delta(block_id)?;
            Some((
                key,
                TableStructuralDelta::DeleteRow {
                    row_idx,
                    row_id,
                    cells,
                },
            ))
        });
        {
            let doc = state.active_document().unwrap();
            assert_eq!(
                doc.block_revs.get(&block_id).copied().unwrap_or(0),
                rev_before
            );
            assert!(doc.table_cell_doc_rects.contains_key(&block_id));
            assert_eq!(doc.focused_table_toolbar, Some(block_id));
            assert!(!doc.is_dirty());
            assert!(!doc.history.has_undo());
        }

        // 2. Non-layout edit (refresh_layout = false) preserves cached cell rects,
        //    bumps block rev, clears toolbar focus, and records undoable history.
        apply_table_toolbar_edit(&mut state, &mut tx, block_id, false, |t, _| {
            let (col_idx, before, after) = t.cycle_active_col_align_with_delta()?;
            let key = t.focus_cell(block_id, t.active_cell.0, t.active_cell.1);
            Some((
                key,
                TableStructuralDelta::SetColAlign {
                    col_idx,
                    before,
                    after,
                },
            ))
        });
        let rev_after_align = {
            let doc = state.active_document().unwrap();
            let rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
            assert!(rev > rev_before);
            assert!(doc.table_cell_doc_rects.contains_key(&block_id));
            assert_eq!(doc.focused_block, Some(block_id));
            assert_eq!(doc.focused_table_toolbar, None);
            assert!(doc.is_dirty());
            assert!(doc.history.has_undo());
            rev
        };

        // 3. Structural edit (refresh_layout = true) clears cached cell rects,
        //    refreshes block metadata, and bumps block rev.
        let height_before = state.active_document().unwrap().cached_row_heights[0];
        apply_table_toolbar_edit(&mut state, &mut tx, block_id, true, |t, _| {
            let (key, row_idx, row_id) = t.insert_row_below_with_delta(block_id);
            Some((key, TableStructuralDelta::InsertRow { row_idx, row_id }))
        });
        {
            let doc = state.active_document().unwrap();
            assert!(doc.block_revs.get(&block_id).copied().unwrap_or(0) > rev_after_align);
            assert!(!doc.table_cell_doc_rects.contains_key(&block_id));
            assert!(doc.cached_row_heights[0] > height_before);
            assert_eq!(doc.focused_block, Some(block_id));
            assert_eq!(doc.focused_table_toolbar, None);
        }
    }
}
