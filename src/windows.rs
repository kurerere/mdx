use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rune::{
    LaunchArgs, SharedWindowSpec, Titlebar, Tx, WindowHandle, WindowOptions, WindowPlacement,
};
use rune_kit::shell::{TabDragState, TabTearMove, TabTearOut};

use crate::app::{
    ActivePane, DEFAULT_WINDOW_SIZE, FilesMenuState, MIN_WINDOW_SIZE, OpenPersistPolicy, OpenScope,
    OutlineDragState, OverlayFocusEntry, OverlayKind, PendingAfterSave, PendingDocumentNavigation,
    SaveConflictDialogState, SplitDragState, State, TITLEBAR_HEIGHT, Tab, TabContextMenuState,
    UnsavedConfirmAction, handle_close_request, handle_window_placement,
    load_file_with_persist_policy_and_scope, logical_window_size, poll_app,
};
use crate::document::OpenDocument;
use crate::error::ErrorQueue;
use crate::export::ExportNotice;
use crate::folder_tree::{
    FileDeleteConfirmState, FileTreeContextMenuState, FileTreeInlineEditState, FolderTreeState,
};
use crate::i18n::Language;
use crate::palette::CommandPaletteState;
use crate::settings::SettingsDialogState;
use crate::workspace_search::WorkspaceSearchState;

pub(crate) const PRIMARY_WINDOW_KEY: &str = "main";
pub(crate) const SINGLE_INSTANCE_ID: &str = "io.github.kurerere.mdx";

pub(crate) struct WindowSlot {
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) secondary_tab_id: Option<u64>,
    pub(crate) focused_pane: ActivePane,
    pub(crate) doc_split_ratio: f32,
    pub(crate) tab_drag: TabDragState,
    pub(crate) tab_context_menu: Option<TabContextMenuState>,
    pub(crate) files_menu: Option<FilesMenuState>,
    pub(crate) sidebar_open: bool,
    pub(crate) folder_tree: FolderTreeState,
    pub(crate) file_tree_context_menu: Option<FileTreeContextMenuState>,
    pub(crate) file_tree_inline_edit: Option<FileTreeInlineEditState>,
    pub(crate) file_delete_confirm: Option<FileDeleteConfirmState>,
    pub(crate) workspace_search: WorkspaceSearchState,
    pub(crate) pending_navigation: Option<PendingDocumentNavigation>,
    pub(crate) outline_drag: Option<OutlineDragState>,
    pub(crate) split_drag: Option<SplitDragState>,
    pub(crate) outline_minimap_open: bool,
    pub(crate) outline_minimap_hovered: bool,
    pub(crate) outline_minimap_dismissed_while_hovered: bool,
    pub(crate) overlay_focus_stack: Vec<OverlayFocusEntry>,
    pub(crate) unsaved_confirm: Option<UnsavedConfirmAction>,
    pub(crate) save_conflict: Option<SaveConflictDialogState>,
    pub(crate) pending_after_save: Option<PendingAfterSave>,
    pub(crate) settings: Option<SettingsDialogState>,
    pub(crate) command_palette: Option<CommandPaletteState>,
    pub(crate) drag_over: bool,
    pub(crate) errors: ErrorQueue,
    pub(crate) export_notice: Option<ExportNotice>,
    pub(crate) link_rewrite_notice: Option<crate::link_rewrite::LinkRewriteNotice>,
}

impl WindowSlot {
    pub(crate) fn empty_with_tab(tab_id: u64) -> Self {
        Self::with_tabs(vec![Tab::empty(tab_id)], 0)
    }

    pub(crate) fn with_tabs(tabs: Vec<Tab>, active: usize) -> Self {
        Self::with_tabs_and_sidebar(tabs, active, false, None)
    }

    pub(crate) fn with_tabs_and_sidebar(
        tabs: Vec<Tab>,
        active: usize,
        sidebar_open: bool,
        pinned_folder_root: Option<PathBuf>,
    ) -> Self {
        let active = if tabs.is_empty() {
            0
        } else {
            active.min(tabs.len() - 1)
        };
        let mut folder_tree = FolderTreeState::default();
        if let Some(root) = pinned_folder_root {
            folder_tree.set_root(root, true);
        }
        Self {
            tabs,
            active,
            secondary_tab_id: None,
            focused_pane: ActivePane::Primary,
            doc_split_ratio: crate::settings::SPLIT_RATIO_DEFAULT,
            tab_drag: TabDragState::default(),
            tab_context_menu: None,
            files_menu: None,
            sidebar_open,
            folder_tree,
            file_tree_context_menu: None,
            file_tree_inline_edit: None,
            file_delete_confirm: None,
            workspace_search: WorkspaceSearchState::default(),
            pending_navigation: None,
            outline_drag: None,
            split_drag: None,
            outline_minimap_open: false,
            outline_minimap_hovered: false,
            outline_minimap_dismissed_while_hovered: false,
            overlay_focus_stack: Vec::new(),
            unsaved_confirm: None,
            save_conflict: None,
            pending_after_save: None,
            settings: None,
            command_palette: None,
            drag_over: false,
            errors: ErrorQueue::default(),
            export_notice: None,
            link_rewrite_notice: None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct WindowMeta {
    pub(crate) open: bool,
    pub(crate) handle: Option<WindowHandle>,
    pub(crate) placement: Option<WindowPlacement>,
    pub(crate) tab_bar_rect: Option<[f32; 4]>,
    pub(crate) focus_seq: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TabTearSession {
    pub(crate) source_window: String,
    pub(crate) tab_id: u64,
    pub(crate) target_window: Option<String>,
    pub(crate) grab: [f32; 2],
}

pub(crate) fn initial_window_meta() -> BTreeMap<String, WindowMeta> {
    let mut map = BTreeMap::new();
    map.insert(
        PRIMARY_WINDOW_KEY.to_owned(),
        WindowMeta {
            open: true,
            handle: None,
            placement: None,
            tab_bar_rect: None,
            focus_seq: 1,
        },
    );
    map
}

pub(crate) fn enter_window_turn(s: &mut State, key: Option<&str>) {
    s.swap_loaded_window(key.unwrap_or(PRIMARY_WINDOW_KEY));
}

pub(crate) fn leave_window_turn(s: &mut State, _key: Option<&str>) {
    s.swap_loaded_window(PRIMARY_WINDOW_KEY);
    let removed_windows = std::mem::take(&mut s.pending_remove_windows);
    for removed in removed_windows {
        if removed != PRIMARY_WINDOW_KEY {
            s.clear_window_open_activity(&removed);
            s.link_index_worker.clear_window(&removed);
            if let Some(slot) = s.other_windows.remove(&removed) {
                for tab in slot.tabs {
                    s.clear_tab_io_activity(tab.id);
                }
            }
        }
    }
}

impl State {
    fn ensure_loaded_tabs_non_empty(&mut self) {
        if self.tabs.is_empty() {
            let id = self.alloc_tab_id();
            self.tabs.push(Tab::empty(id));
            self.active = 0;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.sanitize_dual_pane_state();
    }

    pub(crate) fn swap_loaded_window(&mut self, target_key: &str) {
        if self.loaded_window == target_key {
            self.ensure_loaded_tabs_non_empty();
            return;
        }
        let outgoing_key = std::mem::replace(&mut self.loaded_window, target_key.to_owned());
        let outgoing = WindowSlot {
            tabs: std::mem::take(&mut self.tabs),
            active: self.active,
            secondary_tab_id: self.secondary_tab_id.take(),
            focused_pane: std::mem::replace(&mut self.focused_pane, ActivePane::Primary),
            doc_split_ratio: self.doc_split_ratio,
            tab_drag: std::mem::take(&mut self.tab_drag),
            tab_context_menu: self.tab_context_menu.take(),
            files_menu: self.files_menu.take(),
            sidebar_open: self.sidebar_open,
            folder_tree: std::mem::take(&mut self.folder_tree),
            file_tree_context_menu: self.file_tree_context_menu.take(),
            file_tree_inline_edit: self.file_tree_inline_edit.take(),
            file_delete_confirm: self.file_delete_confirm.take(),
            workspace_search: std::mem::take(&mut self.workspace_search),
            pending_navigation: self.pending_navigation.take(),
            outline_drag: self.outline_drag.take(),
            split_drag: self.split_drag.take(),
            outline_minimap_open: self.outline_minimap_open,
            outline_minimap_hovered: self.outline_minimap_hovered,
            outline_minimap_dismissed_while_hovered: self.outline_minimap_dismissed_while_hovered,
            overlay_focus_stack: std::mem::take(&mut self.overlay_focus_stack),
            unsaved_confirm: self.unsaved_confirm.take(),
            save_conflict: self.save_conflict.take(),
            pending_after_save: self.pending_after_save.take(),
            settings: self.settings.take(),
            command_palette: self.command_palette.take(),
            drag_over: self.drag_over,
            errors: std::mem::take(&mut self.errors),
            export_notice: self.export_notice.take(),
            link_rewrite_notice: self.link_rewrite_notice.take(),
        };
        self.other_windows.insert(outgoing_key, outgoing);

        let incoming = self.other_windows.remove(target_key).unwrap_or_else(|| {
            let id = self.alloc_tab_id();
            WindowSlot::empty_with_tab(id)
        });
        self.tabs = incoming.tabs;
        self.active = incoming.active;
        self.secondary_tab_id = incoming.secondary_tab_id;
        self.focused_pane = incoming.focused_pane;
        self.doc_split_ratio = crate::settings::sanitize_split_ratio(incoming.doc_split_ratio);
        self.tab_drag = incoming.tab_drag;
        self.tab_context_menu = incoming.tab_context_menu;
        self.files_menu = incoming.files_menu;
        self.sidebar_open = incoming.sidebar_open;
        self.folder_tree = incoming.folder_tree;
        self.file_tree_context_menu = incoming.file_tree_context_menu;
        self.file_tree_inline_edit = incoming.file_tree_inline_edit;
        self.file_delete_confirm = incoming.file_delete_confirm;
        self.workspace_search = incoming.workspace_search;
        self.pending_navigation = incoming.pending_navigation;
        self.outline_drag = incoming.outline_drag;
        self.split_drag = incoming.split_drag;
        self.outline_minimap_open = incoming.outline_minimap_open;
        self.outline_minimap_hovered = incoming.outline_minimap_hovered;
        self.outline_minimap_dismissed_while_hovered =
            incoming.outline_minimap_dismissed_while_hovered;
        self.overlay_focus_stack = incoming.overlay_focus_stack;
        self.unsaved_confirm = incoming.unsaved_confirm;
        self.save_conflict = incoming.save_conflict;
        self.pending_after_save = incoming.pending_after_save;
        self.settings = incoming.settings;
        self.command_palette = incoming.command_palette;
        self.drag_over = incoming.drag_over;
        self.errors = incoming.errors;
        self.export_notice = incoming.export_notice;
        self.link_rewrite_notice = incoming.link_rewrite_notice;
        self.ensure_loaded_tabs_non_empty();
        self.sync_active_document_text_scale();
    }

    pub(crate) fn with_window_slot<R>(&mut self, key: &str, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = self.loaded_window.clone();
        if prev == key {
            self.ensure_loaded_tabs_non_empty();
            return f(self);
        }
        self.swap_loaded_window(key);
        let out = f(self);
        self.swap_loaded_window(&prev);
        out
    }

    pub(crate) fn is_window_open(&self, key: &str) -> bool {
        self.window_meta.get(key).is_some_and(|m| m.open)
    }

    pub(crate) fn open_window_count(&self) -> usize {
        self.window_meta.values().filter(|m| m.open).count()
    }

    pub(crate) fn has_other_open_window(&self) -> bool {
        self.window_meta
            .iter()
            .any(|(k, m)| k != &self.loaded_window && m.open)
    }

    pub(crate) fn most_recent_open_window(&self) -> Option<String> {
        self.window_meta
            .iter()
            .filter(|(_, m)| m.open)
            .max_by(|(ka, ma), (kb, mb)| ma.focus_seq.cmp(&mb.focus_seq).then_with(|| ka.cmp(kb)))
            .map(|(k, _)| k.clone())
    }

    pub(crate) fn note_window_focus(&mut self, key: &str) {
        let seq = self.next_focus_seq;
        self.next_focus_seq += 1;
        let meta = self.window_meta.entry(key.to_owned()).or_default();
        meta.focus_seq = seq;
    }

    pub(crate) fn record_window_meta_placement(&mut self, placement: WindowPlacement) {
        self.window_meta
            .entry(self.loaded_window.clone())
            .or_default()
            .placement = Some(placement);
    }

    pub(crate) fn record_tab_bar_rect(&mut self, rect: [f32; 4]) {
        self.window_meta
            .entry(self.loaded_window.clone())
            .or_default()
            .tab_bar_rect = Some(rect);
    }

    pub(crate) fn clear_all_incoming_tab_drags(&mut self) {
        self.tab_drag.set_incoming(None);
        for slot in self.other_windows.values_mut() {
            slot.tab_drag.set_incoming(None);
        }
    }

    pub(crate) fn set_window_incoming_tab_drag(&mut self, key: &str, point: Option<[f32; 2]>) {
        if key == self.loaded_window {
            self.tab_drag.set_incoming(point);
        } else if let Some(slot) = self.other_windows.get_mut(key) {
            slot.tab_drag.set_incoming(point);
        }
    }

    pub(crate) fn find_tab_bar_drop_target(
        &self,
        source_key: &str,
        screen_point: (i32, i32),
    ) -> Option<(String, [f32; 2])> {
        let mut candidates: Vec<(&String, &WindowMeta)> = self
            .window_meta
            .iter()
            .filter(|(k, m)| k.as_str() != source_key && m.open)
            .collect();
        candidates
            .sort_by(|(ka, ma), (kb, mb)| mb.focus_seq.cmp(&ma.focus_seq).then_with(|| kb.cmp(ka)));

        for (key, meta) in candidates {
            let Some(pl) = meta
                .handle
                .as_ref()
                .and_then(WindowHandle::placement)
                .or(meta.placement)
            else {
                continue;
            };
            if pl.minimized {
                continue;
            }
            let scale = if pl.scale.is_finite() && pl.scale > 0.0 {
                pl.scale as f32
            } else {
                1.0
            };
            let wx = (screen_point.0 - pl.content_position.0) as f32 / scale;
            let wy = (screen_point.1 - pl.content_position.1) as f32 / scale;
            let win_w = if pl.content_size.0 > 0 {
                (pl.content_size.0 as f32 / scale).max(MIN_WINDOW_SIZE.0)
            } else {
                DEFAULT_WINDOW_SIZE.0
            };
            let [bx, by, bw, bh] = meta
                .tab_bar_rect
                .unwrap_or([0.0, 0.0, win_w, TITLEBAR_HEIGHT]);
            if wx >= bx - 8.0 && wx <= bx + bw + 8.0 && wy >= by - 12.0 && wy <= by + bh + 24.0 {
                let clamped_x = wx.clamp(bx, bx + bw);
                let clamped_y = wy.clamp(by + 2.0, (by + bh - 2.0).max(by + 2.0));
                return Some((key.clone(), [clamped_x, clamped_y]));
            }
        }
        None
    }

    pub(crate) fn poll_stale_tab_tear(&mut self) {
        if let Some(session) = &self.tab_tear
            && session.source_window == self.loaded_window
            && self.tab_drag.dragging().is_none()
        {
            self.tab_tear = None;
            self.clear_all_incoming_tab_drags();
        }
    }

    pub(crate) fn find_window_for_tab(&self, tab_id: u64) -> Option<String> {
        if self.tabs.iter().any(|t| t.id == tab_id) {
            return Some(self.loaded_window.clone());
        }
        for (key, slot) in &self.other_windows {
            if slot.tabs.iter().any(|t| t.id == tab_id) {
                return Some(key.clone());
            }
        }
        None
    }

    pub(crate) fn find_tab_any_window(&self, tab_id: u64) -> Option<&Tab> {
        if let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) {
            return Some(tab);
        }
        for slot in self.other_windows.values() {
            if let Some(tab) = slot.tabs.iter().find(|t| t.id == tab_id) {
                return Some(tab);
            }
        }
        None
    }

    pub(crate) fn find_tab_any_window_mut(&mut self, tab_id: u64) -> Option<&mut Tab> {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            return Some(tab);
        }
        for slot in self.other_windows.values_mut() {
            if let Some(tab) = slot.tabs.iter_mut().find(|t| t.id == tab_id) {
                return Some(tab);
            }
        }
        None
    }

    pub(crate) fn tab_title_any_window(&self, id: u64, lang: Language) -> Option<String> {
        self.find_tab_any_window(id).map(|t| t.title(lang))
    }

    pub(crate) fn open_window_keys_ordered(&self) -> Vec<String> {
        let mut ordered_keys = Vec::new();
        if self.is_window_open(&self.loaded_window) {
            ordered_keys.push(self.loaded_window.clone());
        }
        for (key, meta) in &self.window_meta {
            if meta.open && key != &self.loaded_window {
                ordered_keys.push(key.clone());
            }
        }
        ordered_keys
    }

    fn window_tabs(&self, key: &str) -> Option<&[Tab]> {
        if key == self.loaded_window {
            Some(&self.tabs)
        } else {
            self.other_windows.get(key).map(|slot| slot.tabs.as_slice())
        }
    }

    pub(crate) fn has_any_cached_canonical_across_windows(&self) -> bool {
        self.open_window_keys_ordered().into_iter().any(|key| {
            self.window_tabs(&key).is_some_and(|tabs| {
                tabs.iter().any(|t| {
                    t.as_document()
                        .and_then(OpenDocument::canonical_path)
                        .is_some()
                })
            })
        })
    }

    pub(crate) fn find_open_file_raw_across_windows(&self, path: &Path) -> Option<(String, usize)> {
        for key in self.open_window_keys_ordered() {
            let Some(tabs) = self.window_tabs(&key) else {
                continue;
            };
            if let Some(idx) = tabs
                .iter()
                .position(|t| t.as_document().and_then(OpenDocument::path) == Some(path))
            {
                return Some((key, idx));
            }
        }
        None
    }

    pub(crate) fn find_open_file_cached_across_windows(
        &self,
        raw_path: &Path,
        canonical_path: Option<&Path>,
    ) -> Option<(String, usize)> {
        let ordered_keys = self.open_window_keys_ordered();
        for key in &ordered_keys {
            let Some(tabs) = self.window_tabs(key) else {
                continue;
            };
            if let Some(idx) = tabs
                .iter()
                .position(|t| t.as_document().and_then(OpenDocument::path) == Some(raw_path))
            {
                return Some((key.clone(), idx));
            }
        }
        let target_canonical = canonical_path?;
        for key in &ordered_keys {
            let Some(tabs) = self.window_tabs(key) else {
                continue;
            };
            if let Some(idx) = tabs.iter().position(|t| {
                t.as_document()
                    .and_then(OpenDocument::canonical_path)
                    .is_some_and(|cp| cp == target_canonical)
            }) {
                return Some((key.clone(), idx));
            }
        }
        None
    }

    pub(crate) fn reopen_primary_window(&mut self, tx: &mut Tx) {
        let seq = self.next_focus_seq;
        self.next_focus_seq += 1;
        let meta = self
            .window_meta
            .entry(PRIMARY_WINDOW_KEY.to_owned())
            .or_default();
        meta.open = true;
        meta.focus_seq = seq;
        if let Some(win_handle) = &meta.handle {
            win_handle.open();
        } else if let Some(app_handle) = &self.primary_handle {
            app_handle.open();
        }
        tx.focus_window(PRIMARY_WINDOW_KEY);
    }
}

#[cfg(test)]
thread_local! {
    static CANONICALIZE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn canonicalize_count_on_current_thread() -> usize {
    CANONICALIZE_COUNT.with(std::cell::Cell::get)
}

pub(crate) fn canonicalize_path(path: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    CANONICALIZE_COUNT.with(|c| c.set(c.get() + 1));
    std::fs::canonicalize(path).ok()
}

pub(crate) fn cached_paths_match(
    a_raw: &Path,
    a_canonical: Option<&Path>,
    b_raw: &Path,
    b_canonical: Option<&Path>,
) -> bool {
    if a_raw == b_raw {
        return true;
    }
    matches!((a_canonical, b_canonical), (Some(ca), Some(cb)) if ca == cb)
}

fn work_area_for_point(
    screen_point: (i32, i32),
    fallback: Option<((i32, i32), (u32, u32))>,
) -> Option<((i32, i32), (u32, u32))> {
    for display in rune::displays() {
        let (dx, dy) = display.position;
        let (dw, dh) = display.size;
        if screen_point.0 >= dx
            && screen_point.0 < dx + dw as i32
            && screen_point.1 >= dy
            && screen_point.1 < dy + dh as i32
        {
            return Some(display.work_area());
        }
    }
    fallback
}

pub(crate) fn handle_tab_tear_move(s: &mut State, mv: TabTearMove, _tx: &mut Tx) {
    s.tab_context_menu = None;
    let source_key = s.loaded_window.clone();
    if !mv.torn {
        s.tab_tear = None;
        s.clear_all_incoming_tab_drags();
        return;
    }
    let prev_target = s.tab_tear.as_ref().and_then(|t| t.target_window.clone());
    let hit = mv
        .screen_point
        .and_then(|pt| s.find_tab_bar_drop_target(&source_key, pt));
    if let Some(prev) = prev_target
        && hit.as_ref().map(|(k, _)| k) != Some(&prev)
    {
        s.set_window_incoming_tab_drag(&prev, None);
    }
    if let Some((ref target_key, local_pt)) = hit {
        s.set_window_incoming_tab_drag(target_key, Some(local_pt));
    }
    let tab_id = mv
        .id
        .parse::<u64>()
        .ok()
        .or_else(|| s.tabs.get(mv.index).map(|t| t.id));
    if let Some(tab_id) = tab_id {
        s.tab_tear = Some(TabTearSession {
            source_window: source_key,
            tab_id,
            target_window: hit.map(|(k, _)| k),
            grab: mv.grab,
        });
    }
}

pub(crate) fn move_tab_to_window(
    s: &mut State,
    tab_idx: usize,
    target_key: String,
    insert_at: Option<usize>,
    tx: &mut Tx,
) -> bool {
    s.tab_context_menu = None;
    s.clear_overlay_focus(OverlayKind::TabContextMenu);
    let source_key = s.loaded_window.clone();
    s.clear_all_incoming_tab_drags();
    if tab_idx >= s.tabs.len()
        || target_key == source_key
        || !s.is_window_open(&target_key)
        || !s.other_windows.contains_key(&target_key)
    {
        return false;
    }

    s.commit_active_document_block();
    let tab = s.tabs.remove(tab_idx);
    let moved_tab_id = tab.id;
    if s.secondary_tab_id == Some(moved_tab_id) {
        s.secondary_tab_id = None;
        s.focused_pane = ActivePane::Primary;
    }
    let target_slot = s
        .other_windows
        .get_mut(&target_key)
        .expect("target window slot verified");
    let idx = insert_at
        .unwrap_or(target_slot.tabs.len())
        .min(target_slot.tabs.len());
    target_slot.tabs.insert(idx, tab);
    target_slot.active = idx;
    target_slot.errors.clear();
    target_slot.tab_context_menu = None;
    s.note_window_focus(&target_key);
    tx.focus_window(target_key);

    if s.tabs.is_empty() {
        let empty_id = s.alloc_tab_id();
        s.tabs.push(Tab::empty(empty_id));
        s.active = 0;
        s.secondary_tab_id = None;
        s.focused_pane = ActivePane::Primary;
        s.tab_drag = TabDragState::default();
        s.sidebar_open = false;
        s.folder_tree.clear();
        s.link_index_worker.clear_window(&source_key);
        s.outline_drag = None;
        s.outline_minimap_open = false;
        s.unsaved_confirm = None;
        s.save_conflict = None;
        s.pending_after_save = None;
        s.errors.clear();
        if let Some(meta) = s.window_meta.get_mut(&source_key) {
            meta.open = false;
        }
        tx.close_window();
    } else if tab_idx < s.active {
        s.active -= 1;
        s.sanitize_dual_pane_state();
        s.sync_active_document_text_scale();
    } else if s.active >= s.tabs.len() {
        s.active = s.tabs.len() - 1;
        s.sanitize_dual_pane_state();
        s.sync_active_document_text_scale();
    } else {
        s.sanitize_dual_pane_state();
        s.sync_active_document_text_scale();
    }
    true
}

pub(crate) fn detach_tab_to_new_window(
    s: &mut State,
    tab_idx: usize,
    screen_point: Option<(i32, i32)>,
    grab: Option<[f32; 2]>,
    tx: &mut Tx,
) -> Option<String> {
    s.tab_context_menu = None;
    s.clear_overlay_focus(OverlayKind::TabContextMenu);
    s.clear_all_incoming_tab_drags();
    if s.tabs.len() <= 1 || tab_idx >= s.tabs.len() {
        return None;
    }

    let source_key = s.loaded_window.clone();
    s.commit_active_document_block();
    let tab = s.tabs.remove(tab_idx);
    let detached_tab_id = tab.id;
    if s.secondary_tab_id == Some(detached_tab_id) {
        s.secondary_tab_id = None;
        s.focused_pane = ActivePane::Primary;
    }
    if tab_idx < s.active {
        s.active -= 1;
    } else if s.active >= s.tabs.len() {
        s.active = s.tabs.len() - 1;
    }
    s.sanitize_dual_pane_state();
    s.sync_active_document_text_scale();

    let new_key = format!("win-{}", s.next_window_id);
    s.next_window_id += 1;

    let src_pl = s.window_meta.get(&source_key).and_then(|m| {
        m.handle
            .as_ref()
            .and_then(WindowHandle::placement)
            .or(m.placement)
    });
    let size = s
        .window_size
        .or_else(|| src_pl.and_then(|p| logical_window_size(p.content_size, p.scale)))
        .unwrap_or(DEFAULT_WINDOW_SIZE);
    let position = screen_point.map(|(sx, sy)| {
        let scale = src_pl
            .map(|p| p.scale)
            .filter(|sc| sc.is_finite() && *sc > 0.0)
            .unwrap_or(1.0);
        let grab = grab.unwrap_or([40.0, 14.0]);
        let mut px = sx - (f64::from(grab[0]) * scale).round() as i32;
        let mut py = sy - (f64::from(grab[1]) * scale).round() as i32;
        if let Some(((wx, wy), (ww, wh))) =
            work_area_for_point((sx, sy), src_pl.and_then(|p| p.work_area))
        {
            let win_pw = (f64::from(size.0) * scale).round() as i32;
            let win_ph = (f64::from(size.1) * scale).round() as i32;
            let max_x = wx + (ww as i32 - win_pw).max(0);
            let max_y = wy + (wh as i32 - win_ph).max(0);
            px = px.clamp(wx, max_x);
            py = py.clamp(wy, max_y);
        }
        (px, py)
    });

    let title = State::window_title_for_tab(&tab, s.appearance.language);
    s.other_windows
        .insert(new_key.clone(), WindowSlot::with_tabs(vec![tab], 0));
    let spec = build_secondary_window_spec(new_key.clone(), title, size, position);
    let handle = tx.open_shared_window(spec);
    let focus_seq = s.next_focus_seq;
    s.next_focus_seq += 1;
    s.window_meta.insert(
        new_key.clone(),
        WindowMeta {
            open: true,
            handle: Some(handle),
            placement: None,
            tab_bar_rect: None,
            focus_seq,
        },
    );
    tx.focus_window(new_key.clone());
    Some(new_key)
}

pub(crate) fn handle_tab_tear_out(s: &mut State, tear: TabTearOut, tx: &mut Tx) {
    s.tab_context_menu = None;
    let source_key = s.loaded_window.clone();
    let session = s.tab_tear.take();

    let target_key = if let Some(screen_pt) = tear.screen_point {
        s.find_tab_bar_drop_target(&source_key, screen_pt)
            .map(|(k, _)| k)
    } else {
        session
            .as_ref()
            .and_then(|t| t.target_window.clone())
            .filter(|k| k != &source_key && s.is_window_open(k))
    };

    let Some(tab_idx) = s
        .tabs
        .iter()
        .position(|t| t.key_id() == tear.id)
        .or_else(|| (tear.index < s.tabs.len()).then_some(tear.index))
    else {
        s.clear_all_incoming_tab_drags();
        return;
    };

    if let Some(target_key) = target_key {
        let insert_at = s
            .other_windows
            .get(&target_key)
            .and_then(|slot| slot.tab_drag.incoming_slot());
        let _ = move_tab_to_window(s, tab_idx, target_key, insert_at, tx);
        return;
    }

    let _ = detach_tab_to_new_window(s, tab_idx, tear.screen_point, session.map(|t| t.grab), tx);
}

pub(crate) fn build_secondary_window_spec(
    key: String,
    title: String,
    size: (f32, f32),
    position: Option<(i32, i32)>,
) -> SharedWindowSpec<State> {
    let spec = SharedWindowSpec::new(key, title, size, crate::ui::view)
        .min_size(MIN_WINDOW_SIZE)
        .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
        .poll(poll_app)
        .on_key_capture(crate::input::handle_key)
        .on_focus(handle_window_focus)
        .on_placement(handle_window_placement)
        .on_close_request(handle_close_request)
        .on_close(handle_window_close);
    if let Some(pos) = position {
        spec.options(WindowOptions::default().position(pos))
    } else {
        spec.centered()
    }
}

pub(crate) fn handle_window_focus(s: &mut State, focused: bool, tx: &mut Tx) {
    if focused {
        s.refresh_default_editor_status();
        s.refresh_folder_tree();
        let key = tx.window_key().unwrap_or(PRIMARY_WINDOW_KEY).to_owned();
        s.note_window_focus(&key);
        s.check_focused_window_freshness(&key, tx);
        tx.set_title(s.window_title());
    }
}

pub(crate) fn handle_window_close(s: &mut State, tx: &mut Tx) {
    let key = tx.window_key().unwrap_or(PRIMARY_WINDOW_KEY).to_owned();
    if s.open_window_count() == 1 && s.is_window_open(&key) {
        s.capture_last_closed_session();
    }
    if s.tab_tear
        .as_ref()
        .is_some_and(|t| t.source_window == key || t.target_window.as_deref() == Some(&key))
    {
        s.tab_tear = None;
    }
    s.clear_all_incoming_tab_drags();

    if key == PRIMARY_WINDOW_KEY {
        if let Some(meta) = s.window_meta.get_mut(PRIMARY_WINDOW_KEY) {
            meta.open = false;
            meta.tab_bar_rect = None;
        }
        let fresh_id = s.alloc_tab_id();
        s.tabs = vec![Tab::empty(fresh_id)];
        s.active = 0;
        s.tab_drag = TabDragState::default();
        s.tab_context_menu = None;
        s.sidebar_open = false;
        s.folder_tree.clear();
        s.link_index_worker.clear_window(&key);
        s.outline_drag = None;
        s.outline_minimap_open = false;
        s.unsaved_confirm = None;
        s.save_conflict = None;
        s.pending_after_save = None;
        s.settings = None;
        s.drag_over = false;
        s.errors.clear();
    } else {
        s.window_meta.remove(&key);
        if !s.pending_remove_windows.contains(&key) {
            s.pending_remove_windows.push(key);
        }
    }

    s.reconcile_file_watcher();
    s.persist_config();
    if s.open_window_count() == 0 {
        tx.quit();
    }
}

fn is_url_scheme_arg(arg: &str) -> bool {
    let Some(pos) = arg.find("://") else {
        return false;
    };
    pos > 0
        && arg[..pos]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

pub(crate) fn parse_launch_arg_paths(launch: &LaunchArgs) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut after_double_dash = false;
    for raw in &launch.args {
        let s = raw.to_string_lossy();
        if !after_double_dash {
            if s == "--" {
                after_double_dash = true;
                continue;
            }
            if s.starts_with('-') {
                continue;
            }
        }
        if is_url_scheme_arg(&s) {
            continue;
        }
        let mut path = PathBuf::from(raw);
        if path.is_relative()
            && let Some(cwd) = &launch.cwd
        {
            path = cwd.join(path);
        }
        paths.push(path);
    }
    paths
}

pub(crate) fn open_external_paths(s: &mut State, paths: &[PathBuf], tx: &mut Tx) {
    if paths.is_empty() {
        return;
    }
    let default_target = s
        .most_recent_open_window()
        .unwrap_or_else(|| PRIMARY_WINDOW_KEY.to_owned());
    if default_target == PRIMARY_WINDOW_KEY && !s.is_window_open(PRIMARY_WINDOW_KEY) {
        s.reopen_primary_window(tx);
    }

    let mut focus_target = default_target.clone();
    let batch_id = s.begin_open_batch();
    for path in paths {
        if path.is_dir() {
            if default_target == PRIMARY_WINDOW_KEY && !s.is_window_open(PRIMARY_WINDOW_KEY) {
                s.reopen_primary_window(tx);
            }
            s.with_window_slot(&default_target, |s| {
                s.open_folder(path);
            });
            focus_target = default_target.clone();
            continue;
        }
        let existing_match = s.find_open_file_raw_across_windows(path).or_else(|| {
            if s.should_use_async_doc_io() || !s.has_any_cached_canonical_across_windows() {
                return None;
            }
            let target_canonical = canonicalize_path(path)?;
            s.find_open_file_cached_across_windows(path, Some(target_canonical.as_path()))
        });
        if let Some((win_key, tab_idx)) = existing_match {
            s.with_window_slot(&win_key, |s| {
                s.tab_context_menu = None;
                s.outline_drag = None;
                s.outline_minimap_open = false;
                s.commit_active_document_block();
                s.active = tab_idx;
                s.sync_active_document_text_scale();
                s.errors.clear_for_path(path);
            });
            focus_target = win_key;
        } else {
            if default_target == PRIMARY_WINDOW_KEY && !s.is_window_open(PRIMARY_WINDOW_KEY) {
                s.reopen_primary_window(tx);
            }
            s.with_window_slot(&default_target, |s| {
                load_file_with_persist_policy_and_scope(
                    s,
                    path,
                    OpenPersistPolicy::Batch(batch_id),
                    OpenScope::AcrossWindows,
                )
            });
            focus_target = default_target.clone();
        }
    }
    s.finish_open_batch_enqueue(batch_id);

    if focus_target == PRIMARY_WINDOW_KEY && !s.is_window_open(PRIMARY_WINDOW_KEY) {
        s.reopen_primary_window(tx);
    } else {
        s.note_window_focus(&focus_target);
        tx.focus_window(focus_target);
    }
}

pub(crate) fn handle_open_args(s: &mut State, launch: LaunchArgs, tx: &mut Tx) {
    let paths = parse_launch_arg_paths(&launch);
    if paths.is_empty() {
        if let Some(key) = s.most_recent_open_window() {
            s.note_window_focus(&key);
            tx.focus_window(key);
        } else {
            s.reopen_primary_window(tx);
        }
        return;
    }
    open_external_paths(s, &paths, tx);
}

pub(crate) fn handle_open_files(s: &mut State, paths: &[PathBuf], tx: &mut Tx) {
    open_external_paths(s, paths, tx);
}

pub(crate) fn handle_reopen(s: &mut State, has_visible_windows: bool, tx: &mut Tx) -> bool {
    if s.open_window_count() == 0 {
        s.reopen_primary_window(tx);
        return true;
    }
    if !has_visible_windows && let Some(key) = s.most_recent_open_window() {
        s.note_window_focus(&key);
        tx.focus_window(key);
        return true;
    }
    false
}
