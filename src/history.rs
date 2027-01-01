use std::collections::VecDeque;
use std::sync::Arc;

use rune::{MarkRange, TextEdit};

use crate::doc_store::{
    BlockSlotSnapshot, BlockStore, BlockUrlSpansMap, ModeSwitchStoreSnapshot, TableCellUrlSpansMap,
    collect_editor_block_url_spans, rewrite_editor_block_urls,
};
use crate::document::DocumentMode;
use crate::format::{
    RemapBias, TextReplacementSpan, remap_mark_ranges, remap_offset, remap_selection_offsets,
    rewrite_text_edit_urls, rewrite_urls_with_spans,
};
use crate::rich_md::EditorBlock;

pub(crate) const MAX_HISTORY_ENTRIES: usize = 200;
const COALESCE_WINDOW_MS: u64 = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusAnchor {
    Rich {
        block_id: u64,
        caret: usize,
    },
    Code {
        block_id: u64,
        caret: usize,
    },
    Table {
        block_id: u64,
        cell: (usize, usize),
        caret: usize,
    },
    Frontmatter {
        block_id: u64,
        caret: usize,
    },
    MathBlock {
        block_id: u64,
        caret: usize,
    },
    FootnoteDef {
        block_id: u64,
        caret: usize,
    },
    Source {
        anchor: usize,
        caret: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModeSwitchDiff {
    /// Untouched `Preview -> Source` boundary requiring no canonicalization restore.
    None,
    /// Deferred `Source -> Preview` boundary sharing the pre-switch `Arc<str>` from `BlockStore`.
    Deferred(Arc<str>),
    /// `Preview -> Source` boundary after Preview was touched; must not cancel as a no-op.
    Touched,
}

impl ModeSwitchDiff {
    fn is_noop_cancellable(&self) -> bool {
        matches!(self, Self::None | Self::Deferred(_))
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HistoryOp {
    SpliceBlocks {
        index: usize,
        before: Vec<BlockSlotSnapshot>,
        after: Vec<BlockSlotSnapshot>,
    },
    PatchBlocks {
        patches: Vec<(usize, EditorBlock, EditorBlock)>,
    },
    MoveBlock {
        from: usize,
        to: usize,
    },
    TableCell {
        index: usize,
        block_id: u64,
        cell: (usize, usize),
        before: Box<TextEdit>,
        after: Box<TextEdit>,
    },
    TableInsertRow {
        index: usize,
        block_id: u64,
        row_idx: usize,
        row_id: u64,
    },
    TableDeleteRow {
        index: usize,
        block_id: u64,
        row_idx: usize,
        row_id: u64,
        cells: Vec<TextEdit>,
    },
    TableInsertCol {
        index: usize,
        block_id: u64,
        col_idx: usize,
        align: crate::table::TableAlign,
        header: Box<TextEdit>,
    },
    TableDeleteCol {
        index: usize,
        block_id: u64,
        col_idx: usize,
        align: crate::table::TableAlign,
        header: Box<TextEdit>,
        cells: Vec<TextEdit>,
    },
    TableSetColAlign {
        index: usize,
        block_id: u64,
        col_idx: usize,
        before: crate::table::TableAlign,
        after: crate::table::TableAlign,
    },
    CodeText {
        index: usize,
        block_id: u64,
        start: usize,
        removed: String,
        inserted: String,
    },
    RichText {
        index: usize,
        block_id: u64,
        start: usize,
        removed: String,
        inserted: String,
        marks: Option<(Vec<MarkRange>, Vec<MarkRange>)>,
    },
    SourceText {
        start: usize,
        removed: String,
        inserted: String,
    },
    ModeSwitch {
        from_mode: DocumentMode,
        to_mode: DocumentMode,
        diff: ModeSwitchDiff,
        preview_block_ids: Vec<u64>,
    },
}

impl HistoryOp {
    pub(crate) fn is_mode_switch(&self) -> bool {
        matches!(self, Self::ModeSwitch { .. })
    }

    fn is_inverse_noop_mode_switch(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (
                Self::ModeSwitch {
                    from_mode: f1,
                    to_mode: t1,
                    diff: d1,
                    ..
                },
                Self::ModeSwitch {
                    from_mode: f2,
                    to_mode: t2,
                    diff: d2,
                    ..
                },
            ) if f1 == t2 && t1 == f2 && d1.is_noop_cancellable() && d2.is_noop_cancellable()
        )
    }
}

/// Computes a contiguous UTF-8 byte-range patch `(start, removed, inserted)`
/// transforming `before` into `after`.
pub(crate) fn diff_source_text(before: &str, after: &str) -> (usize, String, String) {
    let b = before.as_bytes();
    let a = after.as_bytes();
    let min_len = b.len().min(a.len());

    let mut prefix = 0usize;
    while prefix + 4096 <= min_len && b[prefix..prefix + 4096] == a[prefix..prefix + 4096] {
        prefix += 4096;
    }
    while prefix + 64 <= min_len && b[prefix..prefix + 64] == a[prefix..prefix + 64] {
        prefix += 64;
    }
    while prefix < min_len && b[prefix] == a[prefix] {
        prefix += 1;
    }
    prefix = before.floor_char_boundary(prefix);

    let max_suffix = (b.len() - prefix).min(a.len() - prefix);
    let mut suffix = 0usize;
    while suffix + 4096 <= max_suffix
        && b[b.len() - suffix - 4096..b.len() - suffix]
            == a[a.len() - suffix - 4096..a.len() - suffix]
    {
        suffix += 4096;
    }
    while suffix + 64 <= max_suffix
        && b[b.len() - suffix - 64..b.len() - suffix] == a[a.len() - suffix - 64..a.len() - suffix]
    {
        suffix += 64;
    }
    while suffix < max_suffix && b[b.len() - 1 - suffix] == a[a.len() - 1 - suffix] {
        suffix += 1;
    }
    let b_end = before.ceil_char_boundary(b.len() - suffix);
    let a_end = a.len() - (b.len() - b_end);
    (
        prefix,
        before[prefix..b_end].to_owned(),
        after[prefix..a_end].to_owned(),
    )
}

/// Composes two adjacent or overlapping `SourceText` patches in place in O(delta) time.
/// Returns `false` if the patches are disjoint (separated by untouched bytes).
fn compose_source_patch(
    top_start: &mut usize,
    top_removed: &mut String,
    top_inserted: &mut String,
    new_start: usize,
    new_removed: &str,
    new_inserted: &str,
) -> bool {
    let s1 = *top_start;
    let Some(e1) = s1.checked_add(top_inserted.len()) else {
        return false;
    };
    let s2 = new_start;
    let Some(e2) = s2.checked_add(new_removed.len()) else {
        return false;
    };
    if s2 > e1 || e2 < s1 {
        return false;
    }

    let left_len = s1.saturating_sub(s2);
    let right_len = e2.saturating_sub(e1);
    let right_start = new_removed.len() - right_len;
    let ov_start = s2.saturating_sub(s1);
    let ov_end = (e2 - s1).min(top_inserted.len());

    if !new_removed.is_char_boundary(left_len)
        || !new_removed.is_char_boundary(right_start)
        || !top_inserted.is_char_boundary(ov_start)
        || !top_inserted.is_char_boundary(ov_end)
    {
        return false;
    }

    if left_len > 0 {
        top_removed.insert_str(0, &new_removed[..left_len]);
    }
    if right_len > 0 {
        top_removed.push_str(&new_removed[right_start..]);
    }
    top_inserted.replace_range(ov_start..ov_end, new_inserted);
    *top_start = s1.min(s2);
    true
}

#[derive(Clone, Debug)]
pub(crate) struct HistoryEntry {
    pub(crate) before_rev: u64,
    pub(crate) after_rev: u64,
    pub(crate) op: HistoryOp,
    pub(crate) before_focus: Option<FocusAnchor>,
    pub(crate) after_focus: Option<FocusAnchor>,
    pub(crate) coalesce_key: Option<u64>,
    pub(crate) timestamp_ms: u64,
}

pub(crate) struct PoppedModeSwitch {
    pub(crate) entry: HistoryEntry,
    cancelled_inverse: Option<HistoryEntry>,
}

pub(crate) struct HistoryRewriteContext<'a> {
    pub(crate) source_spans: Vec<TextReplacementSpan>,
    pub(crate) block_spans: BlockUrlSpansMap,
    pub(crate) table_cell_spans: TableCellUrlSpansMap,
    pub(crate) current_blocks: Option<&'a BlockStore>,
    pub(crate) mode_switch_snapshots: &'a VecDeque<(u64, Vec<u64>, ModeSwitchStoreSnapshot)>,
}

enum PreviewRawCtx<'a> {
    Live(&'a BlockStore),
    Snapshot(&'a ModeSwitchStoreSnapshot),
    None,
}

impl<'a> PreviewRawCtx<'a> {
    fn collect_slot_spans(
        &self,
        slot: &BlockSlotSnapshot,
        replacements: &[(String, String)],
        block_spans: &mut BlockUrlSpansMap,
        table_cell_spans: &mut TableCellUrlSpansMap,
    ) {
        match self {
            Self::Live(blocks) => {
                blocks.collect_slot_spans(slot, replacements, block_spans, table_cell_spans);
            }
            Self::Snapshot(snap) => {
                snap.collect_slot_spans(slot, replacements, block_spans, table_cell_spans);
            }
            Self::None => {
                if let BlockSlotSnapshot::Edited(block) = slot {
                    collect_editor_block_url_spans(
                        block,
                        replacements,
                        block_spans,
                        table_cell_spans,
                    );
                }
            }
        }
    }

    fn rewrite_slot_snapshot(
        &self,
        slot: &mut BlockSlotSnapshot,
        replacements: &[(String, String)],
    ) -> bool {
        match self {
            Self::Live(blocks) => blocks.rewrite_slot_snapshot(slot, replacements),
            Self::Snapshot(snap) => snap.rewrite_slot_snapshot(slot, replacements),
            Self::None => match slot {
                BlockSlotSnapshot::Edited(block) => rewrite_editor_block_urls(block, replacements),
                BlockSlotSnapshot::Raw(_) => false,
            },
        }
    }
}

struct HistoryWalkState<'a> {
    source_spans: Vec<TextReplacementSpan>,
    block_spans: BlockUrlSpansMap,
    table_cell_spans: TableCellUrlSpansMap,
    preview_raw: PreviewRawCtx<'a>,
}

impl<'a> HistoryWalkState<'a> {
    fn from_context(ctx: &HistoryRewriteContext<'a>) -> Self {
        Self {
            source_spans: ctx.source_spans.clone(),
            block_spans: ctx.block_spans.clone(),
            table_cell_spans: ctx.table_cell_spans.clone(),
            preview_raw: match ctx.current_blocks {
                Some(blocks) => PreviewRawCtx::Live(blocks),
                None => PreviewRawCtx::None,
            },
        }
    }

    fn remap_focus(&self, focus: Option<FocusAnchor>) -> Option<FocusAnchor> {
        let focus = focus?;
        Some(match focus {
            FocusAnchor::Source { anchor, caret } => {
                let (a, c) = remap_selection_offsets(anchor, caret, &self.source_spans);
                FocusAnchor::Source {
                    anchor: a,
                    caret: c,
                }
            }
            FocusAnchor::Rich { block_id, caret } => FocusAnchor::Rich {
                block_id,
                caret: self
                    .block_spans
                    .get(&block_id)
                    .map_or(caret, |s| remap_offset(caret, s, RemapBias::End)),
            },
            FocusAnchor::Code { block_id, caret } => FocusAnchor::Code {
                block_id,
                caret: self
                    .block_spans
                    .get(&block_id)
                    .map_or(caret, |s| remap_offset(caret, s, RemapBias::End)),
            },
            FocusAnchor::Frontmatter { block_id, caret } => FocusAnchor::Frontmatter {
                block_id,
                caret: self
                    .block_spans
                    .get(&block_id)
                    .map_or(caret, |s| remap_offset(caret, s, RemapBias::End)),
            },
            FocusAnchor::MathBlock { block_id, caret } => FocusAnchor::MathBlock {
                block_id,
                caret: self
                    .block_spans
                    .get(&block_id)
                    .map_or(caret, |s| remap_offset(caret, s, RemapBias::End)),
            },
            FocusAnchor::FootnoteDef { block_id, caret } => FocusAnchor::FootnoteDef {
                block_id,
                caret: self
                    .block_spans
                    .get(&block_id)
                    .map_or(caret, |s| remap_offset(caret, s, RemapBias::End)),
            },
            FocusAnchor::Table {
                block_id,
                cell,
                caret,
            } => FocusAnchor::Table {
                block_id,
                cell,
                caret: self
                    .table_cell_spans
                    .get(&(block_id, cell))
                    .map_or(caret, |s| remap_offset(caret, s, RemapBias::End)),
            },
        })
    }
}

fn step_text_delta_spans(
    start: &mut usize,
    removed: &mut String,
    inserted: &mut String,
    current_spans: &mut Vec<TextReplacementSpan>,
    replacements: &[(String, String)],
    backward: bool,
) -> Result<(Vec<TextReplacementSpan>, Vec<TextReplacementSpan>), ()> {
    let edit_start = *start;
    let (active_str, opposite_str) = if backward {
        (inserted, removed)
    } else {
        (removed, inserted)
    };
    let active_len = active_str.len();
    let opposite_len = opposite_str.len();
    let edit_active_end = edit_start.checked_add(active_len).ok_or(())?;
    let right_shift = opposite_len as isize - active_len as isize;

    let active_spans = current_spans.clone();
    let mut left_spans = Vec::new();
    let mut expected_inside = Vec::new();
    let mut right_spans = Vec::new();
    let mut left_delta: isize = 0;

    for span in &active_spans {
        if span.old_end <= edit_start {
            left_spans.push(*span);
            left_delta += span.new_len as isize - (span.old_end - span.old_start) as isize;
        } else if span.old_start >= edit_active_end {
            let shifted_start = span.old_start.checked_add_signed(right_shift).ok_or(())?;
            let shifted_end = span.old_end.checked_add_signed(right_shift).ok_or(())?;
            right_spans.push(TextReplacementSpan {
                old_start: shifted_start,
                old_end: shifted_end,
                new_len: span.new_len,
            });
        } else if edit_start <= span.old_start && span.old_end <= edit_active_end {
            expected_inside.push(TextReplacementSpan {
                old_start: span.old_start - edit_start,
                old_end: span.old_end - edit_start,
                new_len: span.new_len,
            });
        } else {
            return Err(());
        }
    }

    let rewritten_active = rewrite_urls_with_spans(active_str, replacements, true);
    match (rewritten_active, expected_inside.is_empty()) {
        (Some((new_active, actual_inside)), false) if actual_inside == expected_inside => {
            *active_str = new_active;
        }
        (None, true) => {}
        _ => return Err(()),
    }

    let mut opposite_inside_spans = Vec::new();
    if let Some((new_opposite, local_spans)) =
        rewrite_urls_with_spans(opposite_str, replacements, true)
    {
        *opposite_str = new_opposite;
        for ls in local_spans {
            opposite_inside_spans.push(TextReplacementSpan {
                old_start: edit_start + ls.old_start,
                old_end: edit_start + ls.old_end,
                new_len: ls.new_len,
            });
        }
    }

    let mut next_spans =
        Vec::with_capacity(left_spans.len() + opposite_inside_spans.len() + right_spans.len());
    next_spans.extend(left_spans);
    next_spans.extend(opposite_inside_spans);
    next_spans.extend(right_spans);

    *start = edit_start.checked_add_signed(left_delta).ok_or(())?;
    *current_spans = next_spans.clone();

    if backward {
        Ok((next_spans, active_spans))
    } else {
        Ok((active_spans, next_spans))
    }
}

fn find_mode_switch_snapshot<'a>(
    snapshots: &'a VecDeque<(u64, Vec<u64>, ModeSwitchStoreSnapshot)>,
    rev: u64,
    preview_block_ids: &[u64],
) -> Option<&'a ModeSwitchStoreSnapshot> {
    snapshots
        .iter()
        .rev()
        .find(|(r, ids, _)| *r == rev && ids.as_slice() == preview_block_ids)
        .map(|(_, _, snap)| snap)
}

fn rewrite_history_entry<'a>(
    entry: &mut HistoryEntry,
    replacements: &[(String, String)],
    state: &mut HistoryWalkState<'a>,
    snapshots: &'a VecDeque<(u64, Vec<u64>, ModeSwitchStoreSnapshot)>,
    backward: bool,
) -> Result<(), ()> {
    match &mut entry.op {
        HistoryOp::SourceText {
            start,
            removed,
            inserted,
        } => {
            let (before_spans, after_spans) = step_text_delta_spans(
                start,
                removed,
                inserted,
                &mut state.source_spans,
                replacements,
                backward,
            )?;
            if let Some(FocusAnchor::Source { anchor, caret }) = entry.before_focus {
                let (a, c) = remap_selection_offsets(anchor, caret, &before_spans);
                entry.before_focus = Some(FocusAnchor::Source {
                    anchor: a,
                    caret: c,
                });
            }
            if let Some(FocusAnchor::Source { anchor, caret }) = entry.after_focus {
                let (a, c) = remap_selection_offsets(anchor, caret, &after_spans);
                entry.after_focus = Some(FocusAnchor::Source {
                    anchor: a,
                    caret: c,
                });
            }
            Ok(())
        }
        HistoryOp::CodeText {
            block_id,
            start,
            removed,
            inserted,
            ..
        } => {
            let mut spans = state.block_spans.remove(block_id).unwrap_or_default();
            let (before_spans, after_spans) = step_text_delta_spans(
                start,
                removed,
                inserted,
                &mut spans,
                replacements,
                backward,
            )?;
            if !spans.is_empty() {
                state.block_spans.insert(*block_id, spans);
            }
            if let Some(
                FocusAnchor::Code {
                    block_id: bid,
                    caret,
                }
                | FocusAnchor::Frontmatter {
                    block_id: bid,
                    caret,
                }
                | FocusAnchor::MathBlock {
                    block_id: bid,
                    caret,
                },
            ) = &mut entry.before_focus
                && *bid == *block_id
            {
                *caret = remap_offset(*caret, &before_spans, RemapBias::End);
            }
            if let Some(
                FocusAnchor::Code {
                    block_id: bid,
                    caret,
                }
                | FocusAnchor::Frontmatter {
                    block_id: bid,
                    caret,
                }
                | FocusAnchor::MathBlock {
                    block_id: bid,
                    caret,
                },
            ) = &mut entry.after_focus
                && *bid == *block_id
            {
                *caret = remap_offset(*caret, &after_spans, RemapBias::End);
            }
            Ok(())
        }
        HistoryOp::RichText {
            block_id,
            start,
            removed,
            inserted,
            marks,
            ..
        } => {
            let mut spans = state.block_spans.remove(block_id).unwrap_or_default();
            let (before_spans, after_spans) = step_text_delta_spans(
                start,
                removed,
                inserted,
                &mut spans,
                replacements,
                backward,
            )?;
            if !spans.is_empty() {
                state.block_spans.insert(*block_id, spans);
            }
            if let Some((before_marks, after_marks)) = marks {
                let (next_before, _) =
                    remap_mark_ranges(before_marks, &before_spans, replacements, None);
                let (next_after, _) =
                    remap_mark_ranges(after_marks, &after_spans, replacements, None);
                *before_marks = next_before;
                *after_marks = next_after;
            }
            if let Some(
                FocusAnchor::Rich {
                    block_id: bid,
                    caret,
                }
                | FocusAnchor::FootnoteDef {
                    block_id: bid,
                    caret,
                },
            ) = &mut entry.before_focus
                && *bid == *block_id
            {
                *caret = remap_offset(*caret, &before_spans, RemapBias::End);
            }
            if let Some(
                FocusAnchor::Rich {
                    block_id: bid,
                    caret,
                }
                | FocusAnchor::FootnoteDef {
                    block_id: bid,
                    caret,
                },
            ) = &mut entry.after_focus
                && *bid == *block_id
            {
                *caret = remap_offset(*caret, &after_spans, RemapBias::End);
            }
            Ok(())
        }
        HistoryOp::SpliceBlocks { before, after, .. } => {
            if backward {
                entry.after_focus = state.remap_focus(entry.after_focus);
                for slot in before.iter() {
                    state.preview_raw.collect_slot_spans(
                        slot,
                        replacements,
                        &mut state.block_spans,
                        &mut state.table_cell_spans,
                    );
                }
                entry.before_focus = state.remap_focus(entry.before_focus);
            } else {
                entry.before_focus = state.remap_focus(entry.before_focus);
                for slot in after.iter() {
                    state.preview_raw.collect_slot_spans(
                        slot,
                        replacements,
                        &mut state.block_spans,
                        &mut state.table_cell_spans,
                    );
                }
                entry.after_focus = state.remap_focus(entry.after_focus);
            }
            for slot in before.iter_mut() {
                state.preview_raw.rewrite_slot_snapshot(slot, replacements);
            }
            for slot in after.iter_mut() {
                state.preview_raw.rewrite_slot_snapshot(slot, replacements);
            }
            Ok(())
        }
        HistoryOp::PatchBlocks { patches } => {
            if backward {
                entry.after_focus = state.remap_focus(entry.after_focus);
                for (_, before_block, _) in patches.iter() {
                    collect_editor_block_url_spans(
                        before_block,
                        replacements,
                        &mut state.block_spans,
                        &mut state.table_cell_spans,
                    );
                }
                entry.before_focus = state.remap_focus(entry.before_focus);
            } else {
                entry.before_focus = state.remap_focus(entry.before_focus);
                for (_, _, after_block) in patches.iter() {
                    collect_editor_block_url_spans(
                        after_block,
                        replacements,
                        &mut state.block_spans,
                        &mut state.table_cell_spans,
                    );
                }
                entry.after_focus = state.remap_focus(entry.after_focus);
            }
            for (_, before_block, after_block) in patches.iter_mut() {
                rewrite_editor_block_urls(before_block, replacements);
                rewrite_editor_block_urls(after_block, replacements);
            }
            Ok(())
        }
        HistoryOp::TableCell {
            block_id,
            cell,
            before,
            after,
            ..
        } => {
            let before_spans =
                rewrite_text_edit_urls(before, replacements, true).unwrap_or_default();
            let after_spans = rewrite_text_edit_urls(after, replacements, true).unwrap_or_default();
            let next_spans = if backward {
                before_spans.clone()
            } else {
                after_spans.clone()
            };
            if next_spans.is_empty() {
                state.table_cell_spans.remove(&(*block_id, *cell));
            } else {
                state
                    .table_cell_spans
                    .insert((*block_id, *cell), next_spans);
            }
            if let Some(FocusAnchor::Table {
                block_id: bid,
                cell: c,
                caret,
            }) = &mut entry.before_focus
                && *bid == *block_id
                && *c == *cell
            {
                *caret = remap_offset(*caret, &before_spans, RemapBias::End);
            }
            if let Some(FocusAnchor::Table {
                block_id: bid,
                cell: c,
                caret,
            }) = &mut entry.after_focus
                && *bid == *block_id
                && *c == *cell
            {
                *caret = remap_offset(*caret, &after_spans, RemapBias::End);
            }
            Ok(())
        }
        HistoryOp::TableDeleteRow { cells, .. } => {
            entry.before_focus = state.remap_focus(entry.before_focus);
            entry.after_focus = state.remap_focus(entry.after_focus);
            for cell in cells.iter_mut() {
                rewrite_text_edit_urls(cell, replacements, true);
            }
            Ok(())
        }
        HistoryOp::TableInsertCol { header, .. } => {
            entry.before_focus = state.remap_focus(entry.before_focus);
            entry.after_focus = state.remap_focus(entry.after_focus);
            rewrite_text_edit_urls(header, replacements, true);
            Ok(())
        }
        HistoryOp::TableDeleteCol { header, cells, .. } => {
            entry.before_focus = state.remap_focus(entry.before_focus);
            entry.after_focus = state.remap_focus(entry.after_focus);
            rewrite_text_edit_urls(header, replacements, true);
            for cell in cells.iter_mut() {
                rewrite_text_edit_urls(cell, replacements, true);
            }
            Ok(())
        }
        HistoryOp::MoveBlock { .. }
        | HistoryOp::TableInsertRow { .. }
        | HistoryOp::TableSetColAlign { .. } => {
            entry.before_focus = state.remap_focus(entry.before_focus);
            entry.after_focus = state.remap_focus(entry.after_focus);
            Ok(())
        }
        HistoryOp::ModeSwitch {
            from_mode,
            to_mode,
            diff,
            preview_block_ids,
        } => {
            let (target_mode, target_rev) = if backward {
                (*from_mode, entry.before_rev)
            } else {
                (*to_mode, entry.after_rev)
            };
            if backward {
                entry.after_focus = state.remap_focus(entry.after_focus);
            } else {
                entry.before_focus = state.remap_focus(entry.before_focus);
            }
            let rewritten_deferred = match diff {
                ModeSwitchDiff::Deferred(raw_source) => {
                    rewrite_urls_with_spans(raw_source, replacements, true)
                }
                ModeSwitchDiff::None | ModeSwitchDiff::Touched => None,
            };
            match target_mode {
                DocumentMode::Source => {
                    state.source_spans = if let Some((_, ref spans)) = rewritten_deferred {
                        spans.clone()
                    } else if matches!(diff, ModeSwitchDiff::Deferred(_)) {
                        Vec::new()
                    } else if let Some(snap) =
                        find_mode_switch_snapshot(snapshots, target_rev, preview_block_ids)
                    {
                        let md = snap.to_markdown_for_history();
                        rewrite_urls_with_spans(&md, replacements, true)
                            .map(|(_, spans)| spans)
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                }
                DocumentMode::Preview => {
                    if let Some(snap) =
                        find_mode_switch_snapshot(snapshots, target_rev, preview_block_ids)
                    {
                        let (bs, tcs) = snap.collect_url_rewrite_spans(replacements);
                        state.block_spans = bs;
                        state.table_cell_spans = tcs;
                        state.preview_raw = PreviewRawCtx::Snapshot(snap);
                    } else {
                        state.block_spans.clear();
                        state.table_cell_spans.clear();
                        state.preview_raw = PreviewRawCtx::None;
                    }
                }
            }
            if backward {
                entry.before_focus = state.remap_focus(entry.before_focus);
            } else {
                entry.after_focus = state.remap_focus(entry.after_focus);
            }
            if let (ModeSwitchDiff::Deferred(raw_source), Some((new_raw, _))) =
                (diff, rewritten_deferred)
            {
                *raw_source = Arc::from(new_raw);
            }
            Ok(())
        }
    }
}

#[derive(Default)]
pub(crate) struct DocumentHistory {
    undo_stack: VecDeque<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
}

impl DocumentHistory {
    pub(crate) fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    pub(crate) fn push(&mut self, entry: HistoryEntry) {
        self.redo_stack.clear();

        if let Some(key) = entry.coalesce_key
            && let Some(top) = self.undo_stack.back_mut()
            && top.coalesce_key == Some(key)
            && entry.timestamp_ms.saturating_sub(top.timestamp_ms) <= COALESCE_WINDOW_MS
        {
            match (&mut top.op, &entry.op) {
                (
                    HistoryOp::SpliceBlocks {
                        index: top_idx,
                        before: top_before,
                        after: top_after,
                    },
                    HistoryOp::SpliceBlocks {
                        index: new_idx,
                        after: new_after,
                        ..
                    },
                ) if top_idx == new_idx && top_before.len() == 1 && new_after.len() == 1 => {
                    if let HistoryOp::SpliceBlocks { after, .. } = entry.op {
                        *top_after = after;
                    }
                    top.after_rev = entry.after_rev;
                    top.after_focus = entry.after_focus;
                    top.timestamp_ms = entry.timestamp_ms;
                    return;
                }
                (
                    HistoryOp::TableCell {
                        index: top_idx,
                        block_id: top_bid,
                        cell: top_cell,
                        after: top_after,
                        ..
                    },
                    HistoryOp::TableCell {
                        index: new_idx,
                        block_id: new_bid,
                        cell: new_cell,
                        ..
                    },
                ) if top_idx == new_idx && top_bid == new_bid && top_cell == new_cell => {
                    if let HistoryOp::TableCell { after, .. } = entry.op {
                        *top_after = after;
                    }
                    top.after_rev = entry.after_rev;
                    top.after_focus = entry.after_focus;
                    top.timestamp_ms = entry.timestamp_ms;
                    return;
                }
                (
                    HistoryOp::CodeText {
                        index: top_idx,
                        block_id: top_bid,
                        start: top_start,
                        removed: top_removed,
                        inserted: top_inserted,
                    },
                    HistoryOp::CodeText {
                        index: new_idx,
                        block_id: new_bid,
                        start: new_start,
                        removed: new_removed,
                        inserted: new_inserted,
                    },
                ) if top_idx == new_idx && top_bid == new_bid => {
                    if compose_source_patch(
                        top_start,
                        top_removed,
                        top_inserted,
                        *new_start,
                        new_removed,
                        new_inserted,
                    ) {
                        top.after_rev = entry.after_rev;
                        top.after_focus = entry.after_focus;
                        top.timestamp_ms = entry.timestamp_ms;
                        return;
                    }
                }
                (
                    HistoryOp::RichText {
                        index: top_idx,
                        block_id: top_bid,
                        start: top_start,
                        removed: top_removed,
                        inserted: top_inserted,
                        marks: top_marks,
                    },
                    HistoryOp::RichText {
                        index: new_idx,
                        block_id: new_bid,
                        start: new_start,
                        removed: new_removed,
                        inserted: new_inserted,
                        ..
                    },
                ) if top_idx == new_idx && top_bid == new_bid => {
                    if compose_source_patch(
                        top_start,
                        top_removed,
                        top_inserted,
                        *new_start,
                        new_removed,
                        new_inserted,
                    ) {
                        if let HistoryOp::RichText {
                            marks: new_marks, ..
                        } = entry.op
                            && let Some((new_before, new_after)) = new_marks
                        {
                            match top_marks {
                                Some((top_before, top_after)) => {
                                    if *top_before == new_after {
                                        *top_marks = None;
                                    } else {
                                        *top_after = new_after;
                                    }
                                }
                                None => {
                                    *top_marks = Some((new_before, new_after));
                                }
                            }
                        }
                        top.after_rev = entry.after_rev;
                        top.after_focus = entry.after_focus;
                        top.timestamp_ms = entry.timestamp_ms;
                        return;
                    }
                }
                (
                    HistoryOp::SourceText {
                        start: top_start,
                        removed: top_removed,
                        inserted: top_inserted,
                    },
                    HistoryOp::SourceText {
                        start: new_start,
                        removed: new_removed,
                        inserted: new_inserted,
                    },
                ) => {
                    if compose_source_patch(
                        top_start,
                        top_removed,
                        top_inserted,
                        *new_start,
                        new_removed,
                        new_inserted,
                    ) {
                        top.after_rev = entry.after_rev;
                        top.after_focus = entry.after_focus;
                        top.timestamp_ms = entry.timestamp_ms;
                        return;
                    }
                }
                _ => {}
            }
        }

        if self.undo_stack.len() >= MAX_HISTORY_ENTRIES {
            self.undo_stack.pop_front();
            self.trim_leading_mode_switches();
        }
        self.undo_stack.push_back(entry);
    }

    fn trim_leading_mode_switches(&mut self) {
        while self
            .undo_stack
            .front()
            .is_some_and(|e| e.op.is_mode_switch())
        {
            self.undo_stack.pop_front();
        }
    }

    /// Records a mode-switch boundary without clearing `redo_stack`.
    /// Cancels consecutive inverse no-op boundaries so repeated round-trip
    /// toggles do not bloat either stack.
    pub(crate) fn record_mode_switch(
        &mut self,
        undo_entry: HistoryEntry,
        redo_entry: HistoryEntry,
    ) {
        if !self.undo_stack.is_empty() {
            let cancels_top = self
                .undo_stack
                .back()
                .is_some_and(|top| top.op.is_inverse_noop_mode_switch(&undo_entry.op));
            if cancels_top {
                self.undo_stack.pop_back();
            } else {
                if self.undo_stack.len() >= MAX_HISTORY_ENTRIES {
                    self.undo_stack.pop_front();
                    self.trim_leading_mode_switches();
                }
                if !self.undo_stack.is_empty() {
                    self.undo_stack.push_back(undo_entry);
                }
            }
        }

        if !self.redo_stack.is_empty() {
            let cancels_top = self
                .redo_stack
                .last()
                .is_some_and(|top| top.op.is_inverse_noop_mode_switch(&redo_entry.op));
            if cancels_top {
                self.redo_stack.pop();
            } else {
                self.redo_stack.push(redo_entry);
            }
        }
    }

    pub(crate) fn has_any_entries(&self) -> bool {
        !self.undo_stack.is_empty() || !self.redo_stack.is_empty()
    }

    pub(crate) fn has_undo(&self) -> bool {
        self.undo_stack.iter().any(|e| !e.op.is_mode_switch())
    }

    pub(crate) fn has_redo(&self) -> bool {
        self.redo_stack.iter().any(|e| !e.op.is_mode_switch())
    }

    pub(crate) fn pop_undo_mode_switch_tracked(&mut self) -> Option<PoppedModeSwitch> {
        if !self
            .undo_stack
            .back()
            .is_some_and(|e| e.op.is_mode_switch())
        {
            return None;
        }
        let entry = self.undo_stack.pop_back()?;
        let cancels_redo = self
            .redo_stack
            .last()
            .is_some_and(|top| top.op.is_inverse_noop_mode_switch(&entry.op));
        let cancelled_inverse = if cancels_redo {
            self.redo_stack.pop()
        } else {
            self.redo_stack.push(entry.clone());
            None
        };
        Some(PoppedModeSwitch {
            entry,
            cancelled_inverse,
        })
    }

    pub(crate) fn pop_redo_mode_switch_tracked(&mut self) -> Option<PoppedModeSwitch> {
        if !self
            .redo_stack
            .last()
            .is_some_and(|e| e.op.is_mode_switch())
        {
            return None;
        }
        let entry = self.redo_stack.pop()?;
        let cancels_undo = self
            .undo_stack
            .back()
            .is_some_and(|top| top.op.is_inverse_noop_mode_switch(&entry.op));
        let cancelled_inverse = if cancels_undo {
            self.undo_stack.pop_back()
        } else {
            if self.undo_stack.len() >= MAX_HISTORY_ENTRIES {
                self.undo_stack.pop_front();
                self.trim_leading_mode_switches();
            }
            self.undo_stack.push_back(entry.clone());
            None
        };
        Some(PoppedModeSwitch {
            entry,
            cancelled_inverse,
        })
    }

    pub(crate) fn rollback_pop_undo(&mut self, popped_switches: Vec<PoppedModeSwitch>) {
        if let Some(entry) = self.redo_stack.pop() {
            self.undo_stack.push_back(entry);
        }
        for ms in popped_switches.into_iter().rev() {
            if let Some(inv) = ms.cancelled_inverse {
                self.redo_stack.push(inv);
            } else {
                let _ = self.redo_stack.pop();
            }
            self.undo_stack.push_back(ms.entry);
        }
    }

    pub(crate) fn rollback_pop_redo(&mut self, popped_switches: Vec<PoppedModeSwitch>) {
        if let Some(entry) = self.undo_stack.pop_back() {
            self.redo_stack.push(entry);
        }
        for ms in popped_switches.into_iter().rev() {
            if let Some(inv) = ms.cancelled_inverse {
                self.undo_stack.push_back(inv);
            } else {
                let _ = self.undo_stack.pop_back();
            }
            self.redo_stack.push(ms.entry);
        }
    }

    pub(crate) fn rewrite_urls(
        &mut self,
        replacements: &[(String, String)],
        ctx: &HistoryRewriteContext<'_>,
    ) {
        if replacements.is_empty() || !self.has_any_entries() {
            return;
        }
        let mut undo_state = HistoryWalkState::from_context(ctx);
        let mut incompatible_undo: Option<usize> = None;
        for idx in (0..self.undo_stack.len()).rev() {
            if rewrite_history_entry(
                &mut self.undo_stack[idx],
                replacements,
                &mut undo_state,
                ctx.mode_switch_snapshots,
                true,
            )
            .is_err()
            {
                incompatible_undo = Some(idx);
                break;
            }
        }
        if let Some(idx) = incompatible_undo {
            self.undo_stack.drain(0..=idx);
            self.trim_leading_mode_switches();
        }

        let mut redo_state = HistoryWalkState::from_context(ctx);
        let mut incompatible_redo: Option<usize> = None;
        for idx in (0..self.redo_stack.len()).rev() {
            if rewrite_history_entry(
                &mut self.redo_stack[idx],
                replacements,
                &mut redo_state,
                ctx.mode_switch_snapshots,
                false,
            )
            .is_err()
            {
                incompatible_redo = Some(idx);
                break;
            }
        }
        if let Some(idx) = incompatible_redo {
            self.redo_stack.drain(0..=idx);
            while self
                .redo_stack
                .first()
                .is_some_and(|e| e.op.is_mode_switch())
            {
                self.redo_stack.remove(0);
            }
        }
    }

    pub(crate) fn pop_undo(&mut self) -> Option<&HistoryEntry> {
        let entry = self.undo_stack.pop_back()?;
        self.redo_stack.push(entry);
        self.redo_stack.last()
    }

    pub(crate) fn pop_redo(&mut self) -> Option<&HistoryEntry> {
        let entry = self.redo_stack.pop()?;
        if self.undo_stack.len() >= MAX_HISTORY_ENTRIES {
            self.undo_stack.pop_front();
            self.trim_leading_mode_switches();
        }
        self.undo_stack.push_back(entry);
        self.undo_stack.back()
    }

    #[cfg(test)]
    pub(crate) fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    #[cfg(test)]
    pub(crate) fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    #[cfg(test)]
    pub(crate) fn top_undo_op(&self) -> Option<&HistoryOp> {
        self.undo_stack.back().map(|e| &e.op)
    }

    #[cfg(test)]
    pub(crate) fn source_text_heap_bytes(&self) -> usize {
        self.undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .map(|entry| match &entry.op {
                HistoryOp::SourceText {
                    removed, inserted, ..
                } => removed.len() + inserted.len(),
                _ => 0,
            })
            .sum()
    }

    #[cfg(test)]
    pub(crate) fn history_heap_bytes(&self) -> usize {
        fn text_edit_bytes(edit: &TextEdit) -> usize {
            edit.text.len() + std::mem::size_of_val(edit.marks())
        }

        fn block_bytes(block: &EditorBlock) -> usize {
            match block {
                EditorBlock::Rich { edit, .. } => text_edit_bytes(edit),
                EditorBlock::Code { language, edit, .. } => {
                    edit.text.len() + language.as_ref().map_or(0, String::len)
                }
                EditorBlock::Frontmatter { edit, .. } | EditorBlock::MathBlock { edit, .. } => {
                    edit.text.len()
                }
                EditorBlock::FootnoteDef { label, edit, .. } => label.len() + text_edit_bytes(edit),
                EditorBlock::Table { table, .. } => {
                    let headers: usize = table.headers.iter().map(text_edit_bytes).sum();
                    let rows: usize = table
                        .rows
                        .iter()
                        .flat_map(|r| r.iter())
                        .map(text_edit_bytes)
                        .sum();
                    headers
                        + rows
                        + table.row_revs.len() * std::mem::size_of::<u64>()
                        + table.row_ids.len() * std::mem::size_of::<u64>()
                        + table.alignments.len() * std::mem::size_of::<crate::table::TableAlign>()
                }
                EditorBlock::Rule { .. } | EditorBlock::Toc { .. } => 0,
                EditorBlock::Html { raw, .. } => raw.len(),
                EditorBlock::Image {
                    alt, url, title, ..
                } => alt.len() + url.len() + title.as_ref().map_or(0, String::len),
            }
        }

        fn slot_snapshot_bytes(slot: &BlockSlotSnapshot) -> usize {
            match slot {
                BlockSlotSnapshot::Raw(meta) => meta.heap_bytes(),
                BlockSlotSnapshot::Edited(block) => block_bytes(block),
            }
        }

        self.undo_stack
            .iter()
            .chain(self.redo_stack.iter())
            .map(|entry| match &entry.op {
                HistoryOp::SpliceBlocks { before, after, .. } => {
                    before.iter().map(slot_snapshot_bytes).sum::<usize>()
                        + after.iter().map(slot_snapshot_bytes).sum::<usize>()
                }
                HistoryOp::PatchBlocks { patches } => patches
                    .iter()
                    .map(|(_, before, after)| block_bytes(before) + block_bytes(after))
                    .sum(),
                HistoryOp::MoveBlock { .. } => 0,
                HistoryOp::TableCell { before, after, .. } => {
                    text_edit_bytes(before) + text_edit_bytes(after)
                }
                HistoryOp::TableInsertRow { .. } | HistoryOp::TableSetColAlign { .. } => 0,
                HistoryOp::TableDeleteRow { cells, .. } => cells.iter().map(text_edit_bytes).sum(),
                HistoryOp::TableInsertCol { header, .. } => text_edit_bytes(header),
                HistoryOp::TableDeleteCol { header, cells, .. } => {
                    text_edit_bytes(header) + cells.iter().map(text_edit_bytes).sum::<usize>()
                }
                HistoryOp::CodeText {
                    removed, inserted, ..
                }
                | HistoryOp::SourceText {
                    removed, inserted, ..
                } => removed.len() + inserted.len(),
                HistoryOp::RichText {
                    removed,
                    inserted,
                    marks,
                    ..
                } => {
                    removed.len()
                        + inserted.len()
                        + marks.as_ref().map_or(0, |(b, a)| {
                            (b.len() + a.len()) * std::mem::size_of::<MarkRange>()
                        })
                }
                HistoryOp::ModeSwitch {
                    diff,
                    preview_block_ids,
                    ..
                } => {
                    let diff_bytes = match diff {
                        ModeSwitchDiff::None | ModeSwitchDiff::Touched => 0,
                        ModeSwitchDiff::Deferred(raw_source) => raw_source.len(),
                    };
                    diff_bytes + preview_block_ids.len() * std::mem::size_of::<u64>()
                }
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_md::{RichBlockKind, new_rich_edit};

    fn rich_block(id: u64, text: &str) -> EditorBlock {
        EditorBlock::Rich {
            id,
            kind: RichBlockKind::Paragraph,
            edit: new_rich_edit(text, Vec::new()),
        }
    }

    #[test]
    fn coalesces_rapid_edits_and_breaks_coalescing_after_window_or_different_block() {
        let mut h = DocumentHistory::default();
        h.push(HistoryEntry {
            before_rev: 0,
            after_rev: 1,
            op: HistoryOp::SpliceBlocks {
                index: 0,
                before: vec![BlockSlotSnapshot::Edited(rich_block(1, ""))],
                after: vec![BlockSlotSnapshot::Edited(rich_block(1, "a"))],
            },
            before_focus: Some(FocusAnchor::Rich {
                block_id: 1,
                caret: 0,
            }),
            after_focus: Some(FocusAnchor::Rich {
                block_id: 1,
                caret: 1,
            }),
            coalesce_key: Some(1),
            timestamp_ms: 1000,
        });
        h.push(HistoryEntry {
            before_rev: 1,
            after_rev: 2,
            op: HistoryOp::SpliceBlocks {
                index: 0,
                before: vec![BlockSlotSnapshot::Edited(rich_block(1, "a"))],
                after: vec![BlockSlotSnapshot::Edited(rich_block(1, "ab"))],
            },
            before_focus: Some(FocusAnchor::Rich {
                block_id: 1,
                caret: 1,
            }),
            after_focus: Some(FocusAnchor::Rich {
                block_id: 1,
                caret: 2,
            }),
            coalesce_key: Some(1),
            timestamp_ms: 1300,
        });
        assert_eq!(h.undo_len(), 1);

        // Past coalesce window -> separate entry.
        h.push(HistoryEntry {
            before_rev: 2,
            after_rev: 3,
            op: HistoryOp::SpliceBlocks {
                index: 0,
                before: vec![BlockSlotSnapshot::Edited(rich_block(1, "ab"))],
                after: vec![BlockSlotSnapshot::Edited(rich_block(1, "abc"))],
            },
            before_focus: Some(FocusAnchor::Rich {
                block_id: 1,
                caret: 2,
            }),
            after_focus: Some(FocusAnchor::Rich {
                block_id: 1,
                caret: 3,
            }),
            coalesce_key: Some(1),
            timestamp_ms: 2500,
        });
        assert_eq!(h.undo_len(), 2);

        let second = h.pop_undo().unwrap();
        assert_eq!(second.before_rev, 2);
        let first = h.pop_undo().unwrap();
        assert_eq!(first.before_rev, 0);
        assert_eq!(h.redo_len(), 2);

        // Pushing a new edit clears redo stack.
        let redone = h.pop_redo().unwrap();
        assert_eq!(redone.after_rev, 2);
        h.push(HistoryEntry {
            before_rev: 2,
            after_rev: 4,
            op: HistoryOp::MoveBlock { from: 0, to: 1 },
            before_focus: None,
            after_focus: None,
            coalesce_key: None,
            timestamp_ms: 3000,
        });
        assert_eq!(h.redo_len(), 0);
    }

    #[test]
    fn respects_max_history_capacity() {
        let mut h = DocumentHistory::default();
        for i in 0..(MAX_HISTORY_ENTRIES as u64 + 25) {
            h.push(HistoryEntry {
                before_rev: i,
                after_rev: i + 1,
                op: HistoryOp::SourceText {
                    start: 0,
                    removed: i.to_string(),
                    inserted: (i + 1).to_string(),
                },
                before_focus: None,
                after_focus: None,
                coalesce_key: None,
                timestamp_ms: i * 2000,
            });
        }
        assert_eq!(h.undo_len(), MAX_HISTORY_ENTRIES);
        let top = h.pop_undo().unwrap();
        assert_eq!(top.after_rev, MAX_HISTORY_ENTRIES as u64 + 25);
    }

    fn apply_patch_forward(text: &mut String, op: &HistoryOp) {
        if let HistoryOp::SourceText {
            start,
            removed,
            inserted,
        } = op
        {
            text.replace_range(*start..(*start + removed.len()), inserted);
        } else {
            panic!("expected SourceText");
        }
    }

    fn apply_patch_backward(text: &mut String, op: &HistoryOp) {
        if let HistoryOp::SourceText {
            start,
            removed,
            inserted,
        } = op
        {
            text.replace_range(*start..(*start + inserted.len()), removed);
        } else {
            panic!("expected SourceText");
        }
    }

    #[test]
    fn diff_source_text_handles_utf8_multibyte_and_crlf() {
        let cases = [
            ("", ""),
            ("same", "same"),
            ("", "héllo 🌍"),
            ("héllo 🌍", ""),
            // Shared leading UTF-8 byte (0xC3): é = C3 A9, è = C3 A8
            ("café", "cafè"),
            // Shared trailing UTF-8 continuation byte (0x80): Ā = C4 80, ƀ = C6 80
            ("prefix Ā suffix", "prefix ƀ suffix"),
            // Emoji sharing 3-byte prefix (F0 9F 98): 😀 vs 😁
            ("a😀b", "a😁b"),
            // CJK insertion in the middle
            ("你好世界", "你好Rust世界"),
            // CRLF line ending insertion/deletion
            ("line1\r\nline2\r\n", "line1\r\nmiddle\r\nline2\r\n"),
            ("line1\r\nmiddle\r\nline2\r\n", "line1\r\nline2\r\n"),
        ];

        for (before, after) in cases {
            let (start, removed, inserted) = diff_source_text(before, after);
            assert!(before.is_char_boundary(start));
            assert!(before.is_char_boundary(start + removed.len()));
            let mut forward = before.to_owned();
            forward.replace_range(start..start + removed.len(), &inserted);
            assert_eq!(forward, after, "forward failed for {before:?} -> {after:?}");

            let mut backward = after.to_owned();
            backward.replace_range(start..start + inserted.len(), &removed);
            assert_eq!(
                backward, before,
                "backward failed for {before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn coalesces_forward_typing_and_backspace_and_separates_disjoint_edits() {
        let mut h = DocumentHistory::default();
        let initial = "Hello 🌍 world!".to_owned();
        let mut text = initial.clone();

        // 1. Forward typing burst at byte 6 ("Hello |🌍 world!")
        let push_edit = |h: &mut DocumentHistory,
                         cur: &mut String,
                         next: &str,
                         rev: u64,
                         ts: u64,
                         coalesce: bool| {
            let (start, removed, inserted) = diff_source_text(cur, next);
            *cur = next.to_owned();
            h.push(HistoryEntry {
                before_rev: rev,
                after_rev: rev + 1,
                op: HistoryOp::SourceText {
                    start,
                    removed,
                    inserted,
                },
                before_focus: None,
                after_focus: None,
                coalesce_key: coalesce.then_some(u64::MAX),
                timestamp_ms: ts,
            });
        };

        push_edit(&mut h, &mut text, "Hello a🌍 world!", 0, 1000, true);
        push_edit(&mut h, &mut text, "Hello ab🌍 world!", 1, 1100, true);
        push_edit(&mut h, &mut text, "Hello ab你🌍 world!", 2, 1200, true);
        assert_eq!(h.undo_len(), 1, "rapid forward typing should coalesce");

        // 2. Backspace overlapping the typed burst and extending into original text ("Hello ")
        push_edit(&mut h, &mut text, "Hello ab🌍 world!", 3, 1300, true);
        push_edit(&mut h, &mut text, "Hello a🌍 world!", 4, 1400, true);
        push_edit(&mut h, &mut text, "Hello 🌍 world!", 5, 1500, true);
        push_edit(&mut h, &mut text, "Hello🌍 world!", 6, 1600, true);
        assert_eq!(
            h.undo_len(),
            1,
            "overlapping backspace within window should coalesce"
        );

        // 3. Disjoint edit at the end within the 800ms window must NOT coalesce
        let after_burst = text.clone();
        push_edit(&mut h, &mut text, "Hello🌍 world!?", 7, 1700, true);
        assert_eq!(
            h.undo_len(),
            2,
            "disjoint edit must create a separate history entry"
        );

        // 4. Pure backspace sequence at the end coalesces into the second entry
        push_edit(&mut h, &mut text, "Hello🌍 world!", 8, 1800, true);
        push_edit(&mut h, &mut text, "Hello🌍 world", 9, 1900, true);
        push_edit(&mut h, &mut text, "Hello🌍 worl", 10, 2000, true);
        assert_eq!(h.undo_len(), 2, "contiguous backspaces should coalesce");
        let final_text = text.clone();

        // Undo both entries and verify exact restoration.
        let e2 = h.pop_undo().unwrap();
        apply_patch_backward(&mut text, &e2.op);
        assert_eq!(text, after_burst);

        let e1 = h.pop_undo().unwrap();
        apply_patch_backward(&mut text, &e1.op);
        assert_eq!(text, initial);

        // Redo both entries and verify exact restoration.
        let r1 = h.pop_redo().unwrap();
        apply_patch_forward(&mut text, &r1.op);
        assert_eq!(text, after_burst);

        let r2 = h.pop_redo().unwrap();
        apply_patch_forward(&mut text, &r2.op);
        assert_eq!(text, final_text);
    }

    #[test]
    fn source_history_memory_stays_bounded_for_large_documents() {
        let mut h = DocumentHistory::default();
        let mut text = "a".repeat(256 * 1024);
        for i in 0..MAX_HISTORY_ENTRIES as u64 {
            let mut next = text.clone();
            next.push('x');
            let (start, removed, inserted) = diff_source_text(&text, &next);
            h.push(HistoryEntry {
                before_rev: i,
                after_rev: i + 1,
                op: HistoryOp::SourceText {
                    start,
                    removed,
                    inserted,
                },
                before_focus: None,
                after_focus: None,
                coalesce_key: None,
                timestamp_ms: i * 2000,
            });
            text = next;
        }
        assert_eq!(h.undo_len(), MAX_HISTORY_ENTRIES);
        let retained = h.source_text_heap_bytes();
        assert!(
            retained < 4 * 1024,
            "expected < 4 KB retained across {MAX_HISTORY_ENTRIES} edits on 256 KB doc, got {retained} bytes"
        );
    }

    #[test]
    fn table_cell_coalesces_same_cell_and_separates_different_cell_or_window() {
        let mut h = DocumentHistory::default();
        let push_cell = |h: &mut DocumentHistory,
                         cell: (usize, usize),
                         before: &str,
                         after: &str,
                         rev: u64,
                         ts: u64| {
            h.push(HistoryEntry {
                before_rev: rev,
                after_rev: rev + 1,
                op: HistoryOp::TableCell {
                    index: 0,
                    block_id: 7,
                    cell,
                    before: Box::new(TextEdit::new(before)),
                    after: Box::new(TextEdit::new(after)),
                },
                before_focus: Some(FocusAnchor::Table {
                    block_id: 7,
                    cell,
                    caret: before.len(),
                }),
                after_focus: Some(FocusAnchor::Table {
                    block_id: 7,
                    cell,
                    caret: after.len(),
                }),
                coalesce_key: Some(7),
                timestamp_ms: ts,
            });
        };

        push_cell(&mut h, (1, 0), "a", "ab", 0, 1000);
        push_cell(&mut h, (1, 0), "ab", "abc", 1, 1300);
        assert_eq!(h.undo_len(), 1, "rapid edits to same cell should coalesce");

        // Switching cells within 800ms must create a separate entry.
        push_cell(&mut h, (1, 1), "x", "xy", 2, 1500);
        assert_eq!(
            h.undo_len(),
            2,
            "editing a different cell must not coalesce into previous cell"
        );

        // Same cell past 800ms window must create a separate entry.
        push_cell(&mut h, (1, 1), "xy", "xyz", 3, 2500);
        assert_eq!(h.undo_len(), 3);

        let e3 = h.pop_undo().unwrap();
        assert!(matches!(
            &e3.op,
            HistoryOp::TableCell { cell: (1, 1), before, after, .. }
                if before.text == "xy" && after.text == "xyz"
        ));
        let e2 = h.pop_undo().unwrap();
        assert!(matches!(
            &e2.op,
            HistoryOp::TableCell { cell: (1, 1), before, after, .. }
                if before.text == "x" && after.text == "xy"
        ));
        let e1 = h.pop_undo().unwrap();
        assert!(matches!(
            &e1.op,
            HistoryOp::TableCell { cell: (1, 0), before, after, .. }
                if before.text == "a" && after.text == "abc"
        ));
    }

    #[test]
    fn code_and_rich_text_coalesce_in_place_and_merge_marks() {
        use rune::Mark;

        let mut h = DocumentHistory::default();
        // CodeText rapid typing + disjoint separation.
        let mut code = "fn main() {}".to_owned();
        let push_code =
            |h: &mut DocumentHistory, code: &mut String, next: &str, rev: u64, ts: u64| {
                let (start, removed, inserted) = diff_source_text(code, next);
                *code = next.to_owned();
                h.push(HistoryEntry {
                    before_rev: rev,
                    after_rev: rev + 1,
                    op: HistoryOp::CodeText {
                        index: 2,
                        block_id: 11,
                        start,
                        removed,
                        inserted,
                    },
                    before_focus: None,
                    after_focus: None,
                    coalesce_key: Some(11),
                    timestamp_ms: ts,
                });
            };
        push_code(&mut h, &mut code, "fn main() {a}", 0, 1000);
        push_code(&mut h, &mut code, "fn main() {ab}", 1, 1200);
        assert_eq!(h.undo_len(), 1);
        push_code(&mut h, &mut code, "fn xmain() {ab}", 2, 1300);
        assert_eq!(h.undo_len(), 2, "disjoint code edit must not coalesce");

        // RichText marks merging across coalesced edits.
        let mut rh = DocumentHistory::default();
        let m0: Vec<MarkRange> = Vec::new();
        let m1 = vec![MarkRange::new(0..4, Mark::Bold)];
        let m2 = vec![MarkRange::new(0..5, Mark::Bold)];

        rh.push(HistoryEntry {
            before_rev: 0,
            after_rev: 1,
            op: HistoryOp::RichText {
                index: 0,
                block_id: 3,
                start: 0,
                removed: String::new(),
                inserted: "word".to_owned(),
                marks: Some((m0.clone(), m1.clone())),
            },
            before_focus: None,
            after_focus: None,
            coalesce_key: Some(3),
            timestamp_ms: 1000,
        });
        rh.push(HistoryEntry {
            before_rev: 1,
            after_rev: 2,
            op: HistoryOp::RichText {
                index: 0,
                block_id: 3,
                start: 4,
                removed: String::new(),
                inserted: "s".to_owned(),
                marks: Some((m1.clone(), m2.clone())),
            },
            before_focus: None,
            after_focus: None,
            coalesce_key: Some(3),
            timestamp_ms: 1200,
        });
        assert_eq!(rh.undo_len(), 1);
        let top = rh.pop_undo().unwrap();
        match &top.op {
            HistoryOp::RichText {
                start,
                removed,
                inserted,
                marks,
                ..
            } => {
                assert_eq!(*start, 0);
                assert_eq!(removed, "");
                assert_eq!(inserted, "words");
                assert_eq!(marks.as_ref(), Some(&(m0, m2)));
            }
            other => panic!("expected RichText, got {other:?}"),
        }
    }

    #[test]
    fn preview_code_history_memory_stays_bounded_for_200_entries() {
        let mut h = DocumentHistory::default();
        let mut text = "let x = 1;\n".repeat(12_000); // ~132 KB
        for i in 0..MAX_HISTORY_ENTRIES as u64 {
            let mut next = text.clone();
            next.push('z');
            let (start, removed, inserted) = diff_source_text(&text, &next);
            h.push(HistoryEntry {
                before_rev: i,
                after_rev: i + 1,
                op: HistoryOp::CodeText {
                    index: 0,
                    block_id: 1,
                    start,
                    removed,
                    inserted,
                },
                before_focus: None,
                after_focus: None,
                coalesce_key: None,
                timestamp_ms: i * 2000,
            });
            text = next;
        }
        assert_eq!(h.undo_len(), MAX_HISTORY_ENTRIES);
        let retained = h.history_heap_bytes();
        assert!(
            retained < 4 * 1024,
            "expected < 4 KB retained across {MAX_HISTORY_ENTRIES} code edits, got {retained} bytes"
        );
    }

    #[test]
    fn mode_switch_preserves_undo_and_redo_and_cancels_round_trips() {
        let mut h = DocumentHistory::default();
        h.push(HistoryEntry {
            before_rev: 0,
            after_rev: 1,
            op: HistoryOp::SourceText {
                start: 0,
                removed: String::new(),
                inserted: "a".to_owned(),
            },
            before_focus: Some(FocusAnchor::Source {
                anchor: 0,
                caret: 0,
            }),
            after_focus: Some(FocusAnchor::Source {
                anchor: 1,
                caret: 1,
            }),
            coalesce_key: None,
            timestamp_ms: 1000,
        });
        h.push(HistoryEntry {
            before_rev: 1,
            after_rev: 2,
            op: HistoryOp::SourceText {
                start: 1,
                removed: String::new(),
                inserted: "b".to_owned(),
            },
            before_focus: Some(FocusAnchor::Source {
                anchor: 1,
                caret: 1,
            }),
            after_focus: Some(FocusAnchor::Source {
                anchor: 2,
                caret: 2,
            }),
            coalesce_key: None,
            timestamp_ms: 2000,
        });
        let _ = h.pop_undo().unwrap();
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.redo_len(), 1);

        let mk_ms = |from_mode, to_mode, diff| HistoryEntry {
            before_rev: 1,
            after_rev: 1,
            op: HistoryOp::ModeSwitch {
                from_mode,
                to_mode,
                diff,
                preview_block_ids: vec![1],
            },
            before_focus: None,
            after_focus: None,
            coalesce_key: None,
            timestamp_ms: 3000,
        };

        let raw: Arc<str> = Arc::from("*   non-canonical\n");
        let base_bytes = h.history_heap_bytes();

        // Switch Source -> Preview: neither stack is cleared, deferred Arc<str> is accounted for.
        h.record_mode_switch(
            mk_ms(
                DocumentMode::Source,
                DocumentMode::Preview,
                ModeSwitchDiff::Deferred(Arc::clone(&raw)),
            ),
            mk_ms(
                DocumentMode::Preview,
                DocumentMode::Source,
                ModeSwitchDiff::Deferred(Arc::clone(&raw)),
            ),
        );
        assert_eq!(h.undo_len(), 2);
        assert_eq!(h.redo_len(), 2);
        assert!(h.has_undo());
        assert!(h.has_redo());
        assert_eq!(Arc::strong_count(&raw), 3);
        assert!(h.history_heap_bytes() > base_bytes);

        // Switch Preview -> Source (untouched): inverse no-op boundaries cancel and drop Arc<str>.
        h.record_mode_switch(
            mk_ms(
                DocumentMode::Preview,
                DocumentMode::Source,
                ModeSwitchDiff::None,
            ),
            mk_ms(
                DocumentMode::Source,
                DocumentMode::Preview,
                ModeSwitchDiff::None,
            ),
        );
        assert_eq!(h.undo_len(), 1);
        assert_eq!(h.redo_len(), 1);
        assert_eq!(Arc::strong_count(&raw), 1);
        assert_eq!(h.history_heap_bytes(), base_bytes);

        // Touched Preview -> Source does not cancel a preceding Deferred Source -> Preview.
        h.record_mode_switch(
            mk_ms(
                DocumentMode::Source,
                DocumentMode::Preview,
                ModeSwitchDiff::Deferred(Arc::clone(&raw)),
            ),
            mk_ms(
                DocumentMode::Preview,
                DocumentMode::Source,
                ModeSwitchDiff::Deferred(Arc::clone(&raw)),
            ),
        );
        h.record_mode_switch(
            mk_ms(
                DocumentMode::Preview,
                DocumentMode::Source,
                ModeSwitchDiff::Touched,
            ),
            mk_ms(
                DocumentMode::Source,
                DocumentMode::Preview,
                ModeSwitchDiff::Touched,
            ),
        );
        assert_eq!(h.undo_len(), 3);
        assert_eq!(h.redo_len(), 3);
    }
}
