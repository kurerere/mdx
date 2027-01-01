use crate::app::*;
use crate::blocks::{self, FenceKind};
use crate::code_lang::code_lang_trigger;
use crate::document::*;
use crate::find_replace::highlights_for_ranges;
use crate::i18n::{Language, expand_lines, strings};
use crate::mermaid;
use crate::table::subtle_scrollbar_style;
use crate::ui::markdown_style_fluid_for_width;
use rune::{Color, Cursor, Drag, El, Key, TextEdit, TextStyle, Tx, col, el, memo, row};
use rune_kit::{Button, ButtonVariant, CodeEditor, CodeView, ControlSize, Kit, Markdown};

#[cfg(test)]
std::thread_local! {
    static CODE_SOURCE_VIEW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DIFF_VIEW_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CODE_CARD_BUILD_NANOS: std::cell::Cell<u128> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_code_source_view_build_counter() {
    CODE_SOURCE_VIEW_BUILDS.with(|c| c.set(0));
    CODE_CARD_BUILD_NANOS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn code_source_view_build_count() -> usize {
    CODE_SOURCE_VIEW_BUILDS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_diff_view_build_counter() {
    DIFF_VIEW_BUILDS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn diff_view_build_count() -> usize {
    DIFF_VIEW_BUILDS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) fn code_card_build_duration() -> std::time::Duration {
    let nanos = CODE_CARD_BUILD_NANOS.with(std::cell::Cell::get);
    std::time::Duration::from_nanos(nanos.min(u128::from(u64::MAX)) as u64)
}

#[derive(Clone, Copy)]
pub(crate) struct CodeFrameMeta {
    pub(crate) block_id: u64,
    pub(crate) index: usize,
    pub(crate) expanded: bool,
    pub(crate) copied: bool,
    pub(crate) picker_open: bool,
    pub(crate) is_mermaid: bool,
    pub(crate) lang: Language,
    pub(crate) full_lines: usize,
}

pub(crate) fn preview_code_slice(body: &str, max_lines: usize) -> &str {
    if max_lines == 0 {
        return "";
    }
    let mut seen = 0usize;
    for (idx, b) in body.bytes().enumerate() {
        if b == b'\n' {
            seen += 1;
            if seen == max_lines {
                return &body[..idx];
            }
        }
    }
    body
}

pub(crate) fn wrap_code_frame(
    card: El,
    language: Option<&str>,
    meta: CodeFrameMeta,
    k: &Kit,
) -> El {
    let CodeFrameMeta {
        block_id,
        index,
        expanded,
        copied,
        picker_open,
        is_mermaid,
        lang,
        full_lines,
    } = meta;
    let t = strings(lang);
    let lines = full_lines;
    let collapsible = !is_mermaid && lines > COLLAPSE_LINE_COUNT;

    let copy_label = if copied { t.copied } else { t.copy };
    let copy = crate::ui::block_copy_with_status(
        Button::new(copy_label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(document) = s.active_document_mut()
                    && let Some(edit) = find_code_block_mut(&mut document.blocks, block_id)
                {
                    tx.copy(&edit.text);
                    document.copied_block = Some(block_id);
                }
            })
            .build(k)
            .key(format!("copy-code-{index}")),
        format!("copy-code-status-{block_id}"),
        copied,
        t.copied,
    );

    let mut controls = row().center_y().gap(4.0);
    if is_mermaid {
        let edit_btn = Button::new(t.edit)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(doc) = s.active_document_mut() {
                    doc.selection = None;
                    doc.selection_drag = None;
                    doc.clear_editor_focus();
                    doc.active_code_block = Some(block_id);
                    doc.focused_block = Some(block_id);
                    if let Some(edit) = find_code_block_mut(&mut doc.blocks, block_id) {
                        edit.focused = true;
                    }
                    tx.focus(format!("code-editor-{block_id}/input"), false);
                }
            })
            .build(k)
            .key(format!("edit-code-{index}"));
        controls = controls.child(edit_btn);
    } else if collapsible {
        let toggle_label = if expanded {
            t.collapse.to_owned()
        } else {
            expand_lines(lang, lines)
        };
        controls = controls.child(crate::ui::accessible_disclosure_button(
            Button::new(toggle_label)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    if let Some(document) = s.active_document_mut() {
                        if let Some(at) =
                            document.expanded_code.iter().position(|id| *id == block_id)
                        {
                            document.expanded_code.remove(at);
                        } else {
                            document.expanded_code.push(block_id);
                        }
                    }
                })
                .build(k)
                .key(format!("expand-code-{index}")),
            expanded,
            None,
        ));
    }
    controls = controls.child(copy);

    let palette = crate::ui::block_card_palette(k);
    let header = crate::ui::block_card_header(
        code_lang_trigger(block_id, language, picker_open, lang, k),
        controls,
        true,
        k,
    );
    let body = if collapsible && !expanded {
        card.max_h(crate::ui::scaled_height(k, COLLAPSED_CODE_HEIGHT))
            .clip_soft(18.0)
    } else {
        card
    };
    let card_label = crate::i18n::code_block_card_label(lang, language, is_mermaid);
    let interactive_body = crate::ui::accessible_interactive_card(
        col()
            .key(format!("code-block-{block_id}"))
            .w_full()
            .cursor(if is_mermaid {
                Cursor::Pointer
            } else {
                Cursor::Text
            })
            .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                if let Some(doc) = s.active_document_mut() {
                    doc.atomic_drag_start(block_id, d, tx);
                } else {
                    tx.live_only();
                }
            })
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if tx.mods().shift {
                    return;
                }
                if let Some(doc) = s.active_document_mut() {
                    doc.selection = None;
                    doc.selection_drag = None;
                    doc.clear_editor_focus();
                    doc.active_code_block = Some(block_id);
                    doc.focused_block = Some(block_id);
                    if let Some(edit) = find_code_block_mut(&mut doc.blocks, block_id) {
                        edit.focused = true;
                    }
                    tx.focus(format!("code-editor-{block_id}/input"), false);
                }
            })
            .child(body),
        card_label,
        k,
    );

    col().w_full().child(
        col()
            .key(format!("code-frame-{index}"))
            .w_full()
            .fill(palette.fill)
            .border(0.5, palette.hairline)
            .radius(8.0)
            .clip_rounded(8.0)
            .child(header)
            .child(interactive_body),
    )
}

pub(crate) struct CodeCardSpec<'a> {
    pub(crate) tab_id: u64,
    pub(crate) reload_gen: u64,
    pub(crate) block_id: u64,
    pub(crate) block_rev: u64,
    pub(crate) fence: &'a FenceKind,
    pub(crate) language: Option<&'a str>,
    pub(crate) body: &'a str,
    pub(crate) code_index: usize,
    pub(crate) expanded: bool,
    pub(crate) copied: bool,
    pub(crate) picker_open: bool,
    pub(crate) find_sig: u64,
    pub(crate) find_ranges: &'a [(usize, usize, bool)],
    pub(crate) prose_width: crate::settings::ProseWidth,
    pub(crate) lang: Language,
    pub(crate) mermaid_worker: &'a mermaid::MermaidWorker,
    pub(crate) mermaid_rev: u64,
    pub(crate) wake_handle: Option<rune::AppHandle<State>>,
}

pub(crate) fn render_code_source_view(
    body: &str,
    language: Option<&str>,
    prose_width: crate::settings::ProseWidth,
    find_ranges: &[(usize, usize, bool)],
    k: &Kit,
) -> El {
    #[cfg(test)]
    CODE_SOURCE_VIEW_BUILDS.with(|c| c.set(c.get() + 1));
    let hls = highlights_for_ranges(find_ranges, body, k);
    let mut view = CodeView::new(body)
        .language_opt(language.map(str::to_owned))
        .style(TextStyle {
            size: k.text_size(13.0),
            line_height: k.text_size(20.0),
            ..k.ty.mono
        })
        .line_numbers(false)
        .wrap_anywhere(true)
        .wrap_width(prose_width.max_width())
        .plain()
        .padding(14.0, 12.0)
        .selectable(true);
    if !hls.is_empty() {
        view = view.text_highlights(hls);
    }
    view.build(k)
}

pub(crate) fn render_code_card(spec: CodeCardSpec<'_>, prose_w: f32, k: &Kit) -> El {
    #[cfg(test)]
    let build_start = std::time::Instant::now();
    let CodeCardSpec {
        tab_id,
        reload_gen,
        block_id,
        block_rev,
        fence,
        language,
        body,
        code_index,
        expanded,
        copied,
        picker_open,
        find_sig,
        find_ranges,
        prose_width,
        lang,
        mermaid_worker,
        mermaid_rev,
        wake_handle,
    } = spec;
    let is_mermaid = mermaid::is_mermaid_language(language);
    let full_lines = body.lines().count();
    let collapsible = !is_mermaid && full_lines > COLLAPSE_LINE_COUNT;
    let display_body = if collapsible && !expanded && full_lines > COLLAPSED_PREVIEW_LINES {
        preview_code_slice(body, COLLAPSED_PREVIEW_LINES)
    } else {
        body
    };
    let meta = CodeFrameMeta {
        block_id,
        index: code_index,
        expanded,
        copied,
        picker_open,
        is_mermaid,
        lang,
        full_lines,
    };
    let card = if is_mermaid {
        let card_content = if body.trim().is_empty() {
            row()
                .key(format!("mermaid-empty-{block_id}"))
                .w_full()
                .px(16.0)
                .py(18.0)
                .center()
                .child(
                    rune::text(strings(lang).mermaid_placeholder)
                        .font(k.ty.ui_compact)
                        .color(k.c.text_faint),
                )
        } else {
            let diagram_cap = prose_width.max_width().unwrap_or(prose_w);
            let max_diagram_w = (prose_w.min(diagram_cap) - 2.0).max(240.0);
            mermaid::render_mermaid_memo(
                format!("mermaid-card-{block_id}"),
                block_id,
                body,
                max_diagram_w,
                lang,
                k,
                (tab_id, reload_gen, block_rev),
                mermaid_worker,
                mermaid_rev,
                wake_handle,
                Some(|| render_code_source_view(body, language, prose_width, find_ranges, k)),
            )
        };
        wrap_code_frame(card_content, language, meta, k)
    } else if language.is_some_and(|l| l.eq_ignore_ascii_case("diff")) && find_ranges.is_empty() {
        let diff_view = memo(
            format!("diff-view-{tab_id}-{block_id}"),
            (
                reload_gen,
                block_rev,
                language,
                expanded,
                crate::settings::ThemePreset::from_kit(k),
                k.text_scale().to_bits(),
                prose_width,
            ),
            || {
                #[cfg(test)]
                DIFF_VIEW_BUILDS.with(|c| c.set(c.get() + 1));
                let diff_prose_w = prose_width.max_width().unwrap_or(prose_w);
                let style = markdown_style_fluid_for_width(k, diff_prose_w)
                    .prose_center(false)
                    .code_margin(0.0, 0.0);
                let raw = blocks::serialize_code_block(fence, display_body);
                Markdown::new(raw)
                    .selectable(true)
                    .scroll_wide(true)
                    .wrap_anywhere(true)
                    .style(style)
                    .code_frame(|card, _frame| {
                        card.fill(Color::TRANSPARENT)
                            .border(0.0, Color::TRANSPARENT)
                            .radius(0.0)
                    })
                    .build(k)
            },
        );
        wrap_code_frame(diff_view, language, meta, k)
    } else {
        let code_view = memo(
            format!("code-view-{tab_id}-{block_id}"),
            (
                reload_gen,
                block_rev,
                language,
                expanded,
                crate::settings::ThemePreset::from_kit(k),
                k.text_scale().to_bits(),
                prose_width,
                find_sig,
            ),
            || render_code_source_view(display_body, language, prose_width, find_ranges, k),
        );
        wrap_code_frame(code_view, language, meta, k)
    };
    #[cfg(test)]
    CODE_CARD_BUILD_NANOS.with(|c| c.set(c.get() + build_start.elapsed().as_nanos()));
    card
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_code_editor_card(
    tab_id: u64,
    reload_gen: u64,
    block_id: u64,
    mermaid_preview_rev: u64,
    language: Option<&str>,
    edit: &TextEdit,
    code_index: usize,
    prose_w: f32,
    prose_width: crate::settings::ProseWidth,
    k: &Kit,
    copied: bool,
    picker_open: bool,
    auto_pair_enabled: bool,
    lang: Language,
    mermaid_worker: &mermaid::MermaidWorker,
    mermaid_rev: u64,
    wake_handle: Option<rune::AppHandle<State>>,
) -> El {
    let t = strings(lang);
    let is_mermaid = mermaid::is_mermaid_language(language);
    let palette = crate::ui::block_card_palette(k);
    let fill = palette.fill;
    let hairline = palette.hairline;
    let copy_label = if copied { t.copied } else { t.copy };
    let copy_btn = crate::ui::block_copy_with_status(
        Button::new(copy_label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Some(document) = s.active_document_mut()
                    && let Some(edit) = find_code_block_mut(&mut document.blocks, block_id)
                {
                    tx.copy(&edit.text);
                    document.copied_block = Some(block_id);
                }
            })
            .build(k)
            .key(format!("copy-code-{code_index}")),
        format!("copy-code-status-{block_id}"),
        copied,
        t.copied,
    );
    let finish_btn = Button::new(t.done)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.clear_editor_focus();
            }
            crate::ui::exit_block_editor_focus(tx, format!("code-block-{block_id}"));
        })
        .build(k)
        .key("finish-code-edit");
    let header = crate::ui::block_card_header(
        code_lang_trigger(block_id, language, picker_open, lang, k),
        row().center_y().gap(4.0).child(finish_btn).child(copy_btn),
        true,
        k,
    );
    let lines = edit.text.split('\n').take(24).count().clamp(3, 24);
    let width_cap = prose_width.max_width().unwrap_or(prose_w);
    let editor_w = (prose_w.min(width_cap) - 1.0).max(120.0);
    let lang_key = format!("code-lang-{block_id}");
    let copy_key = format!("copy-code-{code_index}");
    let editor = CodeEditor::new(edit)
        .language_opt(language.map(str::to_owned))
        .style(TextStyle {
            size: k.text_size(13.0),
            line_height: k.text_size(20.0),
            ..k.ty.mono
        })
        .line_numbers(true)
        .wrap_anywhere(true)
        .auto_close_pairs(auto_pair_enabled)
        .width(Some(editor_w))
        .plain()
        .rows(lines)
        .max_height(460.0)
        .scroll_bar_styled(subtle_scrollbar_style(k))
        .label(t.edit_code_block)
        .on_edit(move |s: &mut State| {
            let doc = s
                .active_document_mut()
                .expect("code editor requires an open document");
            doc.ensure_edit_snapshot(block_id, None);
            find_code_block_mut(&mut doc.blocks, block_id).unwrap_or(&mut doc.fallback_edit)
        })
        .on_focus_change(move |s: &mut State, focused, tx| {
            if let Some(doc) = s.active_document_mut() {
                if focused {
                    doc.focused_block = Some(block_id);
                    doc.active_code_block = Some(block_id);
                    doc.active_frontmatter_block = None;
                    doc.flush_math_preview_debounce(None);
                    doc.active_math_block = None;
                    doc.block_menu = None;
                } else {
                    let keep_open = doc.code_lang_picker.is_some()
                        || tx.focused().is_some_and(|f| {
                            f == lang_key
                                || f == copy_key
                                || f == "finish-code-edit"
                                || f == "code-lang-search"
                                || f.starts_with("code-lang-item-")
                                || f == "find-input"
                                || f == "replace-input"
                        });
                    if !keep_open && doc.active_code_block == Some(block_id) {
                        doc.flush_mermaid_preview_debounce(Some(block_id));
                        doc.active_code_block = None;
                        if doc.focused_block == Some(block_id) {
                            doc.focused_block = None;
                        }
                        doc.blocks.clear_focus();
                        doc.bump_block_rev(block_id);
                    }
                }
            }
        })
        .on_change(move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.active_document_mut() {
                if is_mermaid {
                    let prev_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                    doc.schedule_mermaid_preview_debounce(block_id, prev_rev, tx);
                }
                doc.bump_block_rev(block_id);
                doc.refresh_single_block_metadata(block_id);
                doc.mark_block_modified(block_id);
                doc.commit_edit_snapshot(block_id, None, true);
            }
        })
        .on_submit(move |s: &mut State, tx: &mut Tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.clear_editor_focus();
            }
            crate::ui::exit_block_editor_focus(tx, format!("code-block-{block_id}"));
        })
        .on_key(move |s: &mut State, ev, tx| {
            if ev.key == Key::Escape {
                if let Some(doc) = s.active_document_mut() {
                    if doc.code_lang_picker.is_some() {
                        doc.code_lang_picker = None;
                        return true;
                    }
                    doc.clear_editor_focus();
                }
                crate::ui::exit_block_editor_focus(tx, format!("code-block-{block_id}"));
                return true;
            }
            let Some(doc) = s.active_document_mut() else {
                return false;
            };
            let Some(idx) = doc.blocks.position_by_id(block_id) else {
                return false;
            };
            if ev.key == Key::Backspace
                && !ev.mods.ctrl
                && !ev.mods.cmd
                && !ev.mods.alt
                && !ev.mods.shift
            {
                let empty_at_start = doc
                    .blocks
                    .with_block(idx, doc.focused_block, |b| match b {
                        crate::rich_md::EditorBlock::Code { edit, .. } => {
                            edit.text.is_empty() && edit.anchor == 0 && edit.focus == 0
                        }
                        _ => false,
                    })
                    .unwrap_or(false);
                if empty_at_start {
                    let tok = doc.begin_splice_history(idx, idx + 1);
                    let para_id = doc.alloc_block_id();
                    let mut para_edit = crate::rich_md::new_rich_edit("", Vec::new());
                    para_edit.focused = true;
                    doc.blocks.replace_block(
                        idx,
                        crate::rich_md::EditorBlock::Rich {
                            id: para_id,
                            kind: crate::rich_md::RichBlockKind::Paragraph,
                            edit: para_edit,
                        },
                    );
                    doc.active_code_block = None;
                    doc.focused_block = Some(para_id);
                    doc.clear_layout_caches();
                    doc.refresh_block_metadata();
                    doc.mark_blocks_modified();
                    doc.finish_splice_history(tok, idx + 1);
                    tx.focus(format!("rich-block-{para_id}"), false);
                    return true;
                }
            }
            if !ev.mods.shift
                && !ev.mods.ctrl
                && !ev.mods.cmd
                && !ev.mods.alt
                && matches!(ev.key, Key::Up | Key::Down)
            {
                let at_edge = doc
                    .blocks
                    .with_block(idx, doc.focused_block, |b| match b {
                        crate::rich_md::EditorBlock::Code { edit, .. } => {
                            if edit.anchor != edit.focus {
                                return false;
                            }
                            let caret = edit
                                .text
                                .floor_char_boundary(edit.focus.min(edit.text.len()));
                            match ev.key {
                                Key::Up => !edit.text[..caret].contains('\n'),
                                Key::Down => !edit.text[caret..].contains('\n'),
                                _ => false,
                            }
                        }
                        _ => false,
                    })
                    .unwrap_or(false);
                if at_edge {
                    if ev.key == Key::Up
                        && let Some(prev_idx) = doc.prev_visible_editable_before(idx)
                        && doc.focus_editable_block(prev_idx, true, tx)
                    {
                        return true;
                    }
                    if ev.key == Key::Down
                        && let Some(next_idx) = doc.next_visible_editable_after(idx)
                        && doc.focus_editable_block(next_idx, false, tx)
                    {
                        return true;
                    }
                }
            }
            false
        })
        .build(k)
        .key(format!("code-editor-{block_id}"));

    let mut card = col()
        .key(format!("code-block-{block_id}"))
        .w_full()
        .self_center()
        .fill(fill)
        .border(0.5, hairline)
        .radius(8.0)
        .clip_rounded(8.0)
        .child(header)
        .child(editor);
    if let Some(max_w) = prose_width.max_width() {
        card = card.max_w(max_w);
    }

    if is_mermaid && !edit.text.trim().is_empty() {
        let max_diagram_w = (prose_w.min(width_cap) - 2.0).max(240.0);
        let live_preview = mermaid::render_mermaid_memo(
            format!("mermaid-live-preview-{block_id}"),
            block_id,
            &edit.text,
            max_diagram_w,
            lang,
            k,
            (tab_id, reload_gen, mermaid_preview_rev),
            mermaid_worker,
            mermaid_rev,
            wake_handle,
            None::<fn() -> El>,
        );
        card = card
            .child(el().w_full().h(0.5).fill(hairline))
            .child(live_preview);
    }

    card
}
