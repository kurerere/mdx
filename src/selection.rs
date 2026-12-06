use rune::{MarkRange, TextEdit};

use crate::doc_store::BlockStore;
use crate::rich_md::{
    EditorBlock, new_rich_edit, serialize_inline_markdown, write_editor_block_markdown,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DocPoint {
    pub(crate) block_id: u64,
    pub(crate) offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MultiBlockSelection {
    pub(crate) anchor: DocPoint,
    pub(crate) focus: DocPoint,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SelectionDrag {
    pub(crate) anchor: DocPoint,
    pub(crate) start_window: [f32; 2],
    pub(crate) active_multi: bool,
}

impl MultiBlockSelection {
    pub(crate) fn ordered(
        &self,
        blocks: &BlockStore,
    ) -> Option<((usize, DocPoint), (usize, DocPoint))> {
        let a_idx = blocks.position_by_id(self.anchor.block_id)?;
        let f_idx = blocks.position_by_id(self.focus.block_id)?;
        if (a_idx, self.anchor.offset) <= (f_idx, self.focus.offset) {
            Some(((a_idx, self.anchor), (f_idx, self.focus)))
        } else {
            Some(((f_idx, self.focus), (a_idx, self.anchor)))
        }
    }

    pub(crate) fn is_multi_block(&self, blocks: &BlockStore) -> bool {
        self.ordered(blocks).is_some_and(|((s, _), (e, _))| s != e)
    }

    pub(crate) fn rich_range_for(
        &self,
        blocks: &BlockStore,
        idx: usize,
        text_len: usize,
    ) -> Option<(usize, usize)> {
        let ((start_idx, start), (end_idx, end)) = self.ordered(blocks)?;
        if idx < start_idx || idx > end_idx {
            return None;
        }
        if start_idx == end_idx {
            let a = start.offset.min(text_len);
            let b = end.offset.min(text_len);
            return (a < b).then_some((a, b));
        }
        if idx == start_idx {
            let a = start.offset.min(text_len);
            Some((a, text_len))
        } else if idx == end_idx {
            let b = end.offset.min(text_len);
            Some((0, b))
        } else {
            Some((0, text_len))
        }
    }

    pub(crate) fn covers_non_rich(&self, blocks: &BlockStore, idx: usize) -> bool {
        let Some(((start_idx, _), (end_idx, end))) = self.ordered(blocks) else {
            return false;
        };
        if idx < start_idx || idx > end_idx {
            return false;
        }
        !(idx == end_idx && start_idx < end_idx && end.offset == 0)
    }
}

pub(crate) fn slice_rich_edit(edit: &TextEdit, start: usize, end: usize) -> TextEdit {
    let len = edit.text.len();
    let s = edit.text.floor_char_boundary(start.min(len));
    let e = edit.text.floor_char_boundary(end.min(len));
    if s >= e {
        return new_rich_edit("", Vec::new());
    }
    let sliced = edit.text[s..e].to_owned();
    let mut marks = Vec::new();
    for m in edit.marks() {
        let ms = m.start.max(s);
        let me = m.end.min(e);
        if ms < me {
            marks.push(MarkRange::new((ms - s)..(me - s), m.mark.clone()));
        }
    }
    new_rich_edit(sliced, marks)
}

pub(crate) fn extract_selected_markdown(
    blocks: &BlockStore,
    sel: MultiBlockSelection,
) -> Option<String> {
    let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(blocks)?;
    let mut out = String::new();
    let mut ordered_counters = [0usize; 4];
    let mut prev_is_list = false;
    let mut wrote_any = false;

    for idx in start_idx..=end_idx {
        let covered_non_rich = sel.covers_non_rich(blocks, idx);
        let part = blocks.with_block(idx, None, |block| {
            let cur_is_list = matches!(block, EditorBlock::Rich { kind, .. } if kind.is_list());
            match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    let len = edit.text.len();
                    let sa = if idx == start_idx {
                        edit.text.floor_char_boundary(start_pt.offset.min(len))
                    } else {
                        0
                    };
                    let sb = if idx == end_idx {
                        edit.text.floor_char_boundary(end_pt.offset.min(len))
                    } else {
                        len
                    };
                    if start_idx == end_idx && sa >= sb {
                        return None;
                    }
                    let slice = slice_rich_edit(edit, sa, sb);
                    let mut buf = String::new();
                    if (idx == start_idx && sa > 0) || (start_idx == end_idx && sb < len) {
                        if !cur_is_list {
                            ordered_counters = [0; 4];
                        }
                        buf.push_str(&serialize_inline_markdown(&slice));
                    } else {
                        let tmp = EditorBlock::Rich {
                            id: 0,
                            kind: *kind,
                            edit: slice,
                        };
                        let _ = write_editor_block_markdown(&mut buf, &tmp, &mut ordered_counters);
                    }
                    Some((buf, cur_is_list))
                }
                _ => {
                    if !covered_non_rich {
                        return None;
                    }
                    let mut buf = String::new();
                    let _ = write_editor_block_markdown(&mut buf, block, &mut ordered_counters);
                    Some((buf, false))
                }
            }
        });

        if let Some(Some((chunk, cur_is_list))) = part {
            if wrote_any {
                if prev_is_list && cur_is_list {
                    out.push('\n');
                } else {
                    out.push_str("\n\n");
                }
            }
            out.push_str(&chunk);
            prev_is_list = cur_is_list;
            wrote_any = true;
        }
    }

    wrote_any.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mark;

    #[test]
    fn ordered_and_rich_range_handle_forward_and_backward_selection() {
        let mut next_id = 1;
        let blocks = BlockStore::from_markdown(
            "First paragraph\n\nSecond paragraph\n\nThird paragraph\n".to_owned(),
            &mut next_id,
        );
        let id0 = blocks.id_at(0).unwrap();
        let id1 = blocks.id_at(1).unwrap();
        let id2 = blocks.id_at(2).unwrap();

        let sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id2,
                offset: 5,
            },
            focus: DocPoint {
                block_id: id0,
                offset: 6,
            },
        };
        assert!(sel.is_multi_block(&blocks));
        assert_eq!(sel.rich_range_for(&blocks, 0, 15), Some((6, 15)));
        assert_eq!(sel.rich_range_for(&blocks, 1, 16), Some((0, 16)));
        assert_eq!(sel.rich_range_for(&blocks, 2, 15), Some((0, 5)));

        let same_block = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id1,
                offset: 12,
            },
            focus: DocPoint {
                block_id: id1,
                offset: 2,
            },
        };
        assert!(!same_block.is_multi_block(&blocks));
        assert_eq!(same_block.rich_range_for(&blocks, 1, 16), Some((2, 12)));
        assert_eq!(same_block.rich_range_for(&blocks, 0, 15), None);
    }

    #[test]
    fn slice_rich_edit_preserves_clipped_marks_with_cjk_boundaries() {
        let raw = new_rich_edit(
            "中文加粗后缀",
            vec![MarkRange::new("中文".len().."中文加粗".len(), Mark::Bold)],
        );
        let sliced = slice_rich_edit(&raw, "中".len(), "中文加".len());
        assert_eq!(sliced.text, "文加");
        assert_eq!(
            sliced.marks(),
            &[MarkRange::new("文".len().."文加".len(), Mark::Bold)]
        );
        assert_eq!(serialize_inline_markdown(&sliced), "文**加**");
    }

    #[test]
    fn extract_selected_markdown_handles_partial_edges_lists_and_code() {
        let mut next_id = 1;
        let md = concat!(
            "# 标题\n\n",
            "第一段前面 `code` **加粗** 后面\n\n",
            "1. 列表一\n",
            "2. 列表二\n\n",
            "```rust\nfn main() {}\n```\n\n",
            "末尾段落内容\n"
        );
        let blocks = BlockStore::from_markdown(md.to_owned(), &mut next_id);
        let id1 = blocks.id_at(1).unwrap();
        let id5 = blocks.id_at(5).unwrap();
        let start_off = "第一段前面 ".len();
        let end_off = "末尾段落".len();

        let sel = MultiBlockSelection {
            anchor: DocPoint {
                block_id: id1,
                offset: start_off,
            },
            focus: DocPoint {
                block_id: id5,
                offset: end_off,
            },
        };
        let extracted = extract_selected_markdown(&blocks, sel).expect("extracted markdown");
        assert_eq!(
            extracted,
            "`code` **加粗** 后面\n\n1. 列表一\n2. 列表二\n\n```rust\nfn main() {}\n```\n\n末尾段落"
        );
    }
}
