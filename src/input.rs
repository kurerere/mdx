use crate::app::*;
use crate::document::*;
use crate::folder_tree::SidebarMode;
use crate::format::{self};
use crate::palette::CommandPaletteMode;
use crate::rich_md::{EditorBlock, RichBlockKind, split_rich_edit};
use crate::selection;
use crate::settings::ShortcutRecordingError;
use crate::shortcuts::{ShortcutAction, chord_from_event};
use rune::{Chord, Key, KeyEvent, Tx};

pub(crate) fn is_shortcut_action_available(s: &State, action: ShortcutAction) -> bool {
    match action {
        ShortcutAction::Find
        | ShortcutAction::Replace
        | ShortcutAction::Save
        | ShortcutAction::SaveAs
        | ShortcutAction::ExportHtml
        | ShortcutAction::ExportPdf
        | ShortcutAction::Print
        | ShortcutAction::CopyAsHtml
        | ShortcutAction::CopyAsMarkdown
        | ShortcutAction::ToggleMode
        | ShortcutAction::ToggleOutline => s.active_document().is_some(),
        ShortcutAction::ToggleSplit => s.active_document().is_some() && !s.has_secondary_pane(),
        ShortcutAction::OpenToSide => true,
        ShortcutAction::SwapSplitPanes
        | ShortcutAction::FocusOtherPane
        | ShortcutAction::CloseSecondaryPane => s.has_secondary_pane(),
        ShortcutAction::Reload => s.active_document().is_some_and(|d| d.path().is_some()),
        ShortcutAction::ToggleFold | ShortcutAction::FoldAll | ShortcutAction::UnfoldAll => {
            s.active_document().is_some_and(|d| d.mode.shows_preview())
        }
        ShortcutAction::FindNext | ShortcutAction::FindPrev => s
            .active_document()
            .is_some_and(OpenDocument::find_replace_open),
        ShortcutAction::QuickSwitcher
        | ShortcutAction::CommandPalette
        | ShortcutAction::FindInFolder
        | ShortcutAction::OpenFile
        | ShortcutAction::OpenFolder
        | ShortcutAction::NewDocument
        | ShortcutAction::NewTab
        | ShortcutAction::CloseTab
        | ShortcutAction::ToggleSidebar
        | ShortcutAction::ToggleFocusMode
        | ShortcutAction::ToggleTypewriterMode
        | ShortcutAction::ZoomIn
        | ShortcutAction::ZoomOut
        | ShortcutAction::ZoomReset
        | ShortcutAction::OpenSettings => true,
    }
}

pub(crate) fn dispatch_shortcut_action(s: &mut State, action: ShortcutAction, tx: &mut Tx) -> bool {
    match action {
        ShortcutAction::QuickSwitcher => {
            s.open_command_palette(CommandPaletteMode::Files, tx);
            true
        }
        ShortcutAction::CommandPalette => {
            s.open_command_palette(CommandPaletteMode::Commands, tx);
            true
        }
        ShortcutAction::OpenSettings => {
            s.tab_context_menu = None;
            s.spellcheck_menu = None;
            s.file_tree_context_menu = None;
            if s.settings.is_some() {
                s.close_settings(tx);
            } else {
                s.open_settings();
            }
            true
        }
        ShortcutAction::Find => {
            if s.active_document().is_some() {
                s.open_find_replace(false, None, tx);
                true
            } else {
                false
            }
        }
        ShortcutAction::FindInFolder => {
            s.open_workspace_search(tx);
            true
        }
        ShortcutAction::Replace => {
            if s.active_document().is_some() {
                s.open_find_replace(true, None, tx);
                true
            } else {
                false
            }
        }
        ShortcutAction::Reload => request_reload_active_document(s, tx),
        ShortcutAction::FindNext => {
            if s.active_document()
                .is_some_and(OpenDocument::find_replace_open)
            {
                if let Some(doc) = s.active_document_mut() {
                    doc.find_next(tx);
                }
                true
            } else {
                false
            }
        }
        ShortcutAction::FindPrev => {
            if s.active_document()
                .is_some_and(OpenDocument::find_replace_open)
            {
                if let Some(doc) = s.active_document_mut() {
                    doc.find_prev(tx);
                }
                true
            } else {
                false
            }
        }
        ShortcutAction::SaveAs => {
            if s.active_document().is_some() {
                request_save_as(s, tx);
                true
            } else {
                false
            }
        }
        ShortcutAction::ExportHtml => {
            if s.active_document().is_some() {
                let tab_id = s.active_tab().id;
                if !s.is_tab_exporting(tab_id, crate::export::ExportFormat::Html) {
                    request_export_active_document(s, crate::export::ExportFormat::Html, tx);
                }
                true
            } else {
                false
            }
        }
        ShortcutAction::ExportPdf => {
            if s.active_document().is_some() {
                let tab_id = s.active_tab().id;
                if !s.is_tab_exporting(tab_id, crate::export::ExportFormat::Pdf) {
                    request_export_active_document(s, crate::export::ExportFormat::Pdf, tx);
                }
                true
            } else {
                false
            }
        }
        ShortcutAction::Print => {
            if s.active_document().is_some() {
                request_print_active_document(s)
            } else {
                false
            }
        }
        ShortcutAction::CopyAsHtml => {
            if s.active_document().is_some() {
                copy_active_as_html(s, tx)
            } else {
                false
            }
        }
        ShortcutAction::CopyAsMarkdown => {
            if s.active_document().is_some() {
                copy_active_as_markdown(s, tx)
            } else {
                false
            }
        }
        ShortcutAction::Save => {
            if s.active_document().is_some() {
                save_active_document(s, tx);
                true
            } else {
                false
            }
        }
        ShortcutAction::OpenFile => {
            request_open_file(s, tx);
            true
        }
        ShortcutAction::OpenFolder => {
            request_open_folder(s, tx);
            true
        }
        ShortcutAction::NewDocument => {
            open_blank_document(s);
            true
        }
        ShortcutAction::NewTab => {
            s.new_empty_tab();
            true
        }
        ShortcutAction::CloseTab => s.request_close_active_tab(tx),
        ShortcutAction::ToggleMode => {
            if s.active_document().is_some() {
                toggle_document_mode(s, tx);
                true
            } else {
                false
            }
        }
        ShortcutAction::ToggleSplit => {
            if !s.has_secondary_pane() && s.active_document().is_some() {
                toggle_split_mode(s, tx);
                true
            } else {
                false
            }
        }
        ShortcutAction::OpenToSide => s.open_to_side(),
        ShortcutAction::SwapSplitPanes => s.swap_split_panes(),
        ShortcutAction::FocusOtherPane => s.focus_other_pane(),
        ShortcutAction::CloseSecondaryPane => s.close_secondary_pane(),
        ShortcutAction::ToggleSidebar => {
            s.toggle_sidebar();
            true
        }
        ShortcutAction::ToggleOutline => {
            if s.active_document().is_some() {
                toggle_outline(s);
                true
            } else {
                false
            }
        }
        ShortcutAction::ToggleFocusMode => {
            s.toggle_focus_mode();
            true
        }
        ShortcutAction::ToggleTypewriterMode => {
            s.toggle_typewriter_mode(tx);
            true
        }
        ShortcutAction::ToggleFold => {
            if let Some(doc) = s.active_document_mut()
                && doc.mode.shows_preview()
            {
                doc.toggle_fold_active();
                true
            } else {
                false
            }
        }
        ShortcutAction::FoldAll => {
            if let Some(doc) = s.active_document_mut()
                && doc.mode.shows_preview()
            {
                doc.fold_all();
                true
            } else {
                false
            }
        }
        ShortcutAction::UnfoldAll => {
            if let Some(doc) = s.active_document_mut()
                && doc.mode.shows_preview()
            {
                doc.unfold_all();
                true
            } else {
                false
            }
        }
        ShortcutAction::ZoomIn => {
            s.zoom_in();
            true
        }
        ShortcutAction::ZoomOut => {
            s.zoom_out();
            true
        }
        ShortcutAction::ZoomReset => {
            s.zoom_reset();
            true
        }
    }
}

fn is_inline_link_editor_focused(s: &State, tx: &Tx) -> bool {
    let Some(doc) = s.active_document() else {
        return false;
    };
    if doc.find_replace_input_focused()
        || doc.link_popover.is_some()
        || doc.code_lang_picker.is_some()
        || doc.alert_picker.is_some()
    {
        return true;
    }
    if let Some(focused) = tx.focused()
        && (focused == "source-editor"
            || focused.starts_with("rich-block-")
            || (focused.starts_with("table-") && focused.contains("-cell-"))
            || focused.ends_with("/input"))
    {
        return true;
    }
    false
}

pub(crate) fn toggle_document_mode(s: &mut State, tx: &mut Tx) {
    s.outline_drag = None;
    s.split_drag = None;
    s.reset_outline_minimap_state();
    if let Some(document) = s.active_document_mut() {
        match document.mode {
            DocumentMode::Preview => document.switch_to_source_with_tx(tx),
            DocumentMode::Source | DocumentMode::Split => document.switch_to_preview_with_tx(tx),
        }
        s.mark_session_manifest_dirty();
    }
}

pub(crate) fn toggle_split_mode(s: &mut State, tx: &mut Tx) {
    s.outline_drag = None;
    s.split_drag = None;
    s.reset_outline_minimap_state();
    if let Some(document) = s.active_document_mut() {
        match document.mode {
            DocumentMode::Split => document.switch_to_preview_with_tx(tx),
            DocumentMode::Preview | DocumentMode::Source => document.switch_to_split_with_tx(tx),
        }
        s.mark_session_manifest_dirty();
    }
}

pub(crate) fn toggle_outline(s: &mut State) {
    s.outline_drag = None;
    s.split_drag = None;
    s.reset_outline_minimap_state();
    if s.active_document().is_none() {
        return;
    }
    if s.sidebar_open && s.sidebar_mode == SidebarMode::Outline {
        s.sidebar_open = false;
    } else {
        s.sidebar_mode = SidebarMode::Outline;
        s.sidebar_open = true;
        if let Some(document) = s.active_document_mut()
            && document.mode.uses_source_buffer()
        {
            document.refresh_source_headings_if_dirty();
        }
    }
}

pub(crate) fn handle_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.updater.has_open_dialog()
        || s.unsaved_confirm.is_some()
        || s.file_delete_confirm.is_some()
        || s.save_conflict.is_some()
        || s.recovery_prompt.is_some()
    {
        return false;
    }

    if let Some(action) = s.settings.as_ref().and_then(|d| d.recording_shortcut) {
        if matches!(ev.key, Key::Modifier { .. }) {
            return true;
        }
        if ev.key == Key::Tab && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.logo {
            if let Some(dialog) = &mut s.settings {
                dialog.recording_shortcut = None;
                dialog.shortcut_error = None;
            }
            return false;
        }
        if ev.key == Key::Escape
            && !ev.mods.cmd
            && !ev.mods.ctrl
            && !ev.mods.alt
            && !ev.mods.shift
            && !ev.mods.logo
        {
            if let Some(dialog) = &mut s.settings {
                dialog.recording_shortcut = None;
                dialog.shortcut_error = None;
            }
            return true;
        }
        if matches!(ev.key, Key::Backspace | Key::Delete)
            && !ev.mods.cmd
            && !ev.mods.ctrl
            && !ev.mods.alt
            && !ev.mods.shift
            && !ev.mods.logo
        {
            s.shortcuts.set(action, None);
            if let Some(dialog) = &mut s.settings {
                dialog.recording_shortcut = None;
                dialog.shortcut_error = None;
            }
            s.persist_config();
            return true;
        }
        if let Some(chord) = chord_from_event(ev, tx) {
            if let Some(owner) = s.shortcuts.find_conflict(action, chord) {
                if let Some(dialog) = &mut s.settings {
                    dialog.shortcut_error = Some(ShortcutRecordingError::Conflict {
                        action,
                        owner,
                        chord,
                    });
                }
            } else {
                s.shortcuts.set(action, Some(chord));
                if let Some(dialog) = &mut s.settings {
                    dialog.recording_shortcut = None;
                    dialog.shortcut_error = None;
                }
                s.persist_config();
            }
        } else if let Some(dialog) = &mut s.settings {
            dialog.shortcut_error = Some(ShortcutRecordingError::InvalidKey(action));
        }
        return true;
    }

    if s.shortcuts.matches(ShortcutAction::OpenSettings, ev, tx) {
        return dispatch_shortcut_action(s, ShortcutAction::OpenSettings, tx);
    }
    if s.settings.is_some() {
        return false;
    }
    if ev.key == Key::Escape && s.dismiss_top_overlay_on_escape(tx) {
        return true;
    }
    if s.file_tree_inline_edit.is_some() {
        return false;
    }
    if s.shortcuts.matches(ShortcutAction::CommandPalette, ev, tx) {
        if let Some(palette) = &mut s.command_palette {
            if palette.mode() == CommandPaletteMode::Commands {
                s.dismiss_command_palette(tx);
            } else {
                palette.set_mode(CommandPaletteMode::Commands);
                palette.query.focused = true;
                s.refresh_command_palette_cache();
                tx.focus("command-palette-input", false);
            }
        } else {
            dispatch_shortcut_action(s, ShortcutAction::CommandPalette, tx);
        }
        return true;
    }
    if s.shortcuts.matches(ShortcutAction::QuickSwitcher, ev, tx) {
        if let Some(palette) = &mut s.command_palette {
            if palette.mode() == CommandPaletteMode::Files {
                s.dismiss_command_palette(tx);
            } else {
                palette.set_mode(CommandPaletteMode::Files);
                palette.query.focused = true;
                s.ensure_recursive_file_index();
                s.refresh_command_palette_cache();
                tx.focus("command-palette-input", false);
            }
        } else {
            dispatch_shortcut_action(s, ShortcutAction::QuickSwitcher, tx);
        }
        return true;
    }
    if s.command_palette.is_some() {
        return false;
    }
    if ev.key == Key::Escape
        && s.active_document()
            .is_some_and(OpenDocument::find_replace_open)
    {
        s.close_find_replace(tx);
        return true;
    }
    if ev.key == Key::Escape
        && (!s.errors.is_empty() || s.export_notice.is_some() || s.link_rewrite_notice.is_some())
        && s.active_document()
            .is_none_or(|d| d.focused_block.is_none() && d.active_code_block.is_none())
    {
        if s.link_rewrite_notice.is_some() {
            s.link_rewrite_notice = None;
        } else if s.export_notice.is_some() {
            s.export_notice = None;
        } else {
            s.errors.dismiss_latest();
        }
        return true;
    }

    if s.shortcuts.matches(ShortcutAction::FindInFolder, ev, tx) {
        return dispatch_shortcut_action(s, ShortcutAction::FindInFolder, tx);
    }
    if s.shortcuts.matches(ShortcutAction::Find, ev, tx) && s.active_document().is_some() {
        return dispatch_shortcut_action(s, ShortcutAction::Find, tx);
    }
    if s.shortcuts.matches(ShortcutAction::Replace, ev, tx) && s.active_document().is_some() {
        return dispatch_shortcut_action(s, ShortcutAction::Replace, tx);
    }
    if s.shortcuts.matches(ShortcutAction::Reload, ev, tx) {
        return dispatch_shortcut_action(s, ShortcutAction::Reload, tx);
    }
    if s.active_document()
        .is_some_and(OpenDocument::find_replace_open)
    {
        if s.shortcuts.matches(ShortcutAction::FindNext, ev, tx) {
            return dispatch_shortcut_action(s, ShortcutAction::FindNext, tx);
        }
        if s.shortcuts.matches(ShortcutAction::FindPrev, ev, tx) {
            return dispatch_shortcut_action(s, ShortcutAction::FindPrev, tx);
        }
        if ev.key == Key::Function(3) && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
            if let Some(doc) = s.active_document_mut() {
                if ev.mods.shift {
                    doc.find_prev(tx);
                } else {
                    doc.find_next(tx);
                }
            }
            return true;
        }
    }

    let cmd_ch = format::command_char(&ev.key);
    let search_input_focused = s.workspace_search.query.focused;
    if ev.mods.cmd
        && !ev.mods.alt
        && !search_input_focused
        && let Some(doc) = s.active_document_mut()
        && !doc.find_replace_input_focused()
        && doc.link_popover.is_none()
        && doc.code_lang_picker.is_none()
    {
        let is_undo = !ev.mods.shift && cmd_ch == Some('z');
        let is_redo = (ev.mods.shift && cmd_ch == Some('z'))
            || (!cfg!(target_os = "macos") && !ev.mods.shift && cmd_ch == Some('y'));
        if is_undo {
            doc.apply_undo(tx);
            return true;
        }
        if is_redo {
            doc.apply_redo(tx);
            return true;
        }
    }
    let auto_pair_enabled = s.auto_pair_enabled;
    if !search_input_focused
        && let Some(doc) = s.active_document_mut()
        && doc.mode == DocumentMode::Preview
        && !doc.find_replace_input_focused()
    {
        if let Some(sel) = doc.selection {
            if ev.key == Key::Escape {
                doc.selection = None;
                doc.selection_drag = None;
                return true;
            }
            if ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && cmd_ch == Some('c') {
                doc.selection_drag = None;
                if let Some(clip) = selection::extract_preview_selection_clipboard(&doc.blocks, sel)
                {
                    tx.copy_rich(clip);
                }
                return true;
            }
            if ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && cmd_ch == Some('x') {
                doc.selection_drag = None;
                if let Some(clip) = selection::extract_preview_selection_clipboard(&doc.blocks, sel)
                {
                    tx.copy_rich(clip);
                }
                doc.delete_selection(tx);
                return true;
            }
            if ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && cmd_ch == Some('a') {
                if let selection::PreviewSelection::TableCells(cell_sel) = sel
                    && let Some(idx) = doc.blocks.position_by_id(cell_sel.block_id)
                    && let Some((whole, last_r, last_c)) = doc
                        .blocks
                        .with_block(idx, doc.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => Some((
                                cell_sel.is_whole_table(table),
                                table.total_rows().saturating_sub(1),
                                table.col_count().saturating_sub(1),
                            )),
                            _ => None,
                        })
                        .flatten()
                    && !whole
                {
                    doc.selection = Some(selection::PreviewSelection::TableCells(
                        selection::TableCellSelection {
                            block_id: cell_sel.block_id,
                            anchor: (0, 0),
                            focus: (last_r, last_c),
                        },
                    ));
                    return true;
                }
                return doc.select_all_blocks(tx);
            }
            if matches!(ev.key, Key::Backspace | Key::Delete)
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
            {
                doc.delete_selection(tx);
                return true;
            }
            if ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                if let Some((span_start, span_end)) = doc.selection_block_span(sel) {
                    let old_len = doc.blocks.len();
                    let tok = doc.begin_splice_history(span_start, span_end);
                    if let Some((target_id, at)) = doc.delete_selection_inner(tx)
                        && let Some(idx) = doc.blocks.position_by_id(target_id)
                    {
                        let split = doc
                            .blocks
                            .with_block(idx, doc.focused_block, |b| {
                                b.rich_edit().map(|e| split_rich_edit(e, at))
                            })
                            .flatten();
                        if let Some((left, right)) = split {
                            if let Some(EditorBlock::Rich { edit, .. }) =
                                doc.blocks.materialize_mut(idx)
                            {
                                *edit = left;
                            }
                            let next_id = doc.alloc_block_id();
                            doc.blocks.insert_block(
                                idx + 1,
                                EditorBlock::Rich {
                                    id: next_id,
                                    kind: RichBlockKind::Paragraph,
                                    edit: right,
                                },
                            );
                            doc.focus_rich_block(next_id, Some(0));
                            doc.bump_block_rev(target_id);
                            doc.refresh_block_metadata();
                            doc.mark_blocks_modified();
                            tx.focus(format!("rich-block-{next_id}"), false);
                        }
                    }
                    let removed_span = span_end - span_start;
                    let after_count = doc.blocks.len() + removed_span - old_len;
                    doc.finish_splice_history(tok, span_start + after_count);
                }
                return true;
            }
            if ev.mods.shift
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && matches!(ev.key, Key::Down | Key::Up)
            {
                return doc.extend_selection_vertical(ev.key == Key::Down);
            }
            if !ev.mods.shift
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && matches!(ev.key, Key::Left | Key::Up | Key::Right | Key::Down)
            {
                return doc.collapse_selection(matches!(ev.key, Key::Right | Key::Down), tx);
            }
            if let Key::Text(txt) = &ev.key
                && !ev.mods.cmd
                && !ev.mods.ctrl
                && !ev.mods.alt
                && !txt.is_empty()
            {
                if auto_pair_enabled
                    && !ev.mods.logo
                    && let Some(ch) = format::single_char_text(txt)
                    && format::closing_delimiter_for(ch).is_some()
                    && doc.wrap_single_block_selection(ch, tx)
                {
                    return true;
                }
                return doc.replace_selection_with_text(txt, tx);
            }
        } else if doc.focused_block.is_none()
            && doc.active_code_block.is_none()
            && ev.mods.cmd
            && !ev.mods.alt
            && !ev.mods.shift
            && cmd_ch == Some('a')
        {
            return doc.select_all_blocks(tx);
        }
    }

    if ev.key == Key::Function(10)
        && ev.mods.shift
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.logo
    {
        if s.tab_context_menu.is_some()
            || s.file_tree_context_menu.is_some()
            || s.spellcheck_menu.is_some()
        {
            return false;
        }
        if s.open_spellcheck_menu_at_cursor(tx) {
            return true;
        }
        if let Some(focused) = tx.focused()
            && (focused.starts_with("tree-dir-")
                || focused.starts_with("tree-file-")
                || focused
                    .strip_prefix("t-")
                    .and_then(|rest| rest.parse::<u64>().ok())
                    .is_some_and(|tab_id| s.tabs.iter().any(|t| t.id == tab_id)))
        {
            return false;
        }
        let tab_id = s.active_tab().id;
        let anchor = format!("t-{tab_id}");
        let trigger = tx
            .focused()
            .map(str::to_owned)
            .unwrap_or_else(|| anchor.clone());
        s.open_tab_context_menu_for_anchor(tab_id, anchor, trigger, true, tx);
        return true;
    }

    if ev.key == Key::Tab && ev.mods.ctrl && !ev.mods.alt {
        s.cycle_tab(if ev.mods.shift { -1 } else { 1 });
        return true;
    }

    for &action in &[
        ShortcutAction::SaveAs,
        ShortcutAction::ExportHtml,
        ShortcutAction::ExportPdf,
        ShortcutAction::Print,
        ShortcutAction::CopyAsHtml,
        ShortcutAction::CopyAsMarkdown,
        ShortcutAction::Save,
        ShortcutAction::OpenFile,
        ShortcutAction::OpenFolder,
        ShortcutAction::NewDocument,
        ShortcutAction::NewTab,
        ShortcutAction::CloseTab,
        ShortcutAction::ToggleMode,
        ShortcutAction::ToggleSplit,
        ShortcutAction::ToggleSidebar,
        ShortcutAction::ToggleOutline,
        ShortcutAction::ToggleFocusMode,
        ShortcutAction::ToggleTypewriterMode,
        ShortcutAction::ToggleFold,
        ShortcutAction::FoldAll,
        ShortcutAction::UnfoldAll,
        ShortcutAction::ZoomIn,
        ShortcutAction::ZoomOut,
        ShortcutAction::ZoomReset,
    ] {
        if s.shortcuts.matches(action, ev, tx) {
            return dispatch_shortcut_action(s, action, tx);
        }
    }

    if ev.mods.cmd
        && !ev.mods.alt
        && !ev.mods.shift
        && cmd_ch == Some('k')
        && !is_inline_link_editor_focused(s, tx)
        && Chord::parse("mod+k").is_ok_and(|chord| {
            s.shortcuts
                .find_conflict(ShortcutAction::QuickSwitcher, chord)
                .is_none()
        })
    {
        return dispatch_shortcut_action(s, ShortcutAction::QuickSwitcher, tx);
    }

    if !ev.mods.cmd || ev.mods.alt || ev.mods.shift {
        return false;
    }
    let Some(ch) = cmd_ch else {
        return false;
    };
    if let Some(n) = ch.to_digit(10)
        && (1..=9).contains(&n)
    {
        s.tab_context_menu = None;
        s.outline_drag = None;
        s.outline_minimap_open = false;
        if n == 9 {
            if s.tabs.len() > 1 {
                let id = s.tabs[s.tabs.len() - 1].key_id();
                s.select_tab_by_id(&id);
                true
            } else {
                false
            }
        } else {
            let idx = (n - 1) as usize;
            if idx < s.tabs.len() {
                let id = s.tabs[idx].key_id();
                s.select_tab_by_id(&id);
                true
            } else {
                false
            }
        }
    } else {
        false
    }
}
