use std::collections::VecDeque;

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
    Source {
        caret: usize,
    },
}

impl FocusAnchor {
    pub(crate) fn table_cell(self) -> Option<(usize, usize)> {
        match self {
            Self::Table { cell, .. } => Some(cell),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HistoryOp {
    SpliceBlocks {
        index: usize,
        before: Vec<EditorBlock>,
        after: Vec<EditorBlock>,
    },
    PatchBlocks {
        patches: Vec<(usize, EditorBlock, EditorBlock)>,
    },
    MoveBlock {
        from: usize,
        to: usize,
    },
    SourceText {
        before: String,
        after: String,
    },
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
                    *top_after = new_after.clone();
                    top.after_rev = entry.after_rev;
                    top.after_focus = entry.after_focus;
                    top.timestamp_ms = entry.timestamp_ms;
                    return;
                }
                (
                    HistoryOp::SourceText {
                        after: top_after, ..
                    },
                    HistoryOp::SourceText {
                        after: new_after, ..
                    },
                ) => {
                    *top_after = new_after.clone();
                    top.after_rev = entry.after_rev;
                    top.after_focus = entry.after_focus;
                    top.timestamp_ms = entry.timestamp_ms;
                    return;
                }
                _ => {}
            }
        }

        if self.undo_stack.len() >= MAX_HISTORY_ENTRIES {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(entry);
    }

    pub(crate) fn pop_undo(&mut self) -> Option<HistoryEntry> {
        let entry = self.undo_stack.pop_back()?;
        self.redo_stack.push(entry.clone());
        Some(entry)
    }

    pub(crate) fn pop_redo(&mut self) -> Option<HistoryEntry> {
        let entry = self.redo_stack.pop()?;
        if self.undo_stack.len() >= MAX_HISTORY_ENTRIES {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(entry.clone());
        Some(entry)
    }

    #[cfg(test)]
    pub(crate) fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    #[cfg(test)]
    pub(crate) fn redo_len(&self) -> usize {
        self.redo_stack.len()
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
                before: vec![rich_block(1, "")],
                after: vec![rich_block(1, "a")],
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
                before: vec![rich_block(1, "a")],
                after: vec![rich_block(1, "ab")],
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
                before: vec![rich_block(1, "ab")],
                after: vec![rich_block(1, "abc")],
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
                    before: i.to_string(),
                    after: (i + 1).to_string(),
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
}
