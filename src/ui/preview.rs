use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use crate::app::*;
use crate::blocks::FenceKind;
use crate::doc_store::BlockStore;
use crate::document::*;
use crate::find_replace::{find_highlight_colors, highlights_for_ranges};
use crate::format::{
    self, SmartPasteOutcome, copy_rich_target, format_shortcut_for_key,
    handle_rich_format_shortcut, handle_rich_target_paste,
};
use crate::hit_test::*;
use crate::i18n::{Language, strings};
use crate::math::{self, RichInlineToken};
use crate::rich_md::{
    AlertKind, BlockKindTag, EditorBlock, RichBlockKind, apply_block_input_rule,
    apply_inline_input_rule, merge_rich_edits, split_rich_edit,
};
use crate::selection;
use crate::slash::{active_slash_query, filter_commands};
use crate::table::{self, render_table_block};
use crate::ui::code_block::*;
use crate::ui::*;
use rune::{
    Align, Color, Cursor, Drag, DragAutoScroll, El, GrowthSpec, Key, KeyEvent, MAX_LIST_LEVEL,
    Phase, PointerButton, RichStyle, ScrollSpec, Side, Spring, TextEdit, TextHighlight, TextStyle,
    Tx, col, el, icon, memo, rich, row, text, text_input,
};
use rune_kit::{FieldMetrics, Kit, Markdown, ScrollBar, TextAreaMetrics, glyphs};

pub(crate) const FOCUS_DIMMED_OPACITY: f32 = 0.28;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PreviewLayoutSpec {
    pub(crate) prose_width: crate::settings::ProseWidth,
    pub(crate) line_height: f32,
    pub(crate) focus_mode: bool,
    pub(crate) typewriter_mode: bool,
    pub(crate) viewport_h: f32,
    pub(crate) wikilink_popup: Option<crate::wikilink::ActiveWikiLinkPopup>,
}

fn apply_optional_max_w(el: El, max_w: Option<f32>) -> El {
    match max_w {
        Some(w) => el.max_w(w),
        None => el,
    }
}

#[cfg(test)]
std::thread_local! {
    static PREVIEW_ROW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PREVIEW_BUILT_BLOCK_IDS: std::cell::RefCell<Vec<u64>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static HTML_VIEW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_preview_row_build_counter() {
    PREVIEW_ROW_BUILDS.with(|c| c.set(0));
    PREVIEW_BUILT_BLOCK_IDS.with(|ids| ids.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn preview_row_build_count() -> usize {
    PREVIEW_ROW_BUILDS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn preview_built_block_ids() -> Vec<u64> {
    PREVIEW_BUILT_BLOCK_IDS.with(|ids| ids.borrow().clone())
}

#[cfg(test)]
pub(crate) fn reset_html_view_build_counter() {
    HTML_VIEW_BUILDS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn html_view_build_count() -> usize {
    HTML_VIEW_BUILDS.with(std::cell::Cell::get)
}

fn record_rich_field_layout(
    s: &mut State,
    doc_tab_id: u64,
    block_id: u64,
    rect: [f32; 4],
    tx: &mut Tx,
) {
    if let Some(doc) = s.document_by_tab_id_mut(doc_tab_id) {
        let doc_rect = [rect[0], rect[1] - doc.canvas_y, rect[2], rect[3]];
        if doc.rich_field_doc_rects.get(&block_id).copied() != Some(doc_rect) {
            doc.rich_field_doc_rects.insert(block_id, doc_rect);
        }
    }
    tx.live_only();
}

#[allow(clippy::too_many_arguments)]
fn handle_rich_secondary_press(
    s: &mut State,
    doc_tab_id: u64,
    block_id: u64,
    font_style: TextStyle,
    rich_style: RichStyle,
    ev: rune::PointerEvent,
    tx: &mut Tx,
) {
    if !s.spellcheck_enabled {
        return;
    }
    let (sans, mono) = s.appearance.font_families();
    let found = s.active_document().and_then(|doc| {
        doc.blocks
            .with_block_by_id(block_id, doc.focused_block, |b| {
                let edit = b.rich_edit()?;
                let offset = hit_test_rich_edit(
                    edit,
                    font_style,
                    rich_style,
                    Align::Start,
                    false,
                    &sans,
                    &mono,
                    ev.w,
                    ev.h,
                    ev.x,
                    ev.y,
                );
                let range = doc.spellcheck.misspelled_range_at_block(block_id, offset)?;
                let word = edit.text.get(range.clone())?.to_owned();
                Some((range, word))
            })
            .flatten()
    });
    if let Some((range, word)) = found {
        s.open_spellcheck_menu(
            doc_tab_id,
            crate::spellcheck::SpellcheckTarget::RichBlock { block_id, range },
            word,
            ev.window_x,
            ev.window_y,
            format!("rich-block-{block_id}"),
            false,
            tx,
        );
    }
}

fn handle_source_secondary_press(
    s: &mut State,
    style: TextStyle,
    rich_style: RichStyle,
    ev: rune::PointerEvent,
    tx: &mut Tx,
) {
    if !s.spellcheck_enabled {
        return;
    }
    let tab_id = s.active_tab().id;
    let (sans, mono) = s.appearance.font_families();
    let found = s.active_document().and_then(|doc| {
        let offset = hit_test_rich_edit(
            &doc.edit,
            style,
            rich_style,
            Align::Start,
            false,
            &sans,
            &mono,
            ev.w,
            ev.h,
            ev.x,
            ev.y,
        );
        let range = doc
            .spellcheck
            .misspelled_range_at_source(offset)
            .or_else(|| {
                doc.spellcheck
                    .misspelled_range_at_source(doc.edit.focus.min(doc.edit.text.len()))
            })?;
        let word = doc.edit.text.get(range.clone())?.to_owned();
        Some((range, word))
    });
    if let Some((range, word)) = found {
        s.open_spellcheck_menu(
            tab_id,
            crate::spellcheck::SpellcheckTarget::Source { range },
            word,
            ev.window_x,
            ev.window_y,
            "input".to_owned(),
            false,
            tx,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn rich_unfocused_field(
    doc_tab_id: u64,
    block_id: u64,
    kind: RichBlockKind,
    edit: &TextEdit,
    blocks: &BlockStore,
    font_style: TextStyle,
    text_color: Color,
    rich_style: RichStyle,
    selection: Option<(usize, usize)>,
    find_ranges: &[(usize, usize, bool)],
    spell_ranges: &[std::ops::Range<usize>],
    lang: Language,
    k: &Kit,
) -> El {
    let mut box_el = col()
        .key(format!("rich-block-{block_id}"))
        .label(kind.a11y_label(lang))
        .w_full()
        .min_h(font_style.line_height)
        .cursor(Cursor::Text)
        .focusable(true)
        .press_on_return()
        .on_layout_tx(move |s: &mut State, rect, tx| {
            record_rich_field_layout(s, doc_tab_id, block_id, rect, tx);
        });
    if let Some(spell_desc) =
        crate::spellcheck::misspelling_summary_description(spell_ranges, &edit.text, lang)
    {
        box_el = box_el.description(spell_desc);
    }
    if let Some(h) = kind.heading_level() {
        box_el = box_el.role("heading").level(u32::from(h));
    }
    box_el = box_el
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if tx.mods().shift || tx.mods().cmd {
                return;
            }
            if let Some(doc) = s.active_document_mut() {
                if doc.focused_block == Some(block_id) || doc.selection.is_some() {
                    return;
                }
                doc.focus_rich_block(block_id, None);
                doc.bump_block_rev(block_id);
                tx.focus(format!("rich-block-{block_id}"), false);
            }
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            if !OpenDocument::is_primary_drag_down(d, false, tx) {
                return;
            }
            let (sans, mono) = s.appearance.font_families();
            let Some(doc) = s.active_document_mut() else {
                tx.live_only();
                return;
            };
            let caret = doc
                .blocks
                .with_block_by_id(block_id, doc.focused_block, |b| {
                    b.rich_edit().map(|edit| {
                        hit_test_rich_edit(
                            edit,
                            font_style,
                            rich_style,
                            Align::Start,
                            false,
                            &sans,
                            &mono,
                            d.w,
                            d.h,
                            d.start_x,
                            d.start_y,
                        )
                    })
                })
                .flatten()
                .unwrap_or(usize::MAX);
            if d.press_mods().cmd {
                let url = doc
                    .blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| {
                        b.rich_edit()
                            .and_then(|edit| link_at_offset(edit, caret))
                            .map(str::to_owned)
                    })
                    .flatten();
                if let Some(url) = url {
                    let _ = open_link(s, &url, tx);
                } else {
                    tx.live_only();
                }
                return;
            }
            if d.press_mods().shift
                && let Some(anchor) = doc.shift_anchor()
            {
                if anchor.block_id != block_id {
                    doc.selection = Some(selection::PreviewSelection::Blocks(
                        selection::MultiBlockSelection {
                            anchor,
                            focus: selection::DocPoint {
                                block_id,
                                offset: caret,
                            },
                        },
                    ));
                    doc.selection_drag = None;
                    doc.clear_editor_focus();
                    tx.blur();
                    return;
                }
                doc.focus_rich_block(block_id, None);
                if let Some(EditorBlock::Rich { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(block_id)
                {
                    let a = edit.text.floor_char_boundary(anchor.offset);
                    let f = edit.text.floor_char_boundary(caret);
                    edit.set_selection(a, f);
                    edit.focused = true;
                }
                doc.bump_block_rev(block_id);
                tx.focus(format!("rich-block-{block_id}"), false);
                return;
            }
            let start_window = doc
                .rich_field_window_rect(block_id)
                .map_or([d.start_x, d.start_y], |r| {
                    [r[0] + d.start_x, r[1] + d.start_y]
                });
            doc.focus_rich_block(block_id, Some(caret));
            doc.selection_drag = Some(selection::SelectionDrag::Rich {
                anchor: selection::DocPoint {
                    block_id,
                    offset: caret,
                },
                start_window,
                active_multi: false,
            });
            doc.bump_block_rev(block_id);
            tx.focus(format!("rich-block-{block_id}"), false);
        })
        .on_secondary_press_local(move |s: &mut State, ev, tx| {
            handle_rich_secondary_press(s, doc_tab_id, block_id, font_style, rich_style, ev, tx);
        });
    let valid_highlight = selection.and_then(|(sa, sb)| {
        let a = edit.text.floor_char_boundary(sa);
        let b = edit.text.floor_char_boundary(sb);
        (a < b).then_some(TextHighlight::new(a..b, k.selection()))
    });
    let mut hls = Vec::new();
    if let Some(hl) = valid_highlight {
        hls.push(hl);
    }
    hls.extend(crate::spellcheck::spellcheck_highlights_for_ranges(
        spell_ranges,
        &edit.text,
        k,
    ));
    hls.extend(highlights_for_ranges(find_ranges, &edit.text, k));
    if !edit.text.is_empty() {
        let inline_tokens = math::scan_rich_inline_tokens(&edit.text, edit.marks());
        if let Some(tokens) = inline_tokens {
            box_el = box_el.child(render_inline_rich_flow(
                block_id,
                edit,
                &tokens,
                blocks,
                font_style,
                text_color,
                rich_style,
                selection,
                find_ranges,
                spell_ranges,
                lang,
                k,
            ));
        } else {
            let mut display = if edit.is_plain() {
                text(edit.text.clone())
                    .font(font_style)
                    .color(text_color)
                    .wrap()
                    .wrap_anywhere()
                    .w_full()
                    .pixel_snap(false)
            } else {
                let (spans, strikes, _, _) = edit.rich_display_specs(font_style, rich_style);
                let mut el = rich(edit.text.clone(), spans)
                    .font(font_style)
                    .color(text_color)
                    .rich_style(rich_style)
                    .wrap_anywhere()
                    .w_full()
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
            box_el = box_el.child(display);
        }
    } else if selection.is_some() {
        box_el = box_el.child(
            el().w(6.0)
                .h(font_style.line_height)
                .radius(2.0)
                .fill(k.selection()),
        );
    }
    k.focus_ring(box_el, 2.0, 2.0)
}

#[allow(clippy::too_many_arguments)]
fn rich_focused_field(
    doc_tab_id: u64,
    block_id: u64,
    kind: RichBlockKind,
    edit: &TextEdit,
    font_style: TextStyle,
    text_color: Color,
    rich_style: RichStyle,
    find_ranges: &[(usize, usize, bool)],
    spell_ranges: &[std::ops::Range<usize>],
    wikilink_open: bool,
    wikilink_active_option: Option<usize>,
    slash_open: bool,
    slash_active_option: Option<&'static str>,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let label = kind.a11y_label(lang);
    let mut field = text_input(edit, font_style)
        .key(format!("rich-block-{block_id}"))
        .w_full()
        .wrap_anywhere()
        .color(text_color)
        .caret(c.text_base, k.selection())
        .rich_style(rich_style)
        .pixel_snap(false)
        .on_layout_tx(move |s: &mut State, rect, tx| {
            record_rich_field_layout(s, doc_tab_id, block_id, rect, tx);
        });
    if wikilink_open {
        let active_key = wikilink_active_option.map(|idx| format!("wikilink-item-{idx}"));
        field = crate::ui::accessible_combobox_input(
            field,
            label,
            true,
            Some("wikilink-menu"),
            active_key.as_deref(),
        );
    } else if slash_open {
        let active_key = slash_active_option.map(|id| format!("slash-item-{id}"));
        field = crate::ui::accessible_combobox_input(
            field,
            label,
            true,
            Some("slash-menu"),
            active_key.as_deref(),
        );
    } else {
        field = field.label(label);
    }
    if let Some(spell_desc) =
        crate::spellcheck::misspelling_summary_description(spell_ranges, &edit.text, lang)
    {
        field = field.description(spell_desc);
    }
    let mut hls = crate::spellcheck::spellcheck_highlights_for_ranges(spell_ranges, &edit.text, k);
    hls.extend(highlights_for_ranges(find_ranges, &edit.text, k));
    if !hls.is_empty() {
        field = field.text_highlights(hls);
    }

    if kind == RichBlockKind::Paragraph {
        field = field.placeholder(t.block_placeholder, c.text_faint);
    }

    field
        .on_secondary_press_local(move |s: &mut State, ev, tx| {
            handle_rich_secondary_press(s, doc_tab_id, block_id, font_style, rich_style, ev, tx);
        })
        .on_edit(move |s: &mut State| {
            let doc = s
                .active_document_mut()
                .expect("rich edit requires an open document");
            doc.ensure_edit_snapshot(block_id, None);
            find_rich_block_mut(&mut doc.blocks, block_id)
                .map_or(&mut doc.fallback_edit, |(_, _, e)| e)
        })
        .on_focus_change(move |s: &mut State, focused, tx| {
            if let Some(doc) = s.active_document_mut() {
                if focused {
                    if doc.slash_dismissed_block != Some(block_id) {
                        doc.slash_dismissed_block = None;
                    }
                    doc.blocks.clear_focus_except(Some(block_id));
                    doc.focused_block = Some(block_id);
                    doc.active_code_block = None;
                    doc.active_frontmatter_block = None;
                    doc.flush_math_preview_debounce(None);
                    doc.active_math_block = None;
                    doc.block_menu = None;
                } else if doc.slash_dismissed_block == Some(block_id) {
                    doc.slash_dismissed_block = None;
                }
            }
            if focused {
                s.sync_typewriter_scroll(tx);
            }
        })
        .on_input_selection(move |s: &mut State, _| {
            if let Some(doc) = s.active_document_mut()
                && doc.format_block_picker
                && let Some(idx) = doc.blocks.position_by_id(block_id)
            {
                let has_sel = doc
                    .blocks
                    .with_block(idx, doc.focused_block, |b| {
                        b.rich_edit().is_some_and(|e| e.anchor != e.focus)
                    })
                    .unwrap_or(false);
                if !has_sel {
                    doc.format_block_picker = false;
                }
            }
        })
        .on_input_copy(move |s: &mut State, _, _| copy_rich_target(s, block_id, None))
        .on_input_change(move |s: &mut State, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.format_block_picker = false;
                let mut full_refresh = false;
                if let Some((_, kind, edit)) = find_rich_block_mut(&mut doc.blocks, block_id) {
                    let prev_kind = *kind;
                    if !apply_block_input_rule(kind, edit) {
                        apply_inline_input_rule(edit);
                    }
                    if *kind != prev_kind {
                        full_refresh = true;
                    }
                    if doc.slash_dismissed_block == Some(block_id) && !edit.text.starts_with('/') {
                        doc.slash_dismissed_block = None;
                    }
                }
                let slash_count = doc
                    .blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| {
                        active_slash_query(b, doc.slash_dismissed_block)
                            .map(|q| filter_commands(q).len())
                    })
                    .flatten();
                if let Some(count) = slash_count
                    && count > 0
                {
                    doc.slash_selected = doc.slash_selected.min(count - 1);
                } else {
                    doc.slash_selected = 0;
                }
                doc.bump_block_rev(block_id);
                if full_refresh {
                    doc.refresh_block_metadata();
                } else {
                    doc.refresh_single_block_metadata(block_id);
                }
                doc.mark_block_modified(block_id);
                doc.commit_edit_snapshot(block_id, None, !full_refresh);
            }
            s.sync_typewriter_scroll(tx);
        })
        .on_input_paste(move |s: &mut State, content, tx| {
            handle_rich_target_paste(s, block_id, None, content, tx)
        })
        .on_input_key(move |s: &mut State, ev, tx| handle_rich_input_key(s, block_id, ev, tx))
        .on_submit(move |s: &mut State, tx| handle_rich_submit(s, block_id, tx))
}

fn active_wikilink_query_for_target(
    s: &State,
    expected_block_id: Option<u64>,
) -> Option<crate::wikilink::WikiLinkQuery> {
    s.folder_tree.root.as_ref()?;
    let (query_block_id, wiki_q) = crate::wikilink::active_doc_wikilink_query(s)?;
    if query_block_id != expected_block_id {
        return None;
    }
    Some(wiki_q)
}

fn active_wikilink_candidates_for_target(
    s: &State,
    expected_block_id: Option<u64>,
) -> Option<(
    crate::wikilink::WikiLinkQuery,
    std::sync::Arc<[crate::wikilink::WikiLinkCandidate]>,
)> {
    let wiki_q = active_wikilink_query_for_target(s, expected_block_id)?;
    let active_canon = s
        .active_document()
        .and_then(OpenDocument::canonical_path)
        .map(Path::to_path_buf);
    let cands = s
        .folder_tree
        .link_index
        .filtered_candidates(&wiki_q.query, active_canon.as_deref());
    Some((wiki_q, cands))
}

fn apply_selected_wikilink_completion(
    s: &mut State,
    block_id: Option<u64>,
    wiki_q: &crate::wikilink::WikiLinkQuery,
    cands: &[crate::wikilink::WikiLinkCandidate],
    tx: &mut Tx,
) -> bool {
    if cands.is_empty() {
        return false;
    }
    let selected = s
        .active_document()
        .map_or(0, |d| d.wikilink_selected.min(cands.len() - 1));
    let target = cands[selected].insert_target.clone();
    s.clear_overlay_focus(crate::app::OverlayKind::WikiLinkAutocomplete);
    if let Some(doc) = s.active_document_mut() {
        doc.apply_wikilink_completion(block_id, wiki_q.trigger_start, wiki_q.caret, &target, tx);
    }
    true
}

fn handle_wikilink_autocomplete_key(
    s: &mut State,
    expected_block_id: Option<u64>,
    ev: &KeyEvent,
    complete_on_enter: bool,
    require_unmodified_escape: bool,
    tx: &mut Tx,
) -> bool {
    let unmodified_escape =
        !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && !ev.mods.logo;
    if ev.key == Key::Escape {
        if require_unmodified_escape && !unmodified_escape {
            return false;
        }
        let Some(wiki_q) = active_wikilink_query_for_target(s, expected_block_id) else {
            return false;
        };
        s.clear_overlay_focus(crate::app::OverlayKind::WikiLinkAutocomplete);
        if let Some(doc) = s.active_document_mut() {
            doc.wikilink_dismissed = Some((expected_block_id, wiki_q.trigger_start));
        }
        return true;
    }

    let complete_key = (ev.key == Key::Tab || (complete_on_enter && ev.key == Key::Enter))
        && !ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && !ev.mods.logo;
    let nav_key = matches!(ev.key, Key::Down | Key::Up);
    if !nav_key && !complete_key {
        return false;
    }

    let Some((wiki_q, cands)) = active_wikilink_candidates_for_target(s, expected_block_id) else {
        return false;
    };
    if cands.is_empty() {
        return false;
    }

    if ev.key == Key::Down {
        if let Some(doc) = s.active_document_mut() {
            doc.wikilink_selected = (doc.wikilink_selected + 1) % cands.len();
            tx.scroll_into_view_in(
                "wikilink-menu-scroll",
                format!("wikilink-item-{}", doc.wikilink_selected),
            );
        }
        return true;
    }
    if ev.key == Key::Up {
        if let Some(doc) = s.active_document_mut() {
            doc.wikilink_selected = if doc.wikilink_selected == 0 {
                cands.len() - 1
            } else {
                doc.wikilink_selected - 1
            };
            tx.scroll_into_view_in(
                "wikilink-menu-scroll",
                format!("wikilink-item-{}", doc.wikilink_selected),
            );
        }
        return true;
    }

    apply_selected_wikilink_completion(s, expected_block_id, &wiki_q, &cands, tx)
}

fn handle_rich_input_key(s: &mut State, block_id: u64, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if handle_wikilink_autocomplete_key(s, Some(block_id), ev, false, false, tx) {
        return true;
    }

    let lang = s.appearance.language;
    let auto_pair_enabled = s.auto_pair_enabled;
    let Some(doc) = s.active_document_mut() else {
        return false;
    };
    let Some(idx) = doc.blocks.position_by_id(block_id) else {
        return false;
    };

    if ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && format::command_char(&ev.key) == Some('a') {
        let all_selected = doc
            .blocks
            .with_block(idx, doc.focused_block, |b| {
                b.rich_edit()
                    .is_some_and(|e| e.range() == (0, e.text.len()))
            })
            .unwrap_or(false);
        if all_selected {
            return doc.select_all_blocks(tx);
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
            .with_block(idx, doc.focused_block, |b| {
                b.rich_edit().map(|e| (e.anchor, e.focus, e.text.len()))
            })
            .flatten();
        if let Some((anchor_off, focus_off, len)) = info {
            if ev.key == Key::Down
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
                doc.selection = Some(selection::PreviewSelection::Blocks(
                    selection::MultiBlockSelection {
                        anchor: selection::DocPoint {
                            block_id,
                            offset: anchor_off,
                        },
                        focus: selection::DocPoint {
                            block_id: next_id,
                            offset: next_len,
                        },
                    },
                ));
                tx.blur();
                return true;
            }
            if ev.key == Key::Up
                && focus_off == 0
                && idx > 0
                && let Some(prev_id) = doc.blocks.id_at(idx - 1)
            {
                doc.clear_editor_focus();
                doc.selection_drag = None;
                doc.selection = Some(selection::PreviewSelection::Blocks(
                    selection::MultiBlockSelection {
                        anchor: selection::DocPoint {
                            block_id,
                            offset: anchor_off,
                        },
                        focus: selection::DocPoint {
                            block_id: prev_id,
                            offset: 0,
                        },
                    },
                ));
                tx.blur();
                return true;
            }
        }
    }

    let slash_q = doc
        .blocks
        .with_block(idx, doc.focused_block, |b| {
            active_slash_query(b, doc.slash_dismissed_block).map(str::to_owned)
        })
        .flatten();
    if let Some(q) = slash_q.as_deref() {
        if ev.key == Key::Escape {
            doc.slash_dismissed_block = Some(block_id);
            return true;
        }
        let cmds = filter_commands(q);
        if !cmds.is_empty() {
            if ev.key == Key::Down {
                doc.slash_selected = (doc.slash_selected + 1) % cmds.len();
                tx.scroll_into_view_in(
                    "slash-menu-scroll",
                    format!("slash-item-{}", cmds[doc.slash_selected].id()),
                );
                return true;
            }
            if ev.key == Key::Up {
                doc.slash_selected = if doc.slash_selected == 0 {
                    cmds.len() - 1
                } else {
                    doc.slash_selected - 1
                };
                tx.scroll_into_view_in(
                    "slash-menu-scroll",
                    format!("slash-item-{}", cmds[doc.slash_selected].id()),
                );
                return true;
            }
            if ev.key == Key::Tab {
                let cmd = cmds[doc.slash_selected.min(cmds.len() - 1)];
                doc.apply_slash_command(block_id, cmd, lang, tx);
                return true;
            }
        }
    }

    if handle_rich_format_shortcut(doc, block_id, None, ev, tx) {
        return true;
    }

    if ev.key == Key::Tab
        && !ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && doc.blocks.list_level_at(idx).is_some()
    {
        let snap = doc.snapshot_block_for_history(block_id);
        if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_mut(idx)
            && let Some(lvl) = kind.list_level()
        {
            let next_lvl = if ev.mods.shift {
                lvl.saturating_sub(1)
            } else {
                (lvl + 1).min(MAX_LIST_LEVEL)
            };
            *kind = kind.with_list_level(next_lvl);
            doc.bump_block_rev(block_id);
            doc.refresh_block_metadata();
            doc.mark_block_modified(block_id);
            doc.record_block_history(snap, false);
            return true;
        }
    }

    if ev.key == Key::Backspace && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt {
        let at_start = doc
            .blocks
            .with_block(idx, doc.focused_block, |b| {
                b.rich_edit().is_some_and(|e| e.anchor == 0 && e.focus == 0)
            })
            .unwrap_or(false);
        if at_start {
            let is_non_para = doc
                            .blocks
                            .with_block(idx, doc.focused_block, |b| {
                                matches!(b, EditorBlock::Rich { kind, .. } if *kind != RichBlockKind::Paragraph)
                            })
                            .unwrap_or(false);
            if is_non_para {
                let snap = doc.snapshot_block_for_history(block_id);
                if let Some(EditorBlock::Rich { kind, .. }) = doc.blocks.materialize_mut(idx)
                    && *kind != RichBlockKind::Paragraph
                {
                    *kind = match kind.list_level() {
                        Some(l) if l > 0 => kind.with_list_level(l - 1),
                        _ => kind.strip_container(),
                    };
                    doc.bump_block_rev(block_id);
                    doc.refresh_block_metadata();
                    doc.mark_block_modified(block_id);
                    doc.record_block_history(snap, false);
                    return true;
                }
            }
            if idx > 0 {
                if doc.blocks.is_rich_at(idx - 1) {
                    let tok = doc.begin_splice_history(idx - 1, idx + 1);
                    let prev_rich = doc.blocks.id_at(idx - 1).unwrap_or(0);
                    let removed = doc.blocks.remove_block_taking(idx);
                    if let (
                        Some(EditorBlock::Rich {
                            edit: left_edit, ..
                        }),
                        Some(EditorBlock::Rich {
                            edit: right_edit, ..
                        }),
                    ) = (doc.blocks.materialize_mut(idx - 1), removed)
                    {
                        merge_rich_edits(left_edit, &right_edit);
                        doc.focused_block = Some(prev_rich);
                        doc.bump_block_rev(prev_rich);
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.finish_splice_history(tok, idx);
                        tx.focus(format!("rich-block-{prev_rich}"), false);
                        return true;
                    }
                } else if doc.blocks.is_rule_at(idx - 1) {
                    let tok = doc.begin_splice_history(idx - 1, idx);
                    doc.blocks.remove_block(idx - 1);
                    doc.refresh_block_metadata();
                    doc.mark_blocks_modified();
                    doc.finish_splice_history(tok, idx - 1);
                    return true;
                }
            }
        } else if auto_pair_enabled && !ev.mods.logo {
            let snap = doc.snapshot_block_for_history(block_id);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(idx)
                && format::apply_auto_pair_backspace(edit)
            {
                doc.format_block_picker = false;
                doc.bump_block_rev(block_id);
                doc.refresh_single_block_metadata(block_id);
                doc.mark_block_modified(block_id);
                doc.record_block_history(snap, false);
                return true;
            }
        }
    }

    if !ev.mods.shift && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
        let caret_info = doc
            .blocks
            .with_block(idx, doc.focused_block, |b| {
                b.rich_edit()
                    .map(|e| (e.anchor, e.focus, e.text.len(), e.text.contains('\n')))
            })
            .flatten();
        if let Some((a, f, len, multiline)) = caret_info
            && a == f
        {
            if (ev.key == Key::Left || (ev.key == Key::Up && !multiline))
                && a == 0
                && let Some(prev_id) = doc.blocks.prev_rich_id_before(idx)
            {
                doc.focus_rich_block(prev_id, Some(usize::MAX));
                tx.focus(format!("rich-block-{prev_id}"), false);
                return true;
            }
            if (ev.key == Key::Right || (ev.key == Key::Down && !multiline))
                && a == len
                && let Some(next_id) = doc.blocks.next_rich_id_after(idx)
            {
                doc.focus_rich_block(next_id, Some(0));
                tx.focus(format!("rich-block-{next_id}"), false);
                return true;
            }
        }
    }

    if ev.key == Key::Escape {
        doc.clear_editor_focus();
        tx.blur();
        return true;
    }

    if auto_pair_enabled
        && !ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && !ev.mods.logo
        && let Key::Text(txt) = &ev.key
        && let Some(ch) = format::single_char_text(txt)
        && format::is_auto_pair_char(ch)
    {
        let snap = doc.snapshot_block_for_history(block_id);
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(idx) {
            match format::apply_auto_pair_text(edit, ch) {
                format::AutoPairOutcome::NotHandled => {}
                format::AutoPairOutcome::InsertedPair
                | format::AutoPairOutcome::WrappedSelection => {
                    doc.format_block_picker = false;
                    doc.bump_block_rev(block_id);
                    doc.refresh_single_block_metadata(block_id);
                    doc.mark_block_modified(block_id);
                    doc.record_block_history(snap, false);
                    return true;
                }
                format::AutoPairOutcome::SkippedClosing(skipped) => {
                    if format::is_markdown_delimiter(skipped) && apply_inline_input_rule(edit) {
                        doc.format_block_picker = false;
                        doc.bump_block_rev(block_id);
                        doc.refresh_single_block_metadata(block_id);
                        doc.mark_block_modified(block_id);
                        doc.record_block_history(snap, false);
                    }
                    return true;
                }
            }
        }
    }
    false
}

fn handle_rich_submit(s: &mut State, block_id: u64, tx: &mut Tx) {
    if let Some((wiki_q, cands)) = active_wikilink_candidates_for_target(s, Some(block_id))
        && apply_selected_wikilink_completion(s, Some(block_id), &wiki_q, &cands, tx)
    {
        return;
    }

    let lang = s.appearance.language;
    let Some(doc) = s.active_document_mut() else {
        return;
    };
    let Some(idx) = doc.blocks.position_by_id(block_id) else {
        return;
    };

    let slash_q = doc
        .blocks
        .with_block(idx, doc.focused_block, |b| {
            active_slash_query(b, doc.slash_dismissed_block).map(str::to_owned)
        })
        .flatten();
    if let Some(q) = slash_q.as_deref() {
        let cmds = filter_commands(q);
        if !cmds.is_empty() {
            let cmd = cmds[doc.slash_selected.min(cmds.len() - 1)];
            doc.apply_slash_command(block_id, cmd, lang, tx);
            return;
        }
    }

    let (is_paragraph, trimmed) = doc
        .blocks
        .with_block(idx, doc.focused_block, |b| match b {
            EditorBlock::Rich { kind, edit, .. } => (
                *kind == RichBlockKind::Paragraph,
                edit.text.trim().to_owned(),
            ),
            _ => (false, String::new()),
        })
        .unwrap_or((false, String::new()));

    if is_paragraph && (trimmed == "---" || trimmed == "***") {
        let tok = doc.begin_splice_history(idx, idx + 1);
        let rule_id = doc.alloc_block_id();
        doc.blocks
            .replace_block(idx, EditorBlock::Rule { id: rule_id });
        doc.insert_paragraph_at_inner(idx + 1, tx);
        doc.finish_splice_history(tok, idx + 2);
        return;
    }

    if is_paragraph && let Some(info) = trimmed.strip_prefix("```") {
        let lang_tok = info.trim();
        if !lang_tok.contains(char::is_whitespace) && !lang_tok.contains('`') {
            let tok = doc.begin_splice_history(idx, idx + 1);
            let code_id = doc.alloc_block_id();
            let language = (!lang_tok.is_empty()).then(|| lang_tok.to_owned());
            let mut edit = TextEdit::new("");
            edit.focused = true;
            doc.blocks.replace_block(
                idx,
                EditorBlock::Code {
                    id: code_id,
                    language,
                    fence: FenceKind::Fenced {
                        marker: '`',
                        len: 3,
                        info: lang_tok.to_owned(),
                        indent: String::new(),
                    },
                    edit,
                },
            );
            doc.focused_block = Some(code_id);
            doc.active_code_block = Some(code_id);
            doc.refresh_block_metadata();
            doc.mark_blocks_modified();
            doc.finish_splice_history(tok, idx + 1);
            tx.focus(format!("code-editor-{code_id}/input"), false);
            return;
        }
    }

    let tok = doc.begin_splice_history(idx, idx + 1);
    let split_res = if let Some(EditorBlock::Rich { kind, edit, .. }) =
        doc.blocks.materialize_mut(idx)
    {
        if edit.text.trim().is_empty() && (kind.is_list() || kind.is_quote()) {
            *kind = RichBlockKind::Paragraph;
            None
        } else {
            if edit.anchor != edit.focus {
                edit.insert("");
            }
            let split_at = edit.focus.min(edit.text.len());
            let (left_edit, mut right_edit) = split_rich_edit(edit, split_at);
            *edit = left_edit;
            let cur_kind = *kind;
            let next_kind = match cur_kind {
                RichBlockKind::Heading(_) | RichBlockKind::Quote { .. } => RichBlockKind::Paragraph,
                RichBlockKind::Task { level, .. } => RichBlockKind::Task {
                    level,
                    checked: false,
                },
                other => other,
            };
            right_edit.focused = true;
            Some((next_kind, right_edit))
        }
    } else {
        return;
    };

    match split_res {
        None => {
            doc.bump_block_rev(block_id);
            doc.refresh_block_metadata();
            doc.mark_block_modified(block_id);
            doc.finish_splice_history(tok, idx + 1);
        }
        Some((next_kind, right_edit)) => {
            let new_id = doc.alloc_block_id();
            doc.blocks.insert_block(
                idx + 1,
                EditorBlock::Rich {
                    id: new_id,
                    kind: next_kind,
                    edit: right_edit,
                },
            );
            doc.focus_rich_block(new_id, Some(0));
            doc.bump_block_rev(block_id);
            doc.refresh_block_metadata();
            doc.mark_blocks_modified();
            doc.finish_splice_history(tok, idx + 2);
            tx.focus(format!("rich-block-{new_id}"), false);
        }
    }
}

static ALERT_NOTE_ICON: rune::Icon = rune::Icon {
    name: "mdx-alert-note",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6.25" stroke="currentColor" stroke-width="1.5"/><path d="M8 7.2V11.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="4.9" r="0.9" fill="currentColor"/>"#,
};

static ALERT_TIP_ICON: rune::Icon = rune::Icon {
    name: "mdx-alert-tip",
    view: 16.0,
    body: r#"<path d="M8 1.9a4.35 4.35 0 0 0-2.6 7.84c.42.32.7.8.75 1.33l.05.43h3.6l.05-.43c.05-.53.33-1.01.75-1.33A4.35 4.35 0 0 0 8 1.9Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M6.4 13.7h3.2" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/>"#,
};

static ALERT_IMPORTANT_ICON: rune::Icon = rune::Icon {
    name: "mdx-alert-important",
    view: 16.0,
    body: r#"<path d="M2.25 3.75A1.5 1.5 0 0 1 3.75 2.25h8.5a1.5 1.5 0 0 1 1.5 1.5v6.5a1.5 1.5 0 0 1-1.5 1.5H6.5L3.5 14v-2.25h.25a1.5 1.5 0 0 1-1.5-1.5v-6.5Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M8 4.8v2.9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="9.7" r="0.85" fill="currentColor"/>"#,
};

static ALERT_WARNING_ICON: rune::Icon = rune::Icon {
    name: "mdx-alert-warning",
    view: 16.0,
    body: r#"<path d="M7.14 2.75a1 1 0 0 1 1.72 0l5.26 9.15a1 1 0 0 1-.86 1.5H2.74a1 1 0 0 1-.86-1.5l5.26-9.15Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M8 6.1v3.2" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="11.35" r="0.85" fill="currentColor"/>"#,
};

static ALERT_CAUTION_ICON: rune::Icon = rune::Icon {
    name: "mdx-alert-caution",
    view: 16.0,
    body: r#"<path d="M5.4 2.1h5.2l3.3 3.3v5.2l-3.3 3.3H5.4l-3.3-3.3V5.4l3.3-3.3Z" stroke="currentColor" stroke-width="1.45" stroke-linejoin="round"/><path d="M8 5.2v3.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><circle cx="8" cy="10.9" r="0.85" fill="currentColor"/>"#,
};

pub(crate) fn alert_icon(alert: AlertKind) -> &'static rune::Icon {
    match alert {
        AlertKind::Note => &ALERT_NOTE_ICON,
        AlertKind::Tip => &ALERT_TIP_ICON,
        AlertKind::Important => &ALERT_IMPORTANT_ICON,
        AlertKind::Warning => &ALERT_WARNING_ICON,
        AlertKind::Caution => &ALERT_CAUTION_ICON,
    }
}

pub(crate) fn alert_palette(alert: AlertKind, k: &Kit) -> (Color, Color, Color) {
    let tokens = crate::settings::ThemePreset::from_kit(k).alert_tokens(alert);
    let accent = rune::color::hex(tokens.accent_hex).expect("valid alert accent hex color");
    let title_fg = rune::color::hex(tokens.fg_hex).expect("valid alert fg hex color");
    let bg = k.alpha(accent, tokens.bg_alpha);
    (accent, bg, title_fg)
}

#[allow(clippy::too_many_arguments)]
fn wrap_rich_container(
    block_id: u64,
    kind: RichBlockKind,
    task_text: &str,
    ordered_num: Option<usize>,
    alert_join_prev: bool,
    alert_join_next: bool,
    alert_picker_here: bool,
    font_style: TextStyle,
    field: El,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;

    match kind {
        RichBlockKind::Quote {
            alert: Some(alert), ..
        } => {
            let (accent, bg, title_fg) = alert_palette(alert, k);
            let title = alert.label(lang);
            let title_style = k.text(TextStyle::new(13.5, 600.0).lh(20.0));
            let pt = if alert_join_prev { 4.0 } else { 10.0 };
            let pb = if alert_join_next { 4.0 } else { 10.0 };
            let radius = if !alert_join_prev && !alert_join_next {
                6.0
            } else {
                0.0
            };
            let mut card = col()
                .key(format!("rich-alert-{block_id}"))
                .role("note")
                .label(title)
                .w_full()
                .fill(bg)
                .radius(radius)
                .border_sides([0.0, 0.0, 0.0, 3.5], accent)
                .px(14.0)
                .pt(pt)
                .pb(pb)
                .gap(6.0);
            if !alert_join_prev {
                let header_label = format!("{title} — {}", t.change_block_type);
                let mut header_row = crate::ui::ensure_min_target(crate::ui::scaled_row_height(
                    row().key(format!("alert-header-{block_id}")),
                    k,
                    24.0,
                    2.0,
                ))
                .center_y()
                .gap(6.0)
                .px(4.0)
                .radius(4.0)
                .hover(k.alpha(accent, if k.dark { 0.16 } else { 0.10 }))
                .press(k.alpha(accent, if k.dark { 0.24 } else { 0.16 }))
                .child(icon(alert_icon(alert), 15.0).color(title_fg).a11y_hidden())
                .child(text(title).font(title_style).color(title_fg).a11y_hidden())
                .child(
                    icon(&glyphs::CHEVRON_DOWN, 12.0)
                        .color(k.alpha(title_fg, 0.78))
                        .a11y_hidden(),
                );
                if alert_picker_here {
                    header_row = header_row.fill(k.alpha(accent, if k.dark { 0.22 } else { 0.14 }));
                }
                let header_btn = crate::ui::accessible_popup_trigger(
                    header_row,
                    header_label,
                    alert_picker_here,
                    Some("alert-picker-menu"),
                    rune::HasPopup::Menu,
                    true,
                    k,
                    move |s: &mut State, tx: &mut Tx| {
                        let mut opened_focus = None;
                        let mut closed = false;
                        if let Some(doc) = s.active_document_mut() {
                            if doc.alert_picker == Some(block_id) {
                                doc.alert_picker = None;
                                closed = true;
                            } else {
                                opened_focus = doc.open_alert_picker(block_id);
                            }
                        }
                        if let Some(focus_key) = opened_focus {
                            s.push_overlay_focus(
                                OverlayKind::AlertPicker,
                                format!("alert-header-{block_id}"),
                                true,
                            );
                            tx.focus(focus_key, false);
                        } else if closed {
                            let fallback = format!("alert-header-{block_id}");
                            s.restore_overlay_focus(OverlayKind::AlertPicker, Some(&fallback), tx);
                        }
                    },
                );
                card = card.child(row().center_y().child(header_btn));
            }
            card.child(field)
        }
        RichBlockKind::Quote { alert: None, .. } => col()
            .key(format!("rich-quote-{block_id}"))
            .role("blockquote")
            .w_full()
            .border_sides([0.0, 0.0, 0.0, 3.0], crate::ui::blockquote_bar_color(k))
            .pl(14.0)
            .py(1.0)
            .child(field),
        RichBlockKind::Bullet { level, heading } => {
            let marker = match level {
                0 => "•",
                1 => "◦",
                _ => "▪",
            };
            let marker_style = if heading.is_some() {
                font_style
            } else {
                TextStyle {
                    line_height: font_style.line_height,
                    ..k.ty.body
                }
            };
            let marker_w = (marker_style.size * 1.1).max(k.text_size(16.0)).round();
            row()
                .role("listitem")
                .level(u32::from(level) + 1)
                .w_full()
                .pl((level as f32) * 20.0)
                .gap(4.0)
                .child(
                    row()
                        .w(marker_w)
                        .h(marker_style.line_height)
                        .center()
                        .child(text(marker).font(marker_style).color(c.text_muted)),
                )
                .child(col().grow(1.0).min_w(0.0).child(field))
        }
        RichBlockKind::Numbered { level, heading } => {
            let n = ordered_num.unwrap_or(1);
            let marker_style = if heading.is_some() {
                font_style
            } else {
                TextStyle {
                    size: k.text_size(14.5),
                    line_height: font_style.line_height,
                    ..k.ty.body
                }
            };
            let marker_w = (marker_style.size * 1.45).max(k.text_size(22.0)).round();
            row()
                .role("listitem")
                .level(u32::from(level) + 1)
                .w_full()
                .pl((level as f32) * 20.0)
                .gap(4.0)
                .child(
                    row()
                        .min_w(marker_w)
                        .h(marker_style.line_height)
                        .center_y()
                        .child(text(format!("{n}.")).font(marker_style).color(c.text_muted)),
                )
                .child(col().grow(1.0).min_w(0.0).child(field))
        }
        RichBlockKind::Task { level, checked } => {
            let box_bg = if checked {
                c.border_focus
            } else {
                Color::TRANSPARENT
            };
            let box_border = if checked {
                c.border_focus
            } else {
                control_border(k)
            };
            let mut visual_box = row()
                .w(16.0)
                .h(16.0)
                .center()
                .radius(4.0)
                .fill(box_bg)
                .border(1.2, box_border)
                .a11y_hidden();
            if checked {
                visual_box = visual_box.child(
                    icon(&glyphs::CHECK_SMALL, 12.0)
                        .color(Color::WHITE)
                        .a11y_hidden(),
                );
            }
            let checkbox = accessible_checkbox(
                hit_target(visual_box)
                    .key(format!("task-check-{block_id}"))
                    .help(if checked {
                        t.mark_incomplete
                    } else {
                        t.mark_complete
                    })
                    .radius(6.0),
                crate::i18n::task_checkbox_label(lang, task_text),
                checked,
                true,
                k,
                move |s: &mut State| {
                    if let Some(doc) = s.active_document_mut() {
                        let snap = doc.snapshot_block_for_history(block_id);
                        if let Some((_, kind, _)) = find_rich_block_mut(&mut doc.blocks, block_id)
                            && let RichBlockKind::Task { checked: ch, .. } = kind
                        {
                            *ch = !*ch;
                        }
                        doc.bump_block_rev(block_id);
                        doc.mark_block_modified(block_id);
                        doc.record_block_history(snap, false);
                    }
                },
            );
            row()
                .role("listitem")
                .level(u32::from(level) + 1)
                .w_full()
                .pl((level as f32) * 20.0)
                .gap(4.0)
                .child(
                    row()
                        .h(font_style.line_height.max(MIN_TARGET_SIZE))
                        .center_y()
                        .child(checkbox),
                )
                .child(col().grow(1.0).min_w(0.0).child(field))
        }
        _ => field,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rich_block_widget(
    doc_tab_id: u64,
    block_id: u64,
    kind: RichBlockKind,
    edit: &TextEdit,
    blocks: &BlockStore,
    ordered_num: Option<usize>,
    alert_join_prev: bool,
    alert_join_next: bool,
    alert_picker_here: bool,
    rich_style: RichStyle,
    focused_here: bool,
    wikilink_open: bool,
    wikilink_active_option: Option<usize>,
    slash_open: bool,
    slash_active_option: Option<&'static str>,
    selection: Option<(usize, usize)>,
    find_ranges: &[(usize, usize, bool)],
    spell_ranges: &[std::ops::Range<usize>],
    line_height: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let font_style = rich_text_style_with_line_height(kind, k, line_height);
    let text_color = match kind {
        RichBlockKind::Quote { alert: None, .. } => c.text_muted,
        RichBlockKind::Task { checked: true, .. } => c.text_muted,
        _ => c.text_base,
    };
    let field = if !focused_here {
        rich_unfocused_field(
            doc_tab_id,
            block_id,
            kind,
            edit,
            blocks,
            font_style,
            text_color,
            rich_style,
            selection,
            find_ranges,
            spell_ranges,
            lang,
            k,
        )
    } else {
        rich_focused_field(
            doc_tab_id,
            block_id,
            kind,
            edit,
            font_style,
            text_color,
            rich_style,
            find_ranges,
            spell_ranges,
            wikilink_open,
            wikilink_active_option,
            slash_open,
            slash_active_option,
            lang,
            k,
        )
    };
    wrap_rich_container(
        block_id,
        kind,
        &edit.text,
        ordered_num,
        alert_join_prev,
        alert_join_next,
        alert_picker_here,
        font_style,
        field,
        lang,
        k,
    )
}

pub(crate) fn alert_picker_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    if doc.mode != DocumentMode::Preview {
        return;
    }
    let Some(block_id) = doc.alert_picker else {
        return;
    };
    let Some(current_alert) = doc
        .blocks
        .with_block_by_id(block_id, doc.focused_block, |b| match b {
            EditorBlock::Rich { kind, .. } => kind.alert_kind(),
            _ => None,
        })
        .flatten()
    else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = crate::ui::control_border(k);

    let mut list = col().w_full().padding(4.0).gap(2.0);
    for opt in AlertKind::ALL {
        let (_, _, title_fg) = alert_palette(opt, k);
        let label = opt.label(lang);
        let is_cur = opt == current_alert;
        let target_kind = RichBlockKind::Quote {
            heading: None,
            alert: Some(opt),
            continuation: false,
        };
        list = list.child(crate::ui::accessible_menu_radio_item(
            crate::ui::scaled_row_height(
                row()
                    .key(format!("alert-picker-{}", opt.css_slug()))
                    .w_full(),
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
            .child(icon(alert_icon(opt), 14.0).color(title_fg).a11y_hidden())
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
                    doc.alert_picker = None;
                    s.clear_overlay_focus(OverlayKind::AlertPicker);
                    tx.focus(format!("rich-block-{block_id}"), false);
                }
            },
        ));
    }

    list = list.child(el().w_full().h(1.0).my(2.0).fill(hairline));
    let plain_quote_kind = RichBlockKind::Quote {
        heading: None,
        alert: None,
        continuation: false,
    };
    list = list.child(crate::ui::accessible_menu_item(
        crate::ui::scaled_row_height(row().key("alert-picker-quote").w_full(), k, 28.0, 3.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(rune::Color::TRANSPARENT)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                text("❝")
                    .font(crate::ui::scaled_text_style(k, 12.0, 600.0, 14.0))
                    .color(c.text_muted)
                    .a11y_hidden(),
            )
            .child(
                text(t.convert_quote)
                    .font(k.ty.ui_compact)
                    .color(c.text_base)
                    .a11y_hidden(),
            ),
        t.convert_quote,
        true,
        k,
        move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.convert_rich_block_or_alert_group(block_id, plain_quote_kind);
                doc.alert_picker = None;
                s.clear_overlay_focus(OverlayKind::AlertPicker);
                tx.focus(format!("rich-block-{block_id}"), false);
            }
        },
    ));

    let menu_w = crate::ui::scaled_width(k, 168.0);
    let menu = crate::ui::accessible_menu(
        col()
            .key("alert-picker-menu")
            .w(menu_w)
            .radius(9.0)
            .clip_rounded(9.0)
            .fill(c.bg_base)
            .border(1.0, hairline)
            .child(list),
        t.change_block_type,
    );

    let anchored = k
        .elevate(menu, &k.elevation.overlay)
        .anchored_fit(
            format!("alert-header-{block_id}"),
            Side::Bottom,
            Align::Start,
            4.0,
        )
        .modal_tx(true, |s: &mut State, tx: &mut Tx| {
            s.dismiss_alert_picker(tx);
        });
    overlays.push(anchored);
}

#[cfg(test)]
pub(crate) fn compute_target_slot(
    blocks: &BlockStore,
    block_rects: &HashMap<u64, [f32; 4]>,
    block_doc_y: &HashMap<u64, f32>,
    cached_row_heights: &[f32],
    cached_row_offsets: &[f32],
    canvas_y: f32,
    y: f32,
) -> usize {
    compute_target_slot_visible(
        blocks,
        None,
        block_rects,
        block_doc_y,
        cached_row_heights,
        cached_row_offsets,
        canvas_y,
        y,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_target_slot_visible(
    blocks: &BlockStore,
    visible_blocks: Option<&[usize]>,
    block_rects: &HashMap<u64, [f32; 4]>,
    block_doc_y: &HashMap<u64, f32>,
    cached_row_heights: &[f32],
    cached_row_offsets: &[f32],
    canvas_y: f32,
    y: f32,
) -> usize {
    let vis_len = visible_blocks.map_or_else(|| blocks.len(), |v| v.len());
    let mut lo = 0usize;
    let mut hi = vis_len;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let block_idx = visible_blocks.map_or(mid, |v| v[mid]);
        let est_h = cached_row_heights.get(mid).copied().unwrap_or(48.0);
        let fallback_doc_y = 48.0
            + cached_row_offsets
                .get(mid)
                .copied()
                .unwrap_or(48.0 * mid as f32);
        let Some(id) = blocks.id_at(block_idx) else {
            hi = mid;
            continue;
        };
        let block_y = block_doc_y
            .get(&id)
            .copied()
            .map(|dy| canvas_y + dy)
            .or_else(|| block_rects.get(&id).map(|r| r[1]))
            .unwrap_or(canvas_y + fallback_doc_y);
        let block_h = block_rects.get(&id).map(|r| r[3]).unwrap_or(est_h);
        if y > block_y + block_h * 0.5 {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    match visible_blocks {
        Some(v) => v.get(lo).copied().unwrap_or_else(|| blocks.len()),
        None => lo,
    }
}

struct InlineMarkCursor<'a> {
    marks: &'a [rune::MarkRange],
    sorted_indices: Option<Vec<usize>>,
    next_pos: usize,
    active: Vec<usize>,
}

impl<'a> InlineMarkCursor<'a> {
    fn new(marks: &'a [rune::MarkRange]) -> Self {
        let is_sorted = marks.is_sorted_by_key(|m| m.start);
        let sorted_indices = if is_sorted {
            None
        } else {
            let mut idx: Vec<usize> = (0..marks.len()).collect();
            idx.sort_unstable_by_key(|&i| (marks[i].start, marks[i].end));
            Some(idx)
        };
        Self {
            marks,
            sorted_indices,
            next_pos: 0,
            active: Vec::new(),
        }
    }

    #[inline]
    fn mark_index_at(&self, pos: usize) -> usize {
        match &self.sorted_indices {
            Some(indices) => indices[pos],
            None => pos,
        }
    }

    /// Advances the monotonic cursor to `[abs_start, abs_end)` and returns the
    /// underlying marks slice along with the indices that overlap this segment.
    fn advance_to(
        &mut self,
        abs_start: usize,
        abs_end: usize,
    ) -> (&'a [rune::MarkRange], &[usize]) {
        self.active.retain(|&idx| self.marks[idx].end > abs_start);
        let total = self.marks.len();
        while self.next_pos < total {
            let idx = self.mark_index_at(self.next_pos);
            let m = &self.marks[idx];
            if m.start >= abs_end {
                break;
            }
            self.next_pos += 1;
            if m.end > abs_start {
                self.active.push(idx);
            }
        }
        (self.marks, &self.active)
    }
}

type InlineStrikeRange = (usize, usize, Option<Color>);

fn push_inline_mark_span(
    r_start: u32,
    r_end: u32,
    mark: &rune::Mark,
    font_style: TextStyle,
    rich_style: RichStyle,
    spans: &mut Vec<rune::Span>,
    strikes: &mut Vec<InlineStrikeRange>,
) {
    if r_start >= r_end {
        return;
    }
    match mark {
        rune::Mark::Bold => {
            spans.push(rune::Span {
                start: r_start,
                end: r_end,
                weight: Some((font_style.weight + 250.0).clamp(600.0, 900.0)),
                ..rune::Span::default()
            });
        }
        rune::Mark::Italic => {
            spans.push(rune::Span {
                start: r_start,
                end: r_end,
                italic: true,
                ..rune::Span::default()
            });
        }
        rune::Mark::Underline => {
            spans.push(rune::Span {
                start: r_start,
                end: r_end,
                underline: Some(Color::TRANSPARENT),
                ..rune::Span::default()
            });
        }
        rune::Mark::Strike => {
            strikes.push((r_start as usize, r_end as usize, None));
        }
        rune::Mark::Code => {
            spans.push(rune::Span {
                start: r_start,
                end: r_end,
                mono: true,
                color: rich_style.code_fg,
                bg: Some(rich_style.code_bg),
                bg_pad: 2.0,
                ..rune::Span::default()
            });
        }
        rune::Mark::Color(hex) => {
            if let Some(c) = rune::hex(hex) {
                spans.push(rune::Span {
                    start: r_start,
                    end: r_end,
                    color: Some(c),
                    ..rune::Span::default()
                });
            }
        }
        rune::Mark::Link(_) => {
            spans.push(rune::Span {
                start: r_start,
                end: r_end,
                color: Some(rich_style.link),
                underline: Some(rich_style.link.alpha(0.65)),
                ..rune::Span::default()
            });
        }
        rune::Mark::Pill(_) => {}
        _ => {}
    }
}

fn build_inline_segment_spans(
    abs_start: usize,
    abs_end: usize,
    marks: &[rune::MarkRange],
    active_indices: &[usize],
    font_style: TextStyle,
    rich_style: RichStyle,
) -> (Vec<rune::Span>, Vec<InlineStrikeRange>) {
    let mut spans = Vec::with_capacity(active_indices.len());
    let mut strikes = Vec::new();
    // Emit non-link marks before `Mark::Link` so link color and underline win
    // over overlapping `Mark::Color`, matching `TextEdit::rich_display_specs`.
    for &idx in active_indices {
        let m = &marks[idx];
        if !matches!(m.mark, rune::Mark::Link(_)) {
            let s = (m.start.max(abs_start) - abs_start) as u32;
            let e = (m.end.min(abs_end) - abs_start) as u32;
            push_inline_mark_span(
                s,
                e,
                &m.mark,
                font_style,
                rich_style,
                &mut spans,
                &mut strikes,
            );
        }
    }
    for &idx in active_indices {
        let m = &marks[idx];
        if matches!(m.mark, rune::Mark::Link(_)) {
            let s = (m.start.max(abs_start) - abs_start) as u32;
            let e = (m.end.min(abs_end) - abs_start) as u32;
            push_inline_mark_span(
                s,
                e,
                &m.mark,
                font_style,
                rich_style,
                &mut spans,
                &mut strikes,
            );
        }
    }
    (spans, strikes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChipHighlight {
    None,
    Selection,
    FindInactive,
    FindActive,
}

pub(crate) fn chip_highlight_for_range(
    token_start: usize,
    token_end: usize,
    selection: Option<(usize, usize)>,
    find_ranges: &[(usize, usize, bool)],
) -> ChipHighlight {
    let mut state = ChipHighlight::None;
    if let Some((sa, sb)) = selection
        && sa < sb
        && sa < token_end
        && sb > token_start
    {
        state = ChipHighlight::Selection;
    }
    for &(a, b, active) in find_ranges {
        if a < b && a < token_end && b > token_start {
            if active {
                return ChipHighlight::FindActive;
            }
            state = ChipHighlight::FindInactive;
        }
    }
    state
}

pub(crate) fn slice_segment_highlights(
    seg: &str,
    abs_start: usize,
    selection: Option<(usize, usize)>,
    find_ranges: &[(usize, usize, bool)],
    active_key_emitted: &mut bool,
    k: &Kit,
) -> Vec<TextHighlight> {
    if seg.is_empty() || (selection.is_none() && find_ranges.is_empty()) {
        return Vec::new();
    }
    let abs_end = abs_start + seg.len();
    let mut out = Vec::new();
    if let Some((sa, sb)) = selection {
        let ov_start = sa.max(abs_start);
        let ov_end = sb.min(abs_end);
        if ov_start < ov_end {
            let lo = seg.floor_char_boundary(ov_start - abs_start);
            let hi = seg.ceil_char_boundary(ov_end - abs_start);
            if lo < hi {
                out.push(TextHighlight::new(lo..hi, k.selection()));
            }
        }
    }
    if !find_ranges.is_empty() {
        let (inactive_bg, active_bg, active_ring) = find_highlight_colors(k);
        for &(a, b, active) in find_ranges {
            if a >= b {
                continue;
            }
            let ov_start = a.max(abs_start);
            let ov_end = b.min(abs_end);
            if ov_start < ov_end {
                let lo = seg.floor_char_boundary(ov_start - abs_start);
                let hi = seg.ceil_char_boundary(ov_end - abs_start);
                if lo < hi {
                    let mut hl = if active {
                        let mut h = TextHighlight::new(lo..hi, active_bg).ring(active_ring, 1.0);
                        if !*active_key_emitted {
                            h = h.key("find-active-match");
                            *active_key_emitted = true;
                        }
                        h
                    } else {
                        TextHighlight::new(lo..hi, inactive_bg)
                    };
                    hl = hl.pad(1.0).radius(3.0);
                    out.push(hl);
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn slice_segment_spell_highlights(
    seg: &str,
    abs_start: usize,
    spell_ranges: &[std::ops::Range<usize>],
    k: &Kit,
    out: &mut Vec<TextHighlight>,
) {
    if seg.is_empty() || spell_ranges.is_empty() {
        return;
    }
    let abs_end = abs_start + seg.len();
    let (bg, ring) = crate::spellcheck::spellcheck_highlight_colors(k);
    for r in spell_ranges {
        if r.start >= r.end {
            continue;
        }
        let ov_start = r.start.max(abs_start);
        let ov_end = r.end.min(abs_end);
        if ov_start < ov_end {
            let lo = seg.floor_char_boundary(ov_start - abs_start);
            let hi = seg.ceil_char_boundary(ov_end - abs_start);
            if lo < hi {
                out.push(crate::spellcheck::spellcheck_text_highlight(
                    lo..hi,
                    bg,
                    ring,
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_inline_rich_flow(
    block_id: u64,
    edit: &TextEdit,
    tokens: &[RichInlineToken],
    blocks: &BlockStore,
    font_style: TextStyle,
    text_color: Color,
    rich_style: RichStyle,
    selection: Option<(usize, usize)>,
    find_ranges: &[(usize, usize, bool)],
    spell_ranges: &[std::ops::Range<usize>],
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let (inactive_bg, active_bg, active_ring) = find_highlight_colors(k);
    let mut flow = row().w_full().flex_wrap().center_y();
    let mut mark_cursor = InlineMarkCursor::new(edit.marks());
    let mut active_key_emitted = false;

    let mut token_idx = 0usize;
    while token_idx < tokens.len() {
        match &tokens[token_idx] {
            RichInlineToken::Text { start, end } => {
                // Coalesce adjacent contiguous `Text` tokens if present.
                let run_start = *start;
                let mut run_end = *end;
                while token_idx + 1 < tokens.len()
                    && let RichInlineToken::Text {
                        start: next_start,
                        end: next_end,
                    } = tokens[token_idx + 1]
                    && next_start == run_end
                {
                    run_end = next_end;
                    token_idx += 1;
                }
                let slice = &edit.text[run_start..run_end];
                if !slice.is_empty() {
                    // Split into word chunks so wrapping flows naturally around inline math
                    // and footnote badges, coalescing runs of consecutive spaces onto the
                    // preceding chunk while preserving exact flex-wrap line breaking.
                    let bytes = slice.as_bytes();
                    let mut chunk_start = 0usize;
                    let mut i = 0usize;
                    while i < bytes.len() {
                        if bytes[i] == b' ' {
                            while i < bytes.len() && bytes[i] == b' ' {
                                i += 1;
                            }
                            let seg = &slice[chunk_start..i];
                            let mut seg_hls = Vec::new();
                            slice_segment_spell_highlights(
                                seg,
                                run_start + chunk_start,
                                spell_ranges,
                                k,
                                &mut seg_hls,
                            );
                            seg_hls.extend(slice_segment_highlights(
                                seg,
                                run_start + chunk_start,
                                selection,
                                find_ranges,
                                &mut active_key_emitted,
                                k,
                            ));
                            flow = flow.child(render_inline_text_segment(
                                seg,
                                run_start + chunk_start,
                                &mut mark_cursor,
                                font_style,
                                text_color,
                                rich_style,
                                seg_hls,
                            ));
                            chunk_start = i;
                        } else {
                            i += 1;
                        }
                    }
                    if chunk_start < slice.len() {
                        let seg = &slice[chunk_start..];
                        let mut seg_hls = Vec::new();
                        slice_segment_spell_highlights(
                            seg,
                            run_start + chunk_start,
                            spell_ranges,
                            k,
                            &mut seg_hls,
                        );
                        seg_hls.extend(slice_segment_highlights(
                            seg,
                            run_start + chunk_start,
                            selection,
                            find_ranges,
                            &mut active_key_emitted,
                            k,
                        ));
                        flow = flow.child(render_inline_text_segment(
                            seg,
                            run_start + chunk_start,
                            &mut mark_cursor,
                            font_style,
                            text_color,
                            rich_style,
                            seg_hls,
                        ));
                    }
                }
            }
            RichInlineToken::InlineMath { start, end, tex } => {
                let chip = math::render_inline_math_memo(
                    format!("inline-math-{block_id}-{start}"),
                    tex,
                    font_style.size,
                    text_color,
                    lang,
                    k,
                );
                let chip_hl = chip_highlight_for_range(*start, *end, selection, find_ranges);
                let el = match chip_hl {
                    ChipHighlight::None => chip,
                    ChipHighlight::Selection => row()
                        .radius(4.0)
                        .px(2.0)
                        .center_y()
                        .fill(k.selection())
                        .child(chip),
                    ChipHighlight::FindInactive => row()
                        .radius(4.0)
                        .px(2.0)
                        .center_y()
                        .fill(inactive_bg)
                        .child(chip),
                    ChipHighlight::FindActive => {
                        let mut wrapped = row()
                            .radius(4.0)
                            .px(2.0)
                            .center_y()
                            .fill(active_bg)
                            .border(1.0, active_ring)
                            .child(chip);
                        if !active_key_emitted {
                            wrapped = wrapped.key("find-active-match");
                            active_key_emitted = true;
                        }
                        wrapped
                    }
                };
                flow = flow.child(el);
            }
            RichInlineToken::FootnoteRef { start, end, label } => {
                let jump_label = label.clone();
                let is_defined = blocks.has_footnote_def(label);
                let chip_hl = chip_highlight_for_range(*start, *end, selection, find_ranges);
                let chip_palette = crate::ui::footnote_chip_palette(k, is_defined);
                let (tooltip, a11y_label) = if is_defined {
                    (
                        t.footnote_jump_def.to_owned(),
                        crate::i18n::footnote_ref_label(lang, label),
                    )
                } else {
                    let missing_msg = crate::i18n::footnote_missing_def_tooltip(lang, label);
                    (missing_msg.clone(), missing_msg)
                };
                let (base_bg, badge_hover, fg_color, base_border) = (
                    chip_palette.bg,
                    chip_palette.hover,
                    chip_palette.fg,
                    chip_palette.border,
                );
                let (badge_bg, badge_border, attach_active_key) = match chip_hl {
                    ChipHighlight::None => (base_bg, base_border, false),
                    ChipHighlight::Selection => (k.selection(), base_border, false),
                    ChipHighlight::FindInactive => (inactive_bg, base_border, false),
                    ChipHighlight::FindActive => {
                        let attach = !active_key_emitted;
                        if attach {
                            active_key_emitted = true;
                        }
                        (active_bg, Some((1.0, active_ring)), attach)
                    }
                };
                let sup_size = (font_style.size * 0.72).max(10.0);
                let mut badge_row = row()
                    .px(4.0)
                    .py(1.0)
                    .mx(1.0)
                    .mb((font_style.size * 0.32).round())
                    .radius(4.0)
                    .fill(badge_bg)
                    .hover(badge_hover)
                    .help(tooltip);
                if let Some((bw, bc)) = badge_border {
                    badge_row = badge_row.border(bw, bc);
                }
                if attach_active_key {
                    badge_row = badge_row.key("find-active-match");
                }
                let badge = accessible_button(
                    badge_row.child(
                        text(label.clone())
                            .font(TextStyle {
                                size: sup_size,
                                weight: 600.0,
                                line_height: (sup_size * 1.2).ceil(),
                                ..font_style
                            })
                            .color(fg_color)
                            .pixel_snap(false)
                            .a11y_hidden(),
                    ),
                    a11y_label,
                    true,
                    k,
                    move |s: &mut State, tx: &mut Tx| {
                        if let Some(doc) = s.active_document_mut() {
                            let _ = doc.jump_to_footnote_def(&jump_label, tx);
                        }
                    },
                );
                flow = flow.child(badge);
            }
        }
        token_idx += 1;
    }
    flow
}

fn render_inline_text_segment(
    seg: &str,
    abs_start: usize,
    mark_cursor: &mut InlineMarkCursor<'_>,
    font_style: TextStyle,
    text_color: Color,
    rich_style: RichStyle,
    highlights: Vec<TextHighlight>,
) -> El {
    let abs_end = abs_start + seg.len();
    let (marks, active) = mark_cursor.advance_to(abs_start, abs_end);
    let mut el = if active.is_empty() {
        text(seg.to_owned())
            .font(font_style)
            .color(text_color)
            .pixel_snap(false)
    } else {
        let (spans, strikes) =
            build_inline_segment_spans(abs_start, abs_end, marks, active, font_style, rich_style);
        if spans.is_empty() && strikes.is_empty() {
            text(seg.to_owned())
                .font(font_style)
                .color(text_color)
                .pixel_snap(false)
        } else {
            let mut rich_el = rich(seg.to_owned(), spans)
                .font(font_style)
                .color(text_color)
                .rich_style(rich_style)
                .pixel_snap(false);
            if !strikes.is_empty() {
                rich_el = rich_el.strikes(strikes);
            }
            rich_el
        }
    };
    if !highlights.is_empty() {
        el = el.text_highlights(highlights);
    }
    el
}

fn summarize_frontmatter_keys(yaml: &str) -> String {
    let keys: Vec<&str> = yaml
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
                return None;
            }
            let (k, _) = trimmed.split_once(':')?;
            let k = k.trim();
            (!k.is_empty()).then_some(k)
        })
        .take(4)
        .collect();
    keys.join(" · ")
}

#[derive(Clone, Copy)]
enum RawBlockEditorKind {
    Frontmatter,
    MathBlock,
}

fn commit_block_input_change(s: &mut State, block_id: u64) {
    if let Some(doc) = s.active_document_mut() {
        doc.bump_block_rev(block_id);
        doc.refresh_single_block_metadata(block_id);
        doc.mark_block_modified(block_id);
        doc.commit_edit_snapshot(block_id, None, true);
    }
}

fn apply_find_highlights(el: El, find_ranges: &[(usize, usize, bool)], text: &str, k: &Kit) -> El {
    let hls = highlights_for_ranges(find_ranges, text, k);
    if hls.is_empty() {
        el
    } else {
        el.text_highlights(hls)
    }
}

#[allow(clippy::too_many_arguments)]
fn raw_block_text_input(
    kind: RawBlockEditorKind,
    block_id: u64,
    edit: &TextEdit,
    style: TextStyle,
    key: String,
    label: &'static str,
    placeholder: &'static str,
    find_ranges: &[(usize, usize, bool)],
    k: &Kit,
) -> El {
    let c = &k.c;
    let field = text_input(edit, style)
        .key(key)
        .label(label)
        .w_full()
        .wrap_anywhere()
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .placeholder(placeholder, c.text_faint)
        .on_edit(move |s: &mut State| {
            let doc = s.active_document_mut().expect(match kind {
                RawBlockEditorKind::Frontmatter => "frontmatter edit requires open document",
                RawBlockEditorKind::MathBlock => "math edit requires open document",
            });
            doc.ensure_edit_snapshot(block_id, None);
            match (kind, doc.blocks.materialize_by_id_mut(block_id)) {
                (RawBlockEditorKind::Frontmatter, Some(EditorBlock::Frontmatter { edit, .. }))
                | (RawBlockEditorKind::MathBlock, Some(EditorBlock::MathBlock { edit, .. })) => {
                    edit
                }
                _ => &mut doc.fallback_edit,
            }
        })
        .on_focus_change(move |s: &mut State, focused, _| {
            if let Some(doc) = s.active_document_mut() {
                if focused {
                    doc.focused_block = Some(block_id);
                    doc.active_code_block = None;
                    match kind {
                        RawBlockEditorKind::Frontmatter => {
                            doc.active_frontmatter_block = Some(block_id);
                            doc.flush_math_preview_debounce(None);
                            doc.active_math_block = None;
                        }
                        RawBlockEditorKind::MathBlock => {
                            doc.active_math_block = Some(block_id);
                            doc.active_frontmatter_block = None;
                        }
                    }
                } else {
                    let active_slot = match kind {
                        RawBlockEditorKind::Frontmatter => &mut doc.active_frontmatter_block,
                        RawBlockEditorKind::MathBlock => &mut doc.active_math_block,
                    };
                    if *active_slot == Some(block_id) {
                        *active_slot = None;
                        if matches!(kind, RawBlockEditorKind::MathBlock) {
                            doc.flush_math_preview_debounce(Some(block_id));
                        }
                        if doc.focused_block == Some(block_id) {
                            doc.focused_block = None;
                        }
                        doc.bump_block_rev(block_id);
                    }
                }
            }
        })
        .on_input_change(move |s: &mut State, tx: &mut Tx| {
            if matches!(kind, RawBlockEditorKind::MathBlock)
                && let Some(doc) = s.active_document_mut()
            {
                let prev_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                doc.schedule_math_preview_debounce(block_id, prev_rev, tx);
            }
            commit_block_input_change(s, block_id);
        })
        .on_input_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                if let Some(doc) = s.active_document_mut() {
                    match kind {
                        RawBlockEditorKind::Frontmatter => doc.active_frontmatter_block = None,
                        RawBlockEditorKind::MathBlock => {
                            doc.flush_math_preview_debounce(Some(block_id));
                            doc.active_math_block = None;
                        }
                    }
                    doc.focused_block = None;
                    doc.blocks.clear_focus();
                    doc.bump_block_rev(block_id);
                }
                let target_key = match kind {
                    RawBlockEditorKind::Frontmatter => format!("frontmatter-edit-{block_id}"),
                    RawBlockEditorKind::MathBlock => format!("math-card-{block_id}"),
                };
                exit_block_editor_focus(tx, target_key);
                return true;
            }
            false
        });
    apply_find_highlights(field, find_ranges, &edit.text, k)
}

fn frontmatter_indent_columns(line: &str) -> usize {
    let mut cols = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 2,
            _ => break,
        }
    }
    cols
}

#[allow(clippy::too_many_arguments)]
fn render_frontmatter_card(
    block_id: u64,
    edit: &TextEdit,
    active: bool,
    collapsed: bool,
    copied: bool,
    find_ranges: &[(usize, usize, bool)],
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let palette = block_card_palette(k);
    let border = if active {
        c.border_focus
    } else {
        palette.hairline
    };
    let summary = summarize_frontmatter_keys(&edit.text);

    let toggle_label = if collapsed { t.expand } else { t.collapse };
    let toggle_btn = accessible_disclosure_button(
        ensure_min_target(
            Button::new(toggle_label)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.toggle_frontmatter_collapsed(block_id);
                    }
                })
                .build(k)
                .press_on_return()
                .key(format!("frontmatter-toggle-{block_id}")),
        ),
        !collapsed,
        None,
    );

    let edit_label = if active { t.done } else { t.edit };
    let edit_btn = ensure_min_target(
        Button::new(edit_label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(doc) = s.active_document_mut() {
                    if active {
                        doc.active_frontmatter_block = None;
                        doc.focused_block = None;
                        doc.blocks.clear_focus();
                        doc.bump_block_rev(block_id);
                        exit_block_editor_focus(tx, format!("frontmatter-edit-{block_id}"));
                    } else {
                        doc.collapsed_frontmatter.retain(|id| *id != block_id);
                        doc.clear_editor_focus();
                        if let Some(EditorBlock::Frontmatter { edit, .. }) =
                            doc.blocks.materialize_by_id_mut(block_id)
                        {
                            edit.focused = true;
                        }
                        doc.focused_block = Some(block_id);
                        doc.active_frontmatter_block = Some(block_id);
                        doc.bump_block_rev(block_id);
                        tx.focus(format!("frontmatter-editor-{block_id}/input"), false);
                    }
                }
            })
            .build(k)
            .press_on_return()
            .key(format!("frontmatter-edit-{block_id}")),
    );

    let copy_label = if copied { t.copied } else { t.copy };
    let copy_btn = block_copy_with_status(
        ensure_min_target(
            Button::new(copy_label)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(doc) = s.active_document_mut() {
                        let copied_text = doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| match b {
                                EditorBlock::Frontmatter { edit, .. } => Some(edit.text.clone()),
                                _ => None,
                            })
                            .flatten();
                        if let Some(text) = copied_text {
                            tx.copy(&text);
                            doc.copied_block = Some(block_id);
                        }
                    }
                })
                .build(k)
                .press_on_return()
                .key(format!("frontmatter-copy-{block_id}")),
        ),
        format!("frontmatter-copy-status-{block_id}"),
        copied,
        t.copied,
    );

    let mut left = row()
        .center_y()
        .gap(8.0)
        .grow(1.0)
        .min_w(0.0)
        .child(
            row()
                .px(6.0)
                .py(1.5)
                .radius(4.0)
                .fill(k.alpha(c.text_base, if k.dark { 0.09 } else { 0.06 }))
                .child(
                    text("YAML")
                        .font(TextStyle {
                            size: k.text_size(10.5),
                            weight: 600.0,
                            line_height: k.text_size(14.0),
                            ..k.ty.mono
                        })
                        .color(c.text_muted),
                ),
        )
        .child(
            text(t.frontmatter_title)
                .font(TextStyle {
                    size: k.text_size(12.0),
                    weight: 500.0,
                    line_height: k.text_size(16.0),
                    ..k.ty.ui_compact
                })
                .color(c.text_muted),
        );
    if collapsed && !summary.is_empty() {
        left = left.child(
            text(&summary)
                .font(TextStyle {
                    size: k.text_size(11.5),
                    line_height: k.text_size(16.0),
                    ..k.ty.mono
                })
                .color(c.text_faint)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    }
    let controls = row()
        .center_y()
        .gap(4.0)
        .child(edit_btn)
        .child(copy_btn)
        .child(toggle_btn);
    let header = block_card_header(left, controls, !collapsed, k);

    let mut card = col()
        .key(format!("frontmatter-card-{block_id}"))
        .w_full()
        .radius(8.0)
        .fill(palette.fill)
        .border(if active { 1.25 } else { 0.5 }, border)
        .clip_rounded(8.0)
        .child(header);

    if !collapsed {
        let mono_style = TextStyle {
            size: k.text_size(12.5),
            line_height: k.text_size(20.0),
            ..k.ty.mono
        };
        if active {
            let field = raw_block_text_input(
                RawBlockEditorKind::Frontmatter,
                block_id,
                edit,
                mono_style,
                format!("frontmatter-editor-{block_id}/input"),
                t.frontmatter_title,
                t.frontmatter_placeholder,
                find_ranges,
                k,
            );
            card = card.child(col().w_full().px(12.0).py(10.0).child(field));
        } else {
            let body_label = if summary.is_empty() {
                t.frontmatter_title.to_owned()
            } else {
                format!("{}: {summary}", t.frontmatter_title)
            };
            let mut body_col = col()
                .key(format!("frontmatter-body-{block_id}"))
                .role("button")
                .label(body_label)
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(4.0)
                .cursor(Cursor::Text)
                .focusable(true)
                .press_on_return()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.clear_editor_focus();
                        if let Some(EditorBlock::Frontmatter { edit, .. }) =
                            doc.blocks.materialize_by_id_mut(block_id)
                        {
                            edit.focused = true;
                        }
                        doc.focused_block = Some(block_id);
                        doc.active_frontmatter_block = Some(block_id);
                        doc.bump_block_rev(block_id);
                        tx.focus(format!("frontmatter-editor-{block_id}/input"), false);
                    }
                })
                .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.atomic_drag_start(block_id, d, tx);
                    } else {
                        tx.live_only();
                    }
                });
            if edit.text.trim().is_empty() {
                body_col = body_col.child(
                    text(t.frontmatter_placeholder)
                        .font(mono_style)
                        .color(c.text_faint),
                );
            } else {
                for (line_idx, line) in edit.text.lines().enumerate() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let indent_cols = frontmatter_indent_columns(line);
                    let indent_px =
                        ((indent_cols as f32) * k.text_size(8.0)).min(k.text_size(120.0));
                    let line_key = format!("frontmatter-line-{block_id}-{line_idx}");
                    let key_key = format!("frontmatter-key-{block_id}-{line_idx}");
                    let item_key = format!("frontmatter-item-{block_id}-{line_idx}");

                    if trimmed.starts_with('#') {
                        body_col = body_col.child(
                            row().key(line_key).w_full().pl(indent_px).child(
                                text(trimmed.to_owned())
                                    .font(mono_style)
                                    .color(c.text_muted)
                                    .wrap()
                                    .wrap_anywhere()
                                    .grow(1.0)
                                    .min_w(0.0),
                            ),
                        );
                    } else if trimmed == "-"
                        || trimmed.starts_with("- ")
                        || trimmed.starts_with("-\t")
                    {
                        let item_rest = trimmed.strip_prefix('-').unwrap_or("").trim();
                        let mut item_row =
                            row().key(line_key).w_full().pl(indent_px).gap(6.0).child(
                                text("-")
                                    .font(TextStyle {
                                        weight: 500.0,
                                        ..mono_style
                                    })
                                    .color(c.text_muted),
                            );
                        if let Some((k_part, v_part)) = item_rest.split_once(':')
                            && !k_part.trim().is_empty()
                            && (v_part.is_empty()
                                || v_part.starts_with(' ')
                                || v_part.starts_with('\t'))
                        {
                            let mut kv = row().key(item_key).gap(6.0).grow(1.0).min_w(0.0).child(
                                text(format!("{}:", k_part.trim()))
                                    .font(TextStyle {
                                        weight: 500.0,
                                        ..mono_style
                                    })
                                    .color(c.text_muted),
                            );
                            if !v_part.trim().is_empty() {
                                kv = kv.child(
                                    text(v_part.trim().to_owned())
                                        .font(mono_style)
                                        .color(c.text_base)
                                        .wrap()
                                        .wrap_anywhere()
                                        .grow(1.0)
                                        .min_w(0.0),
                                );
                            }
                            item_row = item_row.child(kv);
                        } else {
                            item_row = item_row.child(
                                text(item_rest.to_owned())
                                    .key(item_key)
                                    .font(mono_style)
                                    .color(c.text_base)
                                    .wrap()
                                    .wrap_anywhere()
                                    .grow(1.0)
                                    .min_w(0.0),
                            );
                        }
                        body_col = body_col.child(item_row);
                    } else if let Some((key, val)) = trimmed.split_once(':')
                        && !key.trim().is_empty()
                    {
                        let key_min_w = if indent_cols == 0 {
                            k.text_size(84.0)
                        } else {
                            k.text_size(64.0)
                        };
                        let val_trimmed = val.trim();
                        let mut kv_row =
                            row().key(line_key).w_full().pl(indent_px).gap(10.0).child(
                                text(key.trim().to_owned())
                                    .key(key_key)
                                    .font(TextStyle {
                                        weight: 500.0,
                                        ..mono_style
                                    })
                                    .color(c.text_muted)
                                    .min_w(key_min_w),
                            );
                        if !val_trimmed.is_empty() {
                            kv_row = kv_row.child(
                                text(val_trimmed.to_owned())
                                    .font(mono_style)
                                    .color(c.text_base)
                                    .wrap()
                                    .wrap_anywhere()
                                    .grow(1.0)
                                    .min_w(0.0),
                            );
                        }
                        body_col = body_col.child(kv_row);
                    } else {
                        body_col = body_col.child(
                            row().key(line_key).w_full().pl(indent_px).child(
                                text(trimmed.to_owned())
                                    .font(mono_style)
                                    .color(c.text_base)
                                    .wrap()
                                    .wrap_anywhere()
                                    .grow(1.0)
                                    .min_w(0.0),
                            ),
                        );
                    }
                }
            }
            card = card.child(k.focus_ring(body_col, 2.0, -2.0));
        }
    }

    card
}

#[allow(clippy::too_many_arguments)]
fn render_math_block_card(
    tab_id: u64,
    reload_gen: u64,
    block_id: u64,
    block_rev: u64,
    math_preview_rev: u64,
    edit: &TextEdit,
    active: bool,
    copied: bool,
    find_ranges: &[(usize, usize, bool)],
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let palette = block_card_palette(k);
    let border = if active {
        c.border_focus
    } else {
        palette.hairline
    };

    let title_el = text(t.math_block_title)
        .font(TextStyle {
            size: k.text_size(11.5),
            weight: 600.0,
            line_height: k.text_size(16.0),
            ..k.ty.mono
        })
        .color(c.text_muted);

    let copy_label = if copied { t.copied } else { t.copy };
    let copy_btn = block_copy_with_status(
        ensure_min_target(
            Button::new(copy_label)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(doc) = s.active_document_mut() {
                        let copied_text = doc
                            .blocks
                            .with_block_by_id(block_id, doc.focused_block, |b| match b {
                                EditorBlock::MathBlock { edit, .. } => Some(edit.text.clone()),
                                _ => None,
                            })
                            .flatten();
                        if let Some(text) = copied_text {
                            tx.copy(&text);
                            doc.copied_block = Some(block_id);
                        }
                    }
                })
                .build(k)
                .press_on_return()
                .key(format!("math-copy-{block_id}")),
        ),
        format!("math-copy-status-{block_id}"),
        copied,
        t.copied,
    );

    if active {
        let mono_style = TextStyle {
            size: k.text_size(13.0),
            line_height: k.text_size(20.0),
            ..k.ty.mono
        };
        let done_btn = ensure_min_target(
            Button::new(t.done)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.flush_math_preview_debounce(Some(block_id));
                        doc.active_math_block = None;
                        doc.focused_block = None;
                        doc.blocks.clear_focus();
                        doc.bump_block_rev(block_id);
                    }
                    exit_block_editor_focus(tx, format!("math-card-{block_id}"));
                })
                .build(k)
                .press_on_return()
                .key(format!("math-done-{block_id}")),
        );
        let header = block_card_header(
            title_el,
            row().center_y().gap(4.0).child(done_btn).child(copy_btn),
            true,
            k,
        );

        let field = raw_block_text_input(
            RawBlockEditorKind::MathBlock,
            block_id,
            edit,
            mono_style,
            format!("math-editor-{block_id}/input"),
            t.math_block_title,
            t.math_placeholder,
            find_ranges,
            k,
        );

        let live_preview = math::render_math_memo(
            format!("math-live-{block_id}"),
            block_id,
            &edit.text,
            lang,
            k,
            (tab_id, reload_gen, math_preview_rev),
        );

        col()
            .key(format!("math-card-edit-{block_id}"))
            .w_full()
            .radius(8.0)
            .fill(palette.fill)
            .border(1.25, border)
            .clip_rounded(8.0)
            .child(header)
            .child(col().w_full().px(12.0).py(10.0).child(field))
            .child(
                col()
                    .w_full()
                    .border_sides([0.5, 0.0, 0.0, 0.0], palette.hairline)
                    .child(live_preview),
            )
    } else {
        let has_find = !find_ranges.is_empty();
        memo(
            format!("math-card-view-{block_id}"),
            (
                tab_id,
                reload_gen,
                block_rev,
                k.dark,
                k.text_scale().to_bits(),
                lang,
                has_find,
                copied,
            ),
            || {
                let edit_btn = ensure_min_target(
                    Button::new(t.edit)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if let Some(doc) = s.active_document_mut() {
                                doc.clear_editor_focus();
                                if let Some(EditorBlock::MathBlock { edit, .. }) =
                                    doc.blocks.materialize_by_id_mut(block_id)
                                {
                                    edit.focused = true;
                                }
                                doc.focused_block = Some(block_id);
                                doc.active_math_block = Some(block_id);
                                doc.bump_block_rev(block_id);
                                tx.focus(format!("math-editor-{block_id}/input"), false);
                            }
                        })
                        .build(k)
                        .press_on_return()
                        .key(format!("math-edit-{block_id}")),
                );
                let header = block_card_header(
                    title_el,
                    row().center_y().gap(4.0).child(edit_btn).child(copy_btn),
                    true,
                    k,
                );
                let preview = math::render_math_memo(
                    format!("math-view-{block_id}"),
                    block_id,
                    &edit.text,
                    lang,
                    k,
                    (tab_id, reload_gen, block_rev),
                );
                let math_label = {
                    let normalized = math::normalize_tex_label(&edit.text);
                    if normalized.is_empty() {
                        format!("{}: {}", t.math_block_title, t.math_placeholder)
                    } else {
                        format!("{}: {normalized}", t.math_block_title)
                    }
                };
                let body = col()
                    .key(format!("math-card-{block_id}"))
                    .w_full()
                    .hover(k.alpha(c.text_base, if k.dark { 0.10 } else { 0.045 }))
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label(math_label)
                    .focusable(true)
                    .press_on_return()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if let Some(doc) = s.active_document_mut() {
                            doc.clear_editor_focus();
                            if let Some(EditorBlock::MathBlock { edit, .. }) =
                                doc.blocks.materialize_by_id_mut(block_id)
                            {
                                edit.focused = true;
                            }
                            doc.focused_block = Some(block_id);
                            doc.active_math_block = Some(block_id);
                            doc.bump_block_rev(block_id);
                            tx.focus(format!("math-editor-{block_id}/input"), false);
                        }
                    })
                    .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                        if let Some(doc) = s.active_document_mut() {
                            doc.atomic_drag_start(block_id, d, tx);
                        } else {
                            tx.live_only();
                        }
                    })
                    .child(preview);
                let mut frame = col()
                    .key(format!("math-card-frame-{block_id}"))
                    .w_full()
                    .radius(8.0)
                    .fill(palette.fill)
                    .border(0.5, border)
                    .clip_rounded(8.0)
                    .child(header)
                    .child(k.focus_ring(body, 2.0, -2.0));
                if has_find {
                    let (_, _, active_border) = crate::find_replace::find_highlight_colors(k);
                    frame = frame.border(1.25, active_border);
                }
                frame
            },
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_footnote_def_block(
    block_id: u64,
    label: &str,
    edit: &TextEdit,
    blocks: &BlockStore,
    rich_style: RichStyle,
    focused_here: bool,
    find_ranges: &[(usize, usize, bool)],
    spell_ranges: &[std::ops::Range<usize>],
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let font_style = TextStyle {
        size: k.text_size(13.5),
        line_height: k.text_size(22.0),
        ..k.ty.body
    };
    let back_label = label.to_owned();

    let field = if focused_here {
        let input = text_input(edit, font_style)
            .key(format!("footnote-block-{block_id}"))
            .label(crate::i18n::footnote_ref_label(lang, label))
            .w_full()
            .wrap_anywhere()
            .color(c.text_base)
            .caret(c.text_base, k.selection())
            .rich_style(rich_style)
            .pixel_snap(false)
            .on_edit(move |s: &mut State| {
                let doc = s
                    .active_document_mut()
                    .expect("footnote edit requires open document");
                doc.ensure_edit_snapshot(block_id, None);
                if let Some(EditorBlock::FootnoteDef { edit, .. }) =
                    doc.blocks.materialize_by_id_mut(block_id)
                {
                    edit
                } else {
                    &mut doc.fallback_edit
                }
            })
            .on_focus_change(move |s: &mut State, focused, _| {
                if focused && let Some(doc) = s.active_document_mut() {
                    doc.blocks.clear_focus_except(Some(block_id));
                    doc.focused_block = Some(block_id);
                    doc.active_code_block = None;
                    doc.active_frontmatter_block = None;
                    doc.flush_math_preview_debounce(None);
                    doc.active_math_block = None;
                }
            })
            .on_input_selection(|_: &mut State, _| {})
            .on_input_copy(move |s: &mut State, _, _| copy_rich_target(s, block_id, None))
            .on_input_change(move |s: &mut State, _| commit_block_input_change(s, block_id))
            .on_input_paste(move |s: &mut State, content, tx| {
                handle_rich_target_paste(s, block_id, None, content, tx)
            })
            .on_input_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                if ev.key == Key::Escape {
                    if let Some(doc) = s.active_document_mut() {
                        doc.clear_editor_focus();
                    }
                    exit_block_editor_focus(tx, format!("footnote-block-{block_id}"));
                    return true;
                }
                if let Some(doc) = s.active_document_mut()
                    && handle_rich_format_shortcut(doc, block_id, None, ev, tx)
                {
                    return true;
                }
                false
            });
        let mut hls =
            crate::spellcheck::spellcheck_highlights_for_ranges(spell_ranges, &edit.text, k);
        hls.extend(highlights_for_ranges(find_ranges, &edit.text, k));
        if !hls.is_empty() {
            input.text_highlights(hls)
        } else {
            input
        }
    } else {
        let mut hls =
            crate::spellcheck::spellcheck_highlights_for_ranges(spell_ranges, &edit.text, k);
        hls.extend(highlights_for_ranges(find_ranges, &edit.text, k));
        let content = if !edit.text.is_empty() {
            if let Some(tokens) = math::scan_rich_inline_tokens(&edit.text, edit.marks()) {
                render_inline_rich_flow(
                    block_id,
                    edit,
                    &tokens,
                    blocks,
                    font_style,
                    c.text_muted,
                    rich_style,
                    None,
                    find_ranges,
                    spell_ranges,
                    lang,
                    k,
                )
            } else {
                let mut display = if edit.is_plain() {
                    text(edit.text.clone())
                        .font(font_style)
                        .color(c.text_muted)
                        .wrap()
                        .wrap_anywhere()
                        .w_full()
                        .pixel_snap(false)
                } else {
                    let (spans, strikes, _, _) = edit.rich_display_specs(font_style, rich_style);
                    let mut el = rich(edit.text.clone(), spans)
                        .font(font_style)
                        .color(c.text_muted)
                        .rich_style(rich_style)
                        .wrap_anywhere()
                        .w_full()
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
                display
            }
        } else {
            text(t.block_placeholder)
                .font(font_style)
                .color(c.text_faint)
        };
        k.focus_ring(
            ensure_min_target(
                col()
                    .key(format!("footnote-block-{block_id}"))
                    .role("button")
                    .label(crate::i18n::footnote_ref_label(lang, label))
                    .w_full()
                    .cursor(Cursor::Text)
                    .focusable(true)
                    .press_on_return()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if let Some(doc) = s.active_document_mut() {
                            doc.clear_editor_focus();
                            if let Some(EditorBlock::FootnoteDef { edit, .. }) =
                                doc.blocks.materialize_by_id_mut(block_id)
                            {
                                edit.focused = true;
                            }
                            doc.focused_block = Some(block_id);
                            doc.bump_block_rev(block_id);
                            tx.focus(format!("footnote-block-{block_id}"), false);
                        }
                    })
                    .child(content),
            )
            .min_h(font_style.line_height.max(MIN_TARGET_SIZE)),
            2.0,
            2.0,
        )
    };

    let is_referenced = blocks.has_footnote_ref(label);
    let backref_label = if is_referenced {
        crate::i18n::footnote_backref_label(lang, label)
    } else {
        crate::i18n::footnote_unreferenced_label(lang, label)
    };
    let mut backref_row = row()
        .key(format!("footnote-backref-{block_id}"))
        .center()
        .px(5.0)
        .py(2.0)
        .radius(4.0)
        .hover(c.hover)
        .press(c.pressed)
        .help(backref_label.clone());
    if !is_referenced {
        backref_row = backref_row
            .fill(c.warning.bg)
            .border(0.75, c.warning.border);
    }
    let backref_btn = accessible_button(
        ensure_min_target(
            backref_row.child(
                text("↩")
                    .font(TextStyle {
                        size: k.text_size(12.0),
                        line_height: k.text_size(16.0),
                        ..k.ty.ui_compact
                    })
                    .color(if is_referenced {
                        c.border_focus
                    } else {
                        c.warning.fg
                    })
                    .a11y_hidden(),
            ),
        ),
        backref_label,
        true,
        k,
        move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.active_document_mut() {
                let _ = doc.jump_to_footnote_ref(&back_label, tx);
            }
        },
    );

    row()
        .key(format!("footnote-def-{block_id}"))
        .w_full()
        .pl(12.0)
        .py(3.0)
        .gap(8.0)
        .border_sides(
            [0.0, 0.0, 0.0, 2.0],
            k.alpha(c.border_focus, if k.dark { 0.35 } else { 0.28 }),
        )
        .child(
            row()
                .px(5.0)
                .py(1.5)
                .mt(2.0)
                .radius(4.0)
                .fill(k.alpha(c.border_focus, if k.dark { 0.16 } else { 0.10 }))
                .child(
                    text(label.to_owned())
                        .font(TextStyle {
                            size: k.text_size(11.0),
                            weight: 600.0,
                            line_height: k.text_size(15.0),
                            ..k.ty.mono
                        })
                        .color(c.border_focus),
                ),
        )
        .child(col().grow(1.0).min_w(0.0).child(field))
        .child(backref_btn)
}

pub(crate) fn block_handle_top_offset(block: &EditorBlock) -> f32 {
    match block {
        EditorBlock::Rich { kind, .. } => match kind.heading_level() {
            Some(1) => 7.0,
            Some(2) => 4.0,
            _ => 1.5,
        },
        EditorBlock::Code { .. } => 5.0,
        EditorBlock::Frontmatter { .. } => 5.0,
        EditorBlock::MathBlock { .. } => 5.0,
        EditorBlock::FootnoteDef { .. } => 2.0,
        EditorBlock::Table { .. } => 7.0,
        EditorBlock::Rule { .. } => 0.0,
        EditorBlock::Toc { .. } => 6.0,
        EditorBlock::Html { .. } => 2.0,
        EditorBlock::Image { .. } => 6.0,
    }
}

const TOC_VIRTUALIZE_THRESHOLD: usize = 16;
const TOC_MAX_VISIBLE_ROWS: usize = 12;

fn render_toc_heading_button(
    doc_tab_id: u64,
    item_key: String,
    h: &Heading,
    min_level: usize,
    row_height: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let indent = 6.0 + (h.level.saturating_sub(min_level) as f32) * 14.0;
    let key_for_state = h.key.clone();
    let key = h.key.clone();
    let label = crate::i18n::jump_to_heading(lang, &h.text);
    let is_top = h.level == min_level;
    crate::ui::accessible_option_button(
        row()
            .key(item_key)
            .w_full()
            .min_h(row_height)
            .pl(indent)
            .pr(8.0)
            .py(3.0)
            .center_y()
            .radius(5.0)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                text(h.text.clone())
                    .font(if is_top {
                        k.ty.ui_medium
                    } else {
                        k.ty.ui_compact
                    })
                    .color(if is_top { c.text_base } else { c.text_muted })
                    .truncate()
                    .a11y_hidden(),
            ),
        label,
        false,
        true,
        k,
        move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.document_by_tab_id_mut(doc_tab_id) {
                doc.active_heading = Some(key_for_state.clone());
                if doc.mode == DocumentMode::Split {
                    let now = tx.clock();
                    doc.lock_split_scroll(ScrollOrigin::Source, now);
                    if let Some(offset) = doc
                        .cached_headings
                        .iter()
                        .find(|h| h.key == key_for_state)
                        .map(|h| h.offset)
                    {
                        doc.source_scroll_y = doc.source_scroll_y_for_offset(offset);
                        doc.jump_to_source_offset(offset, tx);
                    }
                }
                doc.unfold_ancestors_of_heading_key(&key_for_state);
            }
            tx.scroll_key_to(key.clone(), 24.0);
        },
    )
}

fn render_toc_block(
    doc_tab_id: u64,
    block_id: u64,
    headings_rev: u64,
    headings: &[Heading],
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let surface = k.alpha(c.text_base, if k.dark { 0.045 } else { 0.025 });
    let border = k.alpha(c.text_base, if k.dark { 0.12 } else { 0.09 });
    let row_height = crate::ui::scaled_height(k, 26.0);

    let mut card = col()
        .key(format!("rich-toc-{block_id}"))
        .role("navigation")
        .label(t.slash_toc)
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(4.0)
        .radius(8.0)
        .fill(surface)
        .border(1.0, border)
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.atomic_drag_start(block_id, d, tx);
            } else {
                tx.live_only();
            }
        })
        .child(
            text(t.slash_toc)
                .font(k.ty.small)
                .color(c.text_muted)
                .pb(2.0),
        );

    if headings.is_empty() {
        card = card.child(text(t.no_headings).font(k.ty.small).color(c.text_faint));
    } else {
        let min_level = headings.iter().map(|h| h.level).min().unwrap_or(1);
        if headings.len() <= TOC_VIRTUALIZE_THRESHOLD {
            for (idx, h) in headings.iter().enumerate() {
                card = card.child(render_toc_heading_button(
                    doc_tab_id,
                    format!("rich-toc-{block_id}-item-{idx}"),
                    h,
                    min_level,
                    row_height,
                    lang,
                    k,
                ));
            }
        } else {
            let toc_kit = k.clone();
            let preset = crate::settings::ThemePreset::from_kit(k);
            let text_scale_bits = k.text_scale().to_bits();
            let row_gap = 4.0;
            let max_list_height = (row_height + row_gap) * (TOC_MAX_VISIBLE_ROWS as f32) - row_gap;
            let list = col()
                .key(format!("rich-toc-list-{doc_tab_id}-{block_id}"))
                .w_full()
                .gap(row_gap)
                .growth(GrowthSpec::default())
                .virtual_overscan(0.5, 0.5)
                .virtual_rows_version((
                    doc_tab_id,
                    block_id,
                    headings_rev,
                    min_level,
                    lang,
                    preset,
                    text_scale_bits,
                ))
                .virtual_rows(
                    headings.len(),
                    row_height,
                    move |s: &State, i: usize| -> Cow<'_, str> {
                        let Some(doc) = s.document_by_tab_id(doc_tab_id) else {
                            return Cow::Borrowed("empty-toc-row");
                        };
                        if let Some(h) = doc.cached_headings.get(i) {
                            Cow::Owned(format!("toc-row-{doc_tab_id}-{block_id}-{}", h.key))
                        } else {
                            Cow::Borrowed("empty-toc-row")
                        }
                    },
                    move |s: &State, idx: usize| -> El {
                        let Some(doc) = s.document_by_tab_id(doc_tab_id) else {
                            return el().key("empty-toc-row");
                        };
                        let Some(h) = doc.cached_headings.get(idx) else {
                            return el().key("empty-toc-row");
                        };
                        let row_key = format!("toc-row-{doc_tab_id}-{block_id}-{}", h.key);
                        memo(
                            row_key,
                            (
                                doc_tab_id,
                                block_id,
                                doc.headings_rev,
                                min_level,
                                lang,
                                preset,
                                text_scale_bits,
                            ),
                            || {
                                render_toc_heading_button(
                                    doc_tab_id,
                                    format!("rich-toc-{block_id}-item-{idx}"),
                                    h,
                                    min_level,
                                    row_height,
                                    lang,
                                    &toc_kit,
                                )
                            },
                        )
                    },
                );
            card = card.child(
                col()
                    .key(format!("rich-toc-scroll-{doc_tab_id}-{block_id}"))
                    .w_full()
                    .max_h(max_list_height)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(list)
                    .scroll_bar(k),
            );
        }
    }

    card
}

fn commit_active_image_editor(s: &mut State) {
    let committed = s.active_document_mut().and_then(|doc| {
        let draft_url = doc
            .image_editor
            .as_ref()
            .map(|ed| ed.url_edit.text.clone())?;
        let doc_path = doc.path().map(std::path::Path::to_path_buf);
        doc.commit_image_editor().then_some((draft_url, doc_path))
    });
    if let Some((committed_url, doc_path)) = committed {
        let _ = s
            .image_loader
            .invalidate_failed(&committed_url, doc_path.as_deref());
    }
}

fn image_editor_field(
    block_id: u64,
    ed: &ImageBlockEditorState,
    field: ImageEditorField,
    input_style: TextStyle,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let (edit, key, placeholder, label) = match field {
        ImageEditorField::Alt => (
            &ed.alt_edit,
            format!("image-alt-input-{block_id}"),
            t.image_alt_placeholder,
            t.image_alt_label,
        ),
        ImageEditorField::Url => (
            &ed.url_edit,
            format!("image-url-input-{block_id}"),
            t.image_url_placeholder,
            t.image_url_label,
        ),
    };
    text_input(edit, input_style)
        .key(key)
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .placeholder(placeholder, c.text_faint)
        .label(label)
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(5.0)
        .radius(5.0)
        .fill(c.bg_base)
        .border(
            1.0,
            if edit.focused {
                c.border_focus
            } else {
                control_border(k)
            },
        )
        .on_edit(move |s: &mut State| {
            let doc = s
                .active_document_mut()
                .expect("image editor requires an open document");
            if let Some(ed) = doc.image_editor.as_mut()
                && ed.block_id == block_id
            {
                match field {
                    ImageEditorField::Alt => &mut ed.alt_edit,
                    ImageEditorField::Url => &mut ed.url_edit,
                }
            } else {
                &mut doc.fallback_edit
            }
        })
        .on_focus_change(move |s: &mut State, focused, _| {
            if let Some(doc) = s.active_document_mut()
                && let Some(ed) = doc.image_editor.as_mut()
                && ed.block_id == block_id
            {
                match field {
                    ImageEditorField::Alt => ed.alt_edit.focused = focused,
                    ImageEditorField::Url => ed.url_edit.focused = focused,
                }
                if focused {
                    ed.active_field = field;
                }
                doc.bump_block_rev(block_id);
            }
        })
        .on_input_change(move |s: &mut State, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.sync_image_editor_edits();
            }
        })
        .on_input_key(move |s: &mut State, ev, tx| match ev.key {
            Key::Escape => {
                commit_active_image_editor(s);
                exit_block_editor_focus(tx, format!("rich-image-{block_id}"));
                true
            }
            Key::Tab => match (field, ev.mods.shift) {
                (ImageEditorField::Alt, false) => {
                    if let Some(doc) = s.active_document_mut() {
                        doc.open_image_editor(block_id, ImageEditorField::Url);
                    }
                    tx.focus(format!("image-url-input-{block_id}"), false);
                    true
                }
                (ImageEditorField::Url, true) => {
                    if let Some(doc) = s.active_document_mut() {
                        doc.open_image_editor(block_id, ImageEditorField::Alt);
                    }
                    tx.focus(format!("image-alt-input-{block_id}"), false);
                    true
                }
                _ => false,
            },
            _ => false,
        })
        .on_submit(move |s: &mut State, tx| {
            commit_active_image_editor(s);
            exit_block_editor_focus(tx, format!("rich-image-{block_id}"));
        })
}

#[allow(clippy::too_many_arguments)]
fn render_image_block(
    block_id: u64,
    alt: &str,
    url: &str,
    load_state: &crate::image_loader::ImageLoadState,
    editor: Option<&ImageBlockEditorState>,
    prose_w: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let hairline = crate::ui::control_border(k);
    let avail_w = (prose_w - 2.0).max(200.0);
    let accessible_alt = if !alt.trim().is_empty() {
        alt.to_owned()
    } else if !url.trim().is_empty() {
        url.to_owned()
    } else {
        t.image_generic.to_owned()
    };

    let image_card_label = crate::i18n::image_card_label(lang, alt, url);
    let make_interactive_body = |inner: El, is_failed: bool| {
        accessible_interactive_card(
            col()
                .key(format!("rich-image-{block_id}"))
                .w_full()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let (field, focus_key) = if is_failed {
                        (ImageEditorField::Url, format!("image-url-input-{block_id}"))
                    } else {
                        (ImageEditorField::Alt, format!("image-alt-input-{block_id}"))
                    };
                    if let Some(doc) = s.active_document_mut()
                        && doc.open_image_editor(block_id, field)
                    {
                        tx.focus(focus_key, false);
                    }
                })
                .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                    if let Some(doc) = s.active_document_mut() {
                        doc.atomic_drag_start(block_id, d, tx);
                    } else {
                        tx.live_only();
                    }
                })
                .child(inner),
            image_card_label,
            k,
        )
    };

    let clickable_card = match load_state {
        crate::image_loader::ImageLoadState::Ready {
            image,
            intrinsic_size,
        } => {
            let [disp_w, disp_h] = crate::image_loader::fitted_image_size(
                *intrinsic_size,
                avail_w,
                crate::image_loader::MAX_IMAGE_DISPLAY_HEIGHT,
            );
            let pic = accessible_image(
                el().key(format!("image-pixels-{block_id}"))
                    .size(disp_w, disp_h)
                    .radius(6.0)
                    .pixels_fit(image.pixels(), rune::SurfaceFit::Fit),
                accessible_alt,
            );
            let mut inner = col().w_full().py(8.0).center().gap(6.0).child(pic);
            if !alt.trim().is_empty() && editor.is_none() {
                inner = inner.child(
                    text(alt.to_owned())
                        .font(crate::ui::scaled_text_style(k, 12.5, 400.0, 18.0))
                        .color(c.text_muted)
                        .wrap()
                        .wrap_anywhere(),
                );
            }
            make_interactive_body(inner, false)
        }
        crate::image_loader::ImageLoadState::Loading => {
            let mut placeholder = col()
                .w_full()
                .min_h(crate::ui::scaled_height(
                    k,
                    crate::image_loader::DEFAULT_IMAGE_BLOCK_HEIGHT,
                ))
                .px(16.0)
                .py(12.0)
                .center()
                .gap(4.0)
                .fill(c.layer_01)
                .border(1.0, hairline)
                .radius(8.0)
                .child(
                    text(t.image_loading.to_owned())
                        .font(crate::ui::scaled_text_style(k, 13.0, 400.0, 18.0))
                        .color(c.text_muted),
                );
            if !alt.trim().is_empty() {
                placeholder = placeholder.child(
                    text(alt.to_owned())
                        .font(crate::ui::scaled_text_style(k, 12.0, 400.0, 17.0))
                        .color(c.text_faint)
                        .wrap()
                        .wrap_anywhere(),
                );
            }
            make_interactive_body(
                accessible_image(
                    placeholder.key(format!("image-loading-{block_id}")),
                    accessible_alt,
                ),
                false,
            )
        }
        crate::image_loader::ImageLoadState::Failed(err) => {
            let err_border = c.danger.border;
            let err_reason = crate::i18n::image_load_error_message(lang, err);
            let err_label = if !alt.trim().is_empty() {
                format!(
                    "{}: {} ({}). {} {}",
                    t.image_load_failed,
                    alt.trim(),
                    url,
                    err_reason,
                    t.image_error_hint
                )
            } else if !url.trim().is_empty() {
                format!(
                    "{}: {}. {} {}",
                    t.image_load_failed, url, err_reason, t.image_error_hint
                )
            } else {
                format!(
                    "{}. {} {}",
                    t.image_load_failed, err_reason, t.image_error_hint
                )
            };
            let retry_url = url.to_owned();
            let retry_btn = accessible_button(
                row()
                    .key(format!("image-retry-{block_id}"))
                    .px(10.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(c.bg_base)
                    .border(1.0, control_border(k))
                    .center()
                    .child(
                        text(t.image_retry.to_owned())
                            .font(crate::ui::scaled_text_style(k, 12.0, 500.0, 16.0))
                            .color(c.text_base),
                    ),
                t.image_retry,
                true,
                k,
                move |s: &mut State, _tx: &mut Tx| {
                    let doc_path = s
                        .active_document()
                        .and_then(|doc| doc.path().map(std::path::Path::to_path_buf));
                    let _ = s.image_loader.retry(
                        &retry_url,
                        doc_path.as_deref(),
                        s.primary_handle.clone(),
                    );
                    if let Some(doc) = s.active_document_mut() {
                        doc.bump_block_rev(block_id);
                        doc.refresh_single_block_metadata(block_id);
                    }
                },
            );
            let header = row()
                .w_full()
                .gap(8.0)
                .align(Align::Center)
                .child(
                    text(t.image_load_failed.to_owned())
                        .font(crate::ui::scaled_text_style(k, 13.0, 600.0, 18.0))
                        .color(c.danger.fg)
                        .grow(1.0),
                )
                .child(retry_btn);
            let mut details = col()
                .w_full()
                .gap(4.0)
                .child(
                    text(err_reason)
                        .font(crate::ui::scaled_text_style(k, 12.0, 400.0, 17.0))
                        .color(c.text_base)
                        .wrap()
                        .wrap_anywhere()
                        .w_full(),
                )
                .child(
                    text(t.image_error_hint.to_owned())
                        .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                        .color(c.text_muted)
                        .wrap()
                        .wrap_anywhere()
                        .w_full(),
                );
            if !alt.trim().is_empty() {
                details = details.child(
                    text(alt.to_owned())
                        .font(crate::ui::scaled_text_style(k, 12.0, 400.0, 17.0))
                        .color(c.text_muted)
                        .wrap()
                        .wrap_anywhere()
                        .w_full(),
                );
            }
            if !url.trim().is_empty() {
                details = details.child(
                    text(url.to_owned())
                        .font(crate::ui::scaled_text_style(k, 11.5, 400.0, 16.0))
                        .color(c.text_faint)
                        .wrap()
                        .wrap_anywhere()
                        .w_full(),
                );
            }
            if let Some(detail) = err.detail() {
                details = details.child(
                    text(detail.to_owned())
                        .font(crate::ui::scaled_text_style(k, 11.0, 400.0, 15.0))
                        .color(c.text_faint)
                        .wrap()
                        .wrap_anywhere()
                        .w_full(),
                );
            }
            let edit_body = make_interactive_body(details, true);
            crate::ui::alert_banner(
                col()
                    .key(format!("image-error-{block_id}"))
                    .label(err_label)
                    .w_full()
                    .min_h(crate::ui::scaled_height(
                        k,
                        crate::image_loader::IMAGE_ERROR_CARD_HEIGHT,
                    ))
                    .px(14.0)
                    .py(12.0)
                    .gap(4.0)
                    .fill(c.layer_01)
                    .border(1.0, err_border)
                    .radius(8.0)
                    .child(header)
                    .child(edit_body),
            )
        }
    };

    let mut container = col().w_full().gap(6.0).child(clickable_card);

    if let Some(ed) = editor {
        let input_style = crate::ui::scaled_text_style(k, 13.0, 400.0, 18.0);
        let alt_field =
            image_editor_field(block_id, ed, ImageEditorField::Alt, input_style, lang, k);
        let url_field =
            image_editor_field(block_id, ed, ImageEditorField::Url, input_style, lang, k);

        let done_btn = accessible_button(
            row()
                .key(format!("image-edit-done-{block_id}"))
                .px(10.0)
                .py(5.0)
                .radius(5.0)
                .fill(c.bg_base)
                .border(1.0, control_border(k))
                .center()
                .child(
                    text(t.image_edit_done.to_owned())
                        .font(crate::ui::scaled_text_style(k, 12.0, 500.0, 16.0))
                        .color(c.text_base),
                ),
            t.image_edit_done,
            true,
            k,
            move |s: &mut State, tx: &mut Tx| {
                commit_active_image_editor(s);
                exit_block_editor_focus(tx, format!("rich-image-{block_id}"));
            },
        );

        let editor_bar = col()
            .key(format!("image-editor-bar-{block_id}"))
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(6.0)
            .fill(c.layer_01)
            .border(1.0, c.border_focus)
            .radius(8.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .align(Align::Center)
                    .child(
                        text(t.image_alt_label.to_owned())
                            .font(crate::ui::scaled_text_style(k, 12.0, 400.0, 16.0))
                            .color(c.text_muted)
                            .w(crate::ui::scaled_width(k, 68.0)),
                    )
                    .child(alt_field),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .align(Align::Center)
                    .child(
                        text(t.image_url_label.to_owned())
                            .font(crate::ui::scaled_text_style(k, 12.0, 400.0, 16.0))
                            .color(c.text_muted)
                            .w(crate::ui::scaled_width(k, 68.0)),
                    )
                    .child(url_field)
                    .child(done_btn),
            );
        container = container.child(editor_bar);
    }

    container
}

pub(crate) struct GutterBlockSpec {
    pub(crate) doc_tab_id: u64,
    pub(crate) block_id: u64,
    pub(crate) is_heading: bool,
    pub(crate) foldable: bool,
    pub(crate) folded: bool,
    pub(crate) folded_count: usize,
    pub(crate) badge: &'static str,
    pub(crate) top_gap: f32,
    pub(crate) handle_top_offset: f32,
    pub(crate) always_show_handles: bool,
    pub(crate) menu_open: bool,
    pub(crate) dragging_this: bool,
    pub(crate) dragging_moved: bool,
    pub(crate) drop_here: bool,
    pub(crate) focus_dimmed: bool,
    pub(crate) prose_width: crate::settings::ProseWidth,
}

fn fold_disclosure_button(block_id: u64, folded: bool, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let label = if folded {
        t.unfold_section
    } else {
        t.fold_section
    };
    let glyph = if folded {
        &glyphs::CHEVRON_RIGHT
    } else {
        &glyphs::CHEVRON_DOWN
    };
    accessible_disclosure_button(
        accessible_button(
            hit_target(icon(glyph, 12.0).color(c.icon_muted).a11y_hidden())
                .key(format!("block-fold-{block_id}"))
                .help(label)
                .radius(5.0)
                .hover(c.hover)
                .press(c.pressed)
                .on_focus_change(move |s: &mut State, focused, _| {
                    if let Some(doc) = s.active_document_mut() {
                        if focused {
                            doc.focused_gutter_block = Some(block_id);
                        } else if doc.focused_gutter_block == Some(block_id) {
                            doc.focused_gutter_block = None;
                        }
                    }
                }),
            label,
            true,
            k,
            move |s: &mut State| {
                if let Some(doc) = s.active_document_mut() {
                    doc.toggle_fold_block(block_id);
                }
            },
        ),
        !folded,
        None,
    )
}

fn folded_indicator_pill(block_id: u64, folded_count: usize, lang: Language, k: &Kit) -> El {
    let c = &k.c;
    let label = crate::i18n::folded_blocks_label(lang, folded_count);
    let pill_bg = k.alpha(c.text_base, if k.dark { 0.09 } else { 0.06 });
    accessible_disclosure_button(
        accessible_button(
            ensure_min_target(
                row()
                    .key(format!("block-folded-pill-{block_id}"))
                    .px(6.0)
                    .py(1.0)
                    .center()
                    .radius(4.0)
                    .fill(pill_bg)
                    .hover(c.hover)
                    .press(c.pressed)
                    .help(label.clone())
                    .child(
                        text("⋯")
                            .font(k.text(TextStyle::new(11.0, 600.0).lh(14.0)))
                            .color(c.text_muted)
                            .a11y_hidden(),
                    ),
            ),
            label,
            true,
            k,
            move |s: &mut State| {
                if let Some(doc) = s.active_document_mut() {
                    doc.toggle_fold_block(block_id);
                }
            },
        ),
        false,
        None,
    )
}

pub(crate) fn render_block_with_gutter(
    spec: GutterBlockSpec,
    content: El,
    lang: Language,
    k: &Kit,
) -> El {
    let GutterBlockSpec {
        doc_tab_id,
        block_id,
        is_heading,
        foldable,
        folded,
        folded_count,
        badge,
        top_gap,
        handle_top_offset,
        always_show_handles,
        menu_open,
        dragging_this,
        dragging_moved,
        drop_here,
        focus_dimmed,
        prose_width,
    } = spec;
    let t = strings(lang);
    let c = &k.c;

    let add_btn = accessible_button(
        hit_target(icon(&glyphs::PLUS, 12.0).color(c.icon_muted).a11y_hidden())
            .key(format!("block-add-{block_id}"))
            .help(t.insert_block_below)
            .radius(5.0)
            .hover(c.hover)
            .press(c.pressed)
            .on_focus_change(move |s: &mut State, focused, _| {
                if let Some(doc) = s.active_document_mut() {
                    if focused {
                        doc.focused_gutter_block = Some(block_id);
                    } else if doc.focused_gutter_block == Some(block_id) {
                        doc.focused_gutter_block = None;
                    }
                }
            }),
        t.insert_block_below,
        true,
        k,
        move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.active_document_mut()
                && let Some(pos) = doc.blocks.position_by_id(block_id)
            {
                doc.insert_paragraph_at(pos + 1, tx);
            }
        },
    );

    let pill_border = control_border(k);
    let pill_bg = if menu_open {
        c.layer_02
    } else {
        k.alpha(c.text_base, if k.dark { 0.06 } else { 0.035 })
    };
    let drag_btn = with_expanded_state(
        crate::ui::focusable_button_ring(
            ensure_min_target(
                row()
                    .key(format!("block-drag-{block_id}"))
                    .role("button")
                    .label(t.block_actions_and_drag)
                    .help(t.block_drag_help)
                    .focusable(true)
                    .px(4.0)
                    .gap(2.0)
                    .center()
                    .radius(5.0)
                    .fill(pill_bg)
                    .border(1.0, pill_border)
                    .hover(c.hover)
                    .press(c.pressed)
                    .cursor(Cursor::Grab),
            )
            .on_focus_change(move |s: &mut State, focused, _| {
                if let Some(doc) = s.active_document_mut() {
                    if focused {
                        doc.focused_gutter_block = Some(block_id);
                    } else if doc.focused_gutter_block == Some(block_id) {
                        doc.focused_gutter_block = None;
                    }
                }
            })
            .on_key(move |s: &mut State, ev, tx| {
                let activate = ev.key == Key::Enter || matches!(&ev.key, Key::Text(t) if t == " ");
                if !activate {
                    return false;
                }
                let action = if let Some(doc) = s.active_document_mut()
                    && let Some(pos) = doc.blocks.position_by_id(block_id)
                {
                    if doc.block_menu == Some(pos) {
                        doc.block_menu = None;
                        Some(None)
                    } else {
                        let first_item = doc.open_block_menu(pos);
                        Some(first_item)
                    }
                } else {
                    None
                };
                if let Some(first_item) = action {
                    if let Some(first_item) = first_item {
                        s.push_overlay_focus(
                            OverlayKind::BlockMenu,
                            format!("block-drag-{block_id}"),
                            true,
                        );
                        tx.focus(first_item, true);
                    } else {
                        s.clear_overlay_focus(OverlayKind::BlockMenu);
                    }
                    return true;
                }
                false
            })
            .on_drag(move |s: &mut State, d, tx| {
                let Some(doc) = s.active_document_mut() else {
                    return;
                };
                let Some(pos) = doc.blocks.position_by_id(block_id) else {
                    return;
                };
                match d.phase {
                    Phase::Down => {
                        let win_y = doc
                            .block_rects
                            .get(&block_id)
                            .map_or(d.start_y, |r| r[1] + handle_top_offset + d.start_y);
                        doc.block_drag = Some(BlockDragState {
                            from: pos,
                            origin_y: win_y,
                            target_slot: pos,
                            moved: false,
                        });
                        tx.live_only();
                    }
                    Phase::Move => {
                        let Some(drag) = doc.block_drag.as_ref() else {
                            tx.live_only();
                            return;
                        };
                        let prev_moved = drag.moved;
                        let prev_target_slot = drag.target_slot;
                        let had_block_menu = doc.block_menu.is_some();
                        let moved = prev_moved || d.dy.abs() > 4.0;
                        let pointer_y = drag.origin_y + d.dy;
                        let target_slot = if moved {
                            let visible_slice = (!doc.folded_blocks.is_empty())
                                .then_some(doc.cached_visible_blocks.as_slice());
                            compute_target_slot_visible(
                                &doc.blocks,
                                visible_slice,
                                &doc.block_rects,
                                &doc.block_doc_y,
                                &doc.cached_row_heights,
                                &doc.cached_row_offsets,
                                doc.canvas_y,
                                pointer_y,
                            )
                        } else {
                            prev_target_slot
                        };
                        if let Some(drag) = &mut doc.block_drag {
                            drag.moved = moved;
                            drag.target_slot = target_slot;
                        }
                        if moved {
                            doc.block_menu = None;
                        }
                        let menu_changed = had_block_menu && doc.block_menu.is_none();
                        if moved == prev_moved && target_slot == prev_target_slot && !menu_changed {
                            tx.live_only();
                        }
                    }
                    Phase::Up => {
                        let Some(drag) = doc.block_drag.take() else {
                            return;
                        };
                        if d.cancelled() {
                            tx.instant();
                            return;
                        }
                        if drag.moved {
                            doc.move_block_slot(drag.from, drag.target_slot);
                            tx.instant();
                        } else if doc.block_menu == Some(pos) {
                            doc.block_menu = None;
                            s.clear_overlay_focus(OverlayKind::BlockMenu);
                        } else if let Some(first_item) = doc.open_block_menu(pos) {
                            s.push_overlay_focus(
                                OverlayKind::BlockMenu,
                                format!("block-drag-{block_id}"),
                                false,
                            );
                            tx.focus(first_item, false);
                        }
                    }
                }
            })
            .child(
                text(badge)
                    .font(k.text(TextStyle::new(10.0, 600.0).lh(12.0)))
                    .color(c.text_muted)
                    .a11y_hidden(),
            )
            .child(icon(&GRIP_ICON, 11.0).color(c.icon_muted).a11y_hidden()),
            k,
        ),
        menu_open,
    );

    let gutter_w = crate::ui::gutter_width(k);
    let mut handles = row().gap(2.0).center_y().child(add_btn).child(drag_btn);
    if !always_show_handles && !menu_open && !dragging_this {
        handles = handles.group_opacity(0.0, 1.0);
    }
    let fold_slot = if foldable {
        let mut fold_btn = fold_disclosure_button(block_id, folded, lang, k);
        if !folded && !always_show_handles && !menu_open && !dragging_this {
            fold_btn = fold_btn.group_opacity(0.0, 1.0);
        }
        fold_btn
    } else {
        el().w(24.0)
    };
    let gutter = row()
        .key("gutter")
        .w(gutter_w)
        .pr(6.0)
        .pt(handle_top_offset)
        .gap(2.0)
        .center_y()
        .child(handles)
        .child(fold_slot);

    let content = if folded && folded_count > 0 {
        row()
            .w_full()
            .items_center()
            .gap(6.0)
            .child(col().grow(1.0).min_w(0.0).child(content))
            .child(folded_indicator_pill(block_id, folded_count, lang, k))
    } else {
        content
    };

    let prose_max_w = prose_width.max_width();
    let column_max_w = prose_max_w.map(|w| w + gutter_w);

    let center = apply_optional_max_w(
        col()
            .key(format!("center-{doc_tab_id}-{block_id}"))
            .grow(1.0)
            .min_w(0.0),
        prose_max_w,
    )
    .on_layout_tx(move |s: &mut State, rect, tx| {
        if s.active_tab().id != doc_tab_id {
            tx.live_only();
            return;
        }
        let viewport_h = s.window_size.map_or(DEFAULT_WINDOW_SIZE.1, |(_, h)| h);
        let preview_text_scale = s.effective_text_scale();
        let mut active_height_grew = false;
        let changed = s.active_document_mut().is_some_and(|doc| {
            let prev_rect = doc.block_rects.get(&block_id).copied();
            if prev_rect != Some(rect) {
                if let Some(prev) = prev_rect
                    && (prev[3] - rect[3]).abs() > 1.0
                    && doc.active_block_id() == Some(block_id)
                {
                    active_height_grew = true;
                }
                doc.block_rects.insert(block_id, rect);
            }
            let doc_y = rect[1] - doc.canvas_y;
            let doc_y_changed = doc
                .block_doc_y
                .get(&block_id)
                .is_none_or(|prev| (*prev - doc_y).abs() > 0.5);
            if doc_y_changed {
                doc.block_doc_y.insert(block_id, doc_y);
            }
            let table_window_changed = doc_y_changed
                && doc.sync_table_window_for_block(block_id, viewport_h, preview_text_scale);
            (is_heading && doc_y_changed && doc.update_active_heading_from_scroll())
                || table_window_changed
        });
        if active_height_grew && s.typewriter_mode {
            s.force_typewriter_recenter(tx);
        }
        if !changed {
            tx.live_only();
        }
    })
    .child(content);

    let mut line_row = apply_optional_max_w(
        row()
            .w_full()
            .self_center()
            .items_start()
            .child(gutter)
            .child(center),
        column_max_w,
    );
    if dragging_moved {
        line_row = line_row.opacity(0.45);
    } else if focus_dimmed {
        line_row = line_row.group_opacity(FOCUS_DIMMED_OPACITY, 1.0);
    }
    let mut wrapped = col().w_full().pt(top_gap).hover_group();
    if drop_here {
        wrapped = wrapped.child(drop_indicator_row(k, prose_width));
    }
    wrapped.child(line_row)
}

pub(crate) fn drop_indicator_row(k: &Kit, prose_width: crate::settings::ProseWidth) -> El {
    let gutter_w = crate::ui::gutter_width(k);
    let prose_max_w = prose_width.max_width();
    let column_max_w = prose_max_w.map(|w| w + gutter_w);
    apply_optional_max_w(
        row()
            .key("block-drop-indicator")
            .w_full()
            .self_center()
            .child(el().w(gutter_w).h(2.0))
            .child(apply_optional_max_w(
                el().grow(1.0)
                    .min_w(0.0)
                    .h(2.0)
                    .radius(1.0)
                    .fill(k.c.border_focus),
                prose_max_w,
            )),
        column_max_w,
    )
}

#[derive(Hash)]
pub(crate) struct EditVisualSig {
    pub(crate) anchor: usize,
    pub(crate) focus: usize,
    pub(crate) focused: bool,
    pub(crate) len: usize,
    pub(crate) preedit: Option<(u64, Option<(usize, usize)>)>,
}

pub(crate) fn edit_visual_sig(edit: &TextEdit) -> EditVisualSig {
    let preedit = edit.preedit().map(|(s, r)| (fnv1a(s), r));
    EditVisualSig {
        anchor: edit.anchor,
        focus: edit.focus,
        focused: edit.focused,
        len: edit.text.len(),
        preedit,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn markdown_document_with_options(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    prose_w: f32,
    layout: PreviewLayoutSpec,
    read_only: bool,
    pane_slot: Option<ActivePane>,
) -> El {
    let scope_key = |base: &str| -> String {
        match pane_slot {
            Some(pane) => format!("{}-{tab_id}-{base}", pane.key_tag()),
            None => base.to_owned(),
        }
    };
    let t = strings(lang);
    let prose_width = layout.prose_width;
    let line_height = crate::settings::sanitize_line_height(layout.line_height);
    let focus_mode = layout.focus_mode;
    let gutter_w = crate::ui::gutter_width(k);
    let column_max_w = prose_width.max_width().map(|w| w + gutter_w);
    let total_blocks = document.blocks.len();
    let visible_blocks_len = document.visible_row_count();
    if total_blocks == 0 {
        if read_only {
            return col()
                .key(scope_key("markdown-preview"))
                .w_full()
                .instant_changes()
                .child(apply_optional_max_w(
                    col()
                        .key(scope_key("empty-doc-block-readonly"))
                        .w_full()
                        .self_center()
                        .min_h(220.0)
                        .py(8.0)
                        .child(
                            text(t.block_placeholder)
                                .font(k.ty.body)
                                .color(k.c.text_faint),
                        ),
                    prose_width.max_width(),
                ));
        }
        return col()
            .key(scope_key("markdown-preview"))
            .w_full()
            .instant_changes()
            .child(
                accessible_button(
                    apply_optional_max_w(
                        col()
                            .key(scope_key("empty-doc-block"))
                            .w_full()
                            .self_center()
                            .pl(gutter_w)
                            .min_h(220.0)
                            .py(8.0)
                            .child(
                                text(t.block_placeholder)
                                    .font(k.ty.body)
                                    .color(k.c.text_faint),
                            ),
                        column_max_w,
                    ),
                    t.type_content,
                    true,
                    k,
                    move |s: &mut State, tx: &mut Tx| {
                        if let Some(pane) = pane_slot {
                            s.focus_pane(pane);
                        }
                        if let Some(doc) = s.document_by_tab_id_mut(tab_id) {
                            doc.append_new_block(tx);
                        }
                        s.sync_typewriter_scroll(tx);
                    },
                )
                .cursor(Cursor::Text),
            );
    }

    let prose_key = prose_w as u32;
    let quantized_prose_key = quantize_preview_width_for(prose_w, prose_width) as u32;
    let diagram_cap = prose_width.max_width().unwrap_or(prose_w);
    let mermaid_prose_key =
        crate::mermaid::quantize_mermaid_width((prose_w.min(diagram_cap) - 2.0).max(240.0)) as u32;
    let rich_style = rich_style_for_kit(k);
    let row_kit = Rc::new(k.clone());
    let dark = k.dark;
    let text_scale = k.text_scale();
    let text_scale_bits = text_scale.to_bits();
    let line_height_bits = line_height.to_bits();
    let viewport_h = layout.viewport_h;
    let vertical_pad = if layout.typewriter_mode {
        (layout.viewport_h * 0.5).max(48.0).round()
    } else {
        48.0
    };

    col()
        .key(scope_key("markdown-preview"))
        .w_full()
        .instant_changes()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.60, 0.50)
        .virtual_rows_version((
            pane_slot,
            tab_id,
            document.structure_rev,
            text_scale_bits,
            prose_width,
            line_height_bits,
        ))
        .virtual_row_heights(move |s: &State, i: usize| -> Option<f32> {
            let doc = s.document_by_tab_id(tab_id)?;
            let vis_len = doc.visible_row_count();
            if i == vis_len {
                return Some(96.0);
            }
            let block_idx = doc.visible_block_at(i)?;
            if let Some(block_id) = doc.blocks.id_at(block_idx)
                && doc.expanded_code.contains(&block_id)
            {
                return Some(doc.blocks.estimate_slot_height_with_layout(
                    block_idx,
                    true,
                    text_scale,
                    prose_width,
                    line_height,
                ));
            }
            if (doc.cached_text_scale - text_scale).abs() < 1e-4
                && doc.cached_prose_width == prose_width
                && (doc.cached_line_height - line_height).abs() < 1e-4
            {
                doc.cached_row_heights.get(i).copied()
            } else {
                Some(doc.blocks.estimate_slot_height_with_layout(
                    block_idx,
                    false,
                    text_scale,
                    prose_width,
                    line_height,
                ))
            }
        })
        .virtual_rows(
            if read_only {
                visible_blocks_len
            } else {
                visible_blocks_len + 1
            },
            48.0,
            move |s: &State, i: usize| -> Cow<'_, str> {
                let Some(doc) = s.document_by_tab_id(tab_id) else {
                    return match pane_slot {
                        Some(pane) => Cow::Owned(format!("{}-{tab_id}-empty-row", pane.key_tag())),
                        None => Cow::Borrowed("empty-row"),
                    };
                };
                if let Some(block_idx) = doc.visible_block_at(i)
                    && let Some(k) = doc.cached_row_keys.get(block_idx)
                {
                    match pane_slot {
                        Some(pane) => Cow::Owned(format!("{}-{tab_id}-{k}", pane.key_tag())),
                        None => Cow::Borrowed(k.as_str()),
                    }
                } else if i == doc.visible_row_count() {
                    match pane_slot {
                        Some(pane) => {
                            Cow::Owned(format!("{}-{tab_id}-append-block-area", pane.key_tag()))
                        }
                        None => Cow::Borrowed("append-block-area"),
                    }
                } else {
                    match pane_slot {
                        Some(pane) => Cow::Owned(format!("{}-{tab_id}-empty-row", pane.key_tag())),
                        None => Cow::Borrowed("empty-row"),
                    }
                }
            },
            move |s: &State, vis_idx: usize| -> El {
                let Some(doc) = s.document_by_tab_id(tab_id) else {
                    return el().key("empty-row");
                };
                let doc_tab_id = tab_id;
                let total = doc.blocks.len();
                let vis_len = doc.visible_row_count();
                let drop_slot = doc
                    .block_drag
                    .as_ref()
                    .filter(|d| d.moved)
                    .map(|d| d.target_slot);
                if vis_idx == vis_len {
                    let drop_at_end = drop_slot == Some(total);
                    let lang = s.appearance.language;
                    let append_label = strings(lang).insert_block_below;
                    return memo(
                        format!("doc-append-{doc_tab_id}"),
                        (drop_at_end, dark, lang, text_scale_bits, prose_width),
                        || {
                            let append = accessible_button(
                                el().w_full().min_h(96.0).fill(Color::TRANSPARENT),
                                append_label,
                                true,
                                &row_kit,
                                |s: &mut State, tx: &mut Tx| {
                                    if let Some(doc) = s.active_document_mut() {
                                        doc.append_new_block(tx);
                                    }
                                    s.sync_typewriter_scroll(tx);
                                },
                            )
                            .cursor(Cursor::Text);
                            if drop_at_end {
                                col()
                                    .w_full()
                                    .child(drop_indicator_row(&row_kit, prose_width))
                                    .child(append)
                            } else {
                                append
                            }
                        },
                    );
                }
                let Some(idx) = doc.visible_block_at(vis_idx) else {
                    return el().key("empty-row");
                };
                let Some(block_id) = doc.blocks.id_at(idx) else {
                    return el().key("empty-row");
                };
                let foldable_here = doc.blocks.is_foldable_at(idx);
                let folded_here = foldable_here && doc.is_block_folded(block_id);
                let folded_count_here = if folded_here {
                    doc.visible_folded_descendant_count_at(vis_idx)
                } else {
                    0
                };
                let top_gap = doc.blocks.collapsed_gap_at(idx);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let ordered_num = doc.cached_ordered_nums.get(idx).copied().flatten();
                let code_idx = doc.cached_code_indices.get(idx).copied().flatten();
                let focused_here = doc.focused_block == Some(block_id);
                let gutter_focused_here = doc.focused_gutter_block == Some(block_id);
                let always_show_handles = crate::ui::gutter_focus_visibility(
                    doc.focused_block,
                    doc.focused_gutter_block,
                    block_id,
                );
                let active_code_here = doc.active_code_block == Some(block_id);
                let active_frontmatter_here = doc.active_frontmatter_block == Some(block_id);
                let collapsed_frontmatter_here = doc.collapsed_frontmatter.contains(&block_id);
                let active_math_here = doc.active_math_block == Some(block_id);
                let expanded_here = doc.expanded_code.contains(&block_id);
                let copied_here = doc.copied_block == Some(block_id);
                let lang_picker_here = doc
                    .code_lang_picker
                    .as_ref()
                    .is_some_and(|p| p.block_id == block_id);
                let alert_picker_here = doc.alert_picker == Some(block_id);
                let (alert_join_prev, alert_join_next) = match doc.blocks.kind_tag_at(idx) {
                    Some(BlockKindTag::Rich(cur_kind)) if cur_kind.alert_kind().is_some() => {
                        let cur_alert = cur_kind.alert_kind();
                        let join_prev = cur_kind.is_alert_continuation()
                            && idx > 0
                            && matches!(
                                doc.blocks.kind_tag_at(idx - 1),
                                Some(BlockKindTag::Rich(pk)) if pk.alert_kind() == cur_alert
                            );
                        let join_next = matches!(
                            doc.blocks.kind_tag_at(idx + 1),
                            Some(BlockKindTag::Rich(nk))
                                if nk.is_alert_continuation() && nk.alert_kind() == cur_alert
                        );
                        (join_prev, join_next)
                    }
                    _ => (false, false),
                };
                let menu_open_here = doc.block_menu == Some(idx);
                let dragging_this = doc.block_drag.as_ref().is_some_and(|d| d.from == idx);
                let dragging_moved =
                    dragging_this && doc.block_drag.as_ref().is_some_and(|d| d.moved);
                let drop_here = drop_slot == Some(idx);
                let focus_dimmed = focus_mode
                    && doc.selection.is_none()
                    && doc
                        .active_block_id()
                        .is_some_and(|active_id| active_id != block_id);

                doc.blocks
                    .with_block(idx, doc.focused_block, |block| {
                        let edit_sig = match block {
                            EditorBlock::Rich { edit, .. } if focused_here => {
                                (Some(edit_visual_sig(edit)), None)
                            }
                            EditorBlock::Rich { .. } => (None, None),
                            EditorBlock::Code { edit, .. } if active_code_here => {
                                (Some(edit_visual_sig(edit)), None)
                            }
                            EditorBlock::Code { .. } => (None, None),
                            EditorBlock::Frontmatter { edit, .. } if active_frontmatter_here => {
                                (Some(edit_visual_sig(edit)), None)
                            }
                            EditorBlock::Frontmatter { .. } => (None, None),
                            EditorBlock::MathBlock { edit, .. } if active_math_here => {
                                (Some(edit_visual_sig(edit)), None)
                            }
                            EditorBlock::MathBlock { .. } => (None, None),
                            EditorBlock::FootnoteDef { edit, .. } if focused_here => {
                                (Some(edit_visual_sig(edit)), None)
                            }
                            EditorBlock::FootnoteDef { .. } => (None, None),
                            EditorBlock::Table { table, .. } => {
                                let active_sig = if focused_here {
                                    table
                                        .cell(table.active_cell.0, table.active_cell.1)
                                        .map(edit_visual_sig)
                                } else {
                                    None
                                };
                                (
                                    active_sig,
                                    Some((
                                        table.active_cell,
                                        table.headers.len(),
                                        table.rows.len(),
                                    )),
                                )
                            }
                            EditorBlock::Rule { .. }
                            | EditorBlock::Toc { .. }
                            | EditorBlock::Html { .. } => (None, None),
                            EditorBlock::Image { .. } => {
                                let ed_sig = doc
                                    .image_editor
                                    .as_ref()
                                    .filter(|e| e.block_id == block_id)
                                    .map(|e| match e.active_field {
                                        ImageEditorField::Alt => edit_visual_sig(&e.alt_edit),
                                        ImageEditorField::Url => edit_visual_sig(&e.url_edit),
                                    });
                                (ed_sig, None)
                            }
                        };
                        let image_loader_rev = match block {
                            EditorBlock::Image { url, .. } => {
                                s.image_loader.revision_for(url, doc.path())
                            }
                            _ => 0,
                        };
                        let mermaid_rev = match block {
                            EditorBlock::Code { language, .. }
                                if crate::mermaid::is_mermaid_language(language.as_deref()) =>
                            {
                                s.mermaid_worker.revision_for(block_id)
                            }
                            _ => 0,
                        };
                        let image_editing_here = doc
                            .image_editor
                            .as_ref()
                            .is_some_and(|e| e.block_id == block_id);
                        let sel_range = match block {
                            EditorBlock::Rich { edit, .. } => doc
                                .selection
                                .and_then(|sel| sel.blocks_sel())
                                .and_then(|sel| {
                                    sel.rich_range_for(&doc.blocks, idx, edit.text.len())
                                }),
                            _ => None,
                        };
                        let table_sel = doc
                            .selection
                            .map_or(selection::TableVisualSelection::None, |sel| {
                                sel.table_visual_for(&doc.blocks, idx, block_id)
                            });
                        let block_selected =
                            !matches!(block, EditorBlock::Rich { .. } | EditorBlock::Table { .. })
                                && doc
                                    .selection
                                    .and_then(|sel| sel.blocks_sel())
                                    .is_some_and(|sel| sel.covers_non_rich(&doc.blocks, idx));
                        let find_sig = doc.find_replace.block_find_sig(block_id);
                        let spell_sig = doc.spellcheck.block_spell_sig(block_id);
                        let (table_viewport, table_window) = match block {
                            EditorBlock::Table { table, .. }
                                if table.rows.len() > table::TABLE_VIRTUALIZE_MIN_BODY_ROWS =>
                            {
                                let table_top_doc_y =
                                    doc.block_doc_y.get(&block_id).copied().unwrap_or_else(|| {
                                        vertical_pad
                                            + doc
                                                .cached_row_offsets
                                                .get(idx)
                                                .copied()
                                                .unwrap_or(0.0)
                                            + top_gap
                                    });
                                let mounted_window = doc.table_body_windows.get(&block_id).copied();
                                let win = table::compute_table_body_window(
                                    table,
                                    doc.canvas_y + table_top_doc_y,
                                    viewport_h,
                                    text_scale,
                                    quantize_preview_width_for(prose_w, prose_width),
                                    mounted_window,
                                );
                                let vp = table::TableViewport {
                                    canvas_y: doc.canvas_y,
                                    viewport_h,
                                    table_top_doc_y,
                                    scale: text_scale,
                                    mounted_window: Some((win.start_r, win.end_r)),
                                };
                                (Some(vp), Some((win.start_r, win.end_r)))
                            }
                            _ => (None, None),
                        };
                        #[derive(Hash)]
                        struct RowVersion<E> {
                            block_rev: u64,
                            top_gap_bits: u32,
                            ordered_num: Option<usize>,
                            code_idx: Option<usize>,
                            flags: u32,
                            edit_sig: E,
                            sel_range: Option<(usize, usize)>,
                            table_sel: selection::TableVisualSelection,
                            table_window: Option<(usize, usize)>,
                            block_selected: bool,
                            find_sig: u64,
                            spell_sig: u64,
                            prose_key: u32,
                            prose_width: crate::settings::ProseWidth,
                            line_height_bits: u32,
                            lang: Language,
                            text_scale_bits: u32,
                            image_loader_rev: u64,
                            mermaid_rev: u64,
                            image_editing_here: bool,
                            footnote_rev: u64,
                            toc_headings_rev: u64,
                            wikilink_active_option: Option<usize>,
                            slash_active_option: Option<&'static str>,
                            folded_count: usize,
                        }
                        let is_heading = matches!(
                            block,
                            EditorBlock::Rich { kind, .. } if kind.heading_level().is_some()
                        );
                        let (wikilink_open_here, wikilink_active_option) = if focused_here
                            && let Some(popup) = layout.wikilink_popup
                            && popup.block_id == Some(block_id)
                        {
                            (true, popup.active_option)
                        } else {
                            (false, None)
                        };
                        let (slash_open_here, slash_active_option) = if focused_here
                            && !wikilink_open_here
                            && let Some(query) =
                                crate::slash::active_slash_query(block, doc.slash_dismissed_block)
                        {
                            let cmds = crate::slash::filter_commands(query);
                            let active_id = if cmds.is_empty() {
                                None
                            } else {
                                Some(cmds[doc.slash_selected.min(cmds.len() - 1)].id())
                            };
                            (true, active_id)
                        } else {
                            (false, None)
                        };
                        let row_prose_key = match block {
                            EditorBlock::Rich { .. }
                            | EditorBlock::Rule { .. }
                            | EditorBlock::Toc { .. }
                            | EditorBlock::Frontmatter { .. }
                            | EditorBlock::FootnoteDef { .. }
                            | EditorBlock::MathBlock { .. }
                            | EditorBlock::Html { .. } => 0,
                            EditorBlock::Code { language, .. } => {
                                if active_code_here {
                                    prose_key
                                } else if crate::mermaid::is_mermaid_language(language.as_deref()) {
                                    mermaid_prose_key
                                } else {
                                    0
                                }
                            }
                            EditorBlock::Table { .. } => quantized_prose_key,
                            EditorBlock::Image { .. } => prose_key,
                        };
                        let flags = u32::from(focused_here)
                            | (u32::from(active_code_here) << 1)
                            | (u32::from(expanded_here) << 2)
                            | (u32::from(copied_here) << 3)
                            | (u32::from(lang_picker_here) << 4)
                            | (u32::from(menu_open_here) << 5)
                            | (u32::from(dragging_this) << 6)
                            | (u32::from(dragging_moved) << 7)
                            | (u32::from(drop_here) << 8)
                            | (u32::from(dark) << 9)
                            | (u32::from(gutter_focused_here) << 10)
                            | (u32::from(is_heading) << 11)
                            | (u32::from(active_frontmatter_here) << 12)
                            | (u32::from(collapsed_frontmatter_here) << 13)
                            | (u32::from(active_math_here) << 14)
                            | (u32::from(focus_dimmed) << 15)
                            | (u32::from(read_only) << 16)
                            | (u32::from(wikilink_open_here) << 17)
                            | (u32::from(slash_open_here) << 18)
                            | (u32::from(alert_picker_here) << 19)
                            | (u32::from(alert_join_prev) << 20)
                            | (u32::from(alert_join_next) << 21)
                            | (u32::from(foldable_here) << 22)
                            | (u32::from(folded_here) << 23);
                        let footnote_rev = match block {
                            EditorBlock::Rich { .. } | EditorBlock::FootnoteDef { .. } => {
                                doc.blocks.footnote_index_rev()
                            }
                            _ => 0,
                        };
                        let toc_headings_rev = match block {
                            EditorBlock::Toc { .. } => doc.headings_rev,
                            _ => 0,
                        };
                        let version = RowVersion {
                            block_rev,
                            top_gap_bits: top_gap.to_bits(),
                            ordered_num,
                            code_idx,
                            flags,
                            edit_sig,
                            sel_range,
                            table_sel,
                            table_window,
                            block_selected,
                            find_sig,
                            spell_sig,
                            prose_key: row_prose_key,
                            prose_width,
                            line_height_bits,
                            lang,
                            text_scale_bits,
                            image_loader_rev,
                            mermaid_rev,
                            image_editing_here,
                            footnote_rev,
                            toc_headings_rev,
                            wikilink_active_option,
                            slash_active_option,
                            folded_count: folded_count_here,
                        };
                        let row_key = format!("doc-row-{doc_tab_id}-{block_id}");
                        let build_row = || {
                            #[cfg(test)]
                            {
                                PREVIEW_ROW_BUILDS.with(|c| c.set(c.get() + 1));
                                PREVIEW_BUILT_BLOCK_IDS.with(|ids| ids.borrow_mut().push(block_id));
                            }
                            let inner = match block {
                                EditorBlock::Rich { kind, edit, .. } => {
                                    let find_linear =
                                        doc.find_replace.rich_or_code_ranges_for(block_id);
                                    let spell_ranges = doc.spellcheck.block_ranges(block_id);
                                    rich_block_widget(
                                        doc_tab_id,
                                        block_id,
                                        *kind,
                                        edit,
                                        &doc.blocks,
                                        ordered_num,
                                        alert_join_prev,
                                        alert_join_next,
                                        alert_picker_here,
                                        rich_style,
                                        focused_here,
                                        wikilink_open_here,
                                        wikilink_active_option,
                                        slash_open_here,
                                        slash_active_option,
                                        sel_range,
                                        &find_linear,
                                        spell_ranges,
                                        line_height,
                                        lang,
                                        &row_kit,
                                    )
                                }
                                EditorBlock::Code {
                                    language,
                                    fence,
                                    edit,
                                    ..
                                } => {
                                    let c_idx = code_idx.unwrap_or(0);
                                    if active_code_here {
                                        render_code_editor_card(
                                            doc_tab_id,
                                            doc.reload_gen,
                                            block_id,
                                            doc.mermaid_preview_rev(block_id),
                                            language.as_deref(),
                                            edit,
                                            c_idx,
                                            prose_w,
                                            prose_width,
                                            &row_kit,
                                            copied_here,
                                            lang_picker_here,
                                            lang,
                                            &s.mermaid_worker,
                                            mermaid_rev,
                                            s.primary_handle.clone(),
                                        )
                                    } else {
                                        let find_linear =
                                            doc.find_replace.rich_or_code_ranges_for(block_id);
                                        render_code_card(
                                            CodeCardSpec {
                                                tab_id: doc_tab_id,
                                                reload_gen: doc.reload_gen,
                                                block_id,
                                                block_rev,
                                                fence,
                                                language: language.as_deref(),
                                                body: &edit.text,
                                                code_index: c_idx,
                                                expanded: expanded_here,
                                                copied: copied_here,
                                                picker_open: lang_picker_here,
                                                find_sig,
                                                find_ranges: &find_linear,
                                                prose_width,
                                                lang,
                                                mermaid_worker: &s.mermaid_worker,
                                                mermaid_rev,
                                                wake_handle: s.primary_handle.clone(),
                                            },
                                            prose_w,
                                            &row_kit,
                                        )
                                    }
                                }
                                EditorBlock::Frontmatter { edit, .. } => {
                                    let find_linear =
                                        doc.find_replace.rich_or_code_ranges_for(block_id);
                                    render_frontmatter_card(
                                        block_id,
                                        edit,
                                        active_frontmatter_here,
                                        collapsed_frontmatter_here,
                                        copied_here,
                                        &find_linear,
                                        lang,
                                        &row_kit,
                                    )
                                }
                                EditorBlock::MathBlock { edit, .. } => {
                                    let find_linear =
                                        doc.find_replace.rich_or_code_ranges_for(block_id);
                                    render_math_block_card(
                                        doc_tab_id,
                                        doc.reload_gen,
                                        block_id,
                                        block_rev,
                                        doc.math_preview_rev(block_id),
                                        edit,
                                        active_math_here,
                                        copied_here,
                                        &find_linear,
                                        lang,
                                        &row_kit,
                                    )
                                }
                                EditorBlock::FootnoteDef { label, edit, .. } => {
                                    let find_linear =
                                        doc.find_replace.rich_or_code_ranges_for(block_id);
                                    let spell_ranges = doc.spellcheck.block_ranges(block_id);
                                    render_footnote_def_block(
                                        block_id,
                                        label,
                                        edit,
                                        &doc.blocks,
                                        rich_style,
                                        focused_here,
                                        &find_linear,
                                        spell_ranges,
                                        lang,
                                        &row_kit,
                                    )
                                }
                                EditorBlock::Table { table, .. } => {
                                    let find_table = if let Some((start_r, end_r)) = table_window {
                                        let extra_r = (focused_here && table.active_cell.0 > 0)
                                            .then_some(table.active_cell.0);
                                        doc.find_replace.table_ranges_for_rows(
                                            block_id, start_r, end_r, extra_r,
                                        )
                                    } else {
                                        doc.find_replace.table_ranges_for(block_id)
                                    };
                                    render_table_block(
                                        doc_tab_id,
                                        block_id,
                                        block_rev,
                                        table,
                                        rich_style,
                                        focused_here,
                                        table_sel,
                                        &find_table,
                                        prose_w,
                                        prose_width,
                                        table_viewport,
                                        lang,
                                        &row_kit,
                                    )
                                }
                                EditorBlock::Rule { .. } => col()
                                    .key(format!("rich-rule-{block_id}"))
                                    .role("separator")
                                    .w_full()
                                    .py(10.0)
                                    .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                                        if let Some(doc) = s.active_document_mut() {
                                            doc.atomic_drag_start(block_id, d, tx);
                                        } else {
                                            tx.live_only();
                                        }
                                    })
                                    .child(horizontal_rule(&row_kit)),
                                EditorBlock::Toc { .. } => render_toc_block(
                                    doc_tab_id,
                                    block_id,
                                    doc.headings_rev,
                                    &doc.cached_headings,
                                    lang,
                                    &row_kit,
                                ),
                                EditorBlock::Html { raw, .. } => {
                                    let html_view = memo(
                                        format!("html-view-{doc_tab_id}-{block_id}"),
                                        (
                                            doc.reload_gen,
                                            block_rev,
                                            row_kit.dark,
                                            row_kit.text_scale().to_bits(),
                                            prose_width,
                                        ),
                                        || {
                                            #[cfg(test)]
                                            HTML_VIEW_BUILDS.with(|c| c.set(c.get() + 1));
                                            let html_prose_w =
                                                prose_width.max_width().unwrap_or(prose_w);
                                            let style = markdown_style_fluid_for_width(
                                                &row_kit,
                                                html_prose_w,
                                            )
                                            .prose_center(false);
                                            Markdown::new(raw.clone())
                                                .scroll_wide(true)
                                                .wrap_anywhere(true)
                                                .style(style)
                                                .build(&row_kit)
                                        },
                                    );
                                    let mut html_box = col()
                                        .key(format!("rich-html-{block_id}"))
                                        .w_full()
                                        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                                            if let Some(doc) = s.active_document_mut() {
                                                doc.atomic_drag_start(block_id, d, tx);
                                            } else {
                                                tx.live_only();
                                            }
                                        })
                                        .child(html_view);
                                    if doc.find_replace.html_is_active_match(block_id) {
                                        let active_fill = rune::oklch(0.76, 0.17, 65.0).alpha(0.14);
                                        let (_, _, active_border) =
                                            crate::find_replace::find_highlight_colors(&row_kit);
                                        html_box = html_box
                                            .fill(active_fill)
                                            .border(1.0, active_border)
                                            .radius(6.0);
                                    }
                                    html_box
                                }
                                EditorBlock::Image { alt, url, .. } => {
                                    let load_state = s.image_loader.get_or_request(
                                        url,
                                        doc.path(),
                                        s.primary_handle.clone(),
                                    );
                                    let editor = doc
                                        .image_editor
                                        .as_ref()
                                        .filter(|e| e.block_id == block_id);
                                    render_image_block(
                                        block_id,
                                        alt,
                                        url,
                                        &load_state,
                                        editor,
                                        prose_w,
                                        lang,
                                        &row_kit,
                                    )
                                }
                            };

                            let preview_block_key = match pane_slot {
                                Some(pane) => {
                                    format!(
                                        "{}-{doc_tab_id}-preview-block-{block_id}",
                                        pane.key_tag()
                                    )
                                }
                                None => format!("preview-block-{block_id}"),
                            };
                            let mut content = col().key(preview_block_key).w_full().child(inner);
                            if block_selected {
                                content = content.child(
                                    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                                        .fill(row_kit.alpha(
                                            row_kit.c.border_focus,
                                            if row_kit.dark { 0.22 } else { 0.14 },
                                        ))
                                        .border(
                                            1.0,
                                            row_kit.alpha(
                                                row_kit.c.border_focus,
                                                if row_kit.dark { 0.55 } else { 0.45 },
                                            ),
                                        )
                                        .radius(8.0)
                                        .a11y_hidden(),
                                );
                            }

                            if read_only {
                                let ro_content = if folded_here && folded_count_here > 0 {
                                    row()
                                        .w_full()
                                        .items_center()
                                        .gap(6.0)
                                        .child(col().grow(1.0).min_w(0.0).child(content))
                                        .child(folded_indicator_pill(
                                            block_id,
                                            folded_count_here,
                                            lang,
                                            &row_kit,
                                        ))
                                } else {
                                    content
                                };
                                let ro_fold_slot = if foldable_here {
                                    let mut fold_btn = fold_disclosure_button(
                                        block_id,
                                        folded_here,
                                        lang,
                                        &row_kit,
                                    );
                                    if !folded_here && !always_show_handles {
                                        fold_btn = fold_btn.group_opacity(0.0, 1.0);
                                    }
                                    row()
                                        .w(24.0)
                                        .pt(block_handle_top_offset(block))
                                        .center_y()
                                        .child(fold_btn)
                                } else {
                                    el().w(24.0)
                                };
                                let ro_max_w = prose_width.max_width().map(|w| w + 24.0);
                                col()
                                    .w_full()
                                    .pt(top_gap)
                                    .hover_group()
                                    .child(apply_optional_max_w(
                                        row()
                                            .w_full()
                                            .self_center()
                                            .items_start()
                                            .child(ro_fold_slot)
                                            .child(
                                                col()
                                                    .key(format!("center-{doc_tab_id}-{block_id}"))
                                                    .grow(1.0)
                                                    .min_w(0.0)
                                                    .on_layout_tx(move |s: &mut State, rect, tx| {
                                                        let changed = s
                                                            .document_by_tab_id_mut(doc_tab_id)
                                                            .is_some_and(|doc| {
                                                                let doc_y = rect[1] - doc.canvas_y;
                                                                let doc_y_changed = doc
                                                                    .block_doc_y
                                                                    .get(&block_id)
                                                                    .is_none_or(|prev| {
                                                                        (*prev - doc_y).abs() > 0.5
                                                                    });
                                                                if doc_y_changed {
                                                                    doc.block_doc_y
                                                                        .insert(block_id, doc_y);
                                                                }
                                                                is_heading
                                                                    && doc_y_changed
                                                                    && doc
                                                                        .update_active_heading_from_scroll()
                                                            });
                                                        if !changed {
                                                            tx.live_only();
                                                        }
                                                    })
                                                    .child(ro_content),
                                            ),
                                        ro_max_w,
                                    ))
                            } else {
                                render_block_with_gutter(
                                    GutterBlockSpec {
                                        doc_tab_id,
                                        block_id,
                                        is_heading,
                                        foldable: foldable_here,
                                        folded: folded_here,
                                        folded_count: folded_count_here,
                                        badge: block.badge(),
                                        top_gap,
                                        handle_top_offset: block_handle_top_offset(block),
                                        always_show_handles,
                                        menu_open: menu_open_here,
                                        dragging_this,
                                        dragging_moved,
                                        drop_here,
                                        focus_dimmed,
                                        prose_width,
                                    },
                                    content,
                                    lang,
                                    &row_kit,
                                )
                            }
                        };
                        memo(row_key, version, build_row)
                    })
                    .unwrap_or_else(|| el().key("empty-row"))
            },
        )
}

fn drag_below_threshold(active: bool, start_window: [f32; 2], window_pos: [f32; 2]) -> bool {
    !active && (window_pos[0] - start_window[0]).hypot(window_pos[1] - start_window[1]) < 2.0
}

fn hit_test_drag_point(
    doc: &OpenDocument,
    window_pos: [f32; 2],
    sans: &str,
    mono: &str,
    rich_style: RichStyle,
    k: &Kit,
) -> Option<selection::DocPoint> {
    doc.hit_test_doc_point(window_pos[0], window_pos[1], sans, mono, rich_style, k)
}

fn apply_multi_block_drag_selection(
    doc: &mut OpenDocument,
    next_drag: selection::SelectionDrag,
    anchor: selection::DocPoint,
    focus: selection::DocPoint,
    tx: &mut Tx,
) {
    doc.selection_drag = Some(next_drag);
    doc.apply_drag_selection(
        selection::PreviewSelection::Blocks(selection::MultiBlockSelection { anchor, focus }),
        true,
        tx,
    );
}

pub(crate) fn preview_content(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    pane_w: f32,
    layout: PreviewLayoutSpec,
    drawer_spring: Spring,
) -> El {
    preview_content_with_options(
        document,
        tab_id,
        lang,
        k,
        pane_w,
        layout,
        drawer_spring,
        "content-pane",
        false,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn preview_content_with_options(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    pane_w: f32,
    layout: PreviewLayoutSpec,
    drawer_spring: Spring,
    pane_key: impl Into<String>,
    read_only: bool,
    pane_slot: Option<ActivePane>,
) -> El {
    let scope_key = |base: &str| -> String {
        match pane_slot {
            Some(pane) => format!("{}-{tab_id}-{base}", pane.key_tag()),
            None => base.to_owned(),
        }
    };
    let prose_width = layout.prose_width;
    let gutter_w = crate::ui::gutter_width(k);
    let (extra_right, prose_w) = if read_only {
        let extra = 36.0;
        let prose = match prose_width.max_width() {
            Some(max_w) => (pane_w - 48.0 - extra).clamp(180.0, max_w).floor(),
            None => (pane_w - 48.0 - extra).max(180.0).floor(),
        };
        (extra, prose)
    } else {
        match prose_width.max_width() {
            Some(max_w) => {
                let extra = (pane_w - (max_w + 48.0 + gutter_w))
                    .clamp(0.0, gutter_w)
                    .floor();
                let prose = (pane_w - 48.0 - extra - gutter_w)
                    .clamp(200.0, max_w)
                    .floor();
                (extra, prose)
            }
            None => (0.0, (pane_w - 48.0 - gutter_w).max(200.0).floor()),
        }
    };
    let vertical_pad = if layout.typewriter_mode {
        (layout.viewport_h * 0.5).max(48.0).round()
    } else {
        48.0
    };
    let column_max_w = if read_only {
        prose_width.max_width()
    } else {
        prose_width.max_width().map(|w| w + gutter_w)
    };
    let hit_kit = k.clone();
    let press_hit_kit = k.clone();
    let hit_rich_style = rich_style_for_kit(k);
    col()
        .key(pane_key.into())
        .motion(drawer_spring)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(k.c.page)
        .child(
            col()
                .key(scope_key("document-scroll"))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_drag_auto_scroll(DragAutoScroll::default().on_pointer_drag(true))
                .on_any_press(move |s: &mut State, btn, p, tx| {
                    let mut opened = false;
                    if btn == PointerButton::Primary
                        && !p.touch()
                        && s.settings.is_none()
                        && s.outline_drag.is_none()
                    {
                        let (sans, mono) = s.appearance.font_families();
                        let cmd = tx.mods().cmd;
                        let hit_url = s.active_document_mut().and_then(|doc| {
                            if doc.mode != DocumentMode::Preview {
                                return None;
                            }
                            doc.selection_drag = None;
                            if !cmd
                                || doc.block_drag.is_some()
                                || doc.block_menu.is_some()
                                || doc.code_lang_picker.is_some()
                                || doc.alert_picker.is_some()
                                || doc.link_popover.is_some()
                                || doc.active_code_block.is_some()
                            {
                                return None;
                            }
                            doc.focused_link_at_window_point(
                                p.window_x,
                                p.window_y,
                                &sans,
                                &mono,
                                hit_rich_style,
                                &press_hit_kit,
                            )
                        });
                        if let Some(url) = hit_url {
                            let _ = open_link(s, &url, tx);
                            opened = true;
                        }
                    }
                    if !opened {
                        tx.live_only();
                    }
                })
                .on_pointer_move_local(move |s: &mut State, p, tx| {
                    if s.settings.is_some() || s.outline_drag.is_some() {
                        tx.live_only();
                        return;
                    }
                    let (sans, mono) = s.appearance.font_families();
                    let Some(doc) = s.active_document_mut() else {
                        tx.live_only();
                        return;
                    };
                    if doc.mode != DocumentMode::Preview
                        || doc.block_drag.is_some()
                        || doc.block_menu.is_some()
                        || doc.code_lang_picker.is_some()
                        || doc.alert_picker.is_some()
                        || doc.link_popover.is_some()
                        || doc.active_code_block.is_some()
                        || doc.active_frontmatter_block.is_some()
                        || doc.active_math_block.is_some()
                    {
                        tx.live_only();
                        return;
                    }
                    if !p.pressing {
                        if doc.selection_drag.take().is_some()
                            && let Some(sel) = doc.selection
                        {
                            match sel {
                                selection::PreviewSelection::Blocks(b)
                                    if !b.is_multi_block(&doc.blocks)
                                        && doc
                                            .blocks
                                            .position_by_id(b.anchor.block_id)
                                            .is_some_and(|i| doc.blocks.is_rich_at(i)) =>
                                {
                                    doc.selection = None;
                                    doc.focus_rich_block(b.anchor.block_id, None);
                                    if let Some(EditorBlock::Rich { edit, .. }) =
                                        doc.blocks.materialize_by_id_mut(b.anchor.block_id)
                                    {
                                        let a = edit.text.floor_char_boundary(b.anchor.offset);
                                        let f = edit.text.floor_char_boundary(b.focus.offset);
                                        edit.set_selection(a, f);
                                        edit.focused = true;
                                    }
                                    doc.bump_block_rev(b.anchor.block_id);
                                    tx.focus(format!("rich-block-{}", b.anchor.block_id), false);
                                    return;
                                }
                                selection::PreviewSelection::TableCells(cell_sel)
                                    if cell_sel.is_single_cell() =>
                                {
                                    let (r, c) = cell_sel.anchor;
                                    doc.selection = None;
                                    doc.clear_editor_focus();
                                    doc.focused_block = Some(cell_sel.block_id);
                                    if let Some(EditorBlock::Table { table, .. }) =
                                        doc.blocks.materialize_by_id_mut(cell_sel.block_id)
                                    {
                                        table.focus_cell_at(cell_sel.block_id, r, c, usize::MAX);
                                    }
                                    doc.bump_block_rev(cell_sel.block_id);
                                    tx.focus(table::cell_key(cell_sel.block_id, r, c), false);
                                    return;
                                }
                                _ => {}
                            }
                        }
                        tx.live_only();
                        return;
                    }
                    if p.touch() {
                        tx.live_only();
                        return;
                    }
                    if let Some(drag) = doc.selection_drag {
                        let window_pos = [p.window_x, p.window_y];
                        match drag {
                            selection::SelectionDrag::Rich {
                                anchor,
                                start_window,
                                active_multi,
                            } => {
                                if drag_below_threshold(active_multi, start_window, window_pos) {
                                    tx.live_only();
                                    return;
                                }
                                let Some(target) = hit_test_drag_point(
                                    doc,
                                    window_pos,
                                    &sans,
                                    &mono,
                                    hit_rich_style,
                                    &hit_kit,
                                ) else {
                                    tx.live_only();
                                    return;
                                };
                                if active_multi || target.block_id != anchor.block_id {
                                    apply_multi_block_drag_selection(
                                        doc,
                                        selection::SelectionDrag::Rich {
                                            anchor,
                                            start_window,
                                            active_multi: true,
                                        },
                                        anchor,
                                        target,
                                        tx,
                                    );
                                    return;
                                }
                                if let Some(EditorBlock::Rich { edit, .. }) =
                                    doc.blocks.materialize_by_id_mut(anchor.block_id)
                                {
                                    let a = edit.text.floor_char_boundary(anchor.offset);
                                    let f = edit.text.floor_char_boundary(target.offset);
                                    if (edit.anchor, edit.focus) != (a, f) {
                                        edit.set_selection(a, f);
                                        edit.focused = true;
                                        doc.bump_block_rev(anchor.block_id);
                                        return;
                                    }
                                }
                                tx.live_only();
                                return;
                            }
                            selection::SelectionDrag::TableCell {
                                block_id,
                                anchor_cell,
                                anchor_offset,
                                start_window,
                                mut crossed_cell,
                            } => {
                                if drag_below_threshold(crossed_cell, start_window, window_pos) {
                                    tx.live_only();
                                    return;
                                }
                                let out_of_table_v = doc
                                    .block_window_rect(block_id)
                                    .is_some_and(|r| p.window_y < r[1] || p.window_y > r[1] + r[3]);
                                if out_of_table_v
                                    && let Some(target) = hit_test_drag_point(
                                        doc,
                                        window_pos,
                                        &sans,
                                        &mono,
                                        hit_rich_style,
                                        &hit_kit,
                                    )
                                    && target.block_id != block_id
                                {
                                    apply_multi_block_drag_selection(
                                        doc,
                                        selection::SelectionDrag::AtomicBlock {
                                            block_id,
                                            start_window,
                                            active_multi: true,
                                        },
                                        selection::DocPoint {
                                            block_id,
                                            offset: 1,
                                        },
                                        target,
                                        tx,
                                    );
                                    return;
                                }
                                if let Some((tr, tc, cell_rect)) =
                                    doc.hit_test_table_cell(block_id, p.window_x, p.window_y)
                                {
                                    if crossed_cell || (tr, tc) != anchor_cell {
                                        crossed_cell = true;
                                        doc.selection_drag =
                                            Some(selection::SelectionDrag::TableCell {
                                                block_id,
                                                anchor_cell,
                                                anchor_offset,
                                                start_window,
                                                crossed_cell,
                                            });
                                        doc.apply_drag_selection(
                                            selection::PreviewSelection::TableCells(
                                                selection::TableCellSelection {
                                                    block_id,
                                                    anchor: anchor_cell,
                                                    focus: (tr, tc),
                                                },
                                            ),
                                            false,
                                            tx,
                                        );
                                        return;
                                    }
                                    let cur_off = doc.hit_test_table_cell_offset(
                                        block_id,
                                        tr,
                                        tc,
                                        cell_rect,
                                        p.window_x,
                                        p.window_y,
                                        &sans,
                                        &mono,
                                        hit_rich_style,
                                        &hit_kit,
                                    );
                                    if let Some(EditorBlock::Table { table, .. }) =
                                        doc.blocks.materialize_by_id_mut(block_id)
                                        && let Some(cell) = table.cell_mut(tr, tc)
                                    {
                                        let a = cell.text.floor_char_boundary(anchor_offset);
                                        let f = cell.text.floor_char_boundary(cur_off);
                                        if (cell.anchor, cell.focus) != (a, f) {
                                            cell.set_selection(a, f);
                                            cell.focused = true;
                                            doc.bump_block_rev(block_id);
                                            return;
                                        }
                                    }
                                }
                                tx.live_only();
                                return;
                            }
                            selection::SelectionDrag::AtomicBlock {
                                block_id,
                                start_window,
                                active_multi,
                            } => {
                                if drag_below_threshold(active_multi, start_window, window_pos) {
                                    tx.live_only();
                                    return;
                                }
                                let Some(target) = hit_test_drag_point(
                                    doc,
                                    window_pos,
                                    &sans,
                                    &mono,
                                    hit_rich_style,
                                    &hit_kit,
                                ) else {
                                    tx.live_only();
                                    return;
                                };
                                if active_multi || target.block_id != block_id {
                                    apply_multi_block_drag_selection(
                                        doc,
                                        selection::SelectionDrag::AtomicBlock {
                                            block_id,
                                            start_window,
                                            active_multi: true,
                                        },
                                        selection::DocPoint {
                                            block_id,
                                            offset: 1,
                                        },
                                        target,
                                        tx,
                                    );
                                    return;
                                }
                                tx.live_only();
                                return;
                            }
                        }
                    }
                    if let Some(focused_id) = doc.focused_block
                        && let Some(idx) = doc.blocks.position_by_id(focused_id)
                    {
                        if doc.blocks.is_rich_at(idx)
                            && let Some(field_rect) = doc.rich_field_window_rect(focused_id)
                            && (p.window_y < field_rect[1]
                                || p.window_y > field_rect[1] + field_rect[3])
                        {
                            let anchor_off = doc
                                .blocks
                                .with_block(idx, doc.focused_block, |b| {
                                    b.rich_edit().map(|e| e.anchor)
                                })
                                .flatten()
                                .unwrap_or(0);
                            if let Some(target) = doc.hit_test_doc_point(
                                p.window_x,
                                p.window_y,
                                &sans,
                                &mono,
                                hit_rich_style,
                                &hit_kit,
                            ) && target.block_id != focused_id
                            {
                                let anchor = selection::DocPoint {
                                    block_id: focused_id,
                                    offset: anchor_off,
                                };
                                doc.selection_drag = Some(selection::SelectionDrag::Rich {
                                    anchor,
                                    start_window: [p.window_x, p.window_y],
                                    active_multi: true,
                                });
                                doc.selection = Some(selection::PreviewSelection::Blocks(
                                    selection::MultiBlockSelection {
                                        anchor,
                                        focus: target,
                                    },
                                ));
                                doc.clear_editor_focus();
                                tx.blur();
                                tx.clear_text_selection();
                                return;
                            }
                        } else if let Some((active_r, active_c, anchor_off)) = doc
                            .blocks
                            .with_block(idx, doc.focused_block, |b| match b {
                                EditorBlock::Table { table, .. } => {
                                    let (ar, ac) = table.active_cell;
                                    Some((ar, ac, table.cell(ar, ac).map_or(0, |e| e.anchor)))
                                }
                                _ => None,
                            })
                            .flatten()
                            && let Some(cell_rect) =
                                doc.table_cell_window_rect(focused_id, active_r, active_c)
                            && (p.window_x < cell_rect[0]
                                || p.window_x > cell_rect[0] + cell_rect[2]
                                || p.window_y < cell_rect[1]
                                || p.window_y > cell_rect[1] + cell_rect[3])
                        {
                            let out_of_table_v = doc
                                .block_window_rect(focused_id)
                                .is_some_and(|r| p.window_y < r[1] || p.window_y > r[1] + r[3]);
                            if out_of_table_v
                                && let Some(target) = doc.hit_test_doc_point(
                                    p.window_x,
                                    p.window_y,
                                    &sans,
                                    &mono,
                                    hit_rich_style,
                                    &hit_kit,
                                )
                                && target.block_id != focused_id
                            {
                                doc.selection_drag = Some(selection::SelectionDrag::AtomicBlock {
                                    block_id: focused_id,
                                    start_window: [p.window_x, p.window_y],
                                    active_multi: true,
                                });
                                doc.selection = Some(selection::PreviewSelection::Blocks(
                                    selection::MultiBlockSelection {
                                        anchor: selection::DocPoint {
                                            block_id: focused_id,
                                            offset: 1,
                                        },
                                        focus: target,
                                    },
                                ));
                                doc.clear_editor_focus();
                                tx.blur();
                                tx.clear_text_selection();
                                return;
                            }
                            if let Some((tr, tc, _)) =
                                doc.hit_test_table_cell(focused_id, p.window_x, p.window_y)
                                && (tr, tc) != (active_r, active_c)
                            {
                                doc.selection_drag = Some(selection::SelectionDrag::TableCell {
                                    block_id: focused_id,
                                    anchor_cell: (active_r, active_c),
                                    anchor_offset: anchor_off,
                                    start_window: [p.window_x, p.window_y],
                                    crossed_cell: true,
                                });
                                doc.selection = Some(selection::PreviewSelection::TableCells(
                                    selection::TableCellSelection {
                                        block_id: focused_id,
                                        anchor: (active_r, active_c),
                                        focus: (tr, tc),
                                    },
                                ));
                                doc.clear_editor_focus();
                                tx.blur();
                                return;
                            }
                        }
                    }
                    tx.live_only();
                })
                .child(
                    col()
                        .key(scope_key("document-canvas"))
                        .w_full()
                        .pl(24.0)
                        .pr(24.0 + extra_right)
                        .py(vertical_pad)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if let Some(pane) = pane_slot {
                                s.focus_pane(pane);
                            }
                            if let Some(doc) = s.document_by_tab_id_mut(tab_id)
                                && doc.selection.is_some()
                            {
                                doc.selection = None;
                                doc.selection_drag = None;
                                doc.clear_editor_focus();
                                tx.blur();
                            }
                        })
                        .on_layout_tx(move |s: &mut State, rect, tx| {
                            let viewport_h =
                                s.window_size.map_or(DEFAULT_WINDOW_SIZE.1, |(_, h)| h);
                            let preview_text_scale = s.effective_text_scale();
                            let now = tx.clock();
                            let mut synced_split = false;
                            let active_prose_width = s.appearance.prose_width;
                            let active_line_height = s.appearance.line_height;
                            let spellcheck_enabled = s.spellcheck_enabled;
                            let spellcheck_epoch = s.spellcheck_settings_epoch;
                            let mut schedule_spellcheck_wake = false;
                            let changed = s.document_by_tab_id_mut(tab_id).is_some_and(|doc| {
                                let scale_changed = doc.sync_layout_metrics(
                                    preview_text_scale,
                                    active_prose_width,
                                    active_line_height,
                                );
                                let y_changed = (doc.canvas_y - rect[1]).abs() > 0.5;
                                if y_changed {
                                    doc.canvas_y = rect[1];
                                    doc.prune_offscreen_layout_caches(viewport_h);
                                    if pane_slot.is_none() && doc.mode == DocumentMode::Split {
                                        synced_split = doc.sync_source_scroll_from_preview(now, tx);
                                    }
                                }
                                if spellcheck_enabled
                                    && (scale_changed || y_changed)
                                    && doc.mode.shows_preview()
                                {
                                    let vis_range = doc.preview_spellcheck_vis_range(viewport_h);
                                    if doc.has_dirty_preview_spellcheck_blocks(
                                        vis_range,
                                        spellcheck_epoch,
                                    ) {
                                        schedule_spellcheck_wake = true;
                                    }
                                }
                                if scale_changed || y_changed {
                                    let table_window_changed = doc.sync_table_windows_from_scroll(
                                        viewport_h,
                                        preview_text_scale,
                                    );
                                    doc.update_active_heading_from_scroll()
                                        || scale_changed
                                        || table_window_changed
                                } else {
                                    false
                                }
                            });
                            if schedule_spellcheck_wake {
                                tx.wake_after(std::time::Duration::from_secs_f64(
                                    crate::spellcheck::SPELLCHECK_DEBOUNCE_SECS,
                                ));
                            }
                            if !changed && !synced_split {
                                tx.live_only();
                            }
                        })
                        .child({
                            let mut col_el = apply_optional_max_w(
                                col()
                                    .key(scope_key("markdown-column"))
                                    .w_full()
                                    .self_center()
                                    .motion(drawer_spring)
                                    .child(markdown_document_with_options(
                                        document, tab_id, lang, k, prose_w, layout, read_only,
                                        pane_slot,
                                    )),
                                column_max_w,
                            );
                            if read_only {
                                let mut shield = el()
                                    .key(scope_key("split-preview-readonly-shield"))
                                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                                    .hit()
                                    .fill(Color::TRANSPARENT)
                                    .a11y_hidden();
                                if let Some(pane) = pane_slot {
                                    shield = shield.on_press(move |s: &mut State, _tx: &mut Tx| {
                                        s.focus_pane(pane);
                                    });
                                }
                                col_el = col_el.child(shield);
                            }
                            col_el
                        }),
                )
                .scroll_bar(k),
        )
}

fn is_blank_source_line(line: &[u8]) -> bool {
    line.iter().all(|b| matches!(b, b' ' | b'\t' | b'\r'))
}

pub(crate) fn source_focus_paragraph_range(
    text: &str,
    cursor: usize,
) -> Option<std::ops::Range<usize>> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let pos = text.floor_char_boundary(cursor.min(bytes.len()));

    // Find current line [line_start..line_end] around `pos` in O(line length).
    let line_start = bytes[..pos]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |idx| idx + 1);
    let line_end = bytes[pos..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |rel| pos + rel);

    if is_blank_source_line(&bytes[line_start..line_end]) {
        return None;
    }

    // Expand backward through contiguous non-blank lines.
    let mut para_start = line_start;
    while para_start > 0 {
        let prev_end = para_start - 1; // index of preceding '\n'
        let prev_start = bytes[..prev_end]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |idx| idx + 1);
        if is_blank_source_line(&bytes[prev_start..prev_end]) {
            break;
        }
        para_start = prev_start;
    }

    // Expand forward through contiguous non-blank lines.
    let mut para_end = line_end;
    let mut next_start = line_end;
    while next_start < bytes.len() {
        // Advance past '\n'.
        next_start += 1;
        if next_start > bytes.len() {
            break;
        }
        let next_end = bytes[next_start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |rel| next_start + rel);
        if is_blank_source_line(&bytes[next_start..next_end]) {
            break;
        }
        para_end = next_end;
        next_start = next_end;
    }

    // Strip a trailing '\r' on CRLF lines so the highlight stays on visible text.
    if para_end > para_start && bytes[para_end - 1] == b'\r' {
        para_end -= 1;
    }

    (para_start < para_end).then_some(para_start..para_end)
}

pub(crate) fn source_text_highlights(
    document: &OpenDocument,
    focus_mode: bool,
    k: &Kit,
) -> Vec<TextHighlight> {
    let spell_hls = crate::spellcheck::spellcheck_highlights_for_ranges(
        &document.spellcheck.source_errors,
        &document.edit.text,
        k,
    );
    let find_hls = document
        .find_replace
        .source_highlights(&document.edit.text, k);
    let focus_range = if focus_mode {
        source_focus_paragraph_range(&document.edit.text, document.edit.focus)
    } else {
        None
    };
    let mut out =
        Vec::with_capacity(usize::from(focus_range.is_some()) + spell_hls.len() + find_hls.len());
    if let Some(range) = focus_range {
        let focus_bg = k.alpha(k.c.text_base, if k.dark { 0.09 } else { 0.055 });
        out.push(
            TextHighlight::new(range, focus_bg)
                .pad(1.5)
                .radius(4.0)
                .key("source-focus-highlight"),
        );
    }
    out.extend(spell_hls);
    out.extend(find_hls);
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn source_content(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    height: f32,
    focus_mode: bool,
    typewriter_mode: bool,
    drawer_spring: Spring,
    reduced_motion: bool,
    wikilink_popup: Option<crate::wikilink::ActiveWikiLinkPopup>,
) -> El {
    source_content_with_key(
        document,
        tab_id,
        lang,
        k,
        height,
        focus_mode,
        typewriter_mode,
        drawer_spring,
        reduced_motion,
        "content-pane",
        None,
        wikilink_popup,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn source_content_with_notice(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    height: f32,
    focus_mode: bool,
    typewriter_mode: bool,
    drawer_spring: Spring,
    reduced_motion: bool,
    wikilink_popup: Option<crate::wikilink::ActiveWikiLinkPopup>,
    top_notice: Option<El>,
) -> El {
    source_content_inner(
        document,
        tab_id,
        lang,
        k,
        height,
        focus_mode,
        typewriter_mode,
        drawer_spring,
        reduced_motion,
        "content-pane",
        None,
        wikilink_popup,
        top_notice,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn source_content_with_key(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    height: f32,
    focus_mode: bool,
    typewriter_mode: bool,
    drawer_spring: Spring,
    reduced_motion: bool,
    pane_key: impl Into<String>,
    pane_slot: Option<ActivePane>,
    wikilink_popup: Option<crate::wikilink::ActiveWikiLinkPopup>,
) -> El {
    source_content_inner(
        document,
        tab_id,
        lang,
        k,
        height,
        focus_mode,
        typewriter_mode,
        drawer_spring,
        reduced_motion,
        pane_key,
        pane_slot,
        wikilink_popup,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn source_content_inner(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    height: f32,
    focus_mode: bool,
    typewriter_mode: bool,
    drawer_spring: Spring,
    reduced_motion: bool,
    pane_key: impl Into<String>,
    pane_slot: Option<ActivePane>,
    wikilink_popup: Option<crate::wikilink::ActiveWikiLinkPopup>,
    top_notice: Option<El>,
) -> El {
    let scope_key = |base: &str| -> String {
        match pane_slot {
            Some(pane) => format!("{}-{tab_id}-{base}", pane.key_tag()),
            None => base.to_owned(),
        }
    };
    let t = strings(lang);
    let c = &k.c;
    let metrics = k
        .metrics
        .text_area
        .unwrap_or_else(|| TextAreaMetrics::kit(k));
    let style = metrics.style;
    let padding = metrics.padding;
    let min_height = k.metrics.text_area_min_height.unwrap_or(80.0).max(0.0);
    let line = style.line_px();
    let max_inner = (height - 2.0 * padding).max(line);
    let min_inner = (28.0 * line).max(min_height - 2.0 * padding).min(max_inner);
    let source_rich_style = rich_style_for_kit(k);
    let source_spell_desc = crate::spellcheck::misspelling_summary_description(
        &document.spellcheck.source_errors,
        &document.edit.text,
        lang,
    );
    let mut field = text_input(&document.edit, style)
        .key(scope_key("input"))
        .color(c.text_base)
        .rich_style(source_rich_style)
        .placeholder(t.markdown_placeholder, c.text_faint)
        .caret(c.text_base, k.selection())
        .label(t.markdown_source);
    field = if let Some(spell_desc) = source_spell_desc {
        field.description(crate::i18n::join_a11y_description(
            lang,
            t.source_editor_a11y_description,
            &spell_desc,
        ))
    } else {
        field.description_static(t.source_editor_a11y_description)
    };
    let mut field = field
        .w_full()
        .on_secondary_press_local(move |s: &mut State, ev, tx| {
            if let Some(pane) = pane_slot {
                s.focus_pane(pane);
            }
            handle_source_secondary_press(s, style, source_rich_style, ev, tx);
        })
        .on_edit(move |s: &mut State| {
            if let Some(pane) = pane_slot {
                s.focus_pane(pane);
            }
            let doc = s
                .document_by_tab_id_mut(tab_id)
                .expect("source editor requires an open document");
            doc.ensure_source_snapshot();
            &mut doc.edit
        })
        .on_focus_change(move |s: &mut State, focused, tx| {
            if focused && let Some(pane) = pane_slot {
                s.focus_pane(pane);
            }
            if let Some(doc) = s.document_by_tab_id_mut(tab_id) {
                doc.edit.focused = focused;
            }
            if focused {
                s.sync_typewriter_scroll(tx);
            }
        })
        .on_input_change(move |s: &mut State, tx| {
            if let Some(pane) = pane_slot {
                s.focus_pane(pane);
            }
            if let Some(document) = s.document_by_tab_id_mut(tab_id) {
                document.commit_source_snapshot_with_tx(tx);
            }
            s.sync_typewriter_scroll(tx);
        })
        .on_input_paste(move |s: &mut State, content, tx| {
            if let Some(pane) = pane_slot {
                s.focus_pane(pane);
            }
            let handled = handle_source_input_paste(s, content, tx);
            s.sync_typewriter_scroll(tx);
            handled
        })
        .on_input_key(move |s: &mut State, ev, tx| {
            if let Some(pane) = pane_slot {
                s.focus_pane(pane);
            }
            let handled = handle_source_input_key(s, ev, tx);
            s.sync_typewriter_scroll(tx);
            handled
        });
    if let Some(popup) = wikilink_popup
        && popup.block_id.is_none()
    {
        let active_key = popup
            .active_option
            .map(|idx| format!("wikilink-item-{idx}"));
        field = crate::ui::accessible_combobox_input(
            field,
            t.markdown_source,
            true,
            Some("wikilink-menu"),
            active_key.as_deref(),
        );
    }
    let hls = source_text_highlights(document, focus_mode, k);
    if !hls.is_empty() {
        field = field.text_highlights(hls);
    }
    if !reduced_motion {
        field = field.animate_edit_layout();
    }
    field = field.on_layout_tx(move |s: &mut State, rect, tx| {
        let now = tx.clock();
        let synced = pane_slot.is_none()
            && s.document_by_tab_id_mut(tab_id).is_some_and(|doc| {
                if doc.mode != DocumentMode::Split {
                    return false;
                }
                let Some(origin_y) = doc.source_scroll_origin_y else {
                    return false;
                };
                let scroll_y = (origin_y - rect[1]).max(0.0);
                doc.sync_preview_scroll_from_source(scroll_y, now, tx)
            });
        if !synced {
            tx.live_only();
        }
    });
    let source_pad = if typewriter_mode {
        (max_inner * 0.5).max(0.0).round()
    } else {
        0.0
    };
    let scroll_child = if source_pad > 0.0 {
        col().w_full().py(source_pad).child(field)
    } else {
        field
    };
    let viewport = col()
        .key(scope_key("source-scroll"))
        .w_full()
        .shrink()
        .min_h(min_inner)
        .max_h(max_inner)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_layout_tx(move |s: &mut State, rect, tx| {
            if pane_slot.is_none()
                && let Some(doc) = s.document_by_tab_id_mut(tab_id)
                && doc.mode == DocumentMode::Split
                && doc
                    .source_scroll_origin_y
                    .is_none_or(|prev| (prev - rect[1]).abs() > 0.5)
            {
                doc.source_scroll_origin_y = Some(rect[1]);
            }
            tx.live_only();
        })
        .child(scroll_child);
    let scrolled = ScrollBar::scroll_bar(viewport, k);
    let field_metrics = k.metrics.field.unwrap_or_else(|| FieldMetrics::kit(k));
    let shell = col()
        .key(scope_key("source-editor"))
        .role("textbox")
        .description_static(t.source_editor_a11y_description)
        .w_full()
        .min_h(min_inner + 2.0 * padding)
        .padding(padding)
        .radius(field_metrics.radius)
        .fill(c.bg_base)
        .child(scrolled);
    let shell = if document.edit.focused {
        shell.outline(
            field_metrics.focus_width,
            field_metrics.focus_offset,
            c.border_focus,
        )
    } else {
        k.elevate(shell, k.elevation.input())
    };
    let top_pad = if pane_slot.is_some() { 12.0 } else { 48.0 };
    let mut inner = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(top_pad)
        .px(18.0)
        .pb(18.0)
        .gap(8.0);
    if let Some(notice) = top_notice {
        inner = inner.child(row().w_full().pr(36.0).child(notice));
    }
    let mut pane = col()
        .key(pane_key.into())
        .motion(drawer_spring)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(k.c.page)
        .child(inner.child(shell));
    if document.edit.focused {
        let hint_pill = row()
            .key(scope_key("source-editor-exit-hint-pill"))
            .pin(Some(54.0), Some(15.0), None, None)
            .px(8.0)
            .py(4.0)
            .center()
            .radius(6.0)
            .fill(k.alpha(c.bg_base, 0.92))
            .border(1.0, control_border(k))
            .child(
                text(t.source_editor_exit_hint)
                    .key(scope_key("source-editor-exit-hint"))
                    .font(k.text(TextStyle::new(11.0, 400.0).lh(14.0)))
                    .color(c.text_muted),
            );
        pane = pane.child(hint_pill);
    }
    pane
}

fn handle_source_input_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if handle_wikilink_autocomplete_key(s, None, ev, true, true, tx) {
        return true;
    }

    let auto_pair_enabled = s.auto_pair_enabled;
    let Some(doc) = s.active_document_mut() else {
        return false;
    };

    if ev.key == Key::Escape
        && !ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && !ev.mods.shift
        && !ev.mods.logo
    {
        doc.edit.focused = false;
        tx.focus("mode-toggle", true);
        return true;
    }

    if let Some(fmt) = format_shortcut_for_key(ev) {
        doc.ensure_source_snapshot();
        if format::apply_source_format(&mut doc.edit, fmt) {
            doc.commit_source_snapshot_with_coalesce_and_tx(false, tx);
            return true;
        }
    }

    if ev.key == Key::Tab && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.logo {
        doc.ensure_source_snapshot();
        if format::indent_source_lines(&mut doc.edit, ev.mods.shift) {
            doc.commit_source_snapshot_with_coalesce_and_tx(false, tx);
        }
        return true;
    }

    if auto_pair_enabled && !ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt && !ev.mods.logo {
        if ev.key == Key::Backspace {
            doc.ensure_source_snapshot();
            if format::apply_auto_pair_backspace(&mut doc.edit) {
                doc.commit_source_snapshot_with_coalesce_and_tx(false, tx);
                return true;
            }
        } else if let Key::Text(txt) = &ev.key
            && let Some(ch) = format::single_char_text(txt)
            && format::is_auto_pair_char(ch)
        {
            doc.ensure_source_snapshot();
            match format::apply_auto_pair_text(&mut doc.edit, ch) {
                format::AutoPairOutcome::NotHandled => {}
                format::AutoPairOutcome::InsertedPair
                | format::AutoPairOutcome::WrappedSelection => {
                    doc.commit_source_snapshot_with_coalesce_and_tx(false, tx);
                    return true;
                }
                format::AutoPairOutcome::SkippedClosing(_) => {
                    return true;
                }
            }
        }
    }

    false
}

fn handle_source_input_paste(s: &mut State, content: &rune::ClipboardContent, tx: &mut Tx) -> bool {
    let tab_id = s.active_tab().id;
    let doc_path = s
        .active_document()
        .and_then(|d| d.path().map(ToOwned::to_owned));
    let Some(doc) = s.active_document_mut() else {
        return false;
    };
    doc.ensure_source_snapshot();
    let insert_offset = doc.edit.anchor.min(doc.edit.focus).min(doc.edit.text.len());
    match format::handle_source_smart_paste(&mut doc.edit, content, doc_path.as_deref()) {
        SmartPasteOutcome::NotHandled => false,
        SmartPasteOutcome::Applied => {
            doc.commit_source_snapshot_with_coalesce_and_tx(false, tx);
            s.errors.clear_for_clipboard_image(tab_id);
            true
        }
        SmartPasteOutcome::DeferredImageSave { image, doc_path } => {
            s.enqueue_pasted_image_save(
                crate::app::PendingImageSave {
                    tab_id,
                    target: crate::app::ImageSaveTarget::Source,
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

#[cfg(test)]
pub(crate) fn slice_inline_marks_cursor_bench(
    text: &str,
    marks: &[rune::MarkRange],
    font_style: TextStyle,
    rich_style: RichStyle,
) -> (usize, usize) {
    let mut cursor = InlineMarkCursor::new(marks);
    let mut total_spans = 0usize;
    let mut total_strikes = 0usize;
    let bytes = text.as_bytes();
    let mut chunk_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b' ' {
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            let (marks, active) = cursor.advance_to(chunk_start, i);
            if !active.is_empty() {
                let (spans, strikes) = build_inline_segment_spans(
                    chunk_start,
                    i,
                    marks,
                    active,
                    font_style,
                    rich_style,
                );
                total_spans += spans.len();
                total_strikes += strikes.len();
            }
            chunk_start = i;
        } else {
            i += 1;
        }
    }
    if chunk_start < text.len() {
        let (marks, active) = cursor.advance_to(chunk_start, text.len());
        if !active.is_empty() {
            let (spans, strikes) = build_inline_segment_spans(
                chunk_start,
                text.len(),
                marks,
                active,
                font_style,
                rich_style,
            );
            total_spans += spans.len();
            total_strikes += strikes.len();
        }
    }
    (total_spans, total_strikes)
}

#[cfg(test)]
mod inline_flow_tests {
    use super::*;

    #[test]
    fn inline_mark_cursor_matches_rich_display_specs_across_overlapping_marks() {
        let mut text = String::new();
        let mut word_ranges = Vec::new();
        for w in 0..120 {
            let start = text.len();
            text.push_str(&format!("word{w}"));
            if w + 1 < 120 {
                text.push(' ');
            }
            word_ranges.push((start, text.len()));
        }

        // Build overlapping marks across all supported mark kinds in unsorted order.
        let mut marks = Vec::new();
        for i in 0..40 {
            let s = word_ranges[i * 2].0;
            let e = word_ranges[(i * 2 + 5).min(word_ranges.len() - 1)].1;
            let mark = match i % 5 {
                0 => rune::Mark::Bold,
                1 => rune::Mark::Italic,
                2 => rune::Mark::Strike,
                3 => rune::Mark::Code,
                _ => rune::Mark::Link(format!("https://example.com/{i}")),
            };
            marks.push(rune::MarkRange::new(s..e, mark));
        }
        // Reverse so unsorted-input handling is also exercised.
        marks.reverse();

        let font_style = TextStyle::new(15.0, 400.0);
        let rich_style = RichStyle::default();

        let mut cursor = InlineMarkCursor::new(&marks);
        for &(start, end) in &word_ranges {
            let seg = &text[start..end];
            let (marks_slice, active) = cursor.advance_to(start, end);
            let (actual_spans, actual_strikes) =
                build_inline_segment_spans(start, end, marks_slice, active, font_style, rich_style);

            // Compare against baseline filter + new_rich_edit + rich_display_specs.
            let local_marks: Vec<rune::MarkRange> = marks
                .iter()
                .filter_map(|m| {
                    let s = m.start.max(start);
                    let e = m.end.min(end);
                    (s < e).then(|| rune::MarkRange::new((s - start)..(e - start), m.mark.clone()))
                })
                .collect();
            let (expected_spans, expected_strikes) = if local_marks.is_empty() {
                (Vec::new(), Vec::new())
            } else {
                let sub_edit = crate::rich_md::new_rich_edit(seg.to_owned(), local_marks);
                let (sp, st, _, _) = sub_edit.rich_display_specs(font_style, rich_style);
                (
                    sp,
                    st.into_iter()
                        .map(|(s, e, clr)| (s as usize, e as usize, clr))
                        .collect(),
                )
            };

            assert_eq!(
                actual_spans.len(),
                expected_spans.len(),
                "word {start}..{end}"
            );
            assert_eq!(actual_strikes, expected_strikes, "strikes {start}..{end}");
        }
        assert!(cursor.next_pos <= marks.len());
    }
}

#[cfg(test)]
mod wikilink_autocomplete_key_tests {
    use super::*;
    use crate::wikilink::WorkspaceNote;
    use rune::Mods;
    use std::path::PathBuf;

    fn make_note(stem: &str) -> WorkspaceNote {
        let rel = format!("{stem}.md");
        let path = PathBuf::from("/virtual/ws").join(&rel);
        let stem_lower = stem.to_lowercase();
        let relative_path_lower = rel.to_lowercase();
        WorkspaceNote {
            path: path.clone(),
            canonical_path: path,
            relative_path: rel,
            stem: stem.to_owned(),
            relative_stem: stem.to_owned(),
            stem_lower: stem_lower.clone(),
            relative_stem_lower: stem_lower,
            relative_path_lower,
        }
    }

    fn key_event(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn setup_rich_state(block_text: &str, notes: &[&str]) -> (State, u64) {
        let mut state = State::default();
        let doc_path = PathBuf::from("/virtual/ws/Index.md");
        let mut doc = OpenDocument::file_with_canonical_path(
            "Seed\n".to_owned(),
            doc_path.clone(),
            Some(doc_path),
            1.0,
        );
        doc.mode = DocumentMode::Preview;
        let block_id = doc.blocks.id_at(0).expect("first block");
        doc.focus_rich_block(block_id, None);
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(block_id) {
            edit.text = block_text.to_owned();
            let len = edit.text.len();
            edit.set_caret(len);
            edit.focused = true;
        }
        state.tabs = vec![Tab::document(1, doc)];
        state.active = 0;
        state.folder_tree.root = Some(PathBuf::from("/virtual/ws"));
        state.folder_tree.link_index.notes = notes.iter().map(|s| make_note(s)).collect();
        state.folder_tree.link_index.rebuild_stem_counts();
        (state, block_id)
    }

    fn setup_source_state(source_text: &str, notes: &[&str]) -> State {
        let mut state = State::default();
        let doc_path = PathBuf::from("/virtual/ws/Index.md");
        let mut doc = OpenDocument::file_with_canonical_path(
            source_text.to_owned(),
            doc_path.clone(),
            Some(doc_path),
            1.0,
        );
        doc.mode = DocumentMode::Source;
        doc.edit.text = source_text.to_owned();
        let len = doc.edit.text.len();
        doc.edit.set_caret(len);
        doc.edit.focused = true;
        state.tabs = vec![Tab::document(1, doc)];
        state.active = 0;
        state.folder_tree.root = Some(PathBuf::from("/virtual/ws"));
        state.folder_tree.link_index.notes = notes.iter().map(|s| make_note(s)).collect();
        state.folder_tree.link_index.rebuild_stem_counts();
        state
    }

    #[test]
    fn escape_modifier_rules_differ_between_rich_and_source_modes() {
        let shift_escape = key_event(
            Key::Escape,
            Mods {
                shift: true,
                ..Mods::default()
            },
        );
        let plain_escape = key_event(Key::Escape, Mods::default());

        // Rich mode: modified Escape still dismisses wikilink autocomplete.
        let (mut rich_state, block_id) = setup_rich_state("See [[Al", &["Alpha"]);
        let mut tx = Tx::default();
        assert!(handle_rich_input_key(
            &mut rich_state,
            block_id,
            &shift_escape,
            &mut tx
        ));
        assert_eq!(
            rich_state.active_document().unwrap().wikilink_dismissed,
            Some((Some(block_id), 4))
        );

        // Source mode: modified Escape falls through without dismissing or blurring source editor.
        let mut source_state = setup_source_state("Ref [[Al", &["Alpha"]);
        assert!(!handle_source_input_key(
            &mut source_state,
            &shift_escape,
            &mut tx
        ));
        assert_eq!(
            source_state.active_document().unwrap().wikilink_dismissed,
            None
        );
        assert!(source_state.active_document().unwrap().edit.focused);

        // Source mode: unmodified Escape dismisses wikilink autocomplete even with zero candidates.
        let mut empty_source_state = setup_source_state("Ref [[NoMatch", &["Alpha"]);
        assert!(handle_source_input_key(
            &mut empty_source_state,
            &plain_escape,
            &mut tx
        ));
        assert_eq!(
            empty_source_state
                .active_document()
                .unwrap()
                .wikilink_dismissed,
            Some((None, 4))
        );
        assert!(empty_source_state.active_document().unwrap().edit.focused);
    }

    #[test]
    fn up_and_down_wrap_around_in_rich_and_source_modes() {
        let down = key_event(Key::Down, Mods::default());
        let up = key_event(Key::Up, Mods::default());
        let mut tx = Tx::default();

        // Rich mode wraparound across 3 candidates.
        let (mut rich_state, block_id) = setup_rich_state("See [[", &["Alpha", "Beta", "Gamma"]);
        assert!(handle_rich_input_key(
            &mut rich_state,
            block_id,
            &up,
            &mut tx
        ));
        assert_eq!(rich_state.active_document().unwrap().wikilink_selected, 2);
        assert!(handle_rich_input_key(
            &mut rich_state,
            block_id,
            &down,
            &mut tx
        ));
        assert_eq!(rich_state.active_document().unwrap().wikilink_selected, 0);
        assert!(handle_rich_input_key(
            &mut rich_state,
            block_id,
            &down,
            &mut tx
        ));
        assert_eq!(rich_state.active_document().unwrap().wikilink_selected, 1);

        // Source mode wraparound across 2 candidates.
        let mut source_state = setup_source_state("Ref [[", &["Alpha", "Beta"]);
        assert!(handle_source_input_key(&mut source_state, &up, &mut tx));
        assert_eq!(source_state.active_document().unwrap().wikilink_selected, 1);
        assert!(handle_source_input_key(&mut source_state, &down, &mut tx));
        assert_eq!(source_state.active_document().unwrap().wikilink_selected, 0);
    }

    #[test]
    fn tab_and_enter_completion_respect_mode_modifiers_and_clamping() {
        let tab = key_event(Key::Tab, Mods::default());
        let enter = key_event(Key::Enter, Mods::default());
        let ctrl_tab = key_event(
            Key::Tab,
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        );
        let mut tx = Tx::default();

        // Rich mode: Enter is not handled by handle_rich_input_key; Tab completes with clamped index.
        let (mut rich_state, block_id) = setup_rich_state("See [[", &["Alpha", "Beta"]);
        rich_state.active_document_mut().unwrap().wikilink_selected = 99;
        assert!(!handle_rich_input_key(
            &mut rich_state,
            block_id,
            &enter,
            &mut tx
        ));
        assert!(!handle_rich_input_key(
            &mut rich_state,
            block_id,
            &ctrl_tab,
            &mut tx
        ));
        assert!(handle_rich_input_key(
            &mut rich_state,
            block_id,
            &tab,
            &mut tx
        ));
        assert_eq!(
            rich_state.active_document().unwrap().markdown_text().trim(),
            "See [[Beta]]"
        );

        // Source mode: Enter completes selected candidate.
        let mut source_enter = setup_source_state("Ref [[", &["Alpha", "Beta"]);
        source_enter
            .active_document_mut()
            .unwrap()
            .wikilink_selected = 1;
        assert!(handle_source_input_key(&mut source_enter, &enter, &mut tx));
        assert_eq!(
            source_enter.active_document().unwrap().edit.text,
            "Ref [[Beta]]"
        );

        // Source mode: Tab completes selected candidate; Ctrl+Tab does not complete.
        let mut source_tab = setup_source_state("Ref [[", &["Alpha", "Beta"]);
        assert!(!handle_source_input_key(
            &mut source_tab,
            &ctrl_tab,
            &mut tx
        ));
        assert_eq!(source_tab.active_document().unwrap().edit.text, "Ref [[");
        assert!(handle_source_input_key(&mut source_tab, &tab, &mut tx));
        assert_eq!(
            source_tab.active_document().unwrap().edit.text,
            "Ref [[Alpha]]"
        );
    }

    #[test]
    fn rich_submit_completes_or_falls_back_when_candidates_are_empty() {
        let mut tx = Tx::default();

        // Non-empty candidates: rich submit completes wikilink and keeps a single block.
        let (mut rich_complete, block_id) = setup_rich_state("See [[", &["Alpha", "Beta"]);
        rich_complete
            .active_document_mut()
            .unwrap()
            .wikilink_selected = 5;
        handle_rich_submit(&mut rich_complete, block_id, &mut tx);
        let doc = rich_complete.active_document().unwrap();
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.markdown_text().trim(), "See [[Beta]]");

        // Empty candidates: rich submit falls through to normal paragraph split.
        let (mut rich_fallback, fallback_block_id) = setup_rich_state("See [[NoMatch", &["Alpha"]);
        handle_rich_submit(&mut rich_fallback, fallback_block_id, &mut tx);
        let fallback_doc = rich_fallback.active_document().unwrap();
        assert_eq!(fallback_doc.blocks.len(), 2);
        assert!(fallback_doc.markdown_text().contains("See [[NoMatch"));
    }

    #[test]
    fn non_navigation_keys_and_escape_skip_candidate_filtering() {
        let mut tx = Tx::default();
        let ctrl_tab = key_event(
            Key::Tab,
            Mods {
                ctrl: true,
                ..Mods::default()
            },
        );
        let shift_escape = key_event(
            Key::Escape,
            Mods {
                shift: true,
                ..Mods::default()
            },
        );

        // Rich mode: regular typing, arrows, Enter, Ctrl+Tab, and Escape do not scan candidates.
        let (mut rich_state, block_id) = setup_rich_state("See [[Al", &["Alpha", "Beta"]);
        for ev in [
            key_event(Key::Text("p".to_owned()), Mods::default()),
            key_event(Key::Backspace, Mods::default()),
            key_event(Key::Left, Mods::default()),
            key_event(Key::Right, Mods::default()),
            key_event(Key::Enter, Mods::default()),
            ctrl_tab.clone(),
        ] {
            assert!(!handle_wikilink_autocomplete_key(
                &mut rich_state,
                Some(block_id),
                &ev,
                false,
                false,
                &mut tx,
            ));
        }
        assert_eq!(
            rich_state.folder_tree.link_index.candidate_cache_misses(),
            0
        );
        assert!(handle_rich_input_key(
            &mut rich_state,
            block_id,
            &key_event(Key::Escape, Mods::default()),
            &mut tx,
        ));
        assert_eq!(
            rich_state.folder_tree.link_index.candidate_cache_misses(),
            0,
            "Escape dismissal must not trigger candidate filtering"
        );

        // Source mode: regular typing, Shift+Escape, Ctrl+Tab, and Escape do not scan candidates.
        let mut source_state = setup_source_state("Ref [[Al", &["Alpha", "Beta"]);
        for ev in [
            key_event(Key::Text("p".to_owned()), Mods::default()),
            key_event(Key::Backspace, Mods::default()),
            key_event(Key::Left, Mods::default()),
            shift_escape,
            ctrl_tab,
        ] {
            assert!(!handle_wikilink_autocomplete_key(
                &mut source_state,
                None,
                &ev,
                true,
                true,
                &mut tx,
            ));
        }
        assert_eq!(
            source_state.folder_tree.link_index.candidate_cache_misses(),
            0
        );
        assert!(handle_source_input_key(
            &mut source_state,
            &key_event(Key::Escape, Mods::default()),
            &mut tx,
        ));
        assert_eq!(
            source_state.folder_tree.link_index.candidate_cache_misses(),
            0,
            "Source Escape dismissal must not trigger candidate filtering"
        );
    }

    #[test]
    fn navigation_and_rich_submit_reuse_cached_candidates() {
        let mut tx = Tx::default();
        let (mut state, block_id) = setup_rich_state("See [[", &["Alpha", "Beta", "Gamma"]);

        assert!(crate::wikilink::active_wikilink_popup(&state).is_some());
        assert_eq!(state.folder_tree.link_index.candidate_cache_misses(), 1);

        assert!(handle_rich_input_key(
            &mut state,
            block_id,
            &key_event(Key::Down, Mods::default()),
            &mut tx,
        ));
        assert!(handle_rich_input_key(
            &mut state,
            block_id,
            &key_event(Key::Up, Mods::default()),
            &mut tx,
        ));
        handle_rich_submit(&mut state, block_id, &mut tx);
        assert_eq!(
            state.folder_tree.link_index.candidate_cache_misses(),
            1,
            "navigation and submit should reuse cached candidates for unchanged query/rev"
        );
        assert_eq!(
            state.active_document().unwrap().markdown_text().trim(),
            "See [[Alpha]]"
        );
    }

    fn find_a11y_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if node.get("key").and_then(|v| v.as_str()) == Some(key) {
            return Some(node);
        }
        node.get("children")
            .and_then(|v| v.as_array())
            .and_then(|children| children.iter().find_map(|c| find_a11y_node(c, key)))
    }

    fn a11y_states(node: &serde_json::Value) -> Vec<&str> {
        node.get("states")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn alert_headers_and_inline_toc_preserve_min_target_size_across_text_scales() {
        let md = "[TOC]\n\n# Alpha\n\n## Beta\n\n> [!NOTE]\n> Alert body.\n";
        for (app_scale, system_scale, expected_effective) in [
            (1.0_f32, 1.0_f32, 1.0_f32),
            (0.75, 1.0, 0.75),
            (0.75, 0.5, 0.5),
        ] {
            let mut rt = rune::Runtime::new(
                State::default(),
                crate::ui::view,
                (1280.0, 820.0),
                rune::Env {
                    system_dark: false,
                    scale: 1.0,
                },
            );
            rt.set_system_text_scale(system_scale);
            rt.update(|s, _| {
                s.appearance.language = Language::En;
                s.appearance.text_scale = app_scale;
                let mut doc = OpenDocument::file(md.to_owned(), std::path::PathBuf::from("a.md"));
                doc.switch_to_preview();
                doc.clear_editor_focus();
                s.tabs = vec![Tab::document(1, doc)];
                s.active = 0;
            });
            rt.frame(1.0 / 60.0);
            assert!(
                (rt.state.effective_text_scale() - expected_effective).abs() < 1e-4,
                "expected effective scale {expected_effective}, got {}",
                rt.state.effective_text_scale()
            );

            let (toc_id, alert_id) = {
                let doc = rt.state.active_document().expect("active doc");
                let toc_id = doc.blocks.id_at(0).expect("toc block");
                let alert_id = doc.blocks.id_at(3).expect("alert block");
                (toc_id, alert_id)
            };

            let keys = [
                format!("rich-toc-{toc_id}-item-0"),
                format!("rich-toc-{toc_id}-item-1"),
                format!("alert-header-{alert_id}"),
            ];
            for key in keys {
                let info = rt
                    .elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key.as_str()))
                    .unwrap_or_else(|| panic!("missing {key} at scale {expected_effective}"));
                assert!(
                    info.rect[3] >= crate::ui::MIN_TARGET_SIZE - 0.1
                        && info.rect[2] >= crate::ui::MIN_TARGET_SIZE - 0.1,
                    "{key} below 24px target size at scale {expected_effective}: {:?}",
                    info.rect
                );
            }
        }
    }

    #[test]
    fn alert_picker_and_folded_pill_emit_expected_aria_semantics() {
        let md = "# Section\n\nParagraph inside section.\n\n> [!NOTE]\n> Alert body.\n";
        let mut rt = rune::Runtime::new(
            State::default(),
            crate::ui::view,
            (1280.0, 820.0),
            rune::Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            let mut doc = OpenDocument::file(md.to_owned(), std::path::PathBuf::from("a.md"));
            doc.switch_to_preview();
            doc.clear_editor_focus();
            s.tabs = vec![Tab::document(1, doc)];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);

        let (heading_id, alert_id) = {
            let doc = rt.state.active_document().expect("active doc");
            let heading_id = doc.blocks.id_at(0).expect("heading id");
            let alert_id = doc.blocks.id_at(2).expect("alert block");
            (heading_id, alert_id)
        };

        // 1. Alert header exposes collapsed and hasPopup="menu" when closed.
        let header_key = format!("alert-header-{alert_id}");
        let closed_tree = rt.accessibility_json();
        let header_closed = find_a11y_node(&closed_tree, &header_key).expect("alert header");
        assert_eq!(header_closed["role"], "button");
        assert_eq!(header_closed["hasPopup"], "menu");
        assert!(a11y_states(header_closed).contains(&"collapsed"));

        // 2. Opening the alert picker sets expanded and mounts alert-picker-menu with role="menu".
        rt.click(&header_key);
        rt.frame(1.0 / 60.0);
        let open_tree = rt.accessibility_json();
        let header_open = find_a11y_node(&open_tree, &header_key).expect("open alert header");
        assert!(a11y_states(header_open).contains(&"expanded"));
        assert_eq!(header_open["hasPopup"], "menu");
        assert_eq!(
            header_open["controls"],
            serde_json::json!(["alert-picker-menu"])
        );
        let menu = find_a11y_node(&open_tree, "alert-picker-menu").expect("alert-picker-menu");
        assert_eq!(menu["role"], "menu");
        assert_eq!(menu["name"], crate::i18n::EN.change_block_type);
        let note_item = find_a11y_node(&open_tree, "alert-picker-note").expect("note menu item");
        assert_eq!(note_item["role"], "menu-item-radio");
        assert!(a11y_states(note_item).contains(&"checked"));
        let quote_item = find_a11y_node(&open_tree, "alert-picker-quote").expect("quote menu item");
        assert_eq!(quote_item["role"], "menu-item");
        assert!(!a11y_states(quote_item).contains(&"checked"));

        // 3. Folding the heading exposes block-folded-pill-* with collapsed (expanded=false).
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.alert_picker = None;
                doc.toggle_fold_block(heading_id);
            }
        });
        rt.frame(1.0 / 60.0);
        let folded_tree = rt.accessibility_json();
        let pill_key = format!("block-folded-pill-{heading_id}");
        let pill = find_a11y_node(&folded_tree, &pill_key).expect("block-folded-pill");
        assert_eq!(pill["role"], "button");
        assert!(
            a11y_states(pill).contains(&"collapsed"),
            "folded pill must expose collapsed state (expanded=false), got {pill}"
        );
    }
}
